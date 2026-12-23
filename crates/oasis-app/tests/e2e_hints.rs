//! Key hints name the device in use. One test, alone in its process: the
//! hint device is process-wide.

use oasis_app::harness::Harness;
use oasis_core::input::{Button, Key};

#[test]
fn key_hints_follow_the_input_device() {
    let mut h = Harness::new("classic");
    h.settle();
    h.open_app("Settings");
    h.settle();
    let keys = "Esc=Back";
    let pad = "Cancel=Back";
    assert!(h.text_drawn_contains(keys), "{:?}", h.frame_text());

    h.button(Button::Down);
    h.settle();
    h.render_now();
    assert!(h.text_drawn_contains(pad), "{:?}", h.frame_text());

    // A key press, whose gamepad twin follows it, is still the keyboard.
    h.key(Key::Up);
    h.settle();
    h.render_now();
    assert!(h.text_drawn_contains(keys), "{:?}", h.frame_text());
    assert!(!h.text_drawn_contains(pad));
}
