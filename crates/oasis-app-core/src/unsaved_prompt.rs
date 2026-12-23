//! The "Save changes to X?" panel editors show before they drop a document:
//! a question, a key hint and Save / Discard / Cancel buttons, laid over the
//! middle of the document. The app keeps the state (whether it is up and
//! what waits for the answer); drawing and hit-testing share one geometry.

use oasis_i18n::{hint, tr};
use oasis_types::backend::{Color, SdiBackend};
use oasis_types::error::Result;
use oasis_types::input::{Button, Key, Modifiers};

use crate::render::{ellipsize, fit_hint};

const PROMPT_W: u32 = 316;
const PROMPT_H: u32 = 58;
const BUTTON_H: u32 = 18;
const PAD: u32 = 4;

/// `(x, y, w, h)`.
type Rect = (i32, i32, u32, u32);

/// An answer to the prompt.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnsavedChoice {
    /// Save, then go on.
    Save,
    /// Go on without saving.
    Discard,
    /// Stay with the document.
    Cancel,
}

/// The answers in button order.
const CHOICES: [UnsavedChoice; 3] = [
    UnsavedChoice::Save,
    UnsavedChoice::Discard,
    UnsavedChoice::Cancel,
];

impl UnsavedChoice {
    /// The answer a gamepad button gives.
    #[must_use]
    pub fn for_button(button: &Button) -> Option<Self> {
        match button {
            Button::Confirm => Some(Self::Save),
            Button::Square => Some(Self::Discard),
            Button::Cancel => Some(Self::Cancel),
            _ => None,
        }
    }

    /// The answer a key gives.
    #[must_use]
    pub fn for_key(key: &Key, mods: Modifiers) -> Option<Self> {
        match key {
            _ if mods.has_command() => None,
            Key::Enter | Key::Char('s' | 'S' | 'y' | 'Y') => Some(Self::Save),
            Key::Char('d' | 'D' | 'n' | 'N') => Some(Self::Discard),
            Key::Escape | Key::Char('c' | 'C') => Some(Self::Cancel),
            _ => None,
        }
    }

    /// The answer whose button is at `(x, y)` when the prompt lies over
    /// `area`.
    #[must_use]
    pub fn at(area: Rect, x: i32, y: i32) -> Option<Self> {
        CHOICES.into_iter().find(|c| {
            let (bx, by, bw, bh) = c.button_rect(area);
            x >= bx && y >= by && x < bx + bw as i32 && y < by + bh as i32
        })
    }

    /// Rect of this answer's button.
    #[must_use]
    pub fn button_rect(self, area: Rect) -> Rect {
        let (x, y, w, _) = panel(area);
        let step = w / CHOICES.len() as u32;
        (
            x + (self as u32 * step + PAD) as i32,
            y + (PROMPT_H - BUTTON_H - PAD) as i32,
            step.saturating_sub(2 * PAD).max(1),
            BUTTON_H,
        )
    }

    fn label(self) -> &'static str {
        match self {
            Self::Save => tr!("ui.save"),
            Self::Discard => tr!("unsaved.discard"),
            Self::Cancel => tr!("ui.cancel"),
        }
    }
}

/// Colors of the prompt.
#[derive(Debug, Clone, Copy)]
pub struct UnsavedColors {
    /// Panel and button fill.
    pub bg: Color,
    /// Question, button labels and panel outline.
    pub text: Color,
    /// Key hint.
    pub dim_text: Color,
    /// Button outlines.
    pub frame: Color,
    /// Fill of Save, the default answer.
    pub default_bg: Color,
    /// Label of Save.
    pub default_text: Color,
}

/// The panel, centred over `area`.
fn panel((x, y, w, h): Rect) -> Rect {
    let pw = w.saturating_sub(2 * PAD).clamp(1, PROMPT_W);
    (
        x + (w.saturating_sub(pw) / 2) as i32,
        y + (h.saturating_sub(PROMPT_H) / 2) as i32,
        pw,
        PROMPT_H,
    )
}

fn outline(b: &mut dyn SdiBackend, (x, y, w, h): Rect, color: Color) -> Result<()> {
    b.fill_rect(x, y, w, 1, color)?;
    b.fill_rect(x, y + h as i32 - 1, w, 1, color)?;
    b.fill_rect(x, y, 1, h, color)?;
    b.fill_rect(x + w as i32 - 1, y, 1, h, color)
}

/// Draw the prompt about the document `name` over `area`.
pub fn draw_unsaved_prompt(
    backend: &mut dyn SdiBackend,
    area: Rect,
    name: &str,
    font: u16,
    colors: &UnsavedColors,
) -> Result<()> {
    let p @ (px, py, pw, ph) = panel(area);
    backend.fill_rect(px, py, pw, ph, colors.bg)?;
    outline(backend, p, colors.text)?;
    let question = tr!("unsaved.question", name = name);
    let texts = [
        (question.as_str(), 4, colors.text),
        (hint!("unsaved.hint"), 18, colors.dim_text),
    ];
    for (text, dy, color) in texts {
        let text = fit_hint(backend, text, font, pw.saturating_sub(8));
        backend.draw_text(&text, px + 4, py + dy, font, color)?;
    }
    for choice in CHOICES {
        let r @ (x, y, w, h) = choice.button_rect(area);
        // Save is what Enter / Confirm does: draw it as the default.
        let (bg, fg) = if choice == UnsavedChoice::Save {
            (colors.default_bg, colors.default_text)
        } else {
            (colors.bg, colors.text)
        };
        backend.fill_rect(x, y, w, h, bg)?;
        outline(backend, r, colors.frame)?;
        let label = ellipsize(backend, choice.label(), font, w.saturating_sub(4));
        let tx = x + (w.saturating_sub(backend.measure_text(&label, font)) / 2) as i32;
        backend.draw_text(&label, tx, y + 3, font, fg)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn buttons_are_where_they_are_drawn_and_do_not_overlap() {
        for area in [(10, 20, 300, 150), (0, 0, 120, 60)] {
            for choice in CHOICES {
                let (x, y, w, h) = choice.button_rect(area);
                let mid = (x + w as i32 / 2, y + h as i32 / 2);
                assert_eq!(UnsavedChoice::at(area, mid.0, mid.1), Some(choice));
                assert!(x >= area.0 && x + w as i32 <= area.0 + area.2 as i32);
            }
        }
    }
}
