//! The unsaved-changes prompt: New, Open, Exit and the window's close
//! button go through [`PaintApp::request_leave`], so a picture is never
//! dropped without asking.

use oasis_app_core::render::ellipsize;

use super::*;
use crate::layout::Rect;
use crate::render::{PaintColors, outline};

/// What replaces (or closes) the picture once its changes are dealt with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Leave {
    /// Close Paint.
    Exit,
    /// Start an empty canvas of this size.
    New(u32, u32),
    /// Show the File > Open picker.
    Open,
}

/// The prompt's answers, in button order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Choice {
    Save,
    Discard,
    Cancel,
}

pub(super) const CHOICES: [Choice; 3] = [Choice::Save, Choice::Discard, Choice::Cancel];

impl PaintApp {
    /// Do `what`, asking first when the picture has unsaved changes.
    pub(super) fn request_leave(&mut self, what: Leave) -> AppAction {
        if self.modified {
            self.leaving = Some(what);
            self.prompt_open = true;
            return AppAction::None;
        }
        self.leave(what)
    }

    fn leave(&mut self, what: Leave) -> AppAction {
        match what {
            Leave::Exit => return AppAction::Exit,
            Leave::New(w, h) => {
                self.new_canvas(w, h);
                self.status = Some("New canvas".to_string());
            },
            Leave::Open => self.begin_open(),
        }
        self.rebuild_display_lines();
        AppAction::None
    }

    /// Answer the prompt.
    pub(super) fn prompt_choose(&mut self, choice: Choice) -> AppAction {
        self.prompt_open = false;
        match choice {
            // `after_save` goes on once the host has written the file.
            Choice::Save => self.pending_io.push(PaintIo::Save),
            Choice::Discard => {
                if let Some(what) = self.leaving.take() {
                    self.modified = false;
                    return self.leave(what);
                }
            },
            Choice::Cancel => self.leaving = None,
        }
        AppAction::None
    }

    /// A save finished: carry on with what waited for it, or stay on the
    /// picture if it could not be written.
    pub(super) fn after_save(&mut self, saved: bool) {
        match self.leaving {
            _ if self.prompt_open => {},
            // Left set for `take_close_request`.
            Some(Leave::Exit) if saved => self.close_requested = true,
            Some(what) if saved => {
                self.leaving = None;
                self.leave(what);
            },
            _ => self.leaving = None,
        }
    }

    pub(super) fn prompt_button(&mut self, button: &Button, vfs: &dyn Vfs) -> AppAction {
        let action = match button {
            Button::Confirm => self.prompt_choose(Choice::Save),
            Button::Square => self.prompt_choose(Choice::Discard),
            Button::Cancel => self.prompt_choose(Choice::Cancel),
            _ => AppAction::None,
        };
        self.service_picker(vfs);
        action
    }

    /// Keys while the prompt is up; all are consumed except the ones whose
    /// gamepad twin answers (Enter, Esc).
    pub(super) fn prompt_key(
        &mut self,
        key: &Key,
        mods: Modifiers,
        vfs: &dyn Vfs,
    ) -> Option<AppAction> {
        let button = match key {
            _ if mods.has_command() => return Some(AppAction::None),
            Key::Enter | Key::Char('s' | 'S' | 'y' | 'Y') => Button::Confirm,
            Key::Char('d' | 'D' | 'n' | 'N') => Button::Square,
            Key::Escape | Key::Char('c' | 'C') => Button::Cancel,
            _ => return Some(AppAction::None),
        };
        Some(self.prompt_button(&button, vfs))
    }

    pub(super) fn draw_prompt(
        &self,
        l: &PaintLayout,
        backend: &mut dyn SdiBackend,
        at: &ActiveTheme,
        colors: &PaintColors,
    ) -> oasis_types::error::Result<()> {
        let p = l.prompt();
        backend.fill_rect(p.x, p.y, p.w, p.h, colors.picker_bg)?;
        outline(backend, p, colors.text)?;
        let name = self.file_label();
        let question = tr!("unsaved.question", name = name.trim_end_matches('*'));
        let room = p.w.saturating_sub(8);
        let font = at.font_hint;
        let texts = [
            (question.as_str(), 4, colors.text),
            (tr!("unsaved.hint"), 18, colors.dim_text),
        ];
        for (text, dy, color) in texts {
            let text = ellipsize(backend, text, font, room);
            backend.draw_text(&text, p.x + 4, p.y + dy, font, color)?;
        }
        let labels = [tr!("ui.save"), tr!("unsaved.discard"), tr!("ui.cancel")];
        for (i, label) in labels.into_iter().enumerate() {
            let r: Rect = l.prompt_button(i);
            // Save is what Enter / Confirm does: draw it as the default.
            let (bg, fg) = if i == 0 {
                (colors.picker_sel_bg, colors.picker_sel_text)
            } else {
                (colors.picker_bg, colors.text)
            };
            backend.fill_rect(r.x, r.y, r.w, r.h, bg)?;
            outline(backend, r, colors.frame)?;
            let label = ellipsize(backend, label, font, r.w.saturating_sub(4));
            let tw = backend.measure_text(&label, font);
            let tx = r.x + (r.w.saturating_sub(tw) / 2) as i32;
            backend.draw_text(&label, tx, r.y + 3, font, fg)?;
        }
        Ok(())
    }
}
