//! The unsaved-changes prompt: New, Open, Exit and the window's close
//! button go through [`PaintApp::request_leave`], so a picture is never
//! dropped without asking.

use oasis_app_core::unsaved_prompt::{UnsavedChoice, UnsavedColors, draw_unsaved_prompt};

use super::*;
use crate::render::PaintColors;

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
                self.status = Some(tr!("paint.new_canvas").to_string());
            },
            Leave::Open => self.begin_open(),
        }
        self.rebuild_display_lines();
        AppAction::None
    }

    /// Answer the prompt.
    pub(super) fn prompt_choose(&mut self, choice: UnsavedChoice) -> AppAction {
        self.prompt_open = false;
        match choice {
            // `after_save` goes on once the host has written the file.
            UnsavedChoice::Save => self.pending_io.push(PaintIo::Save),
            UnsavedChoice::Discard => {
                if let Some(what) = self.leaving.take() {
                    self.modified = false;
                    return self.leave(what);
                }
            },
            UnsavedChoice::Cancel => self.leaving = None,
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
        let action = match UnsavedChoice::for_button(button) {
            Some(choice) => self.prompt_choose(choice),
            None => AppAction::None,
        };
        self.service_picker(vfs);
        action
    }

    /// Keys while the prompt is up: all are consumed.
    pub(super) fn prompt_key(&mut self, key: &Key, mods: Modifiers, vfs: &dyn Vfs) -> AppAction {
        let action = match UnsavedChoice::for_key(key, mods) {
            Some(choice) => self.prompt_choose(choice),
            None => AppAction::None,
        };
        self.service_picker(vfs);
        action
    }

    pub(super) fn draw_prompt(
        &self,
        l: &PaintLayout,
        backend: &mut dyn SdiBackend,
        at: &ActiveTheme,
        colors: &PaintColors,
    ) -> oasis_types::error::Result<()> {
        let name = self.file_label();
        let colors = UnsavedColors {
            bg: colors.picker_bg,
            text: colors.text,
            dim_text: colors.dim_text,
            frame: colors.frame,
            default_bg: colors.picker_sel_bg,
            default_text: colors.picker_sel_text,
        };
        let name = name.trim_end_matches('*');
        draw_unsaved_prompt(backend, l.prompt_area(), name, at.font_hint, &colors)
    }
}
