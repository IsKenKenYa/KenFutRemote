//! Shared E2EE control-stream (`SessionControlMsg`) and low-latency Opus 48 kHz stereo audio
//! helpers for `kfr-media-v1`, keeping `unified/media/` and `unified/host.rs` modular and concise.

use std::ffi::{CStr, CString, c_char, c_void};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::{Arc, Mutex};

use bytes::Bytes;
use kfr_protocol::extensions::media::{
    DatagramPacket, MAX_CLIPBOARD_IMAGE_BYTES, MAX_CLIPBOARD_TEXT_BYTES, MAX_CONTROL_MSG_BYTES,
    SessionControlMsg, SessionPermissions,
};
use quinn::Connection;

use crate::e2ee::{E2eeChannel, E2eeSessionCipher};
use crate::unified::media::{
    KfrMediaClientHandle, OpusAudioDecoder, OpusAudioEncoder, SendCtx, media_runtime,
    relay::{AUDIO_CHANNEL, wrap_relay_datagram},
};

pub(crate) const E2EE_CONTROL_AAD: &[u8] = b"kfr-media-ctrl-v1";
pub(crate) const E2EE_AUDIO_DATAGRAM_AAD: &[u8] = b"kfr-media-dgram-v1";

pub type KfrMediaControlCb = extern "C" fn(ctx: *mut c_void, json_utf8: *const c_char);
pub type KfrMediaAudioCb = extern "C" fn(
    ctx: *mut c_void,
    seq: u32,
    timestamp_us: u64,
    pcm16: *const i16,
    sample_count: u32,
);

#[derive(Clone, Default)]
pub(crate) struct ControlCallbackSlot {
    inner: Arc<Mutex<Option<(KfrMediaControlCb, SendCtx)>>>,
}

impl ControlCallbackSlot {
    pub(crate) fn set(&self, cb: Option<KfrMediaControlCb>, ctx: SendCtx) {
        if let Ok(mut g) = self.inner.lock() {
            *g = cb.map(|f| (f, ctx));
        }
    }

    pub(crate) fn notify_json(&self, json: &str) {
        let maybe = self.inner.lock().ok().and_then(|g| *g);
        if let Some((cb, ctx)) = maybe
            && let Ok(cstr) = CString::new(json)
        {
            cb(ctx.0, cstr.as_ptr());
        }
    }
}

/// Client-side audio sink: owns the Opus decoder so packet decoding never allocates per frame.
#[derive(Clone)]
pub(crate) struct AudioCallbackSlot {
    inner: Arc<Mutex<AudioSlotState>>,
}

#[derive(Default)]
struct AudioSlotState {
    sink: Option<(KfrMediaAudioCb, SendCtx)>,
    decoder: Option<OpusAudioDecoder>,
}

impl Default for AudioCallbackSlot {
    fn default() -> Self {
        Self {
            inner: Arc::new(Mutex::new(AudioSlotState::default())),
        }
    }
}

impl AudioCallbackSlot {
    pub(crate) fn set(&self, cb: Option<KfrMediaAudioCb>, ctx: SendCtx) {
        if let Ok(mut g) = self.inner.lock() {
            g.sink = cb.map(|f| (f, ctx));
        }
    }

    /// Installs the Opus decoder; `Ok(())` is returned so a codec initialisation failure
    /// surfaces at connect time instead of silently producing silence.
    pub(crate) fn install_decoder(&self, decoder: OpusAudioDecoder) -> Result<(), ()> {
        let Ok(mut g) = self.inner.lock() else {
            return Err(());
        };
        g.decoder = Some(decoder);
        Ok(())
    }

    pub(crate) fn clear_decoder(&self) {
        if let Ok(mut g) = self.inner.lock() {
            g.decoder = None;
        }
    }
    pub(crate) fn dispatch_encoded_audio(&self, seq: u32, timestamp_us: u64, payload: &[u8]) {
        let Ok(mut guard) = self.inner.lock() else {
            return;
        };
        let Some((cb, ctx)) = guard.sink else {
            return;
        };
        let Some(decoder) = guard.decoder.as_mut() else {
            return;
        };
        let Some(pcm) = decoder.decode(payload) else {
            return;
        };
        if pcm.is_empty() {
            return;
        }
        cb(ctx.0, seq, timestamp_us, pcm.as_ptr(), pcm.len() as u32);
    }
}

pub(crate) type ActiveMediaLink =
    Arc<Mutex<Option<(Connection, Option<Arc<E2eeSessionCipher>>, Option<u64>)>>>;

/// Host-side audio encoder plus the monotonic frame sequence assigned by the host.
///
/// The sequence lives here (not in the caller) so one captured PCM chunk that straddles a
/// 10 ms boundary still yields strictly increasing packet numbers.
#[derive(Default)]
pub(crate) struct AudioSendState {
    encoder: Option<OpusAudioEncoder>,
    next_seq: u32,
    packets: Vec<Vec<u8>>,
}

impl AudioSendState {
    pub(crate) fn install_encoder(&mut self, encoder: OpusAudioEncoder) {
        self.encoder = Some(encoder);
        self.next_seq = 0;
    }

    pub(crate) fn has_encoder(&self) -> bool {
        self.encoder.is_some()
    }

    /// Drops the encoder; used when the host stops so a stale instance cannot linger.
    pub(crate) fn clear(&mut self) {
        self.encoder = None;
        self.packets.clear();
        self.next_seq = 0;
    }
}

/// Encodes interleaved 48 kHz stereo PCM16 with Opus and transmits every completed 10 ms frame
/// as its own E2EE QUIC DATAGRAM. Returns the number of packets queued, or a negative error code.
pub(crate) fn send_audio_pcm16_datagram(
    link: &ActiveMediaLink,
    state: &Mutex<AudioSendState>,
    timestamp_us: u64,
    pcm16: &[i16],
    permissions: SessionPermissions,
) -> i32 {
    if !permissions.grants(SessionPermissions::AUDIO) {
        return -9;
    }
    if pcm16.len() < 2 {
        return -6;
    }
    let active = link.lock().ok().and_then(|g| g.clone());
    let Some((conn, e2ee, relay_tag)) = active else {
        return -4;
    };
    let Ok(mut guard) = state.lock() else {
        return -5;
    };
    if !guard.has_encoder() {
        return -5;
    }
    let mut encoded = std::mem::take(&mut guard.packets);
    if let Some(encoder) = guard.encoder.as_mut() {
        encoder.push_pcm16(pcm16, &mut encoded);
    }
    let mut sent = 0i32;
    for frame in encoded.drain(..) {
        let seq = guard.next_seq;
        guard.next_seq = guard.next_seq.wrapping_add(1);
        let pkt = DatagramPacket::OpusAudioFrame {
            seq,
            timestamp_us,
            payload: frame,
        };
        let encoded_pkt = pkt.encode();
        let wire = if let Some(cipher) = e2ee.as_deref() {
            match cipher.seal_channel(E2eeChannel::Audio, E2EE_AUDIO_DATAGRAM_AAD, &encoded_pkt) {
                Ok(ct) => ct,
                Err(_) => continue,
            }
        } else {
            encoded_pkt
        };
        let wire = match relay_tag {
            Some(tag) => wrap_relay_datagram(tag, AUDIO_CHANNEL, &wire),
            None => Bytes::from(wire),
        };
        if conn.send_datagram(wire).is_ok() {
            sent += 1;
        }
    }
    guard.packets = encoded;
    sent
}

/// Validates a `SessionControlMsg` JSON string and queues an E2EE control stream send onto the QUIC connection.
pub(crate) fn send_control_json_async(
    rt: &tokio::runtime::Runtime,
    link: &ActiveMediaLink,
    json_utf8: &str,
) -> i32 {
    queue_control_json(rt, link, json_utf8, false)
}

fn queue_control_json(
    rt: &tokio::runtime::Runtime,
    link: &ActiveMediaLink,
    json_utf8: &str,
    multiplex: bool,
) -> i32 {
    if json_utf8.is_empty() || json_utf8.len() > MAX_CONTROL_MSG_BYTES {
        return -6;
    }
    if serde_json::from_str::<SessionControlMsg>(json_utf8).is_err() {
        return -2;
    }
    let active = link.lock().ok().and_then(|g| g.clone());
    let Some((conn, e2ee, _)) = active else {
        return -4;
    };
    let plain = json_utf8.as_bytes().to_vec();
    rt.spawn(async move {
        if let Err(error) = write_control_stream(&conn, e2ee.as_deref(), plain, multiplex).await {
            tracing::trace!(%error, "sending media control stream failed");
        }
    });
    0
}

pub(crate) async fn write_control_stream(
    conn: &quinn::Connection,
    cipher: Option<&E2eeSessionCipher>,
    plain: Vec<u8>,
    multiplex: bool,
) -> anyhow::Result<()> {
    let wire = match cipher {
        Some(cipher) => cipher.seal_channel(E2eeChannel::Control, E2EE_CONTROL_AAD, &plain)?,
        None => plain,
    };
    let (mut send, _recv) = conn.open_bi().await?;
    if multiplex {
        send.write_all(crate::unified::sidecar::CONTROL_STREAM).await?;
    }
    send.write_all(&wire).await?;
    send.finish()?;
    Ok(())
}

/// 对解析后的控制消息按类型分别校验上限，防止放宽总帧上限后被超大文本或非法参数绕过。
pub(crate) fn control_message_within_bounds(msg: &SessionControlMsg) -> bool {
    match msg {
        SessionControlMsg::ClipboardText { text, .. } => text.len() <= MAX_CLIPBOARD_TEXT_BYTES,
        SessionControlMsg::ClipboardImage {
            data_base64, mime, ..
        } => {
            mime.starts_with("image/")
                && data_base64.len() <= MAX_CLIPBOARD_IMAGE_BYTES.div_ceil(3) * 4
        }
        SessionControlMsg::ClipboardFileOffer { files, .. } => {
            !files.is_empty()
                && files.len() <= 64
                && files.iter().all(|f| !f.name.is_empty() && f.name.len() <= 512)
        }
        SessionControlMsg::ReconfigureStream {
            width,
            height,
            fps,
            bitrate_kbps,
            ..
        } => {
            *width <= 16_384
                && *height <= 16_384
                && *width >= 320
                && *height >= 200
                && *fps >= 1
                && *fps <= 240
                && *bitrate_kbps <= 1_000_000
        }
        SessionControlMsg::VirtualDisplayToggle {
            enabled,
            width,
            height,
            refresh_hz,
        } => {
            if !*enabled {
                return true;
            }
            *width >= 640
                && *width <= 7680
                && *height >= 360
                && *height <= 4320
                && *width % 2 == 0
                && *height % 2 == 0
                && *refresh_hz >= 24
                && *refresh_hz <= 240
        }
        _ => true,
    }
}

/// Reads and decrypts one incoming `SessionControlMsg` JSON frame from an accepted control bi-stream.
pub(crate) async fn read_control_stream_json(
    mut recv: quinn::RecvStream,
    e2ee: Option<&E2eeSessionCipher>,
) -> Option<(String, SessionControlMsg)> {
    let raw = recv.read_to_end(MAX_CONTROL_MSG_BYTES + 64).await.ok()?;
    let plain = match e2ee {
        Some(cipher) => cipher.open_channel(E2eeChannel::Control, E2EE_CONTROL_AAD, &raw).ok()?,
        None => raw,
    };
    if plain.len() > MAX_CONTROL_MSG_BYTES {
        return None;
    }
    let text = String::from_utf8(plain).ok()?;
    let parsed: SessionControlMsg = serde_json::from_str(&text).ok()?;
    if !control_message_within_bounds(&parsed) {
        return None;
    }
    Some((text, parsed))
}

/// # Safety
/// `handle` must be a live media client handle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kfr_core_media_client_set_control_callback(
    handle: *mut KfrMediaClientHandle,
    on_control: Option<KfrMediaControlCb>,
    user_ctx: *mut c_void,
) -> i32 {
    catch_unwind(AssertUnwindSafe(|| {
        let Some(client) = (unsafe { handle.as_ref() }) else {
            return -1;
        };
        client.control_cb.set(on_control, SendCtx(user_ctx));
        0
    }))
    .unwrap_or(-99)
}

/// # Safety
/// `handle` must be a live media client handle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kfr_core_media_client_set_audio_callback(
    handle: *mut KfrMediaClientHandle,
    on_audio: Option<KfrMediaAudioCb>,
    user_ctx: *mut c_void,
) -> i32 {
    catch_unwind(AssertUnwindSafe(|| {
        let Some(client) = (unsafe { handle.as_ref() }) else {
            return -1;
        };
        client.audio_cb.set(on_audio, SendCtx(user_ctx));
        0
    }))
    .unwrap_or(-99)
}

/// # Safety
/// `handle` must be live and `json_utf8` must be a NUL-terminated UTF-8 `SessionControlMsg` JSON.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kfr_core_media_client_send_control_json(
    handle: *mut KfrMediaClientHandle,
    json_utf8: *const c_char,
) -> i32 {
    catch_unwind(AssertUnwindSafe(|| {
        let Some(client) = (unsafe { handle.as_ref() }) else {
            return -1;
        };
        if json_utf8.is_null() {
            return -2;
        }
        let Ok(json_s) = unsafe { CStr::from_ptr(json_utf8) }.to_str() else {
            return -2;
        };
        let Ok(rt) = media_runtime() else {
            return -3;
        };
        let multiplex = client.sidecar_mux.load(std::sync::atomic::Ordering::Acquire);
        queue_control_json(rt, &client.conn, json_s, multiplex)
    }))
    .unwrap_or(-99)
}

#[cfg(test)]
mod tests {
    use super::*;
    use kfr_protocol::extensions::media::AUDIO_FRAME_PCM16_VALUES;

    fn empty_link() -> ActiveMediaLink {
        Arc::new(Mutex::new(None))
    }

    #[test]
    fn audio_send_without_audio_permission_is_rejected_before_touching_the_link() {
        let link = empty_link();
        let state = Mutex::new(AudioSendState::default());
        let rc = send_audio_pcm16_datagram(
            &link,
            &state,
            0,
            &[0i16; AUDIO_FRAME_PCM16_VALUES],
            SessionPermissions::VIEW,
        );
        assert_eq!(rc, -9, "view-only sessions must never receive audio");
    }

    #[test]
    fn audio_send_without_encoder_or_link_reports_distinct_errors() {
        let link = empty_link();
        let state = Mutex::new(AudioSendState::default());
        // Granted permission but nothing connected: -4 wins over the missing encoder.
        assert_eq!(
            send_audio_pcm16_datagram(
                &link,
                &state,
                0,
                &[0i16; 32],
                SessionPermissions::ALL
            ),
            -4
        );
        // Rejects absurdly small buffers instead of encoding a single sample.
        assert_eq!(
            send_audio_pcm16_datagram(&link, &state, 0, &[1], SessionPermissions::ALL),
            -6
        );
    }
}
