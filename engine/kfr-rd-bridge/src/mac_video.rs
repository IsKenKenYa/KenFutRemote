use std::{ptr, slice};

use core_foundation_sys::{
    base::CFRelease,
    dictionary::{
        CFDictionaryCreate, kCFTypeDictionaryKeyCallBacks, kCFTypeDictionaryValueCallBacks,
    },
    number::kCFBooleanTrue,
};
use core_video_sys::pixel_buffer::{
    CVPixelBufferCreate, CVPixelBufferGetBaseAddress, CVPixelBufferGetBytesPerRow,
    CVPixelBufferLockBaseAddress, CVPixelBufferRef, CVPixelBufferRelease,
    CVPixelBufferUnlockBaseAddress, kCVPixelBufferIOSurfacePropertiesKey,
    kCVPixelBufferMetalCompatibilityKey, kCVPixelFormatType_32BGRA,
};
use scrap::{ImageFormat, ImageRgb};

pub(crate) struct PixelBuffer(pub(crate) CVPixelBufferRef);

impl PixelBuffer {
    pub(crate) fn from_rgb(rgb: &ImageRgb) -> Option<Self> {
        // libyuv 的 ARGB 在小端平台存为 BGRA。
        if !matches!(rgb.fmt, ImageFormat::ARGB) || rgb.h == 0 || rgb.w == 0 {
            return None;
        }
        let row_bytes = rgb.w.checked_mul(4)?;
        let stride = rgb.raw.len() / rgb.h;
        if stride < row_bytes {
            return None;
        }
        unsafe {
            let surface = CFDictionaryCreate(
                ptr::null(),
                ptr::null(),
                ptr::null(),
                0,
                &kCFTypeDictionaryKeyCallBacks,
                &kCFTypeDictionaryValueCallBacks,
            );
            if surface.is_null() {
                return None;
            }
            let keys = [
                kCVPixelBufferIOSurfacePropertiesKey.cast(),
                kCVPixelBufferMetalCompatibilityKey.cast(),
            ];
            let values = [surface.cast(), kCFBooleanTrue.cast()];
            let attrs = CFDictionaryCreate(
                ptr::null(),
                keys.as_ptr(),
                values.as_ptr(),
                2,
                &kCFTypeDictionaryKeyCallBacks,
                &kCFTypeDictionaryValueCallBacks,
            );
            CFRelease(surface.cast());
            if attrs.is_null() {
                return None;
            }
            let mut raw = ptr::null_mut();
            let status = CVPixelBufferCreate(
                ptr::null(),
                rgb.w,
                rgb.h,
                kCVPixelFormatType_32BGRA,
                attrs,
                &mut raw,
            );
            CFRelease(attrs.cast());
            if status != 0 || raw.is_null() {
                return None;
            }
            let buffer = Self(raw);
            if CVPixelBufferLockBaseAddress(raw, 0) != 0 {
                return None;
            }
            let base = CVPixelBufferGetBaseAddress(raw).cast::<u8>();
            let dest_stride = CVPixelBufferGetBytesPerRow(raw);
            let copied = !base.is_null() && dest_stride >= row_bytes;
            if copied {
                for (index, row) in rgb.raw.chunks_exact(stride).take(rgb.h).enumerate() {
                    slice::from_raw_parts_mut(base.add(index * dest_stride), row_bytes)
                        .copy_from_slice(&row[..row_bytes]);
                }
            }
            let status = CVPixelBufferUnlockBaseAddress(raw, 0);
            (copied && status == 0).then_some(buffer)
        }
    }
}

impl Drop for PixelBuffer {
    fn drop(&mut self) {
        unsafe { CVPixelBufferRelease(self.0) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn creates_iosurface_pixel_buffer_from_argb() {
        let rgb = ImageRgb {
            raw: vec![0x7f; 64 * 64 * 4],
            w: 64,
            h: 64,
            fmt: ImageFormat::ARGB,
            align: 0,
        };
        let buffer = PixelBuffer::from_rgb(&rgb).expect("CVPixelBufferCreate should succeed");
        assert!(!buffer.0.is_null());
    }
}
