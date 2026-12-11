use base::message_proto::{
    Clipboard, ClipboardFormat, ControlKey, KeyEvent, KeyboardMode, Message,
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
                let button = [
                    MOUSE_BUTTON_LEFT,
                    MOUSE_BUTTON_RIGHT,
                    MOUSE_BUTTON_WHEEL,
                    MOUSE_BUTTON_BACK,
                    MOUSE_BUTTON_FORWARD,
                ][usize::from(button)];
                let action = if pressed {
                    MOUSE_TYPE_DOWN
                } else {
                    MOUSE_TYPE_UP
                };
                ((button << 3) | action, 0, 0)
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

fn send_key(
    session: &Session<SessionUi>,
    scancode: u32,
    pressed: bool,
    modifiers: u8,
) -> Result<(), i32> {
    let key = rdev::win_key_from_scancode(scancode);
    let code = match session.peer_platform().as_str() {
        "Windows" => Some(scancode),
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
    session.send_key_event(&event);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn ime_validates_decoded_utf8_bytes_and_sends_a_sequence() {
        let text = "😀".repeat(256);
        let input = Input::parse(&json!({"type": "text", "text": text}).to_string());
        let Ok(Input::Text { text: decoded }) = input else {
            panic!("1024 UTF-8 bytes should be accepted");
        };
        assert_eq!(text_message(decoded).key_event().seq(), text);
        for text in [String::new(), text + "x"] {
            assert!(matches!(
                Input::parse(&json!({"type": "text", "text": text}).to_string()),
                Err(INVALID)
            ));
        }
    }

    #[test]
    fn clipboard_keeps_utf8_and_allows_clearing() {
        for text in ["代码\n🙂", ""] {
            let input = Input::parse(&json!({"type": "clipboard_text", "text": text}).to_string());
            let Ok(Input::ClipboardText { text: decoded }) = input else {
                panic!("clipboard input should be accepted");
            };
            let message = clipboard_message(decoded);
            assert_eq!(message.clipboard().content.as_ref(), text.as_bytes());
            assert!(!message.clipboard().compress);
        }
    }
}
