use std::collections::BTreeMap;

use base::message_proto::{
    Clipboard, ClipboardFormat, ControlKey, KeyEvent, KeyboardMode, Message, MouseEvent,
};
use hbb_common::tokio::sync::mpsc::UnboundedSender;
use librustdesk::{Data, Session, session_input::*};
use serde::Deserialize;

use crate::{
    ffi::{INVALID, UNAVAILABLE},
    session_ui::SessionUi,
};

const MAX_TEXT_BYTES: usize = 1024;
pub(crate) const MAX_INPUT_JSON_BYTES: usize = 64 * 1024;

#[allow(non_camel_case_types)]
#[derive(Clone, Copy, Debug)]
#[repr(u32)]
pub enum KfrRdInputEventKind {
    KFR_RD_INPUT_MOUSE_MOVE_ABS = 0,
    KFR_RD_INPUT_MOUSE_MOVE_REL = 1,
    KFR_RD_INPUT_MOUSE_BUTTON = 2,
    KFR_RD_INPUT_MOUSE_WHEEL = 3,
    KFR_RD_INPUT_KEY = 4,
    KFR_RD_INPUT_RELEASE_ALL = 5,
}

#[derive(Clone, Copy, Debug)]
#[repr(C, align(8))]
pub struct KfrRdInputEvent {
    pub kind: u32,
    pub code: u32,
    pub flags: u32,
    pub reserved: u32,
    pub a: f64,
    pub b: f64,
}

const _: () = {
    assert!(size_of::<KfrRdInputEvent>() == 32);
    assert!(align_of::<KfrRdInputEvent>() == 8);
};

pub(crate) const ABS: u32 = KfrRdInputEventKind::KFR_RD_INPUT_MOUSE_MOVE_ABS as u32;
pub(crate) const REL: u32 = KfrRdInputEventKind::KFR_RD_INPUT_MOUSE_MOVE_REL as u32;
pub(crate) const BUTTON: u32 = KfrRdInputEventKind::KFR_RD_INPUT_MOUSE_BUTTON as u32;
pub(crate) const WHEEL: u32 = KfrRdInputEventKind::KFR_RD_INPUT_MOUSE_WHEEL as u32;
pub(crate) const KEY: u32 = KfrRdInputEventKind::KFR_RD_INPUT_KEY as u32;
pub(crate) const RELEASE: u32 = KfrRdInputEventKind::KFR_RD_INPUT_RELEASE_ALL as u32;
const BUTTONS: [i32; 5] = [
    MOUSE_BUTTON_LEFT,
    MOUSE_BUTTON_RIGHT,
    MOUSE_BUTTON_WHEEL,
    MOUSE_BUTTON_BACK,
    MOUSE_BUTTON_FORWARD,
];

pub(crate) fn validate_batch(events: &[KfrRdInputEvent]) -> Result<(), i32> {
    for event in events {
        let valid = match event.kind {
            ABS => (0.0..=1.0).contains(&event.a) && (0.0..=1.0).contains(&event.b),
            REL | WHEEL => [event.a, event.b].into_iter().all(|delta| {
                delta.abs() <= f64::from(i32::MAX / if event.kind == WHEEL { 120 } else { 1 })
            }),
            BUTTON => (event.code as usize) < BUTTONS.len(),
            KEY => (1..=u32::from(u16::MAX)).contains(&event.code),
            RELEASE => true,
            _ => false,
        };
        if !valid {
            return Err(INVALID);
        }
    }
    Ok(())
}

#[derive(Default)]
pub(crate) struct BinaryInput {
    channel: Option<UnboundedSender<Data>>,
    keys: BTreeMap<u32, KeyEvent>,
    buttons: u8,
    wheel: [f64; 2],
}

impl BinaryInput {
    pub(crate) fn send(
        &mut self,
        events: &[KfrRdInputEvent],
        session: &Session<SessionUi>,
        sender: &UnboundedSender<Data>,
    ) -> Result<(), i32> {
        if !self
            .channel
            .as_ref()
            .is_some_and(|old| old.same_channel(sender))
        {
            *self = Self {
                channel: Some(sender.clone()),
                ..Self::default()
            };
        }
        let mut events = events.iter().copied().peekable();
        while let Some(mut event) = events.next() {
            if matches!(event.kind, ABS | REL) {
                while events.peek().is_some_and(|next| next.kind == event.kind) {
                    if let Some(next) = events.next() {
                        if event.kind == ABS {
                            event = next;
                        } else {
                            event.a += next.a;
                            event.b += next.b;
                        }
                    }
                }
            }
            self.dispatch(event, session, sender)?;
        }
        Ok(())
    }

    fn dispatch(
        &mut self,
        event: KfrRdInputEvent,
        session: &Session<SessionUi>,
        sender: &UnboundedSender<Data>,
    ) -> Result<(), i32> {
        let pressed = event.flags & 1 != 0;
        match event.kind {
            ABS => {
                let (x, y) = session.ui_handler.mouse_position(event.a, event.b)?;
                send_mouse(sender, MOUSE_TYPE_MOVE, x, y)
            }
            REL => send_mouse(
                sender,
                MOUSE_TYPE_MOVE_RELATIVE,
                event.a.round() as i32,
                event.b.round() as i32,
            ),
            BUTTON => {
                let index = event.code as usize;
                let button = BUTTONS.get(index).ok_or(INVALID)?;
                send_mouse(sender, button_mask(*button, pressed), 0, 0)?;
                if pressed {
                    self.buttons |= 1 << index;
                } else {
                    self.buttons &= !(1 << index);
                }
                Ok(())
            }
            WHEEL => {
                let x = wheel_steps(&mut self.wheel[0], event.a);
                let y = wheel_steps(&mut self.wheel[1], event.b);
                if x != 0 || y != 0 {
                    // RustDesk 接收端反转横向滚轮坐标。
                    send_mouse(sender, MOUSE_TYPE_WHEEL, -x, y)?;
                }
                Ok(())
            }
            KEY => {
                let key = key_event(
                    &session.ui_handler.peer_platform(),
                    event.code,
                    pressed,
                    ((event.flags >> 8) & 0xf) as u8,
                )?;
                let message = session.embedded_key_message(&key);
                if pressed {
                    let mut release = message.key_event().clone();
                    release.down = false;
                    release.modifiers.clear();
                    sender
                        .send(Data::Message(message))
                        .map_err(|_| UNAVAILABLE)?;
                    self.keys.insert(event.code, release);
                } else {
                    sender
                        .send(Data::Message(message))
                        .map_err(|_| UNAVAILABLE)?;
                    self.keys.remove(&event.code);
                }
                Ok(())
            }
            RELEASE => self.release(sender),
            _ => Err(INVALID),
        }
    }

    pub(crate) fn release(&mut self, sender: &UnboundedSender<Data>) -> Result<(), i32> {
        if !self
            .channel
            .as_ref()
            .is_some_and(|old| old.same_channel(sender))
        {
            return Ok(());
        }
        while let Some((_, event)) = self.keys.pop_first() {
            let mut message = Message::new();
            message.set_key_event(event);
            sender
                .send(Data::Message(message))
                .map_err(|_| UNAVAILABLE)?;
        }
        for (index, &button) in BUTTONS.iter().enumerate() {
            if self.buttons & (1 << index) != 0 {
                send_mouse(sender, button_mask(button, false), 0, 0)?;
                self.buttons &= !(1 << index);
            }
        }
        self.wheel = [0.0; 2];
        Ok(())
    }
}

fn wheel_steps(remainder: &mut f64, delta: f64) -> i32 {
    const WINDOWS_STEP: f64 = 120.0;
    let normalized = if delta.abs() >= WINDOWS_STEP && delta % WINDOWS_STEP == 0.0 {
        delta / WINDOWS_STEP
    } else {
        delta
    };
    let total = *remainder + normalized;
    *remainder = total.fract();
    total.trunc() as i32
}

fn button_mask(button: i32, pressed: bool) -> i32 {
    (button << 3)
        | if pressed {
            MOUSE_TYPE_DOWN
        } else {
            MOUSE_TYPE_UP
        }
}

fn send_mouse(sender: &UnboundedSender<Data>, mask: i32, x: i32, y: i32) -> Result<(), i32> {
    let mut message = Message::new();
    message.set_mouse_event(MouseEvent {
        mask,
        x,
        y,
        ..Default::default()
    });
    sender.send(Data::Message(message)).map_err(|_| UNAVAILABLE)
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub(crate) enum Input {
    MouseMove {
        x: f64,
        y: f64,
    },
    MouseButton {
        button: u8,
        pressed: bool,
    },
    MouseWheel {
        x: i32,
        y: i32,
    },
    Key {
        scancode: u16,
        pressed: bool,
        modifiers: u8,
    },
    Text {
        text: String,
    },
    ClipboardText {
        text: String,
    },
    #[serde(skip)]
    ClipboardImage {
        png_bytes: Vec<u8>,
    },
}

impl Input {
    pub(crate) fn parse(input: &str) -> Result<Self, i32> {
        if input.len() > MAX_INPUT_JSON_BYTES {
            return Err(INVALID);
        }
        let event = serde_json::from_str(input).map_err(|_| INVALID)?;
        match event {
            Self::MouseMove { x, y } if !(0.0..=1.0).contains(&x) || !(0.0..=1.0).contains(&y) => {
                Err(INVALID)
            }
            Self::MouseButton { button, .. } if button > 4 => Err(INVALID),
            Self::Key {
                scancode,
                modifiers,
                ..
            } if scancode == 0 || modifiers > 0x0f => Err(INVALID),
            Self::Text { ref text } if text.is_empty() || text.len() > MAX_TEXT_BYTES => {
                Err(INVALID)
            }
            _ => Ok(event),
        }
    }

    pub(crate) fn send(
        self,
        session: &Session<SessionUi>,
        sender: &UnboundedSender<Data>,
    ) -> Result<(), i32> {
        let (mask, x, y) = match self {
            Self::MouseMove { x, y } => {
                let (x, y) = session.ui_handler.mouse_position(x, y)?;
                (MOUSE_TYPE_MOVE, x, y)
            }
            Self::MouseButton { button, pressed } => {
                (button_mask(BUTTONS[usize::from(button)], pressed), 0, 0)
            }
            Self::MouseWheel { x, y } => (MOUSE_TYPE_WHEEL, x, y),
            Self::Key {
                scancode,
                pressed,
                modifiers,
            } => {
                return send_key(session, u32::from(scancode), pressed, modifiers);
            }
            Self::Text { text } => {
                return sender
                    .send(Data::Message(text_message(text)))
                    .map_err(|_| UNAVAILABLE);
            }
            Self::ClipboardText { text } => {
                if !session.is_text_clipboard_required() {
                    return Err(UNAVAILABLE);
                }
                return sender
                    .send(Data::Message(clipboard_message(text)))
                    .map_err(|_| UNAVAILABLE);
            }
            Self::ClipboardImage { png_bytes } => {
                if !session.is_text_clipboard_required() || png_bytes.is_empty() {
                    return Err(UNAVAILABLE);
                }
                return sender
                    .send(Data::Message(clipboard_image_message(png_bytes)))
                    .map_err(|_| UNAVAILABLE);
            }
        };
        session.send_mouse(mask, x, y, false, false, false, false);
        Ok(())
    }
}

fn text_message(text: String) -> Message {
    let mut event = KeyEvent::new();
    event.set_seq(text);
    let mut message = Message::new();
    message.set_key_event(event);
    message
}

fn clipboard_message(text: String) -> Message {
    let mut message = Message::new();
    message.set_clipboard(Clipboard {
        format: ClipboardFormat::Text.into(),
        content: text.into_bytes().into(),
        ..Default::default()
    });
    message
}

fn clipboard_image_message(png_bytes: Vec<u8>) -> Message {
    let mut message = Message::new();
    message.set_clipboard(Clipboard {
        format: ClipboardFormat::ImagePng.into(),
        compress: false,
        content: png_bytes.into(),
        ..Default::default()
    });
    message
}

fn send_key(
    session: &Session<SessionUi>,
    scancode: u32,
    pressed: bool,
    modifiers: u8,
) -> Result<(), i32> {
    let event = key_event(&session.peer_platform(), scancode, pressed, modifiers)?;
    session.send_key_event(&event);
    Ok(())
}

pub(crate) fn normalize_win_scancode(scancode: u32) -> u32 {
    match scancode {
        0xe036 => 0x0036,
        0xe045 => 0x0045,
        _ => scancode,
    }
}

fn key_event(platform: &str, scancode: u32, pressed: bool, modifiers: u8) -> Result<KeyEvent, i32> {
    let scancode = normalize_win_scancode(scancode);
    let key = rdev::win_key_from_scancode(scancode);
    let code = match platform {
        "Windows" => Some(scancode),
        "Mac OS" | "Linux" | "Android"
            if matches!(key, rdev::Key::Unknown(_) | rdev::Key::RawKey(_)) =>
        {
            None
        }
        "Mac OS" => rdev::macos_keycode_from_key(key).map(u32::from),
        "Linux" => rdev::linux_keycode_from_key(key),
        "Android" => rdev::android_keycode_from_key(key),
        _ => return Err(UNAVAILABLE),
    }
    .ok_or(INVALID)?;
    let mut event = KeyEvent {
        down: pressed,
        mode: KeyboardMode::Map.into(),
        modifiers: [
            (1, ControlKey::Shift),
            (2, ControlKey::Control),
            (4, ControlKey::Alt),
            (8, ControlKey::Meta),
        ]
        .into_iter()
        .filter_map(|(bit, key)| (modifiers & bit != 0).then_some(key.into()))
        .collect(),
        ..Default::default()
    };
    event.set_chr(code);
    Ok(event)
}

#[cfg(test)]
mod tests;
