use std::sync::Arc;

use kfr_protocol::extensions::media::{
    DatagramPacket, FRAME_FLAG_CHROMA_444, FRAME_FLAG_ENCRYPTED, FRAME_FLAG_HDR10,
    MAX_VIDEO_FRAME_BYTES, MediaAccept, MediaRejectReason, SessionControlMsg, SessionPermissions,
};
use kfr_protocol::stream::ChromaFormat;
use quinn::Connection;
use tokio::sync::{Notify, mpsc};

use crate::e2ee::E2eeSessionCipher;
use crate::media_control::{read_control_stream_json, send_control_json_async};

use super::{
    DenialKind, E2EE_DATAGRAM_AAD, HOST_FRAME_QUEUE_CAPACITY, KfrMediaInputCb, MediaHostContext,
    OutgoingFrame, SendCtx, codec_to_code, frame_header_aad, media_runtime,
    relay::{INPUT_CHANNEL, media_datagram_payload},
};

pub(super) async fn stream_session(
    conn: Connection,
    relay_tag: Option<u64>,
    host: &MediaHostContext,
    cancel: &Notify,
    accept: MediaAccept,
    e2ee_cipher: Option<Arc<E2eeSessionCipher>>,
) {
    let (tx, mut rx) = mpsc::channel::<OutgoingFrame>(HOST_FRAME_QUEUE_CAPACITY);
    if let Ok(mut guard) = host.sender.lock() {
        *guard = Some(tx);
    }
    if let Some(link) = &host.link
        && let Ok(mut guard) = link.lock()
    {
        *guard = Some((conn.clone(), e2ee_cipher.clone(), relay_tag));
    }
    // 在第一帧之前发送权限信息。
    if let Some(link) = &host.link
        && let Ok(rt) = media_runtime()
        && let Ok(json) = serde_json::to_string(&SessionControlMsg::SessionPermissions {
            permissions: accept.permissions,
        })
    {
        let _ = send_control_json_async(rt, link, &json);
    }
    if let Some(cb) = host.on_session {
        cb(
            host.user_ctx.0,
            1,
            codec_to_code(accept.codec),
            accept.width,
            accept.height,
            accept.target_fps,
            accept.bitrate_kbps,
        );
    }
    let on_input = host.on_input;
    let on_session = host.on_session;
    let user_ctx = host.user_ctx;
    let dgram_conn = conn.clone();
    let dgram_cipher = e2ee_cipher.clone();
    let dgram_gate = host.gate.clone();
    let input_task = tokio::spawn(async move {
        loop {
            tokio::select! {
                _ = dgram_conn.closed() => break,
                dgram = dgram_conn.read_datagram() => {
                    let Ok(raw_dgram) = dgram else { break };
                    let Some(payload) = media_datagram_payload(&raw_dgram, relay_tag, INPUT_CHANNEL) else { continue };
                    let plain = if let Some(cipher) = dgram_cipher.as_deref() {
                        match cipher.open(E2EE_DATAGRAM_AAD, payload) {
                            Ok(pt) => pt,
                            Err(_) => continue,
                        }
                    } else {
                        payload.to_vec()
                    };
                    let Some(pkt) = DatagramPacket::decode(&plain) else { continue };
                    if pkt.requires_input_permission() && !dgram_gate.allows(SessionPermissions::INPUT) {
                        dgram_gate.record_denial(DenialKind::Input);
                        continue;
                    }
                    dispatch_input_cb(on_input, user_ctx, pkt);
                }
            }
        }
    });
    let ctrl_conn = conn.clone();
    let ctrl_cipher = e2ee_cipher.clone();
    let ctrl_slot = host.control.clone();
    let ctrl_gate = host.gate.clone();
    let ctrl_task = tokio::spawn(async move {
        loop {
            tokio::select! {
                _ = ctrl_conn.closed() => break,
                incoming_bi = ctrl_conn.accept_bi() => {
                    let Ok((_send, recv)) = incoming_bi else { break };
                    if let Some((text, parsed)) = read_control_stream_json(recv, ctrl_cipher.as_deref()).await {
                        if let Some(required) = parsed.required_permission() && !ctrl_gate.allows(required) {
                            ctrl_gate.record_denial(DenialKind::Control);
                            continue;
                        }
                        if !control_message_within_bounds(&parsed) {
                            continue;
                        }
                        if matches!(parsed, SessionControlMsg::RequestKeyframe { .. }) && let Some(cb) = on_session {
                            let raw_ctx = user_ctx;
                            cb(raw_ctx.0, 3, 0, 0, 0, 0, 0);
                        }
                        if let Some(slot) = ctrl_slot.as_ref() {
                            slot.notify_json(&text);
                        }
                    }
                }
            }
        }
    });
    // 取消等待覆盖整个视频写入过程，即使 QUIC 流量控制阻塞也可以接管。
    tokio::select! {
        biased;
        _ = cancel.notified() => {
            conn.close(4u8.into(), MediaRejectReason::PreemptedByOwner.as_str().as_bytes());
        }
        _ = conn.closed() => {}
        _ = async {
            while let Some(mut frame) = rx.recv().await {
                if accept.chroma == ChromaFormat::Yuv444 {
                    frame.header.flags |= FRAME_FLAG_CHROMA_444;
                }
                if accept.hdr10 {
                    frame.header.flags |= FRAME_FLAG_HDR10;
                }
                let wire = if let Some(cipher) = e2ee_cipher.as_deref() {
                    frame.header.flags |= FRAME_FLAG_ENCRYPTED;
                    let aad = frame_header_aad(&frame.header);
                    match cipher.seal(&aad, &frame.payload) {
                        Ok(ct) => ct,
                        Err(_) => continue,
                    }
                } else {
                    frame.header.flags &= !FRAME_FLAG_ENCRYPTED;
                    frame.payload
                };
                if wire.len() > MAX_VIDEO_FRAME_BYTES {
                    continue;
                }
                frame.header.payload_len = wire.len() as u32;
                if let Ok(mut uni) = conn.open_uni().await {
                    let hdr = frame.header.encode();
                    if uni.write_all(&hdr).await.is_ok() && uni.write_all(&wire).await.is_ok() {
                        let _ = uni.finish();
                    }
                }
            }
        } => {}
    }
    input_task.abort();
    ctrl_task.abort();
    let _ = input_task.await;
    let _ = ctrl_task.await;
    if let Some(link) = &host.link
        && let Ok(mut guard) = link.lock()
    {
        *guard = None;
    }
    if let Ok(mut guard) = host.sender.lock() {
        *guard = None;
    }
    if let Some(cb) = host.on_session {
        cb(host.user_ctx.0, 2, 0, 0, 0, 0, 0);
    }
}

fn control_message_within_bounds(msg: &SessionControlMsg) -> bool {
    use kfr_protocol::extensions::media::{MAX_CLIPBOARD_IMAGE_BYTES, MAX_CLIPBOARD_TEXT_BYTES};
    match msg {
        SessionControlMsg::ClipboardText { text, .. } => text.len() <= MAX_CLIPBOARD_TEXT_BYTES,
        SessionControlMsg::ClipboardImage {
            data_base64, mime, ..
        } => {
            mime.starts_with("image/")
                && data_base64.len() <= MAX_CLIPBOARD_IMAGE_BYTES.div_ceil(3) * 4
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
        _ => true,
    }
}

fn dispatch_input_cb(cb: Option<KfrMediaInputCb>, ctx: SendCtx, pkt: DatagramPacket) {
    let Some(cb) = cb else { return };
    match pkt {
        DatagramPacket::MouseAbs { x_norm, y_norm } => {
            cb(ctx.0, 0x01, i32::from(x_norm), i32::from(y_norm), 0, 0)
        }
        DatagramPacket::MouseRel { dx, dy } => cb(ctx.0, 0x02, i32::from(dx), i32::from(dy), 0, 0),
        DatagramPacket::MouseButton { button, pressed } => {
            cb(ctx.0, 0x03, i32::from(button), i32::from(pressed), 0, 0)
        }
        DatagramPacket::MouseWheel { dx, dy } => {
            cb(ctx.0, 0x04, i32::from(dx), i32::from(dy), 0, 0)
        }
        DatagramPacket::KeyEvent {
            scancode,
            pressed,
            modifiers,
        } => cb(
            ctx.0,
            0x05,
            i32::from(scancode),
            i32::from(pressed),
            i32::from(modifiers),
            0,
        ),
        _ => {}
    }
}
