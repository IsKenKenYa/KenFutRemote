use std::{
    ffi::c_void,
    ptr, slice,
    sync::{Mutex, OnceLock},
};

use core_foundation_sys::{
    base::CFRelease,
    dictionary::{
        CFDictionaryCreate, kCFTypeDictionaryKeyCallBacks, kCFTypeDictionaryValueCallBacks,
    },
    number::{CFNumberCreate, kCFBooleanTrue, kCFNumberSInt32Type, kCFNumberSInt64Type},
};
use core_video_sys::{
    pixel_buffer::{
        CVPixelBufferGetBaseAddress, CVPixelBufferGetBytesPerRow, CVPixelBufferLockBaseAddress,
        CVPixelBufferRef, CVPixelBufferRelease, CVPixelBufferUnlockBaseAddress,
        kCVPixelBufferHeightKey, kCVPixelBufferIOSurfacePropertiesKey,
        kCVPixelBufferMetalCompatibilityKey, kCVPixelBufferPixelFormatTypeKey,
        kCVPixelBufferWidthKey, kCVPixelFormatType_32BGRA,
    },
    pixel_buffer_pool::{
        CVPixelBufferPoolCreate, CVPixelBufferPoolCreatePixelBuffer, CVPixelBufferPoolRef,
        CVPixelBufferPoolRelease,
    },
};
use scrap::{ImageFormat, ImageRgb};

pub(crate) struct PixelBuffer(pub(crate) CVPixelBufferRef);

struct PoolState {
    width: usize,
    height: usize,
    pool: CVPixelBufferPoolRef,
}

// CVPixelBufferPoolRef 在 CoreVideo 中支持跨线程复用，这里由全局 Mutex 保护重建与分配。
unsafe impl Send for PoolState {}

impl Drop for PoolState {
    fn drop(&mut self) {
        if !self.pool.is_null() {
            unsafe { CVPixelBufferPoolRelease(self.pool) };
        }
    }
}

static POOL: OnceLock<Mutex<Option<PoolState>>> = OnceLock::new();

fn acquire_pooled_buffer(width: usize, height: usize) -> Option<CVPixelBufferRef> {
    let mutex = POOL.get_or_init(|| Mutex::new(None));
    let mut guard = mutex.lock().ok()?;
    let needs_new = match guard.as_ref() {
        Some(existing) => existing.width != width || existing.height != height,
        None => true,
    };
    if needs_new {
        let pool = create_pool(width, height)?;
        *guard = Some(PoolState {
            width,
            height,
            pool,
        });
    }
    let pool = guard.as_ref()?.pool;
    let mut raw = ptr::null_mut();
    let status = unsafe { CVPixelBufferPoolCreatePixelBuffer(ptr::null(), pool, &mut raw) };
    if status == 0 && !raw.is_null() {
        Some(raw)
    } else {
        None
    }
}

fn create_pool(width: usize, height: usize) -> Option<CVPixelBufferPoolRef> {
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
        let w_val = width as i64;
        let h_val = height as i64;
        let fmt_val = kCVPixelFormatType_32BGRA as i32;
        let cf_w = CFNumberCreate(
            ptr::null(),
            kCFNumberSInt64Type,
            (&raw const w_val).cast::<c_void>(),
        );
        let cf_h = CFNumberCreate(
            ptr::null(),
            kCFNumberSInt64Type,
            (&raw const h_val).cast::<c_void>(),
        );
        let cf_fmt = CFNumberCreate(
            ptr::null(),
            kCFNumberSInt32Type,
            (&raw const fmt_val).cast::<c_void>(),
        );
        if cf_w.is_null() || cf_h.is_null() || cf_fmt.is_null() {
            if !cf_w.is_null() {
                CFRelease(cf_w.cast());
            }
            if !cf_h.is_null() {
                CFRelease(cf_h.cast());
            }
            if !cf_fmt.is_null() {
                CFRelease(cf_fmt.cast());
            }
            CFRelease(surface.cast());
            return None;
        }
        let keys = [
            kCVPixelBufferPixelFormatTypeKey.cast(),
            kCVPixelBufferWidthKey.cast(),
            kCVPixelBufferHeightKey.cast(),
            kCVPixelBufferIOSurfacePropertiesKey.cast(),
            kCVPixelBufferMetalCompatibilityKey.cast(),
        ];
        let values = [
            cf_fmt.cast(),
            cf_w.cast(),
            cf_h.cast(),
            surface.cast(),
            kCFBooleanTrue.cast(),
        ];
        let attrs = CFDictionaryCreate(
            ptr::null(),
            keys.as_ptr(),
            values.as_ptr(),
            5,
            &kCFTypeDictionaryKeyCallBacks,
            &kCFTypeDictionaryValueCallBacks,
        );
        CFRelease(cf_w.cast());
        CFRelease(cf_h.cast());
        CFRelease(cf_fmt.cast());
        CFRelease(surface.cast());
        if attrs.is_null() {
            return None;
        }
        let mut pool: CVPixelBufferPoolRef = ptr::null();
        let status = CVPixelBufferPoolCreate(ptr::null(), ptr::null(), attrs, &mut pool);
        CFRelease(attrs.cast());
        (status == 0 && !pool.is_null()).then_some(pool)
    }
}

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
        let raw = acquire_pooled_buffer(rgb.w, rgb.h)?;
        let buffer = Self(raw);
        unsafe {
            if CVPixelBufferLockBaseAddress(raw, 0) != 0 {
                return None;
            }
            let base = CVPixelBufferGetBaseAddress(raw).cast::<u8>();
            let dest_stride = CVPixelBufferGetBytesPerRow(raw);
            let copied = !base.is_null() && dest_stride >= row_bytes;
            if copied {
                if dest_stride == stride && stride == row_bytes {
                    slice::from_raw_parts_mut(base, row_bytes * rgb.h)
                        .copy_from_slice(&rgb.raw[..row_bytes * rgb.h]);
                } else {
                    for (index, row) in rgb.raw.chunks_exact(stride).take(rgb.h).enumerate() {
                        slice::from_raw_parts_mut(base.add(index * dest_stride), row_bytes)
                            .copy_from_slice(&row[..row_bytes]);
                    }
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
        let first = PixelBuffer::from_rgb(&rgb).expect("CVPixelBufferPool first frame should succeed");
        assert!(!first.0.is_null());
        drop(first);

        let second = PixelBuffer::from_rgb(&rgb).expect("CVPixelBufferPool reuse should succeed");
        assert!(!second.0.is_null());

        let resized = ImageRgb {
            raw: vec![0x33; 128 * 96 * 4],
            w: 128,
            h: 96,
            fmt: ImageFormat::ARGB,
            align: 0,
        };
        let third = PixelBuffer::from_rgb(&resized).expect("CVPixelBufferPool resize should succeed");
        assert!(!third.0.is_null());
    }
}
