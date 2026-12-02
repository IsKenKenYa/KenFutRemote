//! Windows-only Rust linkage & re-export anchor for native `kfr_win_codec.cpp`
//! so `kfr_core.dll` always exports `kfr_win_*` hardware WMF/D3D11VA codec symbols.

use std::ffi::c_void;

unsafe extern "C" {
    fn kfr_win_codec_probe_decoder(codec: u8) -> i32;
    fn kfr_win_enc_create(
        d3d11_device_ptr: *mut c_void,
        codec: u8,
        width: u32,
        height: u32,
        fps: u16,
        bitrate_kbps: u32,
    ) -> *mut c_void;
    fn kfr_win_enc_encode_texture(
        enc: *mut c_void,
        bgra_tex2d_ptr: *mut c_void,
        pts_us: u64,
        force_idr: u8,
        out_buf: *mut u8,
        out_cap: u32,
        out_len: *mut u32,
        out_is_idr: *mut u8,
    ) -> i32;
    fn kfr_win_enc_destroy(enc: *mut c_void);
    fn kfr_win_dec_create(
        d3d11_device_ptr: *mut c_void,
        codec: u8,
        width: u32,
        height: u32,
    ) -> *mut c_void;
    fn kfr_win_dec_decode(
        dec: *mut c_void,
        annex_b: *const u8,
        len: u32,
        pts_us: u64,
        dst_bgra_tex2d_ptr: *mut c_void,
        out_width: *mut u32,
        out_height: *mut u32,
    ) -> i32;
    fn kfr_win_dec_destroy(dec: *mut c_void);
}

#[unsafe(no_mangle)]
pub extern "C" fn kfr_core_win_codec_probe_decoder(codec: u8) -> i32 {
    unsafe { kfr_win_codec_probe_decoder(codec) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn kfr_core_win_enc_create(
    d3d11_device_ptr: *mut c_void,
    codec: u8,
    width: u32,
    height: u32,
    fps: u16,
    bitrate_kbps: u32,
) -> *mut c_void {
    unsafe { kfr_win_enc_create(d3d11_device_ptr, codec, width, height, fps, bitrate_kbps) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn kfr_core_win_enc_encode_texture(
    enc: *mut c_void,
    bgra_tex2d_ptr: *mut c_void,
    pts_us: u64,
    force_idr: u8,
    out_buf: *mut u8,
    out_cap: u32,
    out_len: *mut u32,
    out_is_idr: *mut u8,
) -> i32 {
    unsafe {
        kfr_win_enc_encode_texture(
            enc,
            bgra_tex2d_ptr,
            pts_us,
            force_idr,
            out_buf,
            out_cap,
            out_len,
            out_is_idr,
        )
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn kfr_core_win_enc_destroy(enc: *mut c_void) {
    unsafe { kfr_win_enc_destroy(enc) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn kfr_core_win_dec_create(
    d3d11_device_ptr: *mut c_void,
    codec: u8,
    width: u32,
    height: u32,
) -> *mut c_void {
    unsafe { kfr_win_dec_create(d3d11_device_ptr, codec, width, height) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn kfr_core_win_dec_decode(
    dec: *mut c_void,
    annex_b: *const u8,
    len: u32,
    pts_us: u64,
    dst_bgra_tex2d_ptr: *mut c_void,
    out_width: *mut u32,
    out_height: *mut u32,
) -> i32 {
    unsafe {
        kfr_win_dec_decode(
            dec,
            annex_b,
            len,
            pts_us,
            dst_bgra_tex2d_ptr,
            out_width,
            out_height,
        )
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn kfr_core_win_dec_destroy(dec: *mut c_void) {
    unsafe { kfr_win_dec_destroy(dec) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn probes_windows_h264_decoder_availability() {
        // CLSID_CMSH264DecoderMFT is inbox on every Windows 10/11 desktop.
        assert_eq!(kfr_core_win_codec_probe_decoder(1), 1);
    }
}
