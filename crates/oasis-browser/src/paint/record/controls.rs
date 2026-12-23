//! Form controls: text inputs, checkboxes, radios, textareas, selects,
//! sliders and buttons. (Their backgrounds are recorded like those of any
//! box.)

use super::*;
use crate::forms::edit::{self, TextShape};
use crate::layout::box_model::BorderEdge;
use crate::paint::Editing;

const GRAY: Color = Color::rgb(118, 118, 118);
const PLACEHOLDER: Color = Color::rgb(130, 130, 130);
/// Selected text, over its background.
const SELECTION: Color = Color::rgba(51, 122, 220, 90);

/// A control at its place on the screen.
pub(super) struct Control<'a> {
    b: &'a LayoutBox,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    font_size: u16,
}

impl<'a> Control<'a> {
    pub fn new(b: &'a LayoutBox, x: i32, y: i32) -> Self {
        let content = &b.dimensions.content;
        let (w, h) = (content.width as i32, content.height as i32);
        Self {
            b,
            x,
            y,
            w,
            h,
            font_size: b.style.font_size as u16,
        }
    }

    /// Record the border: layout made it part of the content.
    fn border(&self, dl: &mut DisplayList) {
        let sides = BorderEdge::of(&self.b.style).map(|e| (e.width, e.style, e.color));
        let area = (self.x, self.y, self.w.max(0) as u32, self.h.max(0) as u32);
        record_sides(dl, area, sides, corners_of(self.b));
    }

    /// Where the text goes, on the screen.
    fn text_area(&self) -> (i32, i32, i32, i32) {
        let (x, y, w, h) = edit::text_area(&self.b.style, self.w, self.h);
        (self.x + x, self.y + y, w, h)
    }

    fn text(&self, dl: &mut DisplayList, text: String, x: i32, y: i32, color: Color) {
        if text.is_empty() {
            return;
        }
        dl.push(DisplayItem::DrawText {
            width: oasis_types::backend::bitmap_measure_text(&text, self.font_size),
            text,
            x,
            y,
            font_size: self.font_size,
            color,
            bold: false,
            italic: false,
            #[cfg(feature = "web-fonts")]
            web_font_id: None,
        });
    }

    fn caret(&self, dl: &mut DisplayList, x: i32, y: i32) {
        let style = &self.b.style;
        dl.push(DisplayItem::FillRect {
            x,
            y,
            w: 1,
            h: u32::from(self.font_size) + 2,
            color: style.caret_color.unwrap_or(style.color),
        });
    }

    /// The top of one line of text in the middle of the control.
    fn middle(&self) -> i32 {
        let (_, y, _, h) = self.text_area();
        y + (h - i32::from(self.font_size)) / 2
    }
}

fn fill(dl: &mut DisplayList, x: i32, y: i32, w: i32, h: i32, color: Color) {
    if w > 0 && h > 0 {
        let (w, h) = (w as u32, h as u32);
        dl.push(DisplayItem::FillRect { x, y, w, h, color });
    }
}

fn clipped(
    dl: &mut DisplayList,
    (x, y, w, h): (i32, i32, i32, i32),
    draw: impl FnOnce(&mut DisplayList),
) {
    let (w, h) = (w.max(0) as u32, h.max(0) as u32);
    dl.push(DisplayItem::PushClip { x, y, w, h });
    draw(dl);
    dl.push(DisplayItem::PopClip);
}

/// The part `lo..hi` of `editing`'s selection within `line`.
fn selected_part(editing: &Editing, line: (usize, usize)) -> Option<(usize, usize)> {
    let (lo, hi) = (
        editing.caret.min(editing.anchor),
        editing.caret.max(editing.anchor),
    );
    let (lo, hi) = (lo.max(line.0), hi.min(line.1));
    (lo < hi).then_some((lo, hi))
}

pub(super) fn record_text_input(
    c: &Control,
    dl: &mut DisplayList,
    value: &str,
    placeholder: &str,
    masked: bool,
    editing: Option<&Editing>,
) {
    c.border(dl);
    let shape = TextShape {
        font_size: c.font_size,
        masked,
    };
    let (x, _, w, _) = c.text_area();
    let y = c.middle();
    // (Room for the caret after the last character.)
    clipped(dl, (x, c.y, w + 1, c.h), |dl| {
        if value.is_empty() {
            c.text(dl, placeholder.to_string(), x, y, PLACEHOLDER);
            if editing.is_some() {
                c.caret(dl, x, y - 1);
            }
            return;
        }
        let x = x - editing.map_or(0, |e| e.scroll);
        let to = |i: usize| x + shape.width(value.get(..i).unwrap_or(value));
        if let Some((lo, hi)) = editing.and_then(|e| selected_part(e, (0, value.len()))) {
            let h = i32::from(c.font_size) + 2;
            fill(dl, to(lo), y - 1, to(hi) - to(lo), h, SELECTION);
        }
        let shown = if masked {
            edit::MASK.to_string().repeat(value.chars().count())
        } else {
            value.to_string()
        };
        c.text(dl, shown, x, y, c.b.style.color);
        if let Some(e) = editing {
            c.caret(dl, to(e.caret), y - 1);
        }
    });
}

pub(super) fn record_textarea(
    c: &Control,
    dl: &mut DisplayList,
    value: &str,
    placeholder: &str,
    editing: Option<&Editing>,
) {
    c.border(dl);
    let shape = TextShape::plain(c.font_size);
    let area = c.text_area();
    let (x, y, w, h) = area;
    let (text, color) = if value.is_empty() {
        (placeholder, PLACEHOLDER)
    } else {
        (value, c.b.style.color)
    };
    let y = y - editing.map_or(0, |e| e.scroll);
    let pitch = edit::line_height(c.font_size);
    let lines = shape.wrap(text, w);
    let caret_line = editing.map(|e| edit::line_of(&lines, e.caret));
    clipped(dl, (x, area.1, w + 1, h), |dl| {
        for (i, &line) in lines.iter().enumerate() {
            let top = y + i as i32 * pitch;
            if top + pitch <= area.1 {
                continue;
            }
            if top >= area.1 + h {
                break;
            }
            let to = |i: usize| x + shape.width(text.get(line.0..i).unwrap_or(""));
            if let Some((lo, hi)) = editing.and_then(|e| selected_part(e, line)) {
                fill(dl, to(lo), top, to(hi) - to(lo), pitch, SELECTION);
            }
            c.text(dl, text[line.0..line.1].to_string(), x, top + 1, color);
            if let Some(e) = editing.filter(|_| caret_line == Some(i)) {
                c.caret(dl, if value.is_empty() { x } else { to(e.caret) }, top);
            }
        }
    });
}

pub(super) fn record_select_box(c: &Control, dl: &mut DisplayList, label: &str) {
    c.border(dl);
    let (x, _, w, _) = c.text_area();
    let color = c.b.style.color;
    let room = (w - 11).max(0);
    clipped(dl, (x, c.y, room, c.h), |dl| {
        c.text(dl, label.to_string(), x, c.middle(), color);
    });
    // A triangle.
    let (left, top) = (x + w - 8, c.y + c.h / 2 - 2);
    for i in 0..4 {
        fill(dl, left + i, top + i, 7 - 2 * i, 1, color);
    }
}

pub(super) fn record_range(c: &Control, dl: &mut DisplayList, fraction: f32) {
    let accent = c.b.style.accent_color.unwrap_or(Color::rgb(0, 102, 204));
    let (track, thumb) = range_geometry(c.w, c.h);
    let at = (track as f32 * fraction) as i32;
    let middle = c.y + c.h / 2;
    let x = c.x + thumb / 2;
    fill(dl, x, middle - 2, track, 4, Color::rgb(200, 200, 200));
    fill(dl, x, middle - 2, at, 4, accent);
    if thumb > 0 {
        dl.push(DisplayItem::FillRoundedRect {
            x: c.x + at,
            y: middle - thumb / 2,
            w: thumb as u32,
            h: thumb as u32,
            radius: thumb as u16 / 2,
            color: accent,
        });
    }
}

/// How far the thumb of a slider goes, and how wide it is.
pub(crate) fn range_geometry(w: i32, h: i32) -> (i32, i32) {
    let thumb = h.min(12).min(w).max(0);
    ((w - thumb).max(0), thumb)
}

pub(super) fn record_checkbox(c: &Control, dl: &mut DisplayList, checked: bool) {
    let accent = c.b.style.accent_color.filter(|_| checked);
    // Filled with the accent colour when checked, like Blink does.
    fill(dl, c.x, c.y, c.w, c.h, accent.unwrap_or(GRAY));
    if accent.is_none() {
        fill(
            dl,
            c.x + 1,
            c.y + 1,
            c.w - 2,
            c.h - 2,
            Color::rgb(255, 255, 255),
        );
    }
    if !checked || c.w < 5 || c.h < 5 {
        return;
    }
    let ink = match accent {
        Some(_) => Color::rgb(255, 255, 255),
        None => Color::rgb(0, 0, 0),
    };
    // Down to a third of the width, then up to the other side.
    let size = c.w.min(c.h) - 5;
    let (x, bottom) = (c.x + (c.w - size) / 2, c.y + c.h - 3);
    let turn = size / 3;
    let thick = 1 + size / 8;
    for i in 0..size {
        let up = if i < turn { turn - i } else { i - turn };
        fill(dl, x + i, bottom - up - thick, 1, thick + 1, ink);
    }
}

pub(super) fn record_radio_button(c: &Control, dl: &mut DisplayList, checked: bool) {
    let mut disc = |inset: i32, color: Color| {
        let (w, h) = (c.w - 2 * inset, c.h - 2 * inset);
        if w > 0 && h > 0 {
            dl.push(DisplayItem::FillRoundedRect {
                x: c.x + inset,
                y: c.y + inset,
                w: w as u32,
                h: h as u32,
                radius: w.min(h) as u16 / 2,
                color,
            });
        }
    };
    disc(0, GRAY);
    disc(1, Color::rgb(255, 255, 255));
    if checked {
        let dot = c.b.style.accent_color.unwrap_or(Color::rgb(0, 0, 0));
        disc((c.w.min(c.h) / 4).max(2), dot);
    }
}

pub(super) fn record_submit_button(c: &Control, dl: &mut DisplayList, label: &str) {
    c.border(dl);
    let width = oasis_types::backend::bitmap_measure_text(label, c.font_size) as i32;
    let (x, _, w, _) = c.text_area();
    let x = x + (w - width) / 2;
    c.text(dl, label.to_string(), x, c.middle(), c.b.style.color);
}
