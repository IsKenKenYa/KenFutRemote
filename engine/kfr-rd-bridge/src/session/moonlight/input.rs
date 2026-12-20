use std::{
    collections::BTreeMap,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

use kfr_moonlight::{GamepadEvent, MoonlightSession};

use crate::{
    ffi::{INVALID, UNAVAILABLE},
    input::{
        ABS, BUTTON, Input, KEY, KfrRdInputEvent, REL, RELEASE, WHEEL, normalize_win_scancode,
    },
};

const BUTTONS: [u8; 5] = [1, 3, 2, 4, 5];
const WHEEL_UNIT: f64 = 120.0;

pub(in crate::session) struct ActiveSession {
    pub(super) stream: MoonlightSession,
    pub(super) dimensions: (i16, i16),
    audio_muted: Arc<AtomicBool>,
    keys: BTreeMap<u32, (u8, u8)>,
    buttons: u8,
    scroll_remainder: [f64; 2],
}

impl ActiveSession {
    pub(super) fn new(
        stream: MoonlightSession,
        dimensions: (i16, i16),
        audio_muted: Arc<AtomicBool>,
    ) -> Self {
        Self {
            stream,
            dimensions,
            audio_muted,
            keys: BTreeMap::new(),
            buttons: 0,
            scroll_remainder: [0.0; 2],
        }
    }

    pub(in crate::session) fn set_audio_mute(&self, muted: bool) {
        self.audio_muted.store(muted, Ordering::Relaxed);
    }

    pub(in crate::session) fn send_events(
        &mut self,
        events: &[KfrRdInputEvent],
    ) -> Result<(), i32> {
        let mut first_error = None;
        for event in events {
            let pressed = event.flags & 1 != 0;
            let sent = match event.kind {
                ABS => self.absolute(event.a, event.b),
                REL => result(
                    self.stream
                        .send_mouse_relative(event.a.round() as i16, event.b.round() as i16),
                ),
                BUTTON => self.button(event.code as usize, pressed),
                WHEEL => self.scroll(event.a, event.b),
                KEY => self.key(event.code, pressed, ((event.flags >> 8) & 0xf) as u8),
                RELEASE => self.release(),
                _ => Err(INVALID),
            };
            if let Err(error) = sent {
                first_error.get_or_insert(error);
            }
        }
        first_error.map_or(Ok(()), Err)
    }

    pub(in crate::session) fn send_json(&mut self, event: Input) -> Result<(), i32> {
        match event {
            Input::MouseMove { x, y } => self.absolute(x, y),
            Input::MouseButton { button, pressed } => self.button(usize::from(button), pressed),
            Input::MouseWheel { x, y } => self.scroll(f64::from(x), f64::from(y)),
            Input::Key {
                scancode,
                pressed,
                modifiers,
            } => self.key(u32::from(scancode), pressed, modifiers),
            Input::Text { text } => result(self.stream.send_text(&text)),
            Input::ClipboardText { .. } | Input::ClipboardImage { .. } => Err(UNAVAILABLE),
        }
    }

    pub(in crate::session) fn send_gamepad(&self, event: GamepadEvent) -> Result<(), i32> {
        if event.controller_number >= 16 {
            return Err(INVALID);
        }
        result(self.stream.send_gamepad(event))
    }

    pub(super) fn release(&mut self) -> Result<(), i32> {
        while let Some((_, (vk, extended))) = self.keys.pop_first() {
            result(self.stream.send_key(vk, false, extended))?;
        }
        for (index, &button) in BUTTONS.iter().enumerate() {
            if self.buttons & (1 << index) != 0 {
                result(self.stream.send_mouse_button(button, false))?;
                self.buttons &= !(1 << index);
            }
        }
        self.scroll_remainder = [0.0; 2];
        Ok(())
    }

    fn absolute(&self, x: f64, y: f64) -> Result<(), i32> {
        let (width, height) = self.dimensions;
        result(self.stream.send_mouse_absolute(
            (x * f64::from(width - 1)).round() as i16,
            (y * f64::from(height - 1)).round() as i16,
            width,
            height,
        ))
    }

    fn button(&mut self, index: usize, pressed: bool) -> Result<(), i32> {
        let button = *BUTTONS.get(index).ok_or(INVALID)?;
        result(self.stream.send_mouse_button(button, pressed))?;
        if pressed {
            self.buttons |= 1 << index;
        } else {
            self.buttons &= !(1 << index);
        }
        Ok(())
    }

    fn scroll(&mut self, x: f64, y: f64) -> Result<(), i32> {
        let [horizontal, vertical] = &mut self.scroll_remainder;
        let x = scroll_delta(x, horizontal);
        let y = scroll_delta(y, vertical);
        result(self.stream.send_scroll(x, y))
    }

    fn key(&mut self, scancode: u32, pressed: bool, modifiers: u8) -> Result<(), i32> {
        let scancode = normalize_win_scancode(scancode);
        let vk = rdev::win_keycode_from_key(rdev::win_key_from_scancode(scancode))
            .and_then(|code| u8::try_from(code).ok())
            .ok_or(INVALID)?;
        let extended = if scancode >> 8 == 0xe0 { 0x10 } else { 0 };
        result(self.stream.send_key(vk, pressed, modifiers | extended))?;
        if pressed {
            self.keys.insert(scancode, (vk, extended));
        } else {
            self.keys.remove(&scancode);
        }
        Ok(())
    }
}

fn result(value: kfr_moonlight::Result<()>) -> Result<(), i32> {
    value.map_err(|_| UNAVAILABLE)
}

fn scroll_delta(value: f64, remainder: &mut f64) -> i16 {
    let ticks = if value.abs() >= WHEEL_UNIT && value % WHEEL_UNIT == 0.0 {
        value
    } else {
        value * WHEEL_UNIT
    };
    let total = *remainder + ticks;
    *remainder = total.fract();
    total.trunc() as i16
}
