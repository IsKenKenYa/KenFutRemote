use std::{
    ffi::{CString, c_char, c_void},
    future::Future,
    panic::{AssertUnwindSafe, catch_unwind},
    ptr, slice,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
};

use serde::Deserialize;

use crate::{Error, LaunchResult, Result};

const MAX_FRAME: usize = 32 * 1024 * 1024;
static IN_USE: AtomicBool = AtomicBool::new(false);

pub struct VideoFrame {
    pub annex_b: Vec<u8>,
    pub codec: i32,
    pub keyframe: bool,
    pub pts_us: u64,
    pub width: u32,
    pub height: u32,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct AudioConfig {
    pub sample_rate: u32,
    pub channels: u32,
    pub samples_per_frame: u32,
}

#[derive(Debug)]
pub enum AudioEvent {
    Init(AudioConfig),
    Sample(Vec<u8>),
    Cleanup,
}

pub struct SessionCallbacks {
    pub video: Box<dyn Fn(VideoFrame) -> bool + Send + Sync>,
    pub audio: Option<Box<dyn Fn(AudioEvent) + Send + Sync>>,
    pub rumble: Box<dyn Fn(u16, u16, u16) + Send + Sync>,
}

/// moonlight-common-c 每个进程只有一个串流。发送 /launch 前占用这个位置。
pub struct SessionSlot(Arc<Reservation>);

struct Reservation {
    interrupted: AtomicBool,
}

impl SessionSlot {
    pub fn acquire() -> Result<Self> {
        IN_USE
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .map(|_| {
                Self(Arc::new(Reservation {
                    interrupted: AtomicBool::new(false),
                }))
            })
            .map_err(|_| Error::Protocol("Moonlight is already streaming"))
    }
}

impl Drop for Reservation {
    fn drop(&mut self) {
        IN_USE.store(false, Ordering::Release);
    }
}

pub struct MoonlightSession {
    _callbacks: Box<SessionCallbacks>,
    _slot: SessionSlot,
    input: Mutex<()>,
}

#[derive(Clone, Copy, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GamepadEvent {
    pub controller_number: u8,
    pub active_gamepad_mask: u16,
    pub button_flags: u32,
    pub left_trigger: u8,
    pub right_trigger: u8,
    pub left_stick_x: i16,
    pub left_stick_y: i16,
    pub right_stick_x: i16,
    pub right_stick_y: i16,
}

impl MoonlightSession {
    pub async fn start(
        slot: SessionSlot,
        launch: LaunchResult,
        callbacks: SessionCallbacks,
        cancel: impl Future<Output = ()>,
    ) -> Result<Self> {
        let reservation = slot.0.clone();
        let mut native =
            tokio::task::spawn_blocking(move || Self::start_native(slot, &launch, callbacks));
        let task_error = |_| Error::Protocol("Moonlight connection worker failed");
        tokio::select! {
            biased;
            result = &mut native => result.map_err(task_error)?,
            _ = cancel => {
                // 保留 Reservation，防止新连接在本次启动清理期间接管全局 C 状态。
                reservation.interrupted.store(true, Ordering::Release);
                unsafe { LiInterruptConnection() };
                let result = native.await.map_err(task_error)?;
                tokio::task::spawn_blocking(move || drop(result)).await.map_err(task_error)?;
                Err(Error::Cancelled)
            }
        }
    }

    fn start_native(
        slot: SessionSlot,
        launch: &LaunchResult,
        callbacks: SessionCallbacks,
    ) -> Result<Self> {
        if slot.0.interrupted.load(Ordering::Acquire) {
            return Err(Error::Cancelled);
        }
        let cstr = |value: &str| {
            CString::new(value).map_err(|_| Error::Protocol("Invalid Moonlight connection text"))
        };
        let host = cstr(&launch.host)?;
        let app_version = cstr(&launch.server.app_version)?;
        let gfe_version = launch.server.gfe_version.as_deref().map(cstr).transpose()?;
        let url = cstr(launch.session_url.as_str())?;
        let config = &launch.config;
        let mut formats = config.video_format_mask;
        if !config.hdr {
            formats &= !0x0000_aa00;
        } // VIDEO_FORMAT_MASK_10BIT
        if !config.chroma_444 {
            formats &= !0x0000_cc04;
        } // VIDEO_FORMAT_MASK_YUV444
        if formats == 0 {
            return Err(Error::Protocol(
                "No Moonlight video format matches the stream settings",
            ));
        }
        let has_audio = callbacks.audio.is_some();
        let callbacks = Box::new(callbacks);
        // LiStartConnection 失败时自行清理。成功时由 Drop 等待 C 工作线程退出。
        let result = unsafe {
            kfr_ml_start(
                host.as_ptr(),
                app_version.as_ptr(),
                gfe_version
                    .as_ref()
                    .map_or(ptr::null(), |value| value.as_ptr()),
                url.as_ptr(),
                launch.server.codec_support,
                launch.forward_offset,
                config.width,
                config.height,
                config.fps,
                config.bitrate_kbps,
                formats,
                config.remote_input_aes_key.as_ptr(),
                config.remote_input_aes_iv.as_ptr(),
                ptr::from_ref(callbacks.as_ref()).cast(),
                video,
                rumble,
                has_audio.then_some(audio_init),
                has_audio.then_some(audio_sample),
                has_audio.then_some(audio_cleanup),
                ptr::from_ref(&slot.0.interrupted).cast(),
                interrupted,
            )
        };
        status("connection", result)?;
        Ok(Self {
            _callbacks: callbacks,
            _slot: slot,
            input: Mutex::new(()),
        })
    }

    pub fn terminated(&self) -> bool {
        unsafe { kfr_ml_terminated() }
    }

    pub fn estimated_rtt_ms(&self) -> Option<u32> {
        let (mut rtt, mut variance) = (0, 0);
        unsafe { LiGetEstimatedRttInfo(&mut rtt, &mut variance) }.then_some(rtt)
    }

    /// 返回自上次真实收到 ENet 控制包以来经过的毫秒数（不依赖缓存 RTT）。
    pub fn control_silence_ms(&self) -> Option<u32> {
        let mut silence = 0;
        unsafe { LiGetControlSilenceMs(&mut silence) }.then_some(silence)
    }

    pub fn send_mouse_absolute(&self, x: i16, y: i16, width: i16, height: i16) -> Result<()> {
        self.send(|| unsafe { LiSendMousePositionEvent(x, y, width, height) })
    }

    pub fn send_mouse_relative(&self, x: i16, y: i16) -> Result<()> {
        self.send(|| unsafe { LiSendMouseMoveEvent(x, y) })
    }

    pub fn send_mouse_button(&self, button: u8, pressed: bool) -> Result<()> {
        if !(1..=5).contains(&button) {
            return Err(Error::Protocol("Invalid Moonlight mouse button"));
        }
        self.send(|| unsafe {
            LiSendMouseButtonEvent(if pressed { 7 } else { 8 }, i32::from(button))
        })
    }

    pub fn send_scroll(&self, horizontal: i16, vertical: i16) -> Result<()> {
        if horizontal != 0 {
            self.send(|| unsafe { LiSendHighResHScrollEvent(horizontal) })?;
        }
        if vertical != 0 {
            self.send(|| unsafe { LiSendHighResScrollEvent(vertical) })?;
        }
        Ok(())
    }

    pub fn send_key(&self, vk: u8, pressed: bool, modifiers: u8) -> Result<()> {
        self.send(|| unsafe {
            LiSendKeyboardEvent(
                0x8000_u16.wrapping_add(u16::from(vk)) as i16,
                if pressed { 3 } else { 4 },
                modifiers as c_char,
            )
        })
    }

    pub fn send_text(&self, text: &str) -> Result<()> {
        let len =
            u32::try_from(text.len()).map_err(|_| Error::Protocol("Moonlight text is too long"))?;
        self.send(|| unsafe { LiSendUtf8TextEvent(text.as_ptr().cast(), len) })
    }

    pub fn send_gamepad(&self, event: GamepadEvent) -> Result<()> {
        if event.controller_number >= u16::BITS as u8 {
            return Err(Error::Protocol("Invalid Moonlight controller number"));
        }
        self.send(|| unsafe {
            LiSendMultiControllerEvent(
                event.controller_number,
                event.active_gamepad_mask,
                event.button_flags as i32,
                event.left_trigger,
                event.right_trigger,
                event.left_stick_x,
                event.left_stick_y,
                event.right_stick_x,
                event.right_stick_y,
            )
        })
    }

    fn send(&self, call: impl FnOnce() -> i32) -> Result<()> {
        let _input = self
            .input
            .lock()
            .map_err(|_| Error::Protocol("Moonlight input is unavailable"))?;
        if self.terminated() {
            return Err(Error::Protocol("Moonlight stream is disconnected"));
        }
        status("input", call())
    }
}

impl Drop for MoonlightSession {
    fn drop(&mut self) {
        unsafe { LiStopConnection() };
    }
}

fn status(operation: &'static str, code: i32) -> Result<()> {
    if code == 0 {
        Ok(())
    } else {
        Err(Error::Native(operation, code))
    }
}

#[repr(C)]
struct Entry {
    next: *const Entry,
    data: *const u8,
    length: i32,
    buffer_type: i32,
}

unsafe extern "C" fn video(
    context: *const c_void,
    mut head: *const Entry,
    len: i32,
    codec: i32,
    width: i32,
    height: i32,
    keyframe: bool,
    pts_us: u64,
) -> i32 {
    catch_unwind(AssertUnwindSafe(|| {
        if len <= 0 || len as usize > MAX_FRAME || width <= 0 || height <= 0 {
            return -1;
        }
        let mut annex_b = Vec::with_capacity(len as usize);
        while let Some(entry) = unsafe { head.as_ref() } {
            if entry.length <= 0
                || entry.data.is_null()
                || entry.length as usize > len as usize - annex_b.len()
            {
                return -1;
            }
            annex_b.extend_from_slice(unsafe {
                slice::from_raw_parts(entry.data, entry.length as usize)
            });
            head = entry.next;
        }
        if annex_b.len() != len as usize {
            return -1;
        }
        let callbacks = unsafe { &*context.cast::<SessionCallbacks>() };
        if (callbacks.video)(VideoFrame {
            annex_b,
            codec,
            width: width as u32,
            height: height as u32,
            keyframe,
            pts_us,
        }) {
            0
        } else {
            -1
        }
    }))
    .unwrap_or(-1)
}

unsafe extern "C" fn rumble(context: *const c_void, controller: u16, low: u16, high: u16) {
    let outcome = catch_unwind(AssertUnwindSafe(|| {
        (unsafe { &*context.cast::<SessionCallbacks>() }.rumble)(controller, low, high)
    }));
    drop(outcome);
}

unsafe extern "C" fn audio_init(
    context: *const c_void,
    sample_rate: i32,
    channels: i32,
    samples_per_frame: i32,
) {
    let outcome = catch_unwind(AssertUnwindSafe(|| {
        if sample_rate <= 0 || channels <= 0 || samples_per_frame <= 0 {
            return;
        }
        if let Some(callback) = unsafe { &*context.cast::<SessionCallbacks>() }.audio.as_ref() {
            callback(AudioEvent::Init(AudioConfig {
                sample_rate: sample_rate as u32,
                channels: channels as u32,
                samples_per_frame: samples_per_frame as u32,
            }));
        }
    }));
    drop(outcome);
}

unsafe extern "C" fn audio_sample(context: *const c_void, data: *const u8, length: i32) {
    let outcome = catch_unwind(AssertUnwindSafe(|| {
        const MAX_AUDIO_PACKET: usize = 64 * 1024;
        if data.is_null() || length <= 0 || length as usize > MAX_AUDIO_PACKET {
            return;
        }
        if let Some(callback) = unsafe { &*context.cast::<SessionCallbacks>() }.audio.as_ref() {
            let bytes = unsafe { slice::from_raw_parts(data, length as usize) }.to_vec();
            callback(AudioEvent::Sample(bytes));
        }
    }));
    drop(outcome);
}

unsafe extern "C" fn audio_cleanup(context: *const c_void) {
    let outcome = catch_unwind(AssertUnwindSafe(|| {
        if let Some(callback) = unsafe { &*context.cast::<SessionCallbacks>() }.audio.as_ref() {
            callback(AudioEvent::Cleanup);
        }
    }));
    drop(outcome);
}

unsafe extern "C" fn interrupted(context: *const c_void) -> bool {
    unsafe { &*context.cast::<AtomicBool>() }.load(Ordering::Acquire)
}

unsafe extern "C" {
    fn kfr_ml_start(
        host: *const c_char,
        app_version: *const c_char,
        gfe_version: *const c_char,
        url: *const c_char,
        server_codecs: i32,
        forward_offset: u16,
        width: i32,
        height: i32,
        fps: i32,
        bitrate: i32,
        formats: i32,
        key: *const u8,
        iv: *const u8,
        context: *const c_void,
        frame: unsafe extern "C" fn(
            *const c_void,
            *const Entry,
            i32,
            i32,
            i32,
            i32,
            bool,
            u64,
        ) -> i32,
        rumble: unsafe extern "C" fn(*const c_void, u16, u16, u16),
        audio_init: Option<unsafe extern "C" fn(*const c_void, i32, i32, i32)>,
        audio_sample: Option<unsafe extern "C" fn(*const c_void, *const u8, i32)>,
        audio_cleanup: Option<unsafe extern "C" fn(*const c_void)>,
        interruption_context: *const c_void,
        interrupted: unsafe extern "C" fn(*const c_void) -> bool,
    ) -> i32;
    fn kfr_ml_terminated() -> bool;
    fn LiStopConnection();
    fn LiInterruptConnection();
    fn LiGetEstimatedRttInfo(rtt: *mut u32, variance: *mut u32) -> bool;
    fn LiGetControlSilenceMs(silence_ms: *mut u32) -> bool;
    fn LiSendMousePositionEvent(x: i16, y: i16, width: i16, height: i16) -> i32;
    fn LiSendMouseMoveEvent(x: i16, y: i16) -> i32;
    fn LiSendMouseButtonEvent(action: c_char, button: i32) -> i32;
    fn LiSendHighResScrollEvent(amount: i16) -> i32;
    fn LiSendHighResHScrollEvent(amount: i16) -> i32;
    fn LiSendKeyboardEvent(key: i16, action: c_char, modifiers: c_char) -> i32;
    fn LiSendUtf8TextEvent(text: *const c_char, length: u32) -> i32;
    fn LiSendMultiControllerEvent(
        number: u8,
        mask: u16,
        flags: i32,
        left_trigger: u8,
        right_trigger: u8,
        left_x: i16,
        left_y: i16,
        right_x: i16,
        right_y: i16,
    ) -> i32;
}

#[cfg(test)]
mod tests;
