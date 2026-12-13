use std::{ffi::c_void, ptr::NonNull};

use kfr_moonlight::VideoFrame;
use scrap::codec::egress::D3d11Frame;

pub(super) struct Av1Decoder(NonNull<c_void>);

// 解码器由同一个 Mutex 串行使用，D3D11 设备未启用 SINGLETHREADED。
unsafe impl Send for Av1Decoder {}

impl Av1Decoder {
    pub(super) fn new(adapter_luid: u64) -> Result<Self, String> {
        let mut decoder = std::ptr::null_mut();
        let code = unsafe { kfr_moonlight_av1_create(adapter_luid, &mut decoder) };
        NonNull::new(decoder)
            .map(Self)
            .ok_or_else(|| format!("D3D11 AV1 初始化失败（0x{:08X}）", code as u32))
    }

    pub(super) fn decode(
        &mut self,
        frame: &VideoFrame,
        adapter_luid: u64,
    ) -> Result<Option<D3d11Frame>, String> {
        let mut output = D3d11Frame {
            shared_handle: 0,
            width: 0,
            height: 0,
            adapter_luid,
            pts_us: 0,
        };
        let pts = i64::try_from(frame.pts_us).map_err(|_| "Moonlight AV1 时间戳超出范围")?;
        let code = unsafe {
            kfr_moonlight_av1_decode(
                self.0.as_ptr(),
                frame.annex_b.as_ptr(),
                frame.annex_b.len(),
                pts,
                &mut output.shared_handle,
                &mut output.width,
                &mut output.height,
                &mut output.pts_us,
            )
        };
        match code {
            0 => Ok(None),
            1 => Ok(Some(output)),
            _ => Err(format!(
                "D3D11 AV1 解码或共享纹理失败（0x{:08X}）",
                code as u32
            )),
        }
    }
}

impl Drop for Av1Decoder {
    fn drop(&mut self) {
        unsafe { kfr_moonlight_av1_destroy(self.0.as_ptr()) };
    }
}

unsafe extern "C" {
    fn kfr_moonlight_av1_create(luid: u64, result: *mut *mut c_void) -> i32;
    fn kfr_moonlight_av1_decode(
        decoder: *mut c_void,
        data: *const u8,
        length: usize,
        pts: i64,
        shared: *mut usize,
        width: *mut u32,
        height: *mut u32,
        pts_us: *mut u64,
    ) -> i32;
    fn kfr_moonlight_av1_destroy(decoder: *mut c_void);
}
