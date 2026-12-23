//! `InputBackend` implementation using DOM event listeners.
//!
//! Mouse, pen and touch all arrive as Pointer Events, turned into presses,
//! moves and releases of one button by `PointerState`. The DOM glue in
//! [`WasmInputBackend::new`] stays thin: every decision it makes lives in a
//! pure function or type below that is tested off-target.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use wasm_bindgen::prelude::*;
use web_sys::{
    ClipboardEvent, Element, EventTarget, HtmlCanvasElement, HtmlInputElement, KeyboardEvent,
    MouseEvent, PointerEvent, WheelEvent,
};

use crate::clipboard::Pasted;
use oasis_core::clipboard::is_paste_key;
use oasis_core::shell_chrome::shell_shortcut;
use oasis_types::backend::InputBackend;
use oasis_types::input::{InputEvent, Key, Modifiers};

type Listener = Closure<dyn FnMut(web_sys::Event)>;

// ---------------------------------------------------------------------------
// WasmInputBackend
// ---------------------------------------------------------------------------

pub struct WasmInputBackend {
    events: Rc<RefCell<Vec<InputEvent>>>,
    /// Whether a mouse is over the canvas. False while it hovers the iframe
    /// overlay or left the page, and for touch: the render loop reads this
    /// to hide the OASIS-rendered cursor, which would sit where it was last
    /// seen.
    pointer_on_canvas: Rc<Cell<bool>>,
    /// Text field that raises the on-screen keyboard of touch devices.
    soft_keyboard: Option<HtmlInputElement>,
    /// A finger lifted off the canvas since the last [`Self::sync_keyboard`].
    tapped: Rc<Cell<bool>>,
    /// Whether the shell takes text (as of the last frame).
    wants_text: Rc<Cell<bool>>,
    /// Text of the last `paste` event.
    pasted: Pasted,
    /// Whether the last press was a finger's.
    touch: Rc<Cell<bool>>,
    // Store closures to prevent them from being dropped.
    _closures: Vec<Listener>,
}

/// Call `f` for every `kinds` event on `target` that is a `T`.
fn listen<T: JsCast>(
    closures: &mut Vec<Listener>,
    target: &EventTarget,
    kinds: &[&str],
    mut f: impl FnMut(T) + 'static,
) {
    let closure = Closure::wrap(Box::new(move |e: web_sys::Event| {
        if let Ok(e) = e.dyn_into::<T>() {
            f(e);
        }
    }) as Box<dyn FnMut(web_sys::Event)>);
    for kind in kinds {
        let _ = target.add_event_listener_with_callback(kind, closure.as_ref().unchecked_ref());
    }
    closures.push(closure);
}

impl WasmInputBackend {
    /// Create a new input backend that listens on the given canvas.
    pub fn new(canvas: &HtmlCanvasElement, width: u32, height: u32) -> Self {
        let events: Rc<RefCell<Vec<InputEvent>>> = Rc::new(RefCell::new(Vec::new()));
        let pointer_on_canvas = Rc::new(Cell::new(false));
        let tapped = Rc::new(Cell::new(false));
        let wants_text = Rc::new(Cell::new(false));
        let last_touch = Rc::new(Cell::new(false));
        let mut closures: Vec<Listener> = Vec::new();
        let soft_keyboard = create_soft_keyboard();

        let target: &EventTarget = canvas.as_ref();
        // Fingers draw and drag on the canvas; they do not pan or zoom the
        // page (which would cancel the drag).
        let _ = canvas.style().set_property("touch-action", "none");
        // Nor does holding one select the canvas or open the system's menu:
        // that is the shell's right click.
        for name in [
            "user-select",
            "-webkit-user-select",
            "-webkit-touch-callout",
        ] {
            let _ = canvas.style().set_property(name, "none");
        }

        // -- Keyboard events (on window for global capture) --
        let window = web_sys::window().expect("no window");
        let win_target: &EventTarget = window.as_ref();

        let ev = Rc::clone(&events);
        let (field, wants) = (soft_keyboard.clone(), Rc::clone(&wants_text));
        let is_mac = window
            .navigator()
            .platform()
            .is_ok_and(|p| ["Mac", "iPhone", "iPad"].iter().any(|m| p.starts_with(m)));
        listen(
            &mut closures,
            win_target,
            &["keydown"],
            move |ke: KeyboardEvent| {
                let on_field = is_target(&ke, field.as_ref());
                // The keys of the page's own controls are theirs, and keys an
                // input method is composing with are not typed yet.
                if ke.is_composing() || !on_field && targets_page_control(&ke) {
                    return;
                }
                let mods = if ke.get_modifier_state("AltGraph") {
                    // AltGr types characters; Windows reports it as Ctrl+Alt.
                    mods_from_dom(ke.shift_key(), false, false, ke.meta_key())
                } else {
                    mods_from_dom(ke.shift_key(), ke.ctrl_key(), ke.alt_key(), ke.meta_key())
                };
                let code = ke.code();
                let types = is_mac && wants.get() && typed_with_option(&ke.key(), &code, mods);
                let (key_str, mods) = if types {
                    (ke.key(), mods_from_dom(ke.shift_key(), false, false, false))
                } else {
                    (shortcut_key(ke.key(), &code, mods), mods)
                };
                // The browser answers these with a `paste` event.
                if key_from_dom(&key_str, &code).is_some_and(|k| is_paste_key(k, mods)) {
                    return;
                }
                let input = keydown_events(&key_str, &code, mods);
                // Text handled here must not reach the soft-keyboard field too.
                let typed = on_field && !input.is_empty();
                if typed
                    || key_from_dom(&key_str, &code)
                        .is_some_and(|k| should_prevent_default(k, mods))
                {
                    ke.prevent_default();
                }
                ev.borrow_mut().extend(input);
            },
        );

        // Pasting: the shell gets the text, then the key that pastes it.
        let pasted = Pasted::default();
        let ev = Rc::clone(&events);
        let (text, field) = (Rc::clone(&pasted), soft_keyboard.clone());
        listen(
            &mut closures,
            win_target,
            &["paste"],
            move |e: ClipboardEvent| {
                if !is_target(&e, field.as_ref()) && targets_page_control(&e) {
                    return;
                }
                e.prevent_default();
                *text.borrow_mut() = e
                    .clipboard_data()
                    .and_then(|d| d.get_data("text/plain").ok());
                ev.borrow_mut().push(InputEvent::Key {
                    key: Key::Char('v'),
                    mods: Modifiers::CTRL,
                });
            },
        );

        let ev = Rc::clone(&events);
        listen(
            &mut closures,
            win_target,
            &["keyup"],
            move |ke: KeyboardEvent| {
                if targets_page_control(&ke) {
                    return;
                }
                if let Some(input) = map_keyup(&ke) {
                    ke.prevent_default();
                    ev.borrow_mut().push(input);
                }
            },
        );

        // Soft keyboards mostly send no usable keydown: the text shows up in
        // the field, sometimes rewriting what was there (autocorrect).
        if let Some(field) = &soft_keyboard {
            let ev = Rc::clone(&events);
            let input = field.clone();
            let mut seen = input.value();
            listen(
                &mut closures,
                field.as_ref(),
                &["input"],
                move |_: web_sys::Event| {
                    let now = input.value();
                    ev.borrow_mut().extend(text_edit_events(&seen, &now));
                    seen = now;
                    if seen.len() < 2 || seen.len() > 200 {
                        input.set_value(FIELD_FILL);
                        seen = FIELD_FILL.to_string();
                    }
                },
            );
        }

        // -- Pointer events (on canvas) --

        let ev = Rc::clone(&events);
        let on_canvas = Rc::clone(&pointer_on_canvas);
        let taps = Rc::clone(&tapped);
        let text = Rc::clone(&wants_text);
        let is_touch = Rc::clone(&last_touch);
        let field = soft_keyboard.clone();
        let el = canvas.clone();
        let mut pointer = PointerState::default();
        let kinds = [
            "pointerdown",
            "pointermove",
            "pointerup",
            "pointercancel",
            "lostpointercapture",
        ];
        listen(&mut closures, target, &kinds, move |pe: PointerEvent| {
            let kind = pe.type_();
            let touch = pe.pointer_type() == "touch";
            if kind == "pointerdown" {
                is_touch.set(touch);
                // Every later event of this press comes here, wherever the
                // pointer goes: a drag released over the letterbox, the
                // iframe overlay or outside the window still ends.
                let _ = el.set_pointer_capture(pe.pointer_id());
                if !touch {
                    // Typing goes to the shell again after the page's own
                    // controls or the iframe had the focus. (A touch must
                    // not close the soft keyboard by this.)
                    let _ = el.focus();
                }
            }
            on_canvas.set(!touch);
            if matches!(kind.as_str(), "pointercancel" | "lostpointercapture") {
                ev.borrow_mut().extend(pointer.cancel(pe.pointer_id()));
                return;
            }
            let at = scale_mouse(&el, &pe, width, height);
            ev.borrow_mut()
                .extend(pointer.event(pe.pointer_id(), pe.button(), pe.buttons(), at));
            if touch && kind == "pointerup" {
                taps.set(true);
                // iOS only raises its keyboard from inside the event.
                if text.get()
                    && let Some(field) = &field
                {
                    let _ = field.focus();
                }
            }
        });

        // After a tap the browser plays a mouse click for pages that know no
        // touch, whose press would move the focus from the soft-keyboard
        // field to the canvas. A frame may have run since the finger lifted,
        // so `sync_keyboard` would not bring it back.
        if let Some(field) = soft_keyboard.clone() {
            let is_touch = Rc::clone(&last_touch);
            listen(
                &mut closures,
                target,
                &["mousedown"],
                move |e: web_sys::Event| {
                    let focused = field.owner_document().and_then(|d| d.active_element());
                    if is_touch.get() && focused.as_ref() == Some(field.as_ref()) {
                        e.prevent_default();
                    }
                },
            );
        }

        // The mouse left for the iframe overlay or the page around the
        // canvas, where the browser draws its own cursor. (Not fired while a
        // press holds the pointer capture.)
        let on_canvas = Rc::clone(&pointer_on_canvas);
        listen(
            &mut closures,
            target,
            &["pointerleave"],
            move |_: web_sys::Event| {
                on_canvas.set(false);
            },
        );

        // The right button opens the shell's menus, not the browser's.
        listen(
            &mut closures,
            target,
            &["contextmenu"],
            |e: web_sys::Event| e.prevent_default(),
        );

        let ev = Rc::clone(&events);
        let mut wheel = WheelSteps::default();
        listen(&mut closures, target, &["wheel"], move |we: WheelEvent| {
            // Ctrl+wheel and trackpad pinches zoom the page.
            if we.ctrl_key() {
                return;
            }
            we.prevent_default();
            let delta = wheel.add(we.delta_y(), we.delta_mode());
            if delta != 0 {
                ev.borrow_mut().push(InputEvent::MouseWheel { delta });
            }
        });

        // focus / blur (on window)
        for (kind, event) in [
            ("focus", InputEvent::FocusGained),
            ("blur", InputEvent::FocusLost),
        ] {
            let ev = Rc::clone(&events);
            listen(
                &mut closures,
                win_target,
                &[kind],
                move |_: web_sys::Event| {
                    ev.borrow_mut().push(event.clone());
                },
            );
        }

        Self {
            events,
            pointer_on_canvas,
            soft_keyboard,
            tapped,
            wants_text,
            pasted,
            touch: last_touch,
            _closures: closures,
        }
    }

    /// The text of the `paste` event since the last call, if any.
    pub fn take_pasted(&mut self) -> Option<String> {
        self.pasted.take()
    }

    /// Whether a mouse is currently over the canvas. Returns `false` while
    /// it hovers the iframe overlay or has left the page, and for touch.
    pub fn pointer_on_canvas(&self) -> bool {
        self.pointer_on_canvas.get()
    }

    /// Whether the last press was a finger's.
    pub fn is_touch(&self) -> bool {
        self.touch.get()
    }

    /// Tell the page whether the shell takes text now, once a frame after
    /// the input: a tap that ends on a text surface raises the device's
    /// on-screen keyboard, one that ends elsewhere puts it away.
    pub fn sync_keyboard(&mut self, wants_text: bool) {
        self.wants_text.set(wants_text);
        let Some(field) = &self.soft_keyboard else {
            return;
        };
        if !self.tapped.replace(false) {
            return;
        }
        if wants_text {
            let _ = field.focus();
        } else {
            let _ = field.blur();
        }
    }
}

impl InputBackend for WasmInputBackend {
    fn poll_events(&mut self) -> Vec<InputEvent> {
        std::mem::take(&mut *self.events.borrow_mut())
    }
}

/// Whether `event` was dispatched to `el`.
fn is_target(event: &web_sys::Event, el: Option<&HtmlInputElement>) -> bool {
    let target = event.target().and_then(|t| t.dyn_into::<Element>().ok());
    let el: Option<&Element> = el.map(AsRef::as_ref);
    el.is_some() && target.as_ref() == el
}

/// Whether a key event went to a control of the page around the canvas (the
/// skin picker, a button, a link).
fn targets_page_control(event: &web_sys::Event) -> bool {
    event
        .target()
        .and_then(|t| t.dyn_into::<Element>().ok())
        .is_some_and(|el| is_page_control(&el.tag_name()))
}

/// Whether an element of this tag keeps the keys typed at it: everything
/// but the canvas and the bare page, which have no use for them.
pub(crate) fn is_page_control(tag: &str) -> bool {
    !["CANVAS", "BODY", "HTML"]
        .iter()
        .any(|t| tag.eq_ignore_ascii_case(t))
}

/// Contents the soft-keyboard field rests at: something for Backspace to
/// delete, or it would send no event.
const FIELD_FILL: &str = "        ";

/// An invisible text field in the page's corner, whose only purpose is that
/// focusing it raises the on-screen keyboard (a canvas cannot).
fn create_soft_keyboard() -> Option<HtmlInputElement> {
    let document = web_sys::window()?.document()?;
    let field: HtmlInputElement = document.create_element("input").ok()?.dyn_into().ok()?;
    field.set_value(FIELD_FILL);
    for (name, value) in [
        ("type", "text"),
        ("tabindex", "-1"),
        ("aria-hidden", "true"),
        ("autocomplete", "off"),
        ("autocapitalize", "none"),
        ("autocorrect", "off"),
        ("spellcheck", "false"),
        // 16px: iOS zooms the page to fields with smaller text.
        (
            "style",
            "position:fixed;left:0;top:0;width:1px;height:1px;padding:0;border:0;opacity:0;\
             font-size:16px;pointer-events:none",
        ),
    ] {
        field.set_attribute(name, value).ok()?;
    }
    document.body()?.append_child(&field).ok()?;
    Some(field)
}

// ---------------------------------------------------------------------------
// Pointer, wheel and text decoding
// ---------------------------------------------------------------------------

/// Turns DOM pointer events into presses and releases of one button: the
/// left mouse button, the pen tip, or the first finger down. The right
/// button makes a [`InputEvent::ContextClick`] unless the left one is held;
/// other buttons and further fingers only move the cursor or do nothing.
///
/// A DOM quirk this has to deal with: `pointerdown` / `pointerup` are only
/// sent for the first button down and the last one up. With the right button
/// held, the left one's press and release arrive as `pointermove`.
#[derive(Debug, Default)]
pub(crate) struct PointerState {
    /// The pointer holding the button.
    down: Option<i32>,
}

impl PointerState {
    /// A `pointerdown`, `pointermove` or `pointerup` at `at`. `button` is the
    /// button that changed (-1 for none), `buttons` the bit mask of those
    /// down now (1: left, 2: right).
    pub fn event(
        &mut self,
        id: i32,
        button: i16,
        buttons: u16,
        (x, y): (i32, i32),
    ) -> Vec<InputEvent> {
        if self.down.is_some_and(|d| d != id) {
            return Vec::new();
        }
        let held = buttons & 1 != 0;
        let mut out = vec![InputEvent::CursorMove { x, y }];
        if self.down.is_none() && held && button == 0 {
            self.down = Some(id);
            out.push(InputEvent::PointerClick { x, y });
        } else if self.down.is_some() && !held {
            self.down = None;
            out.push(InputEvent::PointerRelease { x, y });
        } else if self.down.is_none() && button == 2 && buttons & 2 != 0 {
            out.push(InputEvent::ContextClick { x, y });
        }
        out
    }

    /// The browser took pointer `id` away (a system gesture, a dialog): its
    /// press ends without a release anywhere, which hosts treat like losing
    /// the focus.
    pub fn cancel(&mut self, id: i32) -> Option<InputEvent> {
        (self.down == Some(id)).then(|| {
            self.down = None;
            InputEvent::FocusLost
        })
    }
}

/// Turns holding a finger on something that has a menu into a right click.
///
/// Such a press is held back until it is clear what it is: a tap, delivered
/// when the finger lifts; a drag, delivered from where it started as soon as
/// the finger moves; or a long press. Presses on anything else (window
/// content, buttons) pass at once.
#[derive(Debug, Default)]
pub(crate) struct LongPress {
    /// Where and when (in seconds) the press held back began.
    pending: Option<(i32, i32, f64)>,
    /// A long press was made out of the touch that is still down.
    swallow: bool,
}

impl LongPress {
    /// How long to hold, in seconds.
    const HOLD_SECS: f64 = 0.5;
    /// How far a resting finger may stray, in screen pixels.
    const SLOP: i32 = 6;

    /// Pass on `event`, which happened at `now`; `holdable` says whether it
    /// is a finger's press on something with a menu.
    pub fn event(&mut self, event: InputEvent, now: f64, holdable: bool) -> Vec<InputEvent> {
        match event {
            InputEvent::PointerClick { x, y } => {
                self.swallow = false;
                if holdable {
                    self.pending = Some((x, y, now));
                    return Vec::new();
                }
                self.pending = None;
            },
            InputEvent::CursorMove { x, y } => {
                if self.swallow {
                    return Vec::new();
                }
                if let Some((px, py, _)) = self.pending {
                    if (x - px).abs().max((y - py).abs()) <= Self::SLOP {
                        return Vec::new();
                    }
                    self.pending = None;
                    return vec![InputEvent::PointerClick { x: px, y: py }, event];
                }
            },
            InputEvent::PointerRelease { .. } => {
                if std::mem::take(&mut self.swallow) {
                    return Vec::new();
                }
                if let Some((x, y, _)) = self.pending.take() {
                    return vec![
                        InputEvent::PointerClick { x, y },
                        InputEvent::PointerRelease { x, y },
                    ];
                }
            },
            InputEvent::FocusLost => *self = Self::default(),
            _ => {},
        }
        vec![event]
    }

    /// The right click a finger resting until `now` makes.
    pub fn poll(&mut self, now: f64) -> Option<InputEvent> {
        let (x, y, _) = self.pending.take_if(|p| now - p.2 >= Self::HOLD_SECS)?;
        self.swallow = true;
        Some(InputEvent::ContextClick { x, y })
    }
}

/// Turns wheel motion into the shell's whole steps, positive down: a mouse
/// notch is one step, and a trackpad's stream of small motions one step per
/// [`WheelSteps::STEP_PX`].
#[derive(Debug, Default)]
pub(crate) struct WheelSteps {
    /// Pixels moved since the last step.
    moved: f64,
}

impl WheelSteps {
    /// Pixels a trackpad moves per step. Mouse notches are 100 or more.
    const STEP_PX: f64 = 40.0;

    /// Add one wheel event's `deltaY` in units of `mode` (pixels, lines,
    /// pages); returns the step it completes, or 0.
    pub fn add(&mut self, delta_y: f64, mode: u32) -> i32 {
        let px = match mode {
            WheelEvent::DOM_DELTA_LINE => delta_y * 40.0,
            WheelEvent::DOM_DELTA_PAGE => delta_y * 400.0,
            _ => delta_y,
        };
        if !px.is_finite() {
            return 0;
        }
        if px * self.moved < 0.0 {
            self.moved = 0.0;
        }
        self.moved += px;
        if self.moved.abs() < Self::STEP_PX {
            return 0;
        }
        std::mem::take(&mut self.moved).signum() as i32
    }
}

/// The typing that turns `before` into `after`: Backspaces for what is gone
/// from the end, then the new characters.
pub(crate) fn text_edit_events(before: &str, after: &str) -> Vec<InputEvent> {
    let common = before
        .chars()
        .zip(after.chars())
        .take_while(|(a, b)| a == b)
        .count();
    let gone = before.chars().count() - common;
    let mut out = vec![InputEvent::Backspace; gone];
    out.extend(
        after
            .chars()
            .skip(common)
            .filter(|c| !c.is_control())
            .map(InputEvent::TextInput),
    );
    out
}

// ---------------------------------------------------------------------------
// Coordinate scaling
// ---------------------------------------------------------------------------

/// Pure math for `object-fit: contain` coordinate scaling.
///
/// Maps a point from element-relative CSS coordinates to virtual canvas
/// coordinates, accounting for letterboxing.
///
/// * `elem_w`, `elem_h` -- CSS bounding rect of the canvas element.
/// * `rect_left`, `rect_top` -- CSS left/top of the bounding rect.
/// * `client_x`, `client_y` -- page-relative event coordinates.
/// * `cw`, `ch` -- virtual canvas dimensions.
#[allow(clippy::too_many_arguments)]
pub(crate) fn scale_point_math(
    elem_w: f64,
    elem_h: f64,
    rect_left: f64,
    rect_top: f64,
    client_x: f64,
    client_y: f64,
    cw: u32,
    ch: u32,
) -> (i32, i32) {
    let canvas_w = cw as f64;
    let canvas_h = ch as f64;

    // Compute rendered content rect (object-fit: contain).
    let scale = (elem_w / canvas_w).min(elem_h / canvas_h);
    let rendered_w = canvas_w * scale;
    let rendered_h = canvas_h * scale;
    let offset_x = (elem_w - rendered_w) / 2.0;
    let offset_y = (elem_h - rendered_h) / 2.0;

    // Map from viewport to rendered content area, then to virtual.
    let rel_x = client_x - rect_left - offset_x;
    let rel_y = client_y - rect_top - offset_y;
    let x = (rel_x / scale) as i32;
    let y = (rel_y / scale) as i32;
    (x.clamp(0, cw as i32 - 1), y.clamp(0, ch as i32 - 1))
}

/// Map a viewport-relative point to virtual canvas coordinates, accounting
/// for `object-fit: contain` letterboxing.
fn scale_point(
    canvas: &HtmlCanvasElement,
    client_x: f64,
    client_y: f64,
    cw: u32,
    ch: u32,
) -> (i32, i32) {
    let rect = canvas.get_bounding_client_rect();
    scale_point_math(
        rect.width(),
        rect.height(),
        rect.left(),
        rect.top(),
        client_x,
        client_y,
        cw,
        ch,
    )
}

fn scale_mouse(canvas: &HtmlCanvasElement, me: &MouseEvent, cw: u32, ch: u32) -> (i32, i32) {
    scale_point(canvas, me.client_x() as f64, me.client_y() as f64, cw, ch)
}

// ---------------------------------------------------------------------------
// Key mapping
// ---------------------------------------------------------------------------

/// Map a DOM `KeyboardEvent` (`key` + `code`) to a backend-independent
/// [`Key`]. Pure so it can be unit-tested off-target.
///
/// Letters are lowercased; digit keys use `code` (`Digit1`) so Shift+1
/// still reports `Key::Char('1')` like SDL does.
pub(crate) fn key_from_dom(key: &str, code: &str) -> Option<Key> {
    let k = match key {
        "ArrowUp" => Key::Up,
        "ArrowDown" => Key::Down,
        "ArrowLeft" => Key::Left,
        "ArrowRight" => Key::Right,
        "Enter" => Key::Enter,
        "Escape" => Key::Escape,
        "Tab" => Key::Tab,
        "Backspace" => Key::Backspace,
        "Delete" => Key::Delete,
        "Insert" => Key::Insert,
        "Home" => Key::Home,
        "End" => Key::End,
        "PageUp" => Key::PageUp,
        "PageDown" => Key::PageDown,
        " " => Key::Space,
        _ => {
            if let Some(n) = key.strip_prefix('F').and_then(|n| n.parse::<u8>().ok()) {
                return (1..=12).contains(&n).then_some(Key::F(n));
            }
            if let Some(d) = code.strip_prefix("Digit").and_then(|d| d.chars().next()) {
                return Some(Key::Char(d));
            }
            let mut chars = key.chars();
            let (Some(ch), None) = (chars.next(), chars.next()) else {
                return None; // Named key we don't model (Shift, Unidentified, ...).
            };
            if ch.is_control() || ch.is_whitespace() {
                return None;
            }
            let mut lower = ch.to_lowercase();
            match (lower.next(), lower.next()) {
                (Some(l), None) => Key::Char(l),
                _ => Key::Char(ch),
            }
        },
    };
    Some(k)
}

/// The `key` of a `keydown`, or what its key is labelled when Alt made
/// something else of it: macOS types other characters with Option held, and
/// the key above Tab, which switches windows, is a dead key or a symbol on
/// many layouts.
fn shortcut_key(key: String, code: &str, mods: Modifiers) -> String {
    if !mods.alt() {
        return key;
    }
    match code {
        "Backquote" => "`".to_string(),
        "Space" => " ".to_string(),
        _ if key.is_ascii() && key != "Dead" => key,
        _ => match code.strip_prefix("Key") {
            Some(letter) => letter.to_ascii_lowercase(),
            None => key,
        },
    }
}

/// Whether a `keydown` on a Mac types `key`, the character Option makes of
/// the key ("@" is Option+L on a German keyboard), rather than being one of
/// the shell's shortcuts with Alt.
fn typed_with_option(key: &str, code: &str, mods: Modifiers) -> bool {
    let mut chars = key.chars();
    let (Some(ch), None) = (chars.next(), chars.next()) else {
        return false;
    };
    let chord = key_from_dom(&shortcut_key(key.to_string(), code, mods), code);
    (mods.only(Modifiers::ALT) || mods.only(Modifiers::ALT | Modifiers::SHIFT))
        && !ch.is_control()
        && !ch.is_whitespace()
        && code != "Backquote"
        && chord.is_none_or(|key| shell_shortcut(key, mods).is_none())
}

/// Build [`Modifiers`] from DOM modifier flags.
pub(crate) fn mods_from_dom(shift: bool, ctrl: bool, alt: bool, meta: bool) -> Modifiers {
    let mut mods = Modifiers::NONE;
    for (held, bit) in [
        (shift, Modifiers::SHIFT),
        (ctrl, Modifiers::CTRL),
        (alt, Modifiers::ALT),
        (meta, Modifiers::SUPER),
    ] {
        if held {
            mods |= bit;
        }
    }
    mods
}

/// Whether the browser's default action for this key press should be
/// suppressed: keys with a gamepad-style twin (arrows, Space, Tab, ...),
/// page-scrolling navigation keys, F10 (opens app menu bars; the browser
/// would focus its own menu), the shell's own shortcuts, and Ctrl/Cmd+letter
/// shortcuts (except Ctrl+R so page reload keeps working).
pub(crate) fn should_prevent_default(key: Key, mods: Modifiers) -> bool {
    if key.legacy_press(mods).is_some() || shell_shortcut(key, mods).is_some() {
        return true;
    }
    match key {
        Key::Delete | Key::Home | Key::End | Key::PageUp | Key::PageDown | Key::F(10) => true,
        Key::Char(c) => (mods.ctrl() || mods.super_key()) && c.is_alphabetic() && c != 'r',
        _ => false,
    }
}

/// Events for a DOM `keydown`, in delivery order: [`InputEvent::Key`],
/// its gamepad-style twin (if any), then [`InputEvent::TextInput`] for
/// printable characters typed without Ctrl/Alt/Meta (mirroring SDL, which
/// fires `TextInput` separately from `KeyDown`).
pub(crate) fn keydown_events(key_str: &str, code: &str, mods: Modifiers) -> Vec<InputEvent> {
    let mut out = Vec::with_capacity(3);
    if let Some(key) = key_from_dom(key_str, code) {
        out.push(InputEvent::Key { key, mods });
        out.extend(key.legacy_press(mods));
    }
    let mut chars = key_str.chars();
    if let (Some(ch), None) = (chars.next(), chars.next())
        && !mods.has_command()
    {
        out.push(InputEvent::TextInput(ch));
    }
    out
}

fn map_keyup(ke: &KeyboardEvent) -> Option<InputEvent> {
    key_from_dom(&ke.key(), &ke.code())?.legacy_release()
}

// -----------------------------------------------------------------------
// Tests -- pure functions testable on any target.
// -----------------------------------------------------------------------

/// Test helper: the gamepad-style event for a `keydown` of `key` with no
/// modifiers (the `KeyboardEvent` itself is WASM-only).
#[cfg(test)]
fn map_keydown_str(key: &str) -> Option<InputEvent> {
    key_from_dom(key, "")?.legacy_press(Modifiers::NONE)
}

/// Test helper for key-up mapping.
#[cfg(test)]
fn map_keyup_str(key: &str) -> Option<InputEvent> {
    key_from_dom(key, "")?.legacy_release()
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::scale_point_math;
    use super::*;
    use oasis_types::input::{Button, Trigger};

    // -- Identity / no-letterbox scenarios --

    #[test]
    fn exact_fit_no_letterbox() {
        // Element is exactly 480x272 (same as virtual), no offset.
        let (x, y) = scale_point_math(480.0, 272.0, 0.0, 0.0, 240.0, 136.0, 480, 272);
        assert_eq!(x, 240);
        assert_eq!(y, 136);
    }

    #[test]
    fn exact_fit_top_left_corner() {
        let (x, y) = scale_point_math(480.0, 272.0, 0.0, 0.0, 0.0, 0.0, 480, 272);
        assert_eq!(x, 0);
        assert_eq!(y, 0);
    }

    #[test]
    fn exact_fit_bottom_right_corner() {
        let (x, y) = scale_point_math(480.0, 272.0, 0.0, 0.0, 479.0, 271.0, 480, 272);
        assert_eq!(x, 479);
        assert_eq!(y, 271);
    }

    // -- Scaled-up (2x) scenarios --

    #[test]
    fn double_size_center() {
        // Element is 960x544, virtual 480x272.
        // scale = 2.0, no letterboxing.
        let (x, y) = scale_point_math(960.0, 544.0, 0.0, 0.0, 480.0, 272.0, 480, 272);
        assert_eq!(x, 240);
        assert_eq!(y, 136);
    }

    #[test]
    fn double_size_origin() {
        let (x, y) = scale_point_math(960.0, 544.0, 0.0, 0.0, 0.0, 0.0, 480, 272);
        assert_eq!(x, 0);
        assert_eq!(y, 0);
    }

    // -- Letterbox (pillarbox) scenarios --

    #[test]
    fn horizontal_letterbox_center() {
        // Element: 800x272 (wider than needed). Virtual: 480x272.
        // scale = min(800/480, 272/272) = 1.0.
        // rendered_w = 480, offset_x = (800-480)/2 = 160.
        // Click at (400, 136) => rel_x = 400-0-160 = 240.
        let (x, y) = scale_point_math(800.0, 272.0, 0.0, 0.0, 400.0, 136.0, 480, 272);
        assert_eq!(x, 240);
        assert_eq!(y, 136);
    }

    #[test]
    fn vertical_letterbox_center() {
        // Element: 480x600 (taller than needed). Virtual: 480x272.
        // scale = min(480/480, 600/272) = 1.0.
        // rendered_h = 272, offset_y = (600-272)/2 = 164.
        // Click at (240, 300) => rel_y = 300-0-164 = 136.
        let (x, y) = scale_point_math(480.0, 600.0, 0.0, 0.0, 240.0, 300.0, 480, 272);
        assert_eq!(x, 240);
        assert_eq!(y, 136);
    }

    // -- Clamping to bounds --

    #[test]
    fn negative_coords_clamp_to_zero() {
        let (x, y) = scale_point_math(480.0, 272.0, 0.0, 0.0, -50.0, -50.0, 480, 272);
        assert_eq!(x, 0);
        assert_eq!(y, 0);
    }

    #[test]
    fn beyond_canvas_clamps_to_max() {
        let (x, y) = scale_point_math(480.0, 272.0, 0.0, 0.0, 999.0, 999.0, 480, 272);
        assert_eq!(x, 479);
        assert_eq!(y, 271);
    }

    #[test]
    fn in_left_letterbox_clamps_to_zero() {
        // Element: 800x272, virtual 480x272. offset_x = 160.
        // Click at (100, 136) => rel_x = 100-160 = -60 => clamp to 0.
        let (x, _y) = scale_point_math(800.0, 272.0, 0.0, 0.0, 100.0, 136.0, 480, 272);
        assert_eq!(x, 0);
    }

    #[test]
    fn in_right_letterbox_clamps_to_max() {
        // offset_x = 160, rendered_w = 480. Right bar starts at 640.
        // Click at (700, 136) => rel_x = 700-160 = 540 => 540/1 = 540
        // clamp(0..479).
        let (x, _y) = scale_point_math(800.0, 272.0, 0.0, 0.0, 700.0, 136.0, 480, 272);
        assert_eq!(x, 479);
    }

    // -- Non-zero rect offset --

    #[test]
    fn rect_offset_shifts_coordinates() {
        // Canvas is at (100, 50) on the page.
        let (x, y) = scale_point_math(480.0, 272.0, 100.0, 50.0, 340.0, 186.0, 480, 272);
        assert_eq!(x, 240);
        assert_eq!(y, 136);
    }

    // -- Different aspect ratios --

    #[test]
    fn wide_element_narrow_canvas() {
        // Element: 1920x1080, Virtual: 480x272.
        // scale = min(1920/480, 1080/272) = min(4.0, 3.97) = 3.97.
        // rendered_w = 480 * 3.97 = 1905.88.
        // offset_x = (1920 - 1905.88)/2 ~= 7.06.
        // Click at center (960, 540):
        //   rel_x = 960 - 7.06 = 952.94 / 3.97 = 240.03 -> 240
        //   rel_y = 540 - 0.0 / 3.97 = 136.02 -> 136
        let (x, y) = scale_point_math(1920.0, 1080.0, 0.0, 0.0, 960.0, 540.0, 480, 272);
        assert_eq!(x, 240);
        assert_eq!(y, 136);
    }

    #[test]
    fn square_element_with_psp_canvas() {
        // Element: 500x500, Virtual: 480x272.
        // scale = min(500/480, 500/272) = min(1.041, 1.838) = 1.041.
        // rendered_w = 480*1.041 = 500, rendered_h = 272*1.041 = 283.3
        // offset_x = 0, offset_y = (500-283.3)/2 = 108.3
        let (x, y) = scale_point_math(500.0, 500.0, 0.0, 0.0, 250.0, 250.0, 480, 272);
        assert_eq!(x, 240);
        assert_eq!(y, 136);
    }

    // -- Edge cases --

    #[test]
    fn tiny_1x1_canvas() {
        // Element: 100x100, Virtual: 1x1.
        // scale = 100. rendered 100x100. offset 0,0.
        // Click at (50, 50) => rel_x = 50/100 = 0.5 -> 0.
        let (x, y) = scale_point_math(100.0, 100.0, 0.0, 0.0, 50.0, 50.0, 1, 1);
        assert_eq!(x, 0);
        assert_eq!(y, 0);
    }

    #[test]
    fn large_virtual_small_element() {
        // Element: 100x100, Virtual: 1024x768.
        // scale = min(100/1024, 100/768) = 0.097.
        // rendered_w = 1024*0.097 = 100, rendered_h = 768*0.097 = 75.
        // offset_y = (100-75)/2 = 12.5.
        // Click at (50, 50):
        //   rel_x = 50/0.097 = 512 -> 512.
        //   rel_y = (50-12.5)/0.097 = 384.
        let (x, y) = scale_point_math(100.0, 100.0, 0.0, 0.0, 50.0, 50.0, 1024, 768);
        assert_eq!(x, 512);
        assert_eq!(y, 384);
    }

    #[test]
    fn zero_size_element_clamps_safely() {
        // Zero-size element: scale would be 0 or inf.
        // With zero elem dimensions, scale = min(0/480, 0/272) = 0.
        // rel_x / 0 = inf, cast to i32 = i32::MAX or similar.
        // Clamped to (479, 271).
        let (x, y) = scale_point_math(0.0, 0.0, 0.0, 0.0, 10.0, 10.0, 480, 272);
        // With NaN/inf, clamp should keep within bounds.
        assert!((0..=479).contains(&x));
        assert!((0..=271).contains(&y));
    }

    #[test]
    fn fractional_coordinates_truncated() {
        // exact fit, click at (0.9, 0.9) => truncates to (0, 0).
        let (x, y) = scale_point_math(480.0, 272.0, 0.0, 0.0, 0.9, 0.9, 480, 272);
        assert_eq!(x, 0);
        assert_eq!(y, 0);
    }

    #[test]
    fn high_dpi_double_scale_with_offset() {
        // Element at (50, 30) with size 960x544, virtual 480x272.
        // scale = 2.0. Click at (530, 302):
        //   rel_x = (530-50-0)/2 = 240
        //   rel_y = (302-30-0)/2 = 136
        let (x, y) = scale_point_math(960.0, 544.0, 50.0, 30.0, 530.0, 302.0, 480, 272);
        assert_eq!(x, 240);
        assert_eq!(y, 136);
    }

    // -------------------------------------------------------------------
    // Item 69: WASM key mapping tests (25 tests)
    // -------------------------------------------------------------------

    #[test]
    fn option_types_characters_on_a_mac() {
        let alt = Modifiers::ALT;
        for (key, code) in [
            ("@", "KeyL"),
            ("[", "Digit5"),
            ("ß", "KeyS"),
            ("|", "Digit7"),
        ] {
            assert!(typed_with_option(key, code, alt), "{key}");
            assert!(
                typed_with_option(key, code, alt | Modifiers::SHIFT),
                "{key}"
            );
            let events = keydown_events(key, code, Modifiers::NONE);
            let ch = key.chars().next().unwrap();
            assert!(events.contains(&InputEvent::TextInput(ch)), "{events:?}");
        }
        // Shortcuts, named keys, dead keys and Option with Ctrl or Cmd.
        assert!(!typed_with_option("`", "Backquote", alt));
        assert!(!typed_with_option("\u{a0}", "Space", alt));
        assert!(!typed_with_option("Dead", "KeyE", alt));
        assert!(!typed_with_option("F4", "F4", alt));
        assert!(!typed_with_option("ß", "KeyS", alt | Modifiers::CTRL));
        assert!(!typed_with_option("s", "KeyS", Modifiers::NONE));
    }

    #[test]
    fn wasm_keydown_arrow_up() {
        assert_eq!(
            map_keydown_str("ArrowUp"),
            Some(InputEvent::ButtonPress(Button::Up))
        );
    }

    #[test]
    fn wasm_keydown_arrow_down() {
        assert_eq!(
            map_keydown_str("ArrowDown"),
            Some(InputEvent::ButtonPress(Button::Down))
        );
    }

    #[test]
    fn wasm_keydown_arrow_left() {
        assert_eq!(
            map_keydown_str("ArrowLeft"),
            Some(InputEvent::ButtonPress(Button::Left))
        );
    }

    #[test]
    fn wasm_keydown_arrow_right() {
        assert_eq!(
            map_keydown_str("ArrowRight"),
            Some(InputEvent::ButtonPress(Button::Right))
        );
    }

    #[test]
    fn wasm_keydown_enter_maps_to_confirm() {
        assert_eq!(
            map_keydown_str("Enter"),
            Some(InputEvent::ButtonPress(Button::Confirm))
        );
    }

    #[test]
    fn wasm_keydown_escape_maps_to_cancel() {
        assert_eq!(
            map_keydown_str("Escape"),
            Some(InputEvent::ButtonPress(Button::Cancel))
        );
    }

    #[test]
    fn wasm_keydown_space_maps_to_triangle() {
        assert_eq!(
            map_keydown_str(" "),
            Some(InputEvent::ButtonPress(Button::Triangle))
        );
    }

    #[test]
    fn wasm_keydown_tab_maps_to_tab() {
        assert_eq!(map_keydown_str("Tab"), Some(InputEvent::Tab));
    }

    #[test]
    fn wasm_keydown_f1_maps_to_start() {
        assert_eq!(
            map_keydown_str("F1"),
            Some(InputEvent::ButtonPress(Button::Start))
        );
    }

    #[test]
    fn wasm_keydown_f2_maps_to_select() {
        assert_eq!(
            map_keydown_str("F2"),
            Some(InputEvent::ButtonPress(Button::Select))
        );
    }

    #[test]
    fn wasm_keydown_q_lowercase_maps_to_trigger_left() {
        assert_eq!(
            map_keydown_str("q"),
            Some(InputEvent::TriggerPress(Trigger::Left))
        );
    }

    #[test]
    fn wasm_keydown_q_uppercase_maps_to_trigger_left() {
        assert_eq!(
            map_keydown_str("Q"),
            Some(InputEvent::TriggerPress(Trigger::Left))
        );
    }

    #[test]
    fn wasm_keydown_e_lowercase_maps_to_trigger_right() {
        assert_eq!(
            map_keydown_str("e"),
            Some(InputEvent::TriggerPress(Trigger::Right))
        );
    }

    #[test]
    fn wasm_keydown_e_uppercase_maps_to_trigger_right() {
        assert_eq!(
            map_keydown_str("E"),
            Some(InputEvent::TriggerPress(Trigger::Right))
        );
    }

    #[test]
    fn wasm_keydown_backspace() {
        assert_eq!(map_keydown_str("Backspace"), Some(InputEvent::Backspace));
    }

    #[test]
    fn wasm_keydown_f11_toggle_fullscreen() {
        assert_eq!(map_keydown_str("F11"), Some(InputEvent::ToggleFullscreen));
    }

    #[test]
    fn wasm_keydown_unknown_returns_none() {
        assert_eq!(map_keydown_str("a"), None);
        assert_eq!(map_keydown_str("Shift"), None);
        assert_eq!(map_keydown_str("Control"), None);
        assert_eq!(map_keydown_str("F3"), None);
    }

    // -- Key up tests --

    #[test]
    fn wasm_keyup_arrow_keys() {
        assert_eq!(
            map_keyup_str("ArrowUp"),
            Some(InputEvent::ButtonRelease(Button::Up))
        );
        assert_eq!(
            map_keyup_str("ArrowDown"),
            Some(InputEvent::ButtonRelease(Button::Down))
        );
        assert_eq!(
            map_keyup_str("ArrowLeft"),
            Some(InputEvent::ButtonRelease(Button::Left))
        );
        assert_eq!(
            map_keyup_str("ArrowRight"),
            Some(InputEvent::ButtonRelease(Button::Right))
        );
    }

    #[test]
    fn wasm_keyup_confirm_cancel() {
        assert_eq!(
            map_keyup_str("Enter"),
            Some(InputEvent::ButtonRelease(Button::Confirm))
        );
        assert_eq!(
            map_keyup_str("Escape"),
            Some(InputEvent::ButtonRelease(Button::Cancel))
        );
    }

    #[test]
    fn wasm_keyup_triggers() {
        assert_eq!(
            map_keyup_str("q"),
            Some(InputEvent::TriggerRelease(Trigger::Left))
        );
        assert_eq!(
            map_keyup_str("e"),
            Some(InputEvent::TriggerRelease(Trigger::Right))
        );
    }

    #[test]
    fn wasm_keyup_unknown_returns_none() {
        assert_eq!(map_keyup_str("Backspace"), None);
        assert_eq!(map_keyup_str("F11"), None);
        assert_eq!(map_keyup_str("a"), None);
    }

    #[test]
    fn wasm_keydown_keyup_symmetry() {
        let symmetric_keys = [
            "ArrowUp",
            "ArrowDown",
            "ArrowLeft",
            "ArrowRight",
            "Enter",
            "Escape",
            " ",
            // Tab is handled as Tab/ShiftTab (not symmetric press/release).
            "F1",
            "F2",
            "q",
            "e",
        ];
        for key in symmetric_keys {
            let down = map_keydown_str(key);
            let up = map_keyup_str(key);
            assert!(down.is_some(), "key {key:?} should map on key-down");
            assert!(up.is_some(), "key {key:?} should map on key-up");
            match (down.unwrap(), up.unwrap()) {
                (InputEvent::ButtonPress(a), InputEvent::ButtonRelease(b)) => {
                    assert_eq!(a, b, "key {key:?} press/release mismatch");
                },
                (InputEvent::TriggerPress(a), InputEvent::TriggerRelease(b)) => {
                    assert_eq!(a, b, "key {key:?} trigger press/release mismatch");
                },
                (d, u) => panic!("key {key:?}: unexpected pair ({d:?}, {u:?})"),
            }
        }
    }

    #[test]
    fn wasm_all_buttons_covered_in_keydown() {
        // Verify core Button variants are reachable via at least one key.
        // Note: Square has no keydown mapping (Tab now produces Tab/ShiftTab).
        let all_keys = [
            "ArrowUp",
            "ArrowDown",
            "ArrowLeft",
            "ArrowRight",
            "Enter",
            "Escape",
            " ",
            "F1",
            "F2",
        ];
        let mut found_buttons = std::collections::HashSet::new();
        for key in all_keys {
            if let Some(InputEvent::ButtonPress(btn)) = map_keydown_str(key) {
                found_buttons.insert(btn);
            }
        }
        assert!(found_buttons.contains(&Button::Up));
        assert!(found_buttons.contains(&Button::Down));
        assert!(found_buttons.contains(&Button::Left));
        assert!(found_buttons.contains(&Button::Right));
        assert!(found_buttons.contains(&Button::Confirm));
        assert!(found_buttons.contains(&Button::Cancel));
        assert!(found_buttons.contains(&Button::Triangle));
        assert!(found_buttons.contains(&Button::Start));
        assert!(found_buttons.contains(&Button::Select));
    }

    #[test]
    fn wasm_both_triggers_covered() {
        let mut found = std::collections::HashSet::new();
        for key in ["q", "Q", "e", "E"] {
            if let Some(InputEvent::TriggerPress(t)) = map_keydown_str(key) {
                found.insert(t);
            }
        }
        assert!(found.contains(&Trigger::Left));
        assert!(found.contains(&Trigger::Right));
    }

    #[test]
    fn wasm_case_insensitive_triggers() {
        // Both q/Q map to the same trigger, both e/E map to the same trigger.
        assert_eq!(map_keydown_str("q"), map_keydown_str("Q"));
        assert_eq!(map_keydown_str("e"), map_keydown_str("E"));
        assert_eq!(map_keyup_str("q"), map_keyup_str("Q"));
        assert_eq!(map_keyup_str("e"), map_keyup_str("E"));
    }

    // -- Raw Key mapping --

    #[test]
    fn dom_navigation_keys() {
        assert_eq!(key_from_dom("Delete", "Delete"), Some(Key::Delete));
        assert_eq!(key_from_dom("Home", "Home"), Some(Key::Home));
        assert_eq!(key_from_dom("End", "End"), Some(Key::End));
        assert_eq!(key_from_dom("PageUp", "PageUp"), Some(Key::PageUp));
        assert_eq!(key_from_dom("PageDown", "PageDown"), Some(Key::PageDown));
        assert_eq!(key_from_dom("Insert", "Insert"), Some(Key::Insert));
        assert_eq!(key_from_dom(" ", "Space"), Some(Key::Space));
        assert_eq!(key_from_dom("Enter", "NumpadEnter"), Some(Key::Enter));
    }

    #[test]
    fn dom_function_keys() {
        assert_eq!(key_from_dom("F1", "F1"), Some(Key::F(1)));
        assert_eq!(key_from_dom("F12", "F12"), Some(Key::F(12)));
        assert_eq!(key_from_dom("F13", "F13"), None);
        // A plain capital "F" is a letter, not a function key.
        assert_eq!(key_from_dom("F", "KeyF"), Some(Key::Char('f')));
    }

    #[test]
    fn dom_printable_keys() {
        assert_eq!(key_from_dom("S", "KeyS"), Some(Key::Char('s')));
        assert_eq!(key_from_dom("z", "KeyZ"), Some(Key::Char('z')));
        // Shift+1 reports "!" as key but Digit1 as code.
        assert_eq!(key_from_dom("!", "Digit1"), Some(Key::Char('1')));
        assert_eq!(key_from_dom("/", "Slash"), Some(Key::Char('/')));
        assert_eq!(key_from_dom("Shift", "ShiftLeft"), None);
        assert_eq!(key_from_dom("Unidentified", ""), None);
    }

    #[test]
    fn dom_modifiers() {
        assert_eq!(mods_from_dom(false, false, false, false), Modifiers::NONE);
        assert_eq!(
            mods_from_dom(true, true, false, true),
            Modifiers::SHIFT | Modifiers::CTRL | Modifiers::SUPER
        );
        assert_eq!(mods_from_dom(false, false, true, false), Modifiers::ALT);
    }

    #[test]
    fn keydown_events_order_key_twin_text() {
        assert_eq!(
            keydown_events("q", "KeyQ", Modifiers::NONE),
            vec![
                InputEvent::Key {
                    key: Key::Char('q'),
                    mods: Modifiers::NONE,
                },
                InputEvent::TriggerPress(Trigger::Left),
                InputEvent::TextInput('q'),
            ]
        );
        assert_eq!(
            keydown_events(" ", "Space", Modifiers::NONE),
            vec![
                InputEvent::Key {
                    key: Key::Space,
                    mods: Modifiers::NONE,
                },
                InputEvent::ButtonPress(Button::Triangle),
                InputEvent::TextInput(' '),
            ]
        );
    }

    #[test]
    fn keydown_events_shortcut_has_no_text() {
        assert_eq!(
            keydown_events("s", "KeyS", Modifiers::CTRL),
            vec![InputEvent::Key {
                key: Key::Char('s'),
                mods: Modifiers::CTRL,
            }]
        );
        assert_eq!(
            keydown_events("Tab", "Tab", Modifiers::SHIFT),
            vec![
                InputEvent::Key {
                    key: Key::Tab,
                    mods: Modifiers::SHIFT,
                },
                InputEvent::ShiftTab,
            ]
        );
    }

    #[test]
    fn prevent_default_rules() {
        assert!(should_prevent_default(Key::Space, Modifiers::NONE));
        assert!(should_prevent_default(Key::PageDown, Modifiers::NONE));
        assert!(should_prevent_default(Key::Char('s'), Modifiers::CTRL));
        assert!(!should_prevent_default(Key::Char('r'), Modifiers::CTRL));
        assert!(!should_prevent_default(Key::Char('a'), Modifiers::NONE));
        assert!(!should_prevent_default(Key::F(5), Modifiers::NONE));
        assert!(should_prevent_default(Key::F(10), Modifiers::NONE));
    }

    // -- Pointer --

    fn moved(x: i32, y: i32) -> InputEvent {
        InputEvent::CursorMove { x, y }
    }

    #[test]
    fn only_the_left_button_presses() {
        let mut p = PointerState::default();
        let press = InputEvent::PointerClick { x: 1, y: 2 };
        let release = InputEvent::PointerRelease { x: 3, y: 4 };
        // The right button asks for a menu as it goes down; the middle one
        // only moves the cursor.
        let menu = InputEvent::ContextClick { x: 1, y: 2 };
        assert_eq!(p.event(1, 2, 2, (1, 2)), [moved(1, 2), menu]);
        assert_eq!(p.event(1, -1, 2, (3, 4)), [moved(3, 4)]);
        assert_eq!(p.event(1, 2, 0, (1, 2)), [moved(1, 2)]);
        assert_eq!(p.event(1, 1, 4, (1, 2)), [moved(1, 2)]);
        assert_eq!(p.event(1, 1, 0, (1, 2)), [moved(1, 2)]);
        assert_eq!(p.event(1, 0, 1, (1, 2)), [moved(1, 2), press.clone()]);
        assert_eq!(p.event(1, -1, 1, (3, 4)), [moved(3, 4)]);
        // The right button joins the drag, the left one lets go first: only
        // a move says so.
        assert_eq!(p.event(1, 2, 3, (3, 4)), [moved(3, 4)]);
        assert_eq!(p.event(1, 0, 2, (3, 4)), [moved(3, 4), release]);
        assert_eq!(p.event(1, 2, 0, (3, 4)), [moved(3, 4)]);
        // Left pressed while the right is held: also only a move.
        assert_eq!(p.event(1, 0, 3, (1, 2)), [moved(1, 2), press]);
    }

    /// The button came up where the page could not see it (outside the
    /// window, over a native dialog): the next motion ends the drag.
    #[test]
    fn a_missed_release_is_made_up_for() {
        let mut p = PointerState::default();
        p.event(1, 0, 1, (1, 2));
        let release = InputEvent::PointerRelease { x: 9, y: 9 };
        assert_eq!(p.event(1, -1, 0, (9, 9)), [moved(9, 9), release]);
        // Dragging something in from outside the canvas is not a press.
        assert_eq!(p.event(1, -1, 1, (5, 5)), [moved(5, 5)]);
    }

    #[test]
    fn a_second_finger_changes_nothing() {
        let mut p = PointerState::default();
        p.event(1, 0, 1, (10, 10));
        assert!(p.event(2, 0, 1, (50, 50)).is_empty());
        assert!(p.event(2, 0, 0, (50, 50)).is_empty());
        assert_eq!(p.cancel(2), None);
        assert_eq!(p.event(1, 0, 0, (11, 10)).len(), 2);
    }

    #[test]
    fn a_cancelled_touch_ends_the_press() {
        let mut p = PointerState::default();
        p.event(1, 0, 1, (10, 10));
        assert_eq!(p.cancel(1), Some(InputEvent::FocusLost));
        // `lostpointercapture` follows every release and cancel.
        assert_eq!(p.cancel(1), None);
        assert_eq!(p.event(1, -1, 0, (11, 10)), [moved(11, 10)]);
    }

    #[test]
    fn a_held_finger_is_a_right_click() {
        let click = |x, y| InputEvent::PointerClick { x, y };
        let release = |x, y| InputEvent::PointerRelease { x, y };
        let mut l = LongPress::default();
        // A tap waits for the finger to lift, and lands where it began.
        assert_eq!(l.event(click(10, 10), 0.0, true), []);
        assert_eq!(l.event(moved(12, 9), 0.1, false), []);
        assert_eq!(l.poll(0.2), None);
        assert_eq!(
            l.event(release(12, 9), 0.2, false),
            [click(10, 10), release(10, 10)]
        );
        // Moving on makes it a drag from there.
        assert_eq!(l.event(click(10, 10), 1.0, true), []);
        assert_eq!(
            l.event(moved(20, 10), 1.1, false),
            [click(10, 10), moved(20, 10)]
        );
        assert_eq!(l.poll(9.0), None);
        assert_eq!(l.event(release(20, 10), 9.0, false), [release(20, 10)]);
        // Resting is a right click, and nothing of the touch is left over.
        assert_eq!(l.event(click(10, 10), 10.0, true), []);
        let menu = InputEvent::ContextClick { x: 10, y: 10 };
        assert_eq!(l.poll(10.6), Some(menu));
        assert_eq!(l.poll(10.7), None);
        assert_eq!(l.event(moved(40, 40), 10.8, false), []);
        assert_eq!(l.event(release(40, 40), 10.9, false), []);
        // Things without a menu, and mice, are pressed at once.
        assert_eq!(l.event(click(1, 1), 20.0, false), [click(1, 1)]);
        assert_eq!(l.poll(30.0), None);
        // A touch the browser takes away is no tap.
        l.event(click(10, 10), 40.0, true);
        l.event(InputEvent::FocusLost, 40.1, false);
        assert_eq!(l.poll(41.0), None);
    }

    /// What browsers report for the shell's shortcuts on other layouts.
    #[test]
    fn shortcuts_go_by_the_key_not_by_what_alt_types() {
        let ctrl_alt = Modifiers::CTRL | Modifiers::ALT;
        for (key, code, mods, want) in [
            ("Dead", "Backquote", Modifiers::ALT, Key::Char('`')),
            ("^", "Backquote", Modifiers::ALT, Key::Char('`')),
            ("\u{2211}", "KeyW", ctrl_alt, Key::Char('w')),
            ("\u{a0}", "Space", ctrl_alt, Key::Space),
        ] {
            let key = shortcut_key(key.to_string(), code, mods);
            let key = key_from_dom(&key, code).unwrap();
            assert_eq!(key, want);
            assert!(should_prevent_default(key, mods), "{code}");
        }
        // Typing is left alone.
        let typed = shortcut_key("\u{e4}".to_string(), "Quote", Modifiers::NONE);
        assert_eq!(typed, "\u{e4}");
    }

    #[test]
    fn wheel_notches_and_trackpads() {
        let mut w = WheelSteps::default();
        for notch in [100.0, 120.0, -100.0, 53.0] {
            assert_eq!(
                w.add(notch, WheelEvent::DOM_DELTA_PIXEL),
                notch.signum() as i32
            );
        }
        assert_eq!(w.add(3.0, WheelEvent::DOM_DELTA_LINE), 1);
        assert_eq!(w.add(-1.0, WheelEvent::DOM_DELTA_PAGE), -1);
        // A 200 px swipe in 4 px motions used to be 50 steps.
        let steps: i32 = (0..50).map(|_| w.add(4.0, 0)).sum();
        assert_eq!(steps, 5);
        assert_eq!(w.add(30.0, 0), 0);
        assert_eq!(w.add(-30.0, 0), 0, "turning round starts over");
        assert_eq!(w.add(-10.0, 0), -1);
        assert_eq!(w.add(0.0, 0), 0);
    }

    #[test]
    fn page_controls_keep_their_keys() {
        for tag in ["CANVAS", "BODY", "html"] {
            assert!(!is_page_control(tag), "{tag}");
        }
        for tag in ["SELECT", "BUTTON", "A", "INPUT"] {
            assert!(is_page_control(tag), "{tag}");
        }
    }

    #[test]
    fn soft_keyboard_text_becomes_typing() {
        let typed = |s: &str| s.chars().map(InputEvent::TextInput).collect::<Vec<_>>();
        assert_eq!(text_edit_events("  ", "  ls"), typed("ls"));
        assert_eq!(text_edit_events("  ls", "  l"), [InputEvent::Backspace]);
        // Autocorrect replaces the word.
        let mut want = vec![InputEvent::Backspace; 2];
        want.extend(typed("he "));
        assert_eq!(text_edit_events("teh", "the "), want);
        assert_eq!(text_edit_events("é", "é"), []);
    }
}
