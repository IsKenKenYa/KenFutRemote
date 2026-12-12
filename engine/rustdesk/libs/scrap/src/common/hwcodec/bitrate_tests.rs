use std::{ffi::c_void, ptr::null};

use crate::{
    codec::{EncoderApi, EncoderCfg},
    hwcodec::{HwRamEncoder, HwRamEncoderConfig},
    quartz::ffi::CFRelease,
    EncodeInput,
};

#[test]
fn videotoolbox_changes_bitrate_on_high_entropy_nv12() {
    let mut tested = 0;
    for (name, codec) in [
        ("h264_videotoolbox", *b"avc1"),
        ("hevc_videotoolbox", *b"hvc1"),
    ] {
        let width = 1280;
        let height = 720;
        if let Err(status) = compression_session_status(width, height, codec) {
            eprintln!("{name} unavailable: VTCompressionSessionCreate returned {status}");
            continue;
        }
        let config = HwRamEncoderConfig {
            name: name.into(),
            mc_name: None,
            width: width as usize,
            height: height as usize,
            quality: 1.0,
            #[cfg(feature = "kfr-high-fps")]
            fps: 30,
            keyframe_interval: Some(60),
        };
        let mut encoder =
            HwRamEncoder::new_with_bitrate(EncoderCfg::HWRAM(config), false, Some(10_000)).unwrap();
        tested += 1;
        let format = encoder.yuvfmt();
        let mut nv12 = vec![0; format.u + format.stride[1] * format.h / 2];
        assert_eq!(
            nv12.len(),
            encoder.encoder.length as usize,
            "{name} NV12 layout"
        );
        const SEED: u32 = 0x17c4_9b3a;
        let mut random = SEED;
        let mut next_random = || {
            random ^= random << 13;
            random ^= random >> 17;
            random ^= random << 5;
            random
        };
        let tile_w = format.w + 256;
        let tile_h = format.h + 256;
        let mut luma_canvas = vec![0u8; tile_w * tile_h];
        let mut uv_canvas = vec![128u8; tile_w * tile_h / 2];
        // 4×4 块内共享亮度基值和色度，减轻 10 Mbps 下的编码压力。
        // 逐像素的低对比度亮度纹理为 80 Mbps 保留可编码的细节。
        for row in (0..tile_h).step_by(4) {
            for col in (0..tile_w).step_by(4) {
                let block = next_random();
                let luma = 48 + (block & 0x7f) as u8;
                let u = 96 + ((block >> 8) & 0x3f) as u8;
                let v = 96 + ((block >> 16) & 0x3f) as u8;
                for dy in 0..4 {
                    let start = (row + dy) * tile_w + col;
                    for pixel in &mut luma_canvas[start..start + 4] {
                        *pixel = luma + (next_random() & 0x1f) as u8;
                    }
                }
                for dy in 0..2 {
                    let start = (row / 2 + dy) * tile_w + col;
                    uv_canvas[start..start + 4].copy_from_slice(&[u, v, u, v]);
                }
            }
        }
        let mut bytes = [0usize; 2];
        let mut frame_counts = [0usize; 2];
        let mut eagain_drops = [0usize; 2];
        let mut keyframe_at_change = false;
        let mut saw_post_change_frame = false;
        for index in 0..60 {
            if index == 30 {
                encoder.set_quality_with_bitrate(1.0, Some(80_000)).unwrap();
                assert_eq!(encoder.bitrate(), 80_000);
            }
            let phase = (index % 30) as usize;
            let shift_x = (phase * 7) % 240;
            let shift_y = (phase * 5) % 240;
            let y_stride = format.stride[0];
            let uv_stride = format.stride[1];
            for row in 0..format.h {
                let src = (row + shift_y) * tile_w + shift_x;
                let dst = row * y_stride;
                nv12[dst..dst + format.w].copy_from_slice(&luma_canvas[src..src + format.w]);
            }
            let uv_shift_x = (shift_x / 2) * 2;
            let uv_shift_y = shift_y / 2;
            for row in 0..format.h / 2 {
                let src = (row + uv_shift_y) * tile_w + uv_shift_x;
                let dst = format.u + row * uv_stride;
                nv12[dst..dst + format.w].copy_from_slice(&uv_canvas[src..src + format.w]);
            }
            let pts = index * 1_000 / 30;
            let half = index as usize / 30;
            let frame = match encoder.encode_to_message(EncodeInput::YUV(&nv12), pts) {
                Ok(frame) => frame,
                Err(error)
                    if !encoder.latency_free()
                        && format!("{error:#}").contains("RAM encode failed: -1") =>
                {
                    eagain_drops[half] += 1;
                    continue;
                }
                Err(error) => panic!("{}, frame {}, PTS {} ms: {:#}", name, index, pts, error),
            };
            let frames = if name == "h264_videotoolbox" {
                frame.h264s()
            } else {
                frame.h265s()
            };
            assert!(!frames.frames.is_empty(), "{}, frame {}", name, index);
            for encoded in &frames.frames {
                assert!(!encoded.data.is_empty(), "{}, frame {}", name, index);
                if index >= 30 && !saw_post_change_frame {
                    saw_post_change_frame = true;
                    keyframe_at_change = encoded.key;
                }
                let bucket = if encoded.pts >= 1_000 { 1 } else { 0 };
                bytes[bucket] += encoded.data.len();
                frame_counts[bucket] += 1;
            }
        }
        let ratio = bytes[1] as f64 / bytes[0] as f64;
        println!(
            "{}: 10 Mbps = {} bytes ({} frames, {} eagain); 80 Mbps = {} bytes ({} frames, {} eagain); {:.6}x",
            name, bytes[0], frame_counts[0], eagain_drops[0], bytes[1], frame_counts[1], eagain_drops[1], ratio
        );
        assert!(
            frame_counts[0] >= 20 && frame_counts[1] >= 20,
            "{} encoded too few frames: {:?}",
            name,
            frame_counts
        );
        let avg_low = bytes[0] as f64 / frame_counts[0] as f64;
        let avg_high = bytes[1] as f64 / frame_counts[1] as f64;
        assert!(bytes[0] > 0 && bytes[1] >= 4 * bytes[0] && avg_high >= 4.0 * avg_low);
        assert!(
            keyframe_at_change,
            "first frame after bitrate change must be a keyframe"
        );
    }
    if tested == 0 {
        eprintln!("Skipped: no VideoToolbox encoder available");
    }
}

fn compression_session_status(width: i32, height: i32, codec: [u8; 4]) -> Result<(), i32> {
    #[link(name = "VideoToolbox", kind = "framework")]
    extern "C" {
        fn VTCompressionSessionCreate(
            allocator: *const c_void,
            width: i32,
            height: i32,
            codec: u32,
            specification: *const c_void,
            buffer_attributes: *const c_void,
            data_allocator: *const c_void,
            callback: Option<unsafe extern "C" fn(*mut c_void, *mut c_void, i32, u32, *mut c_void)>,
            refcon: *const c_void,
            session: *mut *mut c_void,
        ) -> i32;
        fn VTCompressionSessionInvalidate(session: *mut c_void);
    }
    let mut session = std::ptr::null_mut();
    // 此探测只申请会话，无编码回调。真实 FFmpeg 编码器的创建失败仍会让测试失败。
    let status = unsafe {
        VTCompressionSessionCreate(
            null(),
            width,
            height,
            u32::from_be_bytes(codec),
            null(),
            null(),
            null(),
            None,
            null(),
            &mut session,
        )
    };
    if status != 0 {
        return Err(status);
    }
    assert!(!session.is_null());
    unsafe {
        VTCompressionSessionInvalidate(session);
        CFRelease(session);
    }
    Ok(())
}
