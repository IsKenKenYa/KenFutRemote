use std::{sync::Mutex, time::{Duration, Instant}};

use anyhow::Result;
use kfr_protocol::extensions::media::{FRAME_FLAG_ENCRYPTED, FRAME_FLAG_IDR, SessionControlMsg, VIDEO_FRAME_HEADER_LEN, VideoFrameHeader};
use quinn::{Connection, RecvStream};
use tokio::{sync::Notify, time::timeout};

use crate::{e2ee::E2eeSessionCipher, media_control::E2EE_CONTROL_AAD};

use super::{KfrMediaFrameCb, SendCtx, codec_to_code, frame_header_aad, frame_window::frame_budget, telemetry::{ClientTiming, timing_now_us}};

const VIDEO_READ_TIMEOUT_MARGIN: Duration = Duration::from_millis(10);
const KEYFRAME_REQUEST_LOSS_THRESHOLD: u64 = 3;
const KEYFRAME_REQUEST_MIN_INTERVAL: Duration = Duration::from_millis(100);
const KEYFRAME_REQUEST_TIMEOUT: Duration = Duration::from_millis(5);

pub(super) async fn receive_video(
    connection: &Connection,
    shutdown: &Notify,
    cipher: Option<&E2eeSessionCipher>,
    target_fps: u16,
    on_frame: Option<KfrMediaFrameCb>,
    user_ctx: SendCtx,
    timing: &Mutex<ClientTiming>,
) {
    let read_timeout = frame_budget(target_fps) * 2 + VIDEO_READ_TIMEOUT_MARGIN;
    let mut consecutive_loss = 0u64;
    let mut lost_frames = 0u64;
    let mut last_pli_at: Option<Instant> = None;
    let mut pli_failures = 0u64;
    tokio::select! {
        biased;
        _ = shutdown.notified() => connection.close(0u8.into(), b"client disconnect"),
        _ = connection.closed() => {}
        _ = async {
            while let Ok(uni) = connection.accept_uni().await {
                let recv_first_pkt_us = timing_now_us();
                let Some((header, payload, assembly_done_us)) = read_video_frame(uni, cipher, read_timeout).await else {
                    timing.lock().expect("client timing lock poisoned").session.record_dropped(1);
                    consecutive_loss += 1;
                    lost_frames += 1;
                    let now = Instant::now();
                    if consecutive_loss >= KEYFRAME_REQUEST_LOSS_THRESHOLD
                        && last_pli_at.is_none_or(|last| now - last >= KEYFRAME_REQUEST_MIN_INTERVAL)
                    {
                        last_pli_at = Some(now);
                        let request = send_frame_loss_pli(connection, cipher);
                        if !matches!(timeout(KEYFRAME_REQUEST_TIMEOUT, request).await, Ok(Ok(()))) {
                            pli_failures += 1;
                        }
                    }
                    continue;
                };
                if header.flags & FRAME_FLAG_IDR != 0 {
                    consecutive_loss = 0;
                }
                if let Some(cb) = on_frame {
                    timing.lock().expect("client timing lock poisoned")
                        .record_received(header.frame_id, recv_first_pkt_us, assembly_done_us);
                    let raw_ctx = user_ctx;
                    cb(
                        raw_ctx.0,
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
        } => {}
    }
    if lost_frames > 0 {
        eprintln!("video_frames_lost={lost_frames} pli_failures={pli_failures}");
    }
}

async fn read_video_frame(
    mut uni: RecvStream,
    cipher: Option<&E2eeSessionCipher>,
    read_timeout: Duration,
) -> Option<(VideoFrameHeader, Vec<u8>, u64)> {
    let mut hdr_buf = [0u8; VIDEO_FRAME_HEADER_LEN];
    timeout(read_timeout, uni.read_exact(&mut hdr_buf))
        .await
        .ok()?
        .ok()?;
    let header = VideoFrameHeader::decode(&hdr_buf)?;
    let mut wire = vec![0u8; header.payload_len as usize];
    timeout(read_timeout, uni.read_exact(&mut wire))
        .await
        .ok()?
        .ok()?;
    let assembly_done_us = timing_now_us();
    let payload = match (cipher, header.flags & FRAME_FLAG_ENCRYPTED != 0) {
        (Some(cipher), true) => cipher.open(&frame_header_aad(&header), &wire).ok()?,
        (None, false) => wire,
        _ => return None,
    };
    Some((header, payload, assembly_done_us))
}

async fn send_frame_loss_pli(
    connection: &Connection,
    cipher: Option<&E2eeSessionCipher>,
) -> Result<()> {
    let json = serde_json::to_vec(&SessionControlMsg::RequestKeyframe {
        reason: "frame_loss".into(),
    })?;
    let wire = match cipher {
        Some(cipher) => cipher.seal(E2EE_CONTROL_AAD, &json)?,
        None => json,
    };
    let (mut send, _recv) = connection.open_bi().await?;
    send.write_all(&wire).await?;
    send.finish()?;
    Ok(())
}
