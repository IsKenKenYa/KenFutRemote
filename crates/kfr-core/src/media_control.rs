//! Shared E2EE control-stream (`SessionControlMsg`) and low-latency audio (`IMA-ADPCM 48kHz stereo`)
//! helpers for `kfr-media-v1`, keeping `media_c_api.rs` and `unified/host.rs` modular and concise.

use std::ffi::{CStr, CString, c_char, c_void};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::{Arc, Mutex};

use bytes::Bytes;
use kfr_protocol::extensions::media::{
    DatagramPacket, MAX_CONTROL_MSG_BYTES, SessionControlMsg, decode_stereo_adpcm_to_pcm16,
    encode_stereo_pcm16_adpcm,
};
use quinn::Connection;

use crate::e2ee::E2eeSessionCipher;
use crate::media_c_api::{KfrMediaClientHandle, SendCtx, media_runtime};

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

#[derive(Clone, Default)]
pub(crate) struct AudioCallbackSlot {
    inner: Arc<Mutex<Option<(KfrMediaAudioCb, SendCtx)>>>,
}

impl AudioCallbackSlot {
    pub(crate) fn set(&self, cb: Option<KfrMediaAudioCb>, ctx: SendCtx) {
        if let Ok(mut g) = self.inner.lock() {
            *g = cb.map(|f| (f, ctx));
        }
    }

    pub(crate) fn dispatch_encoded_audio(&self, seq: u32, timestamp_us: u64, payload: &[u8]) {
        let maybe = self.inner.lock().ok().and_then(|g| *g);
        let Some((cb, ctx)) = maybe else { return };
        if let Some(pcm) = decode_stereo_adpcm_to_pcm16(payload)
            && !pcm.is_empty()
        {
            cb(ctx.0, seq, timestamp_us, pcm.as_ptr(), pcm.len() as u32);
        }
    }
}

pub(crate) type ActiveMediaLink = Arc<Mutex<Option<(Connection, Option<Arc<E2eeSessionCipher>>)>>>;

/// Encodes interleaved 48 kHz stereo PCM16 via 4:1 IMA-ADPCM and transmits it over an E2EE QUIC DATAGRAM.
pub(crate) fn send_audio_pcm16_datagram(
    link: &ActiveMediaLink,
    seq: u32,
    timestamp_us: u64,
    pcm16: &[i16],
) -> i32 {
    if pcm16.len() < 2 || pcm16.len() > 2300 {
        return -6;
    }
    let active = link.lock().ok().and_then(|g| g.clone());
    let Some((conn, e2ee)) = active else {
        return -4;
    };
    let adpcm = encode_stereo_pcm16_adpcm(pcm16);
    if adpcm.is_empty() {
        return -6;
    }
    let pkt = DatagramPacket::OpusAudioFrame {
        seq,
        timestamp_us,
        payload: adpcm,
    };
    let encoded = pkt.encode();
    let wire = if let Some(cipher) = e2ee.as_deref() {
        match cipher.seal(E2EE_AUDIO_DATAGRAM_AAD, &encoded) {
            Ok(ct) => ct,
            Err(_) => return -7,
        }
    } else {
        encoded
    };
    match conn.send_datagram(Bytes::from(wire)) {
        Ok(()) => 0,
        Err(_) => -8,
    }
}

/// Validates a `SessionControlMsg` JSON string and queues an E2EE control stream send onto the QUIC connection.
pub(crate) fn send_control_json_async(
    rt: &tokio::runtime::Runtime,
    link: &ActiveMediaLink,
    json_utf8: &str,
) -> i32 {
    if json_utf8.is_empty() || json_utf8.len() > MAX_CONTROL_MSG_BYTES {
        return -6;
    }
    if serde_json::from_str::<SessionControlMsg>(json_utf8).is_err() {
        return -2;
    }
    let active = link.lock().ok().and_then(|g| g.clone());
    let Some((conn, e2ee)) = active else {
        return -4;
    };
    let plain = json_utf8.as_bytes().to_vec();
    rt.spawn(async move {
        let wire = match e2ee.as_deref() {
            Some(cipher) => match cipher.seal(E2EE_CONTROL_AAD, &plain) {
                Ok(ct) => ct,
                Err(_) => return,
            },
            None => plain,
        };
        if let Ok((mut send, _recv)) = conn.open_bi().await {
            let _ = send.write_all(&wire).await;
            let _ = send.finish();
        }
    });
    0
}

/// Reads and decrypts one incoming `SessionControlMsg` JSON frame from an accepted control bi-stream.
pub(crate) async fn read_control_stream_json(
    mut recv: quinn::RecvStream,
    e2ee: Option<&E2eeSessionCipher>,
) -> Option<(String, SessionControlMsg)> {
    let raw = recv.read_to_end(MAX_CONTROL_MSG_BYTES + 64).await.ok()?;
    let plain = match e2ee {
        Some(cipher) => cipher.open(E2EE_CONTROL_AAD, &raw).ok()?,
        None => raw,
    };
    let text = String::from_utf8(plain).ok()?;
    let parsed: SessionControlMsg = serde_json::from_str(&text).ok()?;
    Some((text, parsed))
}

/// # Safety
/// `handle` must be a live handle returned by `kfr_media_client_connect`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kfr_media_client_set_control_callback(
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
/// `handle` must be a live handle returned by `kfr_media_client_connect`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kfr_media_client_set_audio_callback(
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
pub unsafe extern "C" fn kfr_media_client_send_control_json(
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
        send_control_json_async(rt, &client.conn, json_s)
    }))
    .unwrap_or(-99)
}
