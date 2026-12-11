use std::{
    io,
    ptr::{self, NonNull},
    slice,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
};

use block::{Block, ConcreteBlock};
use hbb_common::libc::c_void;

use super::config::Config;
use super::display::Display;
use super::ffi::*;
use super::frame::Frame;

pub struct Capturer {
    stream: CGDisplayStreamRef,
    queue: DispatchQueue,

    width: usize,
    height: usize,
    format: PixelFormat,
    display: Display,
    stopped: Arc<AtomicBool>,
}

impl Capturer {
    pub fn new<F: Fn(Frame) + 'static>(
        display: Display,
        width: usize,
        height: usize,
        format: PixelFormat,
        config: Config,
        handler: F,
    ) -> Result<Capturer, CGError> {
        let stopped = Arc::new(AtomicBool::new(false));
        let cloned_stopped = stopped.clone();
        let handler: FrameAvailableHandler =
            ConcreteBlock::new(move |status, _, surface: IOSurfaceRef, _| {
                use self::CGDisplayStreamFrameStatus::*;
                if status == Stopped {
                    cloned_stopped.store(true, Ordering::Release);
                    return;
                }
                if status == FrameComplete && !surface.is_null() {
                    handler(unsafe { Frame::new(surface) });
                }
            })
            .copy();

        let queue = unsafe {
            dispatch_queue_create(
                b"quadrupleslap.scrap\0".as_ptr() as *const i8,
                ptr::null_mut(),
            )
        };
        if queue.is_null() {
            return Err(CGError::Failure);
        }

        let stream = unsafe {
            let config = config.build();
            let stream = CGDisplayStreamCreateWithDispatchQueue(
                display.id(),
                width,
                height,
                format,
                config,
                queue,
                &*handler as *const Block<_, _> as *const c_void,
            );
            CFRelease(config);
            stream
        };
        if stream.is_null() {
            unsafe { dispatch_release(queue) };
            return Err(CGError::NoneAvailable);
        }

        match unsafe { CGDisplayStreamStart(stream) } {
            CGError::Success => Ok(Capturer {
                stream,
                queue,
                width,
                height,
                format,
                display,
                stopped,
            }),
            error => {
                unsafe {
                    CFRelease(stream);
                    dispatch_release(queue);
                }
                Err(error)
            }
        }
    }

    pub fn width(&self) -> usize {
        self.width
    }
    pub fn height(&self) -> usize {
        self.height
    }
    pub fn format(&self) -> PixelFormat {
        self.format
    }
    pub fn display(&self) -> Display {
        self.display
    }
}

impl Drop for Capturer {
    fn drop(&mut self) {
        unsafe {
            let result = CGDisplayStreamStop(self.stream);
            if result == CGError::Success {
                while !self.stopped.load(Ordering::Acquire) {
                    std::thread::sleep(std::time::Duration::from_millis(30));
                }
            } else if !self.stopped.load(Ordering::Acquire) {
                hbb_common::log::warn!("CGDisplayStream stop failed: {result:?}");
            }
            CFRelease(self.stream);
            dispatch_release(self.queue);
        }
    }
}

pub(crate) struct ScreenCaptureKit {
    handle: NonNull<c_void>,
    width: usize,
    height: usize,
}

impl ScreenCaptureKit {
    pub(crate) fn new(
        display: Display,
        width: usize,
        height: usize,
        config: Config,
    ) -> io::Result<Option<Self>> {
        let mut handle = ptr::null_mut();
        let status = unsafe {
            scrap_sck_start(
                display.id(),
                width,
                height,
                config.cursor,
                config.letterbox,
                config.throttle,
                config.queue_length,
                &mut handle,
            )
        };
        match status {
            CAPTURE_OK => {
                let handle =
                    NonNull::new(handle).ok_or_else(|| io::Error::other("Missing SCStream"))?;
                Ok(Some(Self {
                    handle,
                    width,
                    height,
                }))
            }
            CAPTURE_UNAVAILABLE => Ok(None),
            CAPTURE_INVALID_INPUT => Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Empty capture dimensions",
            )),
            _ => Err(io::Error::other("ScreenCaptureKit could not start capture")),
        }
    }

    pub(crate) fn frame(&mut self) -> io::Result<ScreenCaptureKitFrame> {
        let mut buffer = ptr::null_mut();
        let mut data = ptr::null();
        let mut stride = 0;
        let mut length = 0;
        let status = unsafe {
            scrap_sck_frame(
                self.handle.as_ptr(),
                self.width,
                self.height,
                &mut buffer,
                &mut data,
                &mut stride,
                &mut length,
            )
        };
        match status {
            CAPTURE_OK => {
                // CoreVideo 保留并锁定缓冲区，直到编码端释放这一帧。
                let mut frame = ScreenCaptureKitFrame {
                    buffer,
                    data,
                    stride,
                    len: 0,
                };
                let len = stride
                    .checked_mul(self.height)
                    .filter(|len| *len <= length && *len <= isize::MAX as usize);
                match len {
                    Some(len) if !data.is_null() && stride / 4 >= self.width => {
                        frame.len = len;
                        Ok(frame)
                    }
                    _ => Err(io::Error::other("Invalid ScreenCaptureKit buffer")),
                }
            }
            CAPTURE_IDLE => Err(io::ErrorKind::WouldBlock.into()),
            CAPTURE_REBUILD => Err(io::Error::new(
                io::ErrorKind::ConnectionReset,
                "ScreenCaptureKit stream needs rebuilding",
            )),
            _ => Err(io::Error::other("ScreenCaptureKit capture failed")),
        }
    }
}

impl Drop for ScreenCaptureKit {
    fn drop(&mut self) {
        unsafe { scrap_sck_stop(self.handle.as_ptr()) };
    }
}

pub(crate) struct ScreenCaptureKitFrame {
    buffer: *mut c_void,
    data: *const u8,
    pub(crate) stride: usize,
    len: usize,
}

impl ScreenCaptureKitFrame {
    pub(crate) fn data(&self) -> &[u8] {
        unsafe { slice::from_raw_parts(self.data, self.len) }
    }
}

impl Drop for ScreenCaptureKitFrame {
    fn drop(&mut self) {
        unsafe { scrap_sck_release_frame(self.buffer) };
    }
}

const CAPTURE_OK: i32 = 0;
const CAPTURE_UNAVAILABLE: i32 = 1;
const CAPTURE_IDLE: i32 = 3;
const CAPTURE_REBUILD: i32 = 5;
const CAPTURE_INVALID_INPUT: i32 = 4;

extern "C" {
    fn scrap_sck_start(
        display_id: u32,
        width: usize,
        height: usize,
        cursor: bool,
        letterbox: bool,
        throttle: f64,
        queue_depth: i8,
        handle: *mut *mut c_void,
    ) -> i32;
    fn scrap_sck_frame(
        handle: *mut c_void,
        width: usize,
        height: usize,
        buffer: *mut *mut c_void,
        data: *mut *const u8,
        stride: *mut usize,
        length: *mut usize,
    ) -> i32;
    fn scrap_sck_release_frame(buffer: *mut c_void);
    fn scrap_sck_stop(handle: *mut c_void);
}
