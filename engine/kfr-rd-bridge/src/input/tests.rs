use super::*;
use base::message_proto::{DisplayInfo, PeerInfo};
use hbb_common::tokio::sync::mpsc::{self, UnboundedReceiver};
use librustdesk::InvokeUiSession;
use serde_json::json;

fn binary(kind: u32, code: u32, flags: u32, a: f64, b: f64) -> KfrRdInputEvent {
    KfrRdInputEvent {
        kind,
        code,
        flags,
        reserved: 0,
        a,
        b,
    }
}

fn next_message(receiver: &mut UnboundedReceiver<Data>) -> Message {
    let Data::Message(message) = receiver.try_recv().unwrap() else {
        panic!("expected an input protocol message");
    };
    message
}

#[test]
fn binary_batch_abi_layout_and_pointer_validation() {
    use crate::kfr_rd_session_send_input_events as send;
    use std::{mem::offset_of, ptr};

    assert_eq!(size_of::<KfrRdInputEvent>(), 32);
    assert_eq!(align_of::<KfrRdInputEvent>(), 8);
    assert_eq!(offset_of!(KfrRdInputEvent, kind), 0);
    assert_eq!(offset_of!(KfrRdInputEvent, code), 4);
    assert_eq!(offset_of!(KfrRdInputEvent, flags), 8);
    assert_eq!(offset_of!(KfrRdInputEvent, reserved), 12);
    assert_eq!(offset_of!(KfrRdInputEvent, a), 16);
    assert_eq!(offset_of!(KfrRdInputEvent, b), 24);
    unsafe {
        assert_eq!(send(0, ptr::null(), 0), 0);
        assert_eq!(send(0, ptr::null(), 1), INVALID);
        for event in [
            binary(6, 0, 0, 0.0, 0.0),
            binary(BUTTON, 5, 0, 0.0, 0.0),
            binary(KEY, 0, 0, 0.0, 0.0),
            binary(ABS, 0, 0, 2.0, 0.0),
            binary(REL, 0, 0, f64::INFINITY, 0.0),
            binary(WHEEL, 0, 0, f64::NAN, 0.0),
        ] {
            assert_eq!(send(0, &event, 1), INVALID);
        }
        let valid = binary(RELEASE, 0, 0, 0.0, 0.0);
        assert_eq!(send(0, &valid, 1), UNAVAILABLE);
        assert_eq!(send(0, &valid, usize::MAX), INVALID);
        assert_eq!(
            send(
                0,
                (&valid as *const KfrRdInputEvent)
                    .cast::<u8>()
                    .add(1)
                    .cast(),
                1
            ),
            INVALID
        );
    }
}

#[test]
fn binary_batch_coalesces_only_adjacent_moves_of_the_same_kind() {
    let session = Session::<SessionUi>::default();
    session.ui_handler.sync_displays(&vec![DisplayInfo {
        x: 50,
        width: 201,
        height: 101,
        ..Default::default()
    }]);
    let (sender, mut receiver) = mpsc::unbounded_channel();
    let events = [
        binary(ABS, 0, 0, 0.5, 1.0),
        binary(ABS, 0, 0, 0.1, 0.4),
        binary(REL, 0, 0, 2.25, -0.5),
        binary(REL, 0, 0, 3.75, 1.5),
        binary(BUTTON, 0, 1, 0.0, 0.0),
        binary(REL, 0, 0, -3.0, 2.0),
    ];
    BinaryInput::default()
        .send(&events, &session, &sender)
        .unwrap();
    let actual = std::iter::from_fn(|| receiver.try_recv().ok())
        .map(|data| {
            let Data::Message(message) = data else {
                panic!("expected mouse message")
            };
            let mouse = message.mouse_event();
            (mouse.mask, mouse.x, mouse.y)
        })
        .collect::<Vec<_>>();
    assert_eq!(
        actual,
        [
            (MOUSE_TYPE_MOVE, 70, 40),
            (MOUSE_TYPE_MOVE_RELATIVE, 6, 1),
            (button_mask(MOUSE_BUTTON_LEFT, true), 0, 0),
            (MOUSE_TYPE_MOVE_RELATIVE, -3, 2),
        ]
    );
}

#[test]
fn binary_batch_wheel_accepts_windows_ticks_and_fractional_steps() {
    let session = Session::<SessionUi>::default();
    let (sender, mut receiver) = mpsc::unbounded_channel();
    let mut input = BinaryInput::default();
    for (a, b, expected) in [
        (120.0, -120.0, Some((-1, -1))),
        (-1.0, 1.0, Some((1, 1))),
        (0.25, -0.5, None),
        (0.75, -0.5, Some((-1, -1))),
    ] {
        input
            .send(&[binary(WHEEL, 0, 0, a, b)], &session, &sender)
            .unwrap();
        if let Some((x, y)) = expected {
            let message = next_message(&mut receiver);
            assert_eq!(
                (
                    message.mouse_event().mask,
                    message.mouse_event().x,
                    message.mouse_event().y
                ),
                (MOUSE_TYPE_WHEEL, x, y)
            );
        } else {
            assert!(receiver.try_recv().is_err());
        }
    }
}

#[test]
fn binary_batch_releases_all_five_buttons_and_held_keys_once() {
    let session = Session::<SessionUi>::default();
    session.ui_handler.set_peer_info(&PeerInfo {
        platform: "Windows".into(),
        ..Default::default()
    });
    let (sender, mut receiver) = mpsc::unbounded_channel();
    let mut input = BinaryInput::default();
    let mut events = (0..5)
        .map(|index| binary(BUTTON, index, 1, 0.0, 0.0))
        .collect::<Vec<_>>();
    events.extend([
        binary(KEY, 0x1e, 1 | (3 << 8), 0.0, 0.0),
        binary(KEY, 0x30, 1, 0.0, 0.0),
        binary(KEY, 0x30, 0, 0.0, 0.0),
        binary(RELEASE, 0, 0, 0.0, 0.0),
        binary(RELEASE, 0, 0, 0.0, 0.0),
    ]);
    input.send(&events, &session, &sender).unwrap();
    for wire_button in [1, 2, 4, 8, 16] {
        let message = next_message(&mut receiver);
        assert_eq!(
            message.mouse_event().mask,
            (wire_button << 3) | MOUSE_TYPE_DOWN
        );
    }
    let message = next_message(&mut receiver);
    assert_eq!(message.key_event().chr(), 0x1e);
    assert!(message.key_event().down);
    assert_eq!(
        message.key_event().modifiers,
        [ControlKey::Shift.into(), ControlKey::Control.into()]
    );
    for pressed in [true, false] {
        let message = next_message(&mut receiver);
        assert_eq!(message.key_event().chr(), 0x30);
        assert_eq!(message.key_event().down, pressed);
    }
    let message = next_message(&mut receiver);
    assert_eq!(message.key_event().chr(), 0x1e);
    assert!(!message.key_event().down);
    for wire_button in [1, 2, 4, 8, 16] {
        let message = next_message(&mut receiver);
        assert_eq!(
            message.mouse_event().mask,
            (wire_button << 3) | MOUSE_TYPE_UP
        );
    }
    assert!(receiver.try_recv().is_err());
}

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

#[test]
fn macos_right_modifiers_and_extended_rshift_map_to_valid_keycodes() {
    let cases = [
        (0x0036, 0x3c, "right shift"),
        (0xe036, 0x3c, "extended right shift"),
        (0xe01d, 0x3e, "right control"),
        (0xe038, 0x3d, "right option"),
        (0xe05c, 0x36, "right command"),
    ];
    for (scancode, expected_macos, label) in cases {
        let event = key_event("Mac OS", scancode, true, 0x01).expect(label);
        assert_eq!(event.chr(), expected_macos, "{label}");
        assert!(event.down, "{label}");
        assert_eq!(event.modifiers, [ControlKey::Shift.into()], "{label}");
    }
    assert_eq!(key_event("Mac OS", 0xe0ff, true, 0), Err(INVALID));
}
