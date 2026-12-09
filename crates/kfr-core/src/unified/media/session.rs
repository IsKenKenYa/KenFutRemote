use std::{
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use kfr_protocol::{
    extensions::media::{
        DatagramPacket, FRAME_FLAG_CHROMA_444, FRAME_FLAG_ENCRYPTED, FRAME_FLAG_HDR10,
        FRAME_FLAG_IDR, MAX_VIDEO_FRAME_BYTES, MediaAccept, MediaRejectReason, SessionControlMsg,
        SessionPermissions,
    },
    stream::ChromaFormat,
};
use quinn::{Connection, SendStream};
use tokio::{
    sync::{Notify, futures::OwnedNotified, mpsc},
    task::JoinHandle,
    time::{MissedTickBehavior, interval, timeout},
};

use crate::e2ee::{E2eeChannel, E2eeSessionCipher};
use crate::media_control::{read_control_stream_json, send_control_json_async};
use crate::unified::sidecar::{
    CONTROL_STREAM, MediaSidecar, PORT_FORWARD_STREAM, SIDECAR_STREAM, handle_media_stream,
    sidecar_runtime,
};

use super::{
    DenialKind, E2EE_DATAGRAM_AAD, FRAME_EXPIRED_RESET_CODE, HOST_FRAME_QUEUE_CAPACITY,
    KfrMediaInputCb, MediaHostContext, OutgoingFrame, SendCtx,
    codec_to_code, frame_header_aad,
    frame_window::{InflightFrame, WindowDecision, decide_new_frame, expired_frames, frame_budget, max_inflight_p_frames},
    media_runtime,
    relay::{INPUT_CHANNEL, media_datagram_payload},
    telemetry::{SessionTiming, timing_now_us},
};

const VIDEO_WINDOW_TICK: Duration = Duration::from_millis(2);

pub(super) async fn stream_session(
    transport: (Connection, Option<u64>),
    session_id: &str,
    host: &Arc<MediaHostContext>,
    cancel: &Notify,
    response: MediaSidecar<MediaAccept>,
    session_cap: SessionPermissions,
    e2ee_cipher: Option<Arc<E2eeSessionCipher>>,
) {
    let (conn, relay_tag) = transport;
    let MediaSidecar { media: accept, sidecar_mux } = response;
    host.gate.set_session_cap(session_cap);
    let (tx, mut rx) = mpsc::channel::<OutgoingFrame>(HOST_FRAME_QUEUE_CAPACITY);
    if let Ok(mut guard) = host.sender.lock() {
        *host.timing.lock().expect("host timing lock poisoned") = SessionTiming::default();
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
    let dgram_cap = session_cap;
    let input_task = tokio::spawn(async move {
        loop {
            tokio::select! {
                _ = dgram_conn.closed() => break,
                dgram = dgram_conn.read_datagram() => {
                    let Ok(raw_dgram) = dgram else { break };
                    let Some(payload) = media_datagram_payload(&raw_dgram, relay_tag, INPUT_CHANNEL) else { continue };
                    let decrypted;
                    let plain = if let Some(cipher) = dgram_cipher.as_deref() {
                        decrypted = match cipher.open_channel(E2eeChannel::Input, E2EE_DATAGRAM_AAD, payload) {
                            Ok(pt) => pt,
                            Err(_) => continue,
                        };
                        decrypted.as_slice()
                    } else {
                        payload
                    };
                    let Some(pkt) = DatagramPacket::decode(plain) else { continue };
                    if pkt.requires_input_permission()
                        && (!dgram_cap.grants(SessionPermissions::INPUT)
                            || !dgram_gate.allows(SessionPermissions::INPUT))
                    {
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
    let ctrl_cap = session_cap;
    let sidecar_host = Arc::clone(host);
    let sidecar_id: Arc<str> = session_id.into();
    let ctrl_task = tokio::spawn(async move {
        let mut sidecars = tokio::task::JoinSet::new();
        loop {
            tokio::select! {
                _ = ctrl_conn.closed() => break,
                _ = sidecars.join_next(), if !sidecars.is_empty() => {}
                incoming_bi = ctrl_conn.accept_bi() => {
                    let Ok((send, mut recv)) = incoming_bi else { break };
                    if sidecar_mux {
                        let mut kind = [0; 4];
                        if !matches!(timeout(Duration::from_secs(5), recv.read_exact(&mut kind)).await, Ok(Ok(()))) {
                            continue;
                        }
                        match &kind {
                            CONTROL_STREAM => {}
                            SIDECAR_STREAM | PORT_FORWARD_STREAM => {
                                let Ok(runtime) = sidecar_runtime().inspect_err(|error| {
                                    tracing::error!(%error, "media sidecar runtime unavailable");
                                }) else { continue };
                                let conn = ctrl_conn.clone();
                                let host = sidecar_host.clone();
                                let session_id = sidecar_id.clone();
                                sidecars.spawn_on(async move {
                                    if let Err(error) = handle_media_stream(kind, conn, (send, recv), &host, &session_id).await {
                                        tracing::trace!(%error, "media sidecar stream failed");
                                    }
                                }, runtime.handle());
                                continue;
                            }
                            _ => continue,
                        }
                    }
                    if let Some((text, parsed)) = read_control_stream_json(recv, ctrl_cipher.as_deref()).await {
                        if let Some(required) = parsed.required_permission()
                            && (!ctrl_cap.grants(required) || !ctrl_gate.allows(required))
                        {
                            ctrl_gate.record_denial(DenialKind::Control);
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
        while let Some(result) = sidecars.join_next().await {
            if let Err(error) = result {
                tracing::trace!(%error, "media sidecar task failed");
            }
        }
    });
    send_video_frames(&conn, cancel, &accept, e2ee_cipher.as_deref(), &mut rx, &host.timing).await;
    conn.close(0u8.into(), b"media session ended");
    input_task.abort();
    let _ = input_task.await;
    let _ = ctrl_task.await;
    host.gate.set_session_cap(SessionPermissions::ALL);
    if let Ok(mut sc_map) = host.sidecar_sessions.lock() {
        sc_map.remove(session_id);
    }
    if let Err(err) = host.sidecar_state.remove_session(session_id).await {
        tracing::trace!(%err, "sidecar session cleanup failed");
    }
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

struct FrameWrite {
    task: JoinHandle<()>,
    cancelled: bool,
}

impl FrameWrite {
    fn cancel(&mut self, frame: &InflightFrame) -> bool {
        if self.cancelled {
            return false;
        }
        self.cancelled = true;
        frame.cancel.notify_waiters();
        true
    }
}

pub(super) async fn send_video_frames(
    conn: &Connection,
    cancel: &Notify,
    accept: &MediaAccept,
    cipher: Option<&E2eeSessionCipher>,
    rx: &mut mpsc::Receiver<OutgoingFrame>,
    timing: &Arc<Mutex<SessionTiming>>,
) {
    let mut tick = interval(VIDEO_WINDOW_TICK);
    tick.set_missed_tick_behavior(MissedTickBehavior::Skip);
    // 相同下标保存窗口决策所需的数据和对应的写任务。
    let mut inflight = Vec::<InflightFrame>::new();
    let mut writes = Vec::<FrameWrite>::new();
    let mut pending_frame: Option<OutgoingFrame> = None;
    let mut last_sent_id: Option<u64> = None;
    let mut frame_id_offset = 0u64;
    let mut expired_frames_count = 0u64;
    let mut dropped_new_frames = 0u64;
    let preempted = loop {
        for index in (0..writes.len()).rev() {
            if writes[index].task.is_finished() {
                inflight.swap_remove(index);
                let _ = writes.swap_remove(index).task.await;
            }
        }
        tokio::select! {
            biased;
            _ = cancel.notified() => break true,
            _ = conn.closed() => break false,
            _ = tick.tick(), if !inflight.is_empty() => {
                let now = Instant::now();
                let budget = frame_budget(conn.rtt(), accept.target_fps);
                for (index, frame) in expired_frames(&inflight, now, budget) {
                    expired_frames_count += u64::from(writes[index].cancel(frame));
                }
            }
            // 由会话按入队顺序分配流 ID，打开流受限时仍可处理计时与关闭。
            opened = conn.open_uni(), if pending_frame.is_some() => {
                let (Ok(uni), Some(frame)) = (opened, pending_frame.take()) else {
                    dropped_new_frames += 1;
                    record_dropped(timing, 1);
                    continue;
                };
                last_sent_id = Some(frame.header.frame_id);
                let cancel = Arc::new(Notify::new());
                // 在启动任务前创建通知，防止任务首次运行前错过取消信号。
                let cancelled = Arc::clone(&cancel).notified_owned();
                inflight.push(InflightFrame {
                    frame_id: frame.header.frame_id,
                    is_idr: frame.header.flags & FRAME_FLAG_IDR != 0,
                    started: Instant::now(),
                    cancel,
                });
                let task = tokio::spawn(write_video_frame(uni, frame, cancelled, timing.clone()));
                writes.push(FrameWrite { task, cancelled: false });
            }
            frame = rx.recv(), if pending_frame.is_none() => {
                let Some(mut frame) = frame else { break false };
                let is_idr = frame.header.flags & FRAME_FLAG_IDR != 0;
                let source_id = frame.header.frame_id;
                let Some(mut frame_id) = source_id.checked_add(frame_id_offset) else {
                    record_dropped(timing, 1);
                    continue;
                };
                let mut offset = frame_id_offset;
                if let Some(last) = last_sent_id
                    && frame_id <= last
                {
                    // macOS 重建编码器时从 1 开始。用关键帧衔接同一会话的帧编号。
                    let Some(next) = last.checked_add(1).filter(|_| is_idr) else {
                        record_dropped(timing, 1);
                        continue;
                    };
                    frame_id = next;
                    offset = next - source_id;
                }
                frame.header.frame_id = frame_id;
                frame.timing.frame_index = frame_id;
                let now = Instant::now();
                let rtt = conn.rtt();
                let budget = frame_budget(rtt, accept.target_fps);
                let max_p = max_inflight_p_frames(rtt, accept.target_fps, accept.bitrate_kbps);
                match decide_new_frame(&inflight, now, is_idr, budget, max_p) {
                    WindowDecision::Send => {}
                    WindowDecision::DropNew => {
                        dropped_new_frames += 1;
                        record_dropped(timing, 1);
                        continue;
                    }
                    WindowDecision::ExpireOld(id) => {
                        let Some((index, oldest)) = inflight.iter().enumerate()
                            .filter(|(_, frame)| frame.frame_id == id && frame.is_expired(now, budget))
                            .min_by_key(|(_, frame)| frame.started) else {
                                record_dropped(timing, 1);
                                continue;
                            };
                        let write = &mut writes[index];
                        expired_frames_count += u64::from(write.cancel(oldest));
                        // 写任务明确发送 RESET 后才能腾出槽位。调度超时时丢弃新帧。
                        if timeout(VIDEO_WINDOW_TICK, &mut write.task).await.is_err() {
                            dropped_new_frames += 1;
                            record_dropped(timing, 1);
                            continue;
                        }
                        inflight.swap_remove(index);
                        writes.swap_remove(index);
                    }
                }
                pending_frame = prepare_video_frame(frame, accept, cipher);
                if pending_frame.is_none() {
                    record_dropped(timing, 1);
                } else if is_idr {
                    frame_id_offset = offset;
                    for (frame, write) in inflight.iter().zip(&mut writes).filter(|(frame, _)| !frame.is_idr) {
                        write.cancel(frame);
                    }
                }
            }
        }
    };
    for (frame, write) in inflight.iter().zip(&mut writes) {
        write.cancel(frame);
    }
    for write in writes {
        let _ = write.task.await;
    }
    if preempted {
        conn.close(
            4u8.into(),
            MediaRejectReason::PreemptedByOwner.as_str().as_bytes(),
        );
    }
    dropped_new_frames += u64::from(pending_frame.is_some());
    rx.close();
    record_dropped(timing, rx.len() as u32 + u32::from(pending_frame.is_some()));
    if expired_frames_count > 0 || dropped_new_frames > 0 {
        eprintln!("frame_expired={expired_frames_count} dropped_new={dropped_new_frames}");
    }
}

fn prepare_video_frame(
    mut frame: OutgoingFrame,
    accept: &MediaAccept,
    cipher: Option<&E2eeSessionCipher>,
) -> Option<OutgoingFrame> {
    if accept.chroma == ChromaFormat::Yuv444 {
        frame.header.flags |= FRAME_FLAG_CHROMA_444;
    }
    if accept.hdr10 {
        frame.header.flags |= FRAME_FLAG_HDR10;
    }
    if let Some(cipher) = cipher {
        frame.header.flags |= FRAME_FLAG_ENCRYPTED;
        let aad = frame_header_aad(&frame.header);
        frame.payload = cipher.seal_channel(E2eeChannel::Video, &aad, &frame.payload).ok()?;
    } else {
        frame.header.flags &= !FRAME_FLAG_ENCRYPTED;
    }
    if frame.payload.len() > MAX_VIDEO_FRAME_BYTES {
        return None;
    }
    frame.header.payload_len = frame.payload.len() as u32;
    Some(frame)
}

async fn write_video_frame(
    mut uni: SendStream,
    frame: OutgoingFrame,
    cancelled: OwnedNotified,
    timing: Arc<Mutex<SessionTiming>>,
) {
    let OutgoingFrame { header, payload, timing: mut frame_timing } = frame;
    let header = header.encode();
    let mut finished = false;
    let send = async {
        uni.write_all(&header).await.ok()?;
        uni.write_all(&payload).await.ok()?;
        drop(payload);
        uni.finish().ok()?;
        frame_timing.pacer_exit_us = timing_now_us();
        timing.lock().expect("host timing lock poisoned").record_host_timing(&frame_timing);
        finished = true;
        // finish 只提交 FIN；确认收到数据前仍须保留发送句柄，以便停止重传。
        uni.stopped().await.ok()
    };
    tokio::select! {
        biased;
        _ = cancelled => {
            // 对端可能已经读完或关闭流，此时 Quinn 不再需要 RESET。
            let _ = uni.reset(FRAME_EXPIRED_RESET_CODE.into());
        }
        _ = send => {}
    }
    if !finished {
        record_dropped(&timing, 1);
    }
}

fn record_dropped(timing: &Mutex<SessionTiming>, count: u32) {
    timing.lock().expect("host timing lock poisoned").record_dropped(count);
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
