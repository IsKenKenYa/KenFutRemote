use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use sdl3::{event::Event, keyboard::Keycode, video::Window};
use std::{
    ffi::c_void,
    ptr::NonNull,
    thread,
    time::{Duration, Instant},
};

unsafe extern "C" {
    fn kfr_overlay_create(hwnd: *mut c_void, renderer: *mut *mut c_void) -> i32;
    fn kfr_overlay_present(renderer: *mut c_void, time_seconds: f32, show_overlay: i32) -> i32;
    fn kfr_overlay_destroy(renderer: *mut c_void);
}

struct Renderer<'window> {
    native: NonNull<c_void>,
    _window: &'window Window,
}

impl<'window> Renderer<'window> {
    fn new(window: &'window Window) -> Result<Self, String> {
        let handle = window.window_handle().map_err(|error| error.to_string())?;
        let RawWindowHandle::Win32(handle) = handle.as_raw() else {
            return Err("SDL did not return a Win32 window handle".into());
        };
        let mut native = std::ptr::null_mut();
        // The SDL window outlives the renderer and both stay on the event thread.
        let result = unsafe { kfr_overlay_create(handle.hwnd.get() as *mut c_void, &mut native) };
        check_hresult("Create renderer", result)?;
        let native = NonNull::new(native).ok_or_else(|| "Renderer pointer is null".to_string())?;
        Ok(Self {
            native,
            _window: window,
        })
    }

    fn present(&self, seconds: f32, show_overlay: bool) -> Result<bool, String> {
        let result =
            unsafe { kfr_overlay_present(self.native.as_ptr(), seconds, i32::from(show_overlay)) };
        check_hresult("Present frame", result)?;
        Ok(result == 0)
    }
}

impl Drop for Renderer<'_> {
    fn drop(&mut self) {
        unsafe { kfr_overlay_destroy(self.native.as_ptr()) }
    }
}

fn check_hresult(operation: &str, result: i32) -> Result<(), String> {
    if result < 0 {
        return Err(format!(
            "{operation} failed (HRESULT 0x{:08x})",
            result as u32
        ));
    }
    Ok(())
}

pub fn run() -> Result<(), String> {
    let sdl = sdl3::init().map_err(|error| error.to_string())?;
    let video = sdl.video().map_err(|error| error.to_string())?;
    let mut window = video
        .window("KenFutRemote D3D11 Overlay", 1280, 720)
        .position_centered()
        .resizable()
        .high_pixel_density()
        .build()
        .map_err(|error| error.to_string())?;
    window
        .set_fullscreen(true)
        .map_err(|error| error.to_string())?;
    let renderer = Renderer::new(&window)?;
    let mut events = sdl.event_pump().map_err(|error| error.to_string())?;
    let mut show_overlay = true;
    let start = Instant::now();
    let mut sample_start = start;
    let mut presented = 0_u32;

    println!("O toggles the GPU overlay, Esc exits.");
    'running: loop {
        for event in events.poll_iter() {
            match event {
                Event::Quit { .. }
                | Event::KeyDown {
                    keycode: Some(Keycode::Escape),
                    ..
                } => {
                    break 'running;
                }
                Event::KeyDown {
                    keycode: Some(Keycode::O),
                    repeat: false,
                    ..
                } => {
                    show_overlay = !show_overlay;
                    sample_start = Instant::now();
                    presented = 0;
                }
                _ => {}
            }
        }

        if renderer.present(start.elapsed().as_secs_f32(), show_overlay)? {
            presented += 1;
        } else {
            thread::sleep(Duration::from_millis(4));
        }

        let sample_seconds = sample_start.elapsed().as_secs_f64();
        if sample_seconds >= 2.0 {
            println!(
                "Overlay={}  Present calls/s={:.1}",
                show_overlay,
                f64::from(presented) / sample_seconds
            );
            presented = 0;
            sample_start = Instant::now();
        }
    }
    Ok(())
}
