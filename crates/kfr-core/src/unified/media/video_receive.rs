use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
    time::Duration,
};

use anyhow::Result;
use kfr_protocol::extensions::media::{
    FRAME_FLAG_ENCRYPTED, FRAME_FLAG_IDR, SessionControlMsg, VIDEO_FRAME_HEADER_LEN,
    VideoFrameHeader,
};
use quinn::{Connection, RecvStream};
use tokio::{
    sync::Notify,
    task::JoinSet,
    time::{Instant, sleep_until, timeout, timeout_at},
};

use crate::{
    e2ee::{E2eeChannel, E2eeSessionCipher},
    media_control::write_control_stream,
};

use super::{
    KfrMediaFrameCb, SendCtx, codec_to_code, frame_header_aad,
    frame_window::{MAX_INFLIGHT_FRAMES, frame_budget},
    telemetry::{ClientTiming, timing_now_us},
};

const MAX_REASSEMBLY_FRAMES: usize = MAX_INFLIGHT_FRAMES + 1;
const VIDEO_READ_TIMEOUT_MARGIN: Duration = Duration::from_millis(10);
const KEYFRAME_REQUEST_LOSS_THRESHOLD: u64 = 3;
const KEYFRAME_REQUEST_MIN_INTERVAL: Duration = Duration::from_millis(100);
const KEYFRAME_REQUEST_TIMEOUT: Duration = Duration::from_millis(5);

pub(super) async fn receive_video(
    connection: &Connection,
    shutdown: &Notify,
    (cipher, multiplex): (Option<&Arc<E2eeSessionCipher>>, bool),
    target_fps: u16,
    on_frame: Option<KfrMediaFrameCb>,
    user_ctx: SendCtx,
    timing: &Mutex<ClientTiming>,
) {
    let mut readers = JoinSet::<(u64, Option<u64>, Option<ReceivedFrame>)>::new();
    let mut ready = BTreeMap::<u64, (Instant, Option<ReceivedFrame>)>::new();
    let mut last_frame_id = None;
    let mut last_stream_index = 0;
    let mut restart_stream_index = 0;
    let mut frame_id_offset = 0u64;
    let mut gap_deadline = None;
    let mut unidentified_losses = 0u64;
    let mut numbered_losses = 0u64;
    let mut recorded_losses = 0u64;
    let mut lost_frames = 0u64;
    let mut last_pli_at: Option<Instant> = None;
    let mut pli_failures = 0u64;
    loop {
        let mut losses_before_idr = 0u64;
        tokio::select! {
            biased;
            _ = shutdown.notified() => {
                connection.close(0u8.into(), b"client disconnect");
                break;
            }
            _ = connection.closed() => break,
            joined = readers.join_next(), if !readers.is_empty() => {
                match joined {
                    Some(Ok((stream, _, _))) if stream < restart_stream_index => {}
                    Some(Ok((stream, Some(source_id), mut frame))) => {
                        let Some(mut id) = source_id.checked_add(frame_id_offset) else { continue };
                        if let Some(last) = last_frame_id && id <= last {
                            let legacy_restart = source_id <= 1
                                && stream > last_stream_index
                                && frame.as_ref().is_some_and(|frame| frame.header.flags & FRAME_FLAG_IDR != 0);
                            let Some(next) = last.checked_add(1).filter(|_| legacy_restart) else { continue };
                            // 旧版宿主重建编码器时会重新发送编号为 0 或 1 的关键帧。
                            id = next;
                            frame_id_offset = next - source_id;
                            restart_stream_index = stream;
                            ready.clear();
                            gap_deadline = None;
                        }
                        if let Some(frame) = frame.as_mut() {
                            frame.header.frame_id = id;
                        }
                        if ready.get(&id).is_none_or(|(_, stored)| stored.is_none()) {
                            ready.insert(id, (Instant::now(), frame));
                        }
                    }
                    Some(Ok((_, None, _))) => {
                        unidentified_losses = unidentified_losses.saturating_add(1);
                    }
                    Some(Err(err)) => {
                        tracing::trace!(%err, "video reassembly task failed");
                        unidentified_losses = unidentified_losses.saturating_add(1);
                    }
                    _ => {}
                }
            }
            _ = async {
                if let Some(deadline) = gap_deadline {
                    sleep_until(deadline).await;
                }
            }, if gap_deadline.is_some() => {}
            uni = connection.accept_uni(), if readers.len() + ready.len() < MAX_REASSEMBLY_FRAMES => {
                let Ok(uni) = uni else { break };
                let deadline = Instant::now() + video_read_timeout(connection, target_fps);
                readers.spawn(read_video_frame(uni, cipher.cloned(), deadline, timing_now_us()));
            }
        }
        while let Some((&id, (completed, frame))) = ready.first_key_value() {
            let missing = last_frame_id.map_or(0, |last| id - last - 1);
            let in_order = last_frame_id.is_some() && missing == 0;
            let first_idr = last_frame_id.is_none()
                && frame
                    .as_ref()
                    .is_some_and(|frame| frame.header.flags & FRAME_FLAG_IDR != 0);
            if !in_order && !first_idr && ready.len() < MAX_REASSEMBLY_FRAMES {
                // 已在队列里等待的帧沿用原来的时间，连续缺帧时也有时间上限。
                let wait = if last_frame_id.is_none() {
                    video_read_timeout(connection, target_fps)
                } else {
                    frame_budget(connection.rtt(), target_fps)
                };
                let deadline = *completed + wait;
                let deadline =
                    gap_deadline.map_or(deadline, |current: Instant| current.min(deadline));
                if Instant::now() < deadline {
                    gap_deadline = Some(deadline);
                    break;
                }
            }
            gap_deadline = None;
            last_frame_id = Some(id);
            let Some((_, (_, frame))) = ready.pop_first() else {
                break;
            };
            numbered_losses = numbered_losses
                .saturating_add(missing)
                .saturating_add(u64::from(frame.is_none()));
            if let Some(frame) = frame {
                last_stream_index = last_stream_index.max(frame.stream_index);
                if frame.header.flags & FRAME_FLAG_IDR != 0 {
                    losses_before_idr = losses_before_idr
                        .saturating_add(numbered_losses.max(unidentified_losses) - recorded_losses);
                    numbered_losses = 0;
                    unidentified_losses = 0;
                    recorded_losses = 0;
                }
                if let Some(cb) = on_frame {
                    frame.deliver(cb, user_ctx, timing);
                }
            }
        }

        // 同一帧可能既缺少编号又读取失败。两项取较大值，避免重复累计并提前请求关键帧。
        let consecutive_loss = numbered_losses.max(unidentified_losses);
        let new_losses = losses_before_idr.saturating_add(consecutive_loss - recorded_losses);
        recorded_losses = consecutive_loss;
        if new_losses > 0 {
            lost_frames = lost_frames.saturating_add(new_losses);
            timing
                .lock()
                .expect("client timing lock poisoned")
                .session
                .record_dropped(new_losses.min(u64::from(u32::MAX)) as u32);
            let now = Instant::now();
            if consecutive_loss >= KEYFRAME_REQUEST_LOSS_THRESHOLD
                && last_pli_at.is_none_or(|last| now - last >= KEYFRAME_REQUEST_MIN_INTERVAL)
            {
                last_pli_at = Some(now);
                let request = send_frame_loss_pli(connection, cipher.map(AsRef::as_ref), multiplex);
                if !matches!(timeout(KEYFRAME_REQUEST_TIMEOUT, request).await, Ok(Ok(()))) {
                    pli_failures += 1;
                }
            }
        }
    }
    if lost_frames > 0 {
        eprintln!("video_frames_lost={lost_frames} pli_failures={pli_failures}");
    }
}

fn video_read_timeout(connection: &Connection, target_fps: u16) -> Duration {
    frame_budget(connection.rtt(), target_fps) * 2 + VIDEO_READ_TIMEOUT_MARGIN
}

struct ReceivedFrame {
    header: VideoFrameHeader,
    payload: Vec<u8>,
    stream_index: u64,
    recv_first_pkt_us: u64,
    assembly_done_us: u64,
}

impl ReceivedFrame {
    fn deliver(self, cb: KfrMediaFrameCb, ctx: SendCtx, timing: &Mutex<ClientTiming>) {
        let Self {
            header,
            payload,
            stream_index: _,
            recv_first_pkt_us,
            assembly_done_us,
        } = self;
        timing
            .lock()
            .expect("client timing lock poisoned")
            .record_received(header.frame_id, recv_first_pkt_us, assembly_done_us);
        cb(
            ctx.0,
            header.frame_id,
            header.pts_us,
            codec_to_code(header.codec),
            header.flags,
            header.width,
            header.height,
            payload.as_ptr(),
            payload.len() as u32,
        );
    }
}

async fn read_video_frame(
    mut uni: RecvStream,
    cipher: Option<Arc<E2eeSessionCipher>>,
    deadline: Instant,
    recv_first_pkt_us: u64,
) -> (u64, Option<u64>, Option<ReceivedFrame>) {
    let mut id = None;
    let stream_index = uni.id().index();
    let result = timeout_at(deadline, async {
        let mut hdr_buf = [0u8; VIDEO_FRAME_HEADER_LEN];
        uni.read_exact(&mut hdr_buf).await.ok()?;
        let header = VideoFrameHeader::decode(&hdr_buf)?;
        // 内层 AEAD 校验成功之前，中转报文中的帧编号不能推进接收顺序。
        if cipher.is_none() {
            id = Some(header.frame_id);
        }
        let wire = uni.read_to_end(header.payload_len as usize).await.ok()?;
        if wire.len() != header.payload_len as usize {
            return None;
        }
        let assembly_done_us = timing_now_us();
        let payload = match (cipher, header.flags & FRAME_FLAG_ENCRYPTED != 0) {
            (Some(cipher), true) => cipher
                .open_channel(E2eeChannel::Video, &frame_header_aad(&header), &wire)
                .ok()?,
            (None, false) => wire,
            _ => return None,
        };
        id = Some(header.frame_id);
        Some(ReceivedFrame {
            header,
            payload,
            stream_index,
            recv_first_pkt_us,
            assembly_done_us,
        })
    })
    .await
    .ok()
    .flatten();
    (stream_index, id, result)
}

async fn send_frame_loss_pli(
    connection: &Connection,
    cipher: Option<&E2eeSessionCipher>,
    multiplex: bool,
) -> Result<()> {
    let json = serde_json::to_vec(&SessionControlMsg::RequestKeyframe {
        reason: "frame_loss".into(),
    })?;
    write_control_stream(connection, cipher, json, multiplex).await
}
