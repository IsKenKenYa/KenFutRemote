use std::{
    ffi::{CString, c_char, c_void},
    sync::{
        Arc, Mutex,
        mpsc::{self, Sender},
    },
    time::{Duration, Instant},
};

use kfr_protocol::{
    extensions::media::{
        FRAME_FLAG_ENCRYPTED, FRAME_FLAG_IDR, MediaAccept, SessionControlMsg, SessionPermissions,
        VideoFrameHeader,
    },
    stream::{ChromaFormat, VideoCodec},
};
use tokio::{
    sync::{Notify, mpsc as async_mpsc},
    time::{sleep, timeout},
};

use crate::{
    e2ee::{E2eeChannel, E2eeKeyExchange, E2eeRole},
    media_control::read_control_stream_json,
};

use super::{
    super::{
        FRAME_EXPIRED_RESET_CODE, KfrMediaClientHandle, KfrMediaHostHandle, OutgoingFrame, SendCtx,
        video_receive::receive_video, frame_header_aad, kfr_core_media_client_connect,
        kfr_core_media_client_disconnect, kfr_core_media_host_authorize_session,
        kfr_core_media_host_send_frame, kfr_core_media_host_start, kfr_core_media_host_stop,
        session::send_video_frames,
        telemetry::{ClientTiming, SessionTiming, timing_now_us},
    },
    support::{quic_loopback, quic_loopback_with_delay, test_cert_paths},
};

#[test]
fn frame_window_ffi_loopback_60_and_144_fps() {
    const FRAME_COUNT: u64 = 300;
    const SAMPLE_BYTES: [u8; 4_096] = [0xA5; 4_096];
    const WAIT: Duration = Duration::from_secs(2);

    struct Host(*mut KfrMediaHostHandle);
    impl Drop for Host {
        fn drop(&mut self) {
            unsafe { kfr_core_media_host_stop(self.0) };
        }
    }
    struct Client(*mut KfrMediaClientHandle);
    impl Drop for Client {
        fn drop(&mut self) {
            unsafe { kfr_core_media_client_disconnect(self.0) };
        }
    }
    struct ClientCtx {
        ready: Sender<u8>,
        frames: Sender<(u64, u64, u64, u8)>,
        clock: Instant,
    }
    extern "C" fn host_session(
        ctx: *mut c_void,
        state: u8,
        _: u8,
        _: u32,
        _: u32,
        fps: u16,
        _: u32,
    ) {
        if state == 1 {
            let ready = unsafe { &*ctx.cast::<Sender<u16>>() };
            let _ = ready.send(fps);
        }
    }
    extern "C" fn client_state(ctx: *mut c_void, state: u8, _: *const c_char) {
        if state == 2 || state == 4 {
            let ctx = unsafe { &*ctx.cast::<ClientCtx>() };
            let _ = ctx.ready.send(state);
        }
    }
    extern "C" fn client_frame(
        ctx: *mut c_void,
        id: u64,
        pts_us: u64,
        _: u8,
        flags: u8,
        _: u16,
        _: u16,
        _: *const u8,
        _: u32,
    ) {
        let ctx = unsafe { &*ctx.cast::<ClientCtx>() };
        let arrived_us = ctx.clock.elapsed().as_micros() as u64;
        let _ = ctx.frames.send((id, pts_us, arrived_us, flags));
    }

    let (cert, key, pin_hex) = test_cert_paths();
    let cert = CString::new(cert.to_string_lossy().as_ref()).unwrap();
    let key = CString::new(key.to_string_lossy().as_ref()).unwrap();
    let pin = CString::new(pin_hex).unwrap();

    for fps in [60u16, 144] {
        let inner_aead = fps == 144;
        let (host_ready, host_connected) = mpsc::channel::<u16>();
        let (ready, connected) = mpsc::channel();
        let (frames, arrived) = mpsc::channel();
        let ctx = ClientCtx {
            ready,
            frames,
            clock: Instant::now(),
        };
        let host = Host(unsafe {
            kfr_core_media_host_start(
                c"127.0.0.1:0".as_ptr(),
                cert.as_ptr(),
                key.as_ptr(),
                1920,
                1080,
                fps,
                0x03,
                None,
                Some(host_session),
                (&host_ready as *const Sender<u16>).cast_mut().cast(),
            )
        });
        assert!(!host.0.is_null());
        let endpoint = CString::new(unsafe { (*host.0).local_addr }.to_string()).unwrap();
        let session_id = c"frame-window-loopback";
        assert_eq!(
            unsafe { kfr_core_media_host_authorize_session(host.0, session_id.as_ptr()) },
            0
        );
        let client = Client(unsafe {
            kfr_core_media_client_connect(
                endpoint.as_ptr(),
                pin.as_ptr(),
                session_id.as_ptr(),
                1920,
                1080,
                fps,
                24_000,
                0x03,
                0,
                0,
                5,
                u8::from(inner_aead),
                Some(client_frame),
                Some(client_state),
                (&ctx as *const ClientCtx).cast_mut().cast(),
            )
        });
        assert!(!client.0.is_null());
        assert_eq!(connected.recv_timeout(WAIT).unwrap(), 2);
        assert_eq!(host_connected.recv_timeout(WAIT).unwrap(), fps);

        let period = Duration::from_secs_f64(1.0 / f64::from(fps));
        let mut next = Instant::now();
        let mut submitted = 0;
        for frame_id in 0..FRAME_COUNT {
            std::thread::sleep(next.saturating_duration_since(Instant::now()));
            let now = Instant::now();
            let pts_us = now.duration_since(ctx.clock).as_micros() as u64;
            let flags = if frame_id % u64::from(fps) == 0 {
                FRAME_FLAG_IDR
            } else {
                0
            };
            let rc = unsafe {
                kfr_core_media_host_send_frame(
                    host.0,
                    frame_id,
                    pts_us,
                    2,
                    flags,
                    1920,
                    1080,
                    SAMPLE_BYTES.as_ptr(),
                    SAMPLE_BYTES.len() as u32,
                )
            };
            assert!(matches!(rc, 0 | 1), "unexpected send result: {rc}");
            submitted += usize::from(rc == 0);
            next = (next + period).max(now);
        }
        let mut samples = Vec::new();
        while samples.len() < submitted {
            let Ok(sample) = arrived.recv_timeout(WAIT) else {
                break;
            };
            samples.push(sample);
        }
        assert!(
            samples.len() >= 2,
            "need at least two frames to measure delivery FPS"
        );
        assert!(samples.windows(2).all(|pair| pair[0].0 < pair[1].0));
        assert!(samples.iter().all(|sample| (sample.3 & FRAME_FLAG_ENCRYPTED != 0) == inner_aead));
        let span_us = samples.last().unwrap().2 - samples[0].2;
        let actual_fps = (samples.len() - 1) as f64 * 1_000_000.0 / span_us as f64;
        let mut latencies: Vec<_> = samples
            .iter()
            .map(|&(_, pts, arrival, _)| arrival - pts)
            .collect();
        latencies.sort_unstable();
        let p50 = latencies[(latencies.len() * 50).div_ceil(100) - 1];
        let p99 = latencies[(latencies.len() * 99).div_ceil(100) - 1];
        println!(
            "loopback {fps} fps: attempted={FRAME_COUNT}, submitted={submitted}, delivered={}, effective_fps={actual_fps:.2}, p50_us={p50}, p99_us={p99}",
            samples.len(),
        );
    }
}

#[tokio::test]
async fn frame_window_resets_unacked_p_streams_and_keeps_sending() {
    timeout(Duration::from_secs(3), async {
        let (_host_endpoint, _client_endpoint, host, client) = quic_loopback().await;
        let (tx, mut rx) = async_mpsc::channel(3);
        let cancel = Notify::new();
        let accept = MediaAccept {
            accepted: true,
            codec: VideoCodec::Hevc,
            chroma: ChromaFormat::Yuv420,
            hdr10: false,
            width: 1920,
            height: 1080,
            target_fps: 30,
            static_fps: 5,
            bitrate_kbps: 24_000,
            audio_enabled: false,
            audio_codec: 0,
            permissions: SessionPermissions::VIEW,
            e2ee_x25519_pub_hex: None,
            e2ee_mlkem768_ct_hex: None,
            e2ee_mlkem768_sig_hex: None,
            identity_pub_hex: None,
            identity_sig_hex: None,
            reason: None,
        };
        let drive = async {
            let send_p = async |id| {
                tx.send(OutgoingFrame {
                    header: video_header(id, 0, 512),
                    payload: vec![0xAA; 512],
                    timing: kfr_protocol::extensions::telemetry::FrameTimingStats {
                        packetize_done_us: timing_now_us(),
                        ..Default::default()
                    },
                })
                .await
                .unwrap();
            };
            send_p(1).await;
            send_p(2).await;
            let mut first = client.accept_uni().await.unwrap();
            let mut second = client.accept_uni().await.unwrap();
            // 对端不读取，大帧无法通过 64 字节的接收窗口，仅能等待超期 RESET。
            for stream in [&mut first, &mut second] {
                assert_eq!(
                    stream.received_reset().await.unwrap(),
                    Some(FRAME_EXPIRED_RESET_CODE.into())
                );
            }

            send_p(3).await;
            let mut replaced = client.accept_uni().await.unwrap();
            tx.send(OutgoingFrame {
                header: video_header(4, FRAME_FLAG_IDR, 1),
                payload: vec![0xA5],
                timing: kfr_protocol::extensions::telemetry::FrameTimingStats {
                    packetize_done_us: timing_now_us(),
                    ..Default::default()
                },
            })
            .await
            .unwrap();
            assert_eq!(
                replaced.received_reset().await.unwrap(),
                Some(FRAME_EXPIRED_RESET_CODE.into())
            );
            let mut idr = client.accept_uni().await.unwrap();
            let bytes = idr.read_to_end(64).await.unwrap();
            assert_eq!(
                &bytes[..bytes.len() - 1],
                &video_header(4, FRAME_FLAG_IDR, 1).encode()
            );
            assert_eq!(bytes.last(), Some(&0xA5));
            cancel.notify_one();
        };
        let timing = Arc::new(Mutex::new(SessionTiming::default()));
        tokio::join!(
            send_video_frames(&host, &cancel, &accept, None, &mut rx, &timing),
            drive
        );
        let value: serde_json::Value = serde_json::from_str(&timing.lock().unwrap().snapshot_json()).unwrap();
        assert_eq!(value["accepted"], 1);
        assert_eq!(value["dropped"], 3);
    })
    .await
    .unwrap();
}

extern "C" fn record_frame(
        ctx: *mut c_void,
        id: u64,
        _: u64,
        _: u8,
        _: u8,
        _: u16,
        _: u16,
        _: *const u8,
        _: u32,
    ) {
        let frames = unsafe { &*ctx.cast::<async_mpsc::UnboundedSender<u64>>() };
        let _ = frames.send(id);
}

#[tokio::test]
async fn measured_wan_rtt_keeps_unacked_frames_in_flight_at_165_hz() {
    timeout(Duration::from_secs(3), async {
        let (_host_endpoint, _client_endpoint, host, client, _proxy) =
            quic_loopback_with_delay(Duration::from_millis(40)).await;
        assert!(host.rtt() >= Duration::from_millis(70));
        let (tx, mut rx) = async_mpsc::channel(12);
        let cancel = Notify::new();
        let mut accept = MediaAccept::reject(
            kfr_protocol::extensions::media::MediaRejectReason::QueueFull,
            &Default::default(),
            1920,
            1080,
        );
        accept.accepted = true;
        accept.target_fps = 165;
        accept.bitrate_kbps = 24_000;
        accept.reason = None;
        let timing = Arc::new(Mutex::new(SessionTiming::default()));
        let drive = async {
            for id in 0..12 {
                tx.send(OutgoingFrame {
                    header: video_header(id, 0, 1),
                    payload: vec![0xA5],
                    timing: Default::default(),
                }).await.unwrap();
                sleep(Duration::from_millis(6)).await;
            }
            for id in 0..12 {
                let mut stream = client.accept_uni().await.unwrap();
                let bytes = stream.read_to_end(64).await.unwrap();
                assert_eq!(&bytes[..bytes.len() - 1], &video_header(id, 0, 1).encode());
                assert_eq!(bytes.last(), Some(&0xA5));
            }
            tx.send(OutgoingFrame {
                header: video_header(1, FRAME_FLAG_IDR, 1),
                payload: vec![0xA5],
                timing: Default::default(),
            }).await.unwrap();
            let mut restarted = client.accept_uni().await.unwrap();
            let bytes = restarted.read_to_end(64).await.unwrap();
            assert_eq!(&bytes[..bytes.len() - 1], &video_header(12, FRAME_FLAG_IDR, 1).encode());
            tx.send(OutgoingFrame {
                header: video_header(2, 0, 1),
                payload: vec![0xA5],
                timing: Default::default(),
            }).await.unwrap();
            let mut following = client.accept_uni().await.unwrap();
            let bytes = following.read_to_end(64).await.unwrap();
            assert_eq!(&bytes[..bytes.len() - 1], &video_header(13, 0, 1).encode());
            cancel.notify_one();
        };
        tokio::join!(send_video_frames(&host, &cancel, &accept, None, &mut rx, &timing), drive);
    }).await.unwrap();
}

#[tokio::test]
async fn reassembles_newer_quic_stream_while_older_frame_is_incomplete() {
    timeout(Duration::from_secs(3), async {
        let (_host_endpoint, _client_endpoint, host, client) = quic_loopback().await;
        let (frames, mut delivered) = async_mpsc::unbounded_channel::<u64>();
        let ctx = SendCtx((&frames as *const async_mpsc::UnboundedSender<u64>).cast_mut().cast());
        let cancel = Notify::new();
        let timing = Mutex::new(ClientTiming::default());
        let drive = async {
            let mut first = host.open_uni().await.unwrap();
            first.write_all(&video_header(1, FRAME_FLAG_IDR, 1).encode()).await.unwrap();
            let mut second = host.open_uni().await.unwrap();
            second.write_all(&video_header(2, 0, 128).encode()).await.unwrap();
            second.write_all(&[0xA5; 128]).await.unwrap();
            second.finish().unwrap();
            assert_eq!(second.stopped().await.unwrap(), None);
            assert!(delivered.try_recv().is_err());

            first.write_all(&[0xA5]).await.unwrap();
            first.finish().unwrap();
            assert_eq!(delivered.recv().await, Some(1));
            assert_eq!(delivered.recv().await, Some(2));

            let mut send = host.open_uni().await.unwrap();
            send.write_all(&video_header(4, 0, 128).encode()).await.unwrap();
            send.write_all(&[0xA5; 128]).await.unwrap();
            send.finish().unwrap();
            assert_eq!(send.stopped().await.unwrap(), None);
            assert!(delivered.try_recv().is_err());

            let mut send = host.open_uni().await.unwrap();
            send.write_all(&video_header(3, 0, 1).encode()).await.unwrap();
            send.write_all(&[0xA5]).await.unwrap();
            send.finish().unwrap();
            assert_eq!(delivered.recv().await, Some(3));
            assert_eq!(delivered.recv().await, Some(4));
            for (id, flags) in [(1, FRAME_FLAG_IDR), (2, 0)] {
                let mut send = host.open_uni().await.unwrap();
                send.write_all(&video_header(id, flags, 1).encode()).await.unwrap();
                send.write_all(&[0xA5]).await.unwrap();
                send.finish().unwrap();
                assert_eq!(delivered.recv().await, Some(id + 4));
            }
            cancel.notify_one();
        };
        tokio::join!(receive_video(&client, &cancel, (None, false), 30, Some(record_frame), ctx, &timing), drive);
    }).await.unwrap();
}

#[tokio::test]
async fn frame_window_drops_incomplete_frames_and_sends_encrypted_pli() {

    timeout(Duration::from_secs(3), async {
        let (_host_endpoint, _client_endpoint, host, client) = quic_loopback().await;
        let host_kx = E2eeKeyExchange::generate().unwrap();
        let client_kx = E2eeKeyExchange::generate().unwrap();
        let host_pub = host_kx.public_key_bytes();
        let client_pub = client_kx.public_key_bytes();
        let host_cipher = host_kx.complete(E2eeRole::Host, &client_pub, "frame-window-test").unwrap();
        let client_cipher = Arc::new(client_kx.complete(E2eeRole::Client, &host_pub, "frame-window-test").unwrap());
        let (frames, mut delivered) = async_mpsc::unbounded_channel::<u64>();
        let cancel = Notify::new();
        let mut partial_header = host.open_uni().await.unwrap();
        partial_header.write_all(&[0xA5]).await.unwrap();
        let mut partial_payload = host.open_uni().await.unwrap();
        partial_payload.write_all(&video_header(1, FRAME_FLAG_ENCRYPTED, 2).encode()).await.unwrap();
        partial_payload.write_all(&[0xA5]).await.unwrap();
        let reset_frame = async |id| {
            let mut reset = host.open_uni().await.unwrap();
            reset.write_all(&video_header(id, FRAME_FLAG_ENCRYPTED, 2).encode()).await.unwrap();
            reset.reset(FRAME_EXPIRED_RESET_CODE.into()).unwrap();
        };
        let send_frame = async |id, flags| {
            let mut header = video_header(id, FRAME_FLAG_ENCRYPTED | flags, 0);
            let wire = host_cipher.seal_channel(E2eeChannel::Video, &frame_header_aad(&header), &[0xA5]).unwrap();
            header.payload_len = wire.len() as u32;
            let mut send = host.open_uni().await.unwrap();
            send.write_all(&header.encode()).await.unwrap();
            send.write_all(&wire).await.unwrap();
            send.finish().unwrap();
        };
        let receive_pli = || async {
            let (_send, mut recv) = host.accept_bi().await.unwrap();
            let mut prefix = [0; 4];
            recv.read_exact(&mut prefix).await.unwrap();
            assert_eq!(&prefix, crate::unified::sidecar::CONTROL_STREAM);
            let (_, msg) = read_control_stream_json(recv, Some(&host_cipher)).await.unwrap();
            assert!(matches!(msg, SessionControlMsg::RequestKeyframe { reason } if reason == "frame_loss"));
        };
        let drive = async {
            reset_frame(2).await;
            receive_pli().await;
            assert!(delivered.try_recv().is_err());

            send_frame(3, FRAME_FLAG_IDR).await;
            assert_eq!(delivered.recv().await, Some(3));
            sleep(Duration::from_millis(100)).await;
            reset_frame(4).await;
            reset_frame(5).await;
            send_frame(6, 0).await;
            assert_eq!(delivered.recv().await, Some(6));
            assert!(timeout(Duration::from_millis(10), host.accept_bi()).await.is_err());

            reset_frame(7).await;
            receive_pli().await;
            reset_frame(8).await;
            send_frame(9, 0).await;
            assert_eq!(delivered.recv().await, Some(9));
            assert!(timeout(Duration::from_millis(10), host.accept_bi()).await.is_err());

            sleep(Duration::from_millis(100)).await;
            send_frame(10, FRAME_FLAG_IDR).await;
            assert_eq!(delivered.recv().await, Some(10));
            let mut stalled = host.open_uni().await.unwrap();
            stalled.write_all(&video_header(11, FRAME_FLAG_ENCRYPTED, 25).encode()).await.unwrap();
            send_frame(12, 0).await;
            assert_eq!(delivered.recv().await, Some(12));
            assert!(stalled.stopped().await.unwrap().is_some());
            reset_frame(13).await;
            send_frame(14, 0).await;
            assert_eq!(delivered.recv().await, Some(14));
            assert!(timeout(Duration::from_millis(10), host.accept_bi()).await.is_err());
            cancel.notify_one();
        };
        let ctx = SendCtx((&frames as *const async_mpsc::UnboundedSender<u64>).cast_mut().cast());
        let timing = Mutex::new(ClientTiming::default());
        tokio::join!(receive_video(&client, &cancel, (Some(&client_cipher), true), 144, Some(record_frame), ctx, &timing), drive);
        let value: serde_json::Value = serde_json::from_str(&timing.lock().unwrap().session.snapshot_json()).unwrap();
        assert_eq!(value["dropped"], 9);
        assert_eq!(value["last_jank"], "FrameLoss");
    }).await.unwrap();
}

fn video_header(frame_id: u64, flags: u8, payload_len: u32) -> VideoFrameHeader {
    VideoFrameHeader {
        frame_id,
        pts_us: 0,
        codec: VideoCodec::Hevc,
        flags,
        width: 1920,
        height: 1080,
        payload_len,
    }
}
