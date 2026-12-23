//! Input handling and menu-action dispatch for the File Manager app.
//!
//! All [`FileManagerApp`] methods that translate a user gesture (button
//! press or menu pick) into state changes live here. Side-effect-free
//! data lookups are imported from [`crate::model`]; rendering is in
//! [`crate::view`].

use oasis_app_core::AppAction;
use oasis_app_core::file_viewer::{app_for_file, join_path, parent_dir, view_generic_file};
use oasis_i18n::{Locale, get_locale, hint, tr};
use oasis_types::input::{Button, Key, Modifiers};
use oasis_ui::menu_bar::{Menu, MenuEntry, MenuKey};
use oasis_vfs::Vfs;

use crate::model::{
    Clipboard, Dialog, EntryKind, FileOp, NamePurpose, NavTarget, SortKey, ViewMode,
};
use crate::ops::{MAX_NAME_LEN, apply_file_op, batch_message, file_name, split_ext, validate_name};
use crate::state::FileManagerApp;

/// What the menus show: language and active options (`None` = not built).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct MenuSignature(Option<(Locale, ViewMode, SortKey, bool, bool)>);

impl MenuSignature {
    pub(crate) fn of(app: &FileManagerApp) -> Self {
        let p = app.active();
        Self(Some((
            get_locale(),
            app.view_mode,
            p.sort,
            p.reversed,
            !p.filter.is_empty(),
        )))
    }
}

/// Build the menus. Active options carry a `*`.
pub(crate) fn menus(signature: &MenuSignature) -> Vec<Menu> {
    let Some((_, view, sort, reversed, filtered)) = signature.0 else {
        return Vec::new();
    };
    let action = |key: &str, id: &str, shortcut: &str| {
        MenuEntry::action(tr!(key), id).with_shortcut(shortcut)
    };
    let option = |label: &str, id: &str, on: bool| {
        let entry = MenuEntry::action(label, id);
        if on { entry.with_shortcut("*") } else { entry }
    };
    let sort_option = |key: SortKey, id: &str| option(key.label(), id, sort == key);
    vec![
        Menu::new(
            tr!("menu.file"),
            vec![
                action("menu.edit", "file.edit", "F4"),
                MenuEntry::Separator,
                action("ui.close", "file.close", "Esc"),
            ],
        ),
        Menu::new(
            tr!("menu.edit"),
            vec![
                action("files.new_folder", "edit.mkdir", "Ctrl+Shift+N"),
                action("files.rename", "edit.rename", "F2"),
                action("ui.delete", "edit.delete", "Del"),
                MenuEntry::Separator,
                action("files.mark", "edit.mark", "Space"),
                action("ui.select_all", "edit.mark_all", "Ctrl+A"),
                MenuEntry::Separator,
                action("ui.cut", "edit.cut", "Ctrl+X"),
                action("ui.copy", "edit.copy", "Ctrl+C"),
                action("ui.paste", "edit.paste", "Ctrl+V"),
            ],
        ),
        Menu::new(
            tr!("menu.view"),
            vec![
                option(tr!("files.grid"), "view.grid", view == ViewMode::Explorer),
                option(tr!("files.list"), "view.list", view == ViewMode::Dual),
                MenuEntry::Separator,
                sort_option(SortKey::Name, "view.by_name"),
                sort_option(SortKey::Size, "view.by_size"),
                sort_option(SortKey::Type, "view.by_type"),
                option(tr!("files.reverse"), "view.reverse", reversed),
                MenuEntry::Separator,
                action(
                    "files.filter",
                    "view.filter",
                    if filtered { "*" } else { "Ctrl+F" },
                ),
            ],
        ),
    ]
}

impl FileManagerApp {
    /// Queue navigation/open for the entry at `abs_idx` of the active panel.
    /// Used by click activation; the vfs work happens in
    /// `apply_pending_navigation`.
    pub(crate) fn activate_index(&mut self, abs_idx: usize) -> AppAction {
        let p = self.active();
        let Some(entry) = p.entry(abs_idx) else {
            return AppAction::None;
        };
        let file_path = join_path(&p.browse_dir, &entry.name);
        match entry.kind {
            EntryKind::ParentDir => {
                self.pending_navigation = Some(NavTarget::Folder(parent_dir(&p.browse_dir)));
                return AppAction::None;
            },
            EntryKind::Dir => {
                self.pending_navigation = Some(NavTarget::Folder(file_path));
                return AppAction::None;
            },
            EntryKind::File => {},
        }
        // Typed files open in their app, exactly like Confirm does; only
        // unknown types fall back to the built-in viewer.
        if let Some(app_title) = app_for_file(&file_path) {
            return AppAction::LaunchAppWithFile {
                app_title: app_title.to_string(),
                file_path,
            };
        }
        self.pending_navigation = Some(NavTarget::File(file_path));
        AppAction::None
    }

    /// Dispatch a menu-bar action by id.
    pub(crate) fn run_menu_action(&mut self, id: &str) -> AppAction {
        match id {
            "view.grid" => self.set_view_mode(ViewMode::Explorer),
            "view.list" => self.set_view_mode(ViewMode::Dual),
            "view.by_name" => self.set_sort(SortKey::Name),
            "view.by_size" => self.set_sort(SortKey::Size),
            "view.by_type" => self.set_sort(SortKey::Type),
            "view.reverse" => {
                let p = self.active_mut();
                p.reversed = !p.reversed;
                self.relist = true;
            },
            "view.filter" => self.begin_filter(),
            "edit.mark" => self.mark_selected(),
            "edit.mark_all" => self.active_mut().toggle_mark_all(),
            "edit.mkdir" => self.begin_new_folder(),
            "edit.rename" => self.begin_rename(),
            "edit.cut" => self.clipboard_set(true),
            "edit.copy" => self.clipboard_set(false),
            "edit.paste" => self.paste(),
            "edit.delete" => self.request_delete(),
            "file.edit" => return self.edit_selected(),
            "file.close" => return AppAction::Exit,
            _ => {},
        }
        AppAction::None
    }

    /// Order the active panel by `key`.
    pub(crate) fn set_sort(&mut self, key: SortKey) {
        self.active_mut().sort = key;
        self.relist = true;
    }

    /// Mark or unmark the selected entry and step to the next one.
    pub(crate) fn mark_selected(&mut self) {
        let (step, page) = self.scroll_step_page();
        let p = self.active_mut();
        let idx = p.scroll + p.cursor;
        p.toggle_mark(idx);
        if idx + 1 < p.lines.len() {
            p.reveal(idx + 1, step, page);
        }
    }

    /// Open the prompt for the active panel's filter.
    pub(crate) fn begin_filter(&mut self) {
        self.status = None;
        let text = self.active().filter.clone();
        self.begin_name_entry(NamePurpose::Filter, text);
    }

    /// Square: open the menus at the entry operations, so a gamepad
    /// reaches everything the mouse does.
    pub(crate) fn open_menu(&mut self) {
        let w = self.content_size.0;
        self.menu.handle_key(Key::F(10), w);
        self.menu.handle_key(Key::Right, w);
    }

    /// Gamepad input while a menu is open.
    pub(crate) fn handle_menu_button(&mut self, button: &Button) -> AppAction {
        match self.menu.handle_button(button, self.content_size.0) {
            MenuKey::Activate(id) => self.run_menu_action(&id),
            _ => AppAction::None,
        }
    }

    /// Handle input in dual-panel mode (no file viewer open).
    pub(crate) fn handle_dual_panel_input(&mut self, button: &Button, vfs: &dyn Vfs) -> AppAction {
        match button {
            Button::Left | Button::Right => {
                self.active_panel = 1 - self.active_panel;
                self.content.browse_dir = Some(self.panels[self.active_panel].browse_dir.clone());
                AppAction::None
            },
            Button::Up => {
                self.panels[self.active_panel].navigate_up();
                AppAction::None
            },
            Button::Down => {
                self.panels[self.active_panel].navigate_down(self.dual_visible_rows.max(1));
                AppAction::None
            },
            Button::Confirm => {
                let p = &mut self.panels[self.active_panel];
                let file_name = p
                    .selected_entry()
                    .filter(|e| e.kind == EntryKind::File)
                    .map(|e| e.name.clone());
                if let Some(file_name) = file_name {
                    let file_path = join_path(&p.browse_dir, &file_name);
                    if let Some(app_title) = app_for_file(&file_path) {
                        return AppAction::LaunchAppWithFile {
                            app_title: app_title.to_string(),
                            file_path,
                        };
                    }
                    self.open_file(vfs, &file_path);
                } else {
                    p.enter_selected(vfs);
                    self.content.browse_dir = Some(p.browse_dir.clone());
                }
                AppAction::None
            },
            Button::Cancel => {
                let p = &self.panels[self.active_panel];
                if p.browse_dir == "/" {
                    AppAction::Exit
                } else {
                    self.panels[self.active_panel].enter_selected_parent(vfs);
                    self.content.browse_dir =
                        Some(self.panels[self.active_panel].browse_dir.clone());
                    AppAction::None
                }
            },
            Button::Triangle => {
                // Delete the marked / selected entries (after a Yes/No confirmation).
                self.request_delete();
                AppAction::None
            },
            Button::Square => {
                self.open_menu();
                AppAction::None
            },
            Button::Start => {
                self.copy_or_paste();
                AppAction::None
            },
            _ => AppAction::None,
        }
    }

    /// Move the active panel's cursor by `delta` tiles in the Explorer grid,
    /// keeping the scrolled-into-view invariant intact.
    pub(crate) fn explorer_move_cursor(&mut self, delta: isize) {
        let cols = self.explorer_cols.max(1);
        let rows = self.explorer_visible_rows.max(1);
        let p = self.active_mut();
        let total = p.lines.len();
        if total == 0 {
            return;
        }
        let abs = (p.scroll + p.cursor) as isize + delta;
        if abs < 0 || abs >= total as isize {
            return;
        }
        // `reveal` keeps `scroll` row-aligned and `cursor` in range even
        // when the scroll came from the dual view (one line per step).
        p.reveal(abs as usize, cols, cols * rows);
    }

    /// Handle input in Explorer (single-pane icon grid) mode.
    pub(crate) fn handle_explorer_input(&mut self, button: &Button, vfs: &dyn Vfs) -> AppAction {
        let cols = self.explorer_cols.max(1) as isize;
        match button {
            Button::Left => {
                self.explorer_move_cursor(-1);
                AppAction::None
            },
            Button::Right => {
                self.explorer_move_cursor(1);
                AppAction::None
            },
            Button::Up => {
                self.explorer_move_cursor(-cols);
                AppAction::None
            },
            Button::Down => {
                self.explorer_move_cursor(cols);
                AppAction::None
            },
            Button::Confirm => {
                let p = self.active_mut();
                let file_name = p
                    .selected_entry()
                    .filter(|e| e.kind == EntryKind::File)
                    .map(|e| e.name.clone());
                if let Some(file_name) = file_name {
                    let file_path = join_path(&p.browse_dir, &file_name);
                    if let Some(app_title) = app_for_file(&file_path) {
                        return AppAction::LaunchAppWithFile {
                            app_title: app_title.to_string(),
                            file_path,
                        };
                    }
                    self.open_file(vfs, &file_path);
                } else {
                    p.enter_selected(vfs);
                    self.content.browse_dir = Some(p.browse_dir.clone());
                }
                AppAction::None
            },
            Button::Cancel => {
                let p = self.active();
                if p.browse_dir == "/" {
                    AppAction::Exit
                } else {
                    self.active_mut().enter_selected_parent(vfs);
                    self.content.browse_dir = Some(self.active().browse_dir.clone());
                    AppAction::None
                }
            },
            Button::Triangle => {
                // Delete the marked / selected entries (after a Yes/No confirmation).
                self.request_delete();
                AppAction::None
            },
            Button::Square => {
                self.open_menu();
                AppAction::None
            },
            Button::Start => {
                self.copy_or_paste();
                AppAction::None
            },
            _ => AppAction::None,
        }
    }

    /// Handle input when viewing a file.
    pub(crate) fn handle_file_viewer_input(
        &mut self,
        button: &Button,
        _vfs: &dyn Vfs,
    ) -> AppAction {
        match button {
            Button::Cancel => {
                self.content.viewing_file = None;
                self.content.scroll = 0;
                self.content.cursor = 0;
                let p = &self.panels[self.active_panel];
                self.content.browse_dir = Some(p.browse_dir.clone());
                self.content.lines = p.lines.clone();
                AppAction::None
            },
            Button::Up => {
                self.content.navigate_up();
                AppAction::None
            },
            Button::Down => {
                self.content.navigate_down();
                AppAction::None
            },
            _ => AppAction::None,
        }
    }

    /// Open a file in the viewer.
    pub fn open_file(&mut self, vfs: &dyn Vfs, path: &str) {
        if !vfs.exists(path) {
            return;
        }
        self.content.viewing_file = Some(path.to_string());
        self.content.scroll = 0;
        self.content.cursor = 0;

        let data = match vfs.read(path) {
            Ok(d) => d,
            Err(e) => {
                self.content.lines = vec![
                    format!("Error reading file: {e}"),
                    hint!("ui.hint_back").to_string(),
                ];
                return;
            },
        };

        self.content.lines = view_generic_file(path, &data);
    }
}

// ---------------------------------------------------------------
// File operations: dialogs, clipboard, keyboard shortcuts
// ---------------------------------------------------------------

impl FileManagerApp {
    /// Open the delete confirmation for the marked entries, or for the
    /// selected one.
    pub(crate) fn request_delete(&mut self) {
        self.status = None;
        let paths = self.active().target_paths();
        if !paths.is_empty() {
            self.dialog = Some(Dialog::ConfirmDelete { paths });
        }
    }

    /// Open the name prompt for a new folder in the active directory.
    pub(crate) fn begin_new_folder(&mut self) {
        self.status = None;
        let dir = self.active().browse_dir.clone();
        self.begin_name_entry(NamePurpose::NewFolder { dir }, "new_folder".to_string());
    }

    /// Open the name prompt pre-filled with the selected entry's name.
    pub(crate) fn begin_rename(&mut self) {
        self.status = None;
        if let Some(from) = self.active().selected_path() {
            let text = file_name(&from).to_string();
            self.begin_name_entry(NamePurpose::Rename { from }, text);
        }
    }

    /// Prompt for a name, suggesting `text`. The suggestion is selected
    /// (a file's up to its extension), so typing replaces it.
    fn begin_name_entry(&mut self, purpose: NamePurpose, text: String) {
        let keep = match &purpose {
            NamePurpose::Rename { .. } => {
                let folder = self
                    .active()
                    .selected_entry()
                    .is_some_and(|e| e.kind == EntryKind::Dir);
                if folder { 0 } else { split_ext(&text).1.len() }
            },
            NamePurpose::NewFolder { .. } | NamePurpose::Filter => 0,
        };
        self.name_caret = text.len() - keep;
        self.name_selected = self.name_caret > 0;
        self.dialog = Some(Dialog::NameEntry { purpose, text });
    }

    /// Put the marked entries, or the selected one, on the clipboard (Cut
    /// when `cut`).
    pub(crate) fn clipboard_set(&mut self, cut: bool) {
        let paths = self.active().target_paths();
        let name = match paths.as_slice() {
            [] => return,
            [path] => file_name(path).to_string(),
            _ => tr!("files.n_items", n = paths.len()),
        };
        self.say(if cut {
            tr!("files.clip_cut", name = name)
        } else {
            tr!("files.clip_copied", name = name)
        });
        self.active_mut().marked.clear();
        self.clipboard = Some(Clipboard { paths, cut });
    }

    /// Paste the clipboard entries into the active panel's directory.
    /// A Cut clipboard is consumed (the entries move); Copy can be pasted
    /// repeatedly.
    pub(crate) fn paste(&mut self) {
        let Some(clip) = self.clipboard.clone() else {
            self.fail(tr!("files.clip_empty").to_string());
            return;
        };
        let dir = self.active().browse_dir.clone();
        if clip.cut {
            self.clipboard = None;
        }
        self.pending_ops.extend(clip.paths.into_iter().map(|from| {
            let to_dir = dir.clone();
            if clip.cut {
                FileOp::Move { from, to_dir }
            } else {
                FileOp::Copy { from, to_dir }
            }
        }));
    }

    /// Gamepad shortcut (Start): copy the selection when the clipboard is
    /// empty, otherwise paste it. Keeps clipboard use reachable on hosts
    /// without a keyboard.
    pub(crate) fn copy_or_paste(&mut self) {
        if self.clipboard.is_some() {
            self.paste();
        } else {
            self.clipboard_set(false);
        }
    }

    /// Close the open dialog without doing anything.
    pub(crate) fn cancel_dialog(&mut self) {
        self.dialog = None;
    }

    /// Accept the open dialog: queue the delete / mkdir / rename. An
    /// invalid name keeps the prompt open and reports why in `status`.
    pub(crate) fn commit_dialog(&mut self) {
        let Some(dialog) = self.dialog.take() else {
            return;
        };
        match dialog {
            Dialog::ConfirmDelete { paths } => {
                self.pending_ops
                    .extend(paths.into_iter().map(FileOp::Delete));
            },
            Dialog::NameEntry {
                purpose: NamePurpose::Filter,
                text,
            } => {
                self.active_mut().filter = text.trim().to_string();
                self.relist = true;
            },
            Dialog::NameEntry { purpose, text } => {
                let name = match validate_name(&text) {
                    Ok(name) => name.to_string(),
                    Err(msg) => {
                        self.fail(msg);
                        self.dialog = Some(Dialog::NameEntry { purpose, text });
                        return;
                    },
                };
                match purpose {
                    NamePurpose::Filter => {},
                    NamePurpose::NewFolder { dir } => {
                        self.pending_ops.push(FileOp::Mkdir(join_path(&dir, &name)));
                    },
                    NamePurpose::Rename { from } => {
                        let to = join_path(&parent_dir(&from), &name);
                        if to != from {
                            self.pending_ops.push(FileOp::Rename { from, to });
                        }
                    },
                }
            },
        }
    }

    /// Gamepad input while a dialog is open: Confirm accepts, Cancel
    /// dismisses, everything else is swallowed.
    pub(crate) fn handle_dialog_input(&mut self, button: &Button) -> AppAction {
        match button {
            Button::Confirm => self.commit_dialog(),
            Button::Cancel => self.cancel_dialog(),
            _ => {},
        }
        AppAction::None
    }

    /// Keyboard shortcuts. See `App::handle_key`.
    pub(crate) fn handle_fm_key(&mut self, key: &Key, mods: Modifiers) -> Option<AppAction> {
        if self.content.viewing_file.is_some() {
            return None;
        }
        self.swallow_text = None;
        // F10 opens the menu bar; an open menu takes every key.
        if self.dialog.is_none() {
            let action = match self.menu.handle_key(*key, self.content_size.0) {
                MenuKey::Ignored => None,
                MenuKey::Handled => Some(AppAction::None),
                MenuKey::Activate(id) => Some(self.run_menu_action(&id)),
            };
            if action.is_some() && !mods.has_command() {
                // Its `TextInput` follows (Space activating New Folder).
                self.swallow_text = match key {
                    Key::Char(c) => Some(*c),
                    Key::Space => Some(' '),
                    _ => None,
                };
            }
            if action.is_some() {
                return action;
            }
        }
        if let Some(dialog) = &self.dialog {
            let is_confirm = matches!(dialog, Dialog::ConfirmDelete { .. });
            match key {
                Key::Enter => self.commit_dialog(),
                Key::Escape => self.cancel_dialog(),
                Key::Char('y' | 'Y') if is_confirm => self.commit_dialog(),
                Key::Char('n' | 'N') if is_confirm => self.cancel_dialog(),
                // Plain typing reaches the name field via handle_text_input,
                // and Backspace via its handle_backspace twin -- swallowing
                // it here made the field impossible to edit from a keyboard.
                Key::Char(_) | Key::Space if !is_confirm && !mods.has_command() => return None,
                Key::Backspace if !is_confirm => return None,
                Key::Left | Key::Right | Key::Home | Key::End | Key::Delete if !is_confirm => {
                    self.edit_name(key);
                },
                _ => {},
            }
            // Swallow everything else so the gamepad twin (e.g. an arrow's
            // d-pad press) can't act on the listing behind the dialog.
            return Some(AppAction::None);
        }
        if mods.only(Modifiers::CTRL) || mods.only(Modifiers::SUPER) {
            match key {
                Key::Char('c' | 'C') => self.clipboard_set(false),
                Key::Char('x' | 'X') => self.clipboard_set(true),
                Key::Char('v' | 'V') => self.paste(),
                Key::Char('a' | 'A') => self.active_mut().toggle_mark_all(),
                Key::Char('f' | 'F') => self.begin_filter(),
                _ => return None,
            }
            return Some(AppAction::None);
        }
        if mods.only(Modifiers::CTRL | Modifiers::SHIFT) && matches!(key, Key::Char('n' | 'N')) {
            self.begin_new_folder();
            return Some(AppAction::None);
        }
        if !mods.has_command() && self.move_key(key, mods.shift()) {
            return Some(AppAction::None);
        }
        match key {
            Key::Char(c) if !mods.has_command() && self.select_starting_with(*c) => {},
            Key::F(4) => return Some(self.edit_selected()),
            Key::Delete => self.request_delete(),
            Key::F(2) => self.begin_rename(),
            Key::Space if !mods.has_command() => {
                self.status = None;
                self.mark_selected();
            },
            Key::Backspace if !mods.has_command() => {
                let p = self.active();
                if p.browse_dir != "/" {
                    let up = parent_dir(&p.browse_dir);
                    self.pending_navigation = Some(NavTarget::Folder(up));
                }
            },
            _ => return None,
        }
        Some(AppAction::None)
    }

    /// Delete the selected part of the name. Returns whether there was one.
    fn delete_name_selection(&mut self) -> bool {
        let Some(Dialog::NameEntry { text, .. }) = &mut self.dialog else {
            return false;
        };
        if !std::mem::take(&mut self.name_selected) {
            return false;
        }
        text.drain(..text.floor_char_boundary(self.name_caret));
        self.name_caret = 0;
        true
    }

    /// Type a character into the name field (name entry only).
    pub(crate) fn dialog_type_char(&mut self, ch: char) {
        if ch.is_control() {
            return;
        }
        self.delete_name_selection();
        if let Some(Dialog::NameEntry { text, .. }) = &mut self.dialog
            && text.chars().count() < MAX_NAME_LEN
        {
            let at = text.floor_char_boundary(self.name_caret);
            text.insert(at, ch);
            self.name_caret = at + ch.len_utf8();
        }
    }

    /// Delete the character before the caret, or the selection.
    pub(crate) fn dialog_backspace(&mut self) {
        if self.delete_name_selection() {
            return;
        }
        if let Some(Dialog::NameEntry { text, .. }) = &mut self.dialog {
            let at = text.floor_char_boundary(self.name_caret);
            if let Some(ch) = text[..at].chars().next_back() {
                self.name_caret = at - ch.len_utf8();
                text.remove(self.name_caret);
            }
        }
    }

    /// Caret keys and Delete in the name field.
    fn edit_name(&mut self, key: &Key) {
        if *key == Key::Delete && self.delete_name_selection() {
            return;
        }
        let Some(Dialog::NameEntry { text, .. }) = &mut self.dialog else {
            return;
        };
        let at = text.floor_char_boundary(self.name_caret);
        let selected = std::mem::take(&mut self.name_selected);
        self.name_caret = match key {
            // From a selection the arrows go to its ends.
            Key::Left if selected => 0,
            Key::Right if selected => at,
            Key::Left => at - text[..at].chars().next_back().map_or(0, char::len_utf8),
            Key::Right => at + text[at..].chars().next().map_or(0, char::len_utf8),
            Key::Home => 0,
            Key::End => text.len(),
            _ => {
                if at < text.len() {
                    text.remove(at);
                }
                at
            },
        };
    }

    /// Select entry `idx` of the active panel. With `extend` (Shift held)
    /// everything from where the range started to `idx` is marked.
    fn select_entry(&mut self, idx: usize, extend: bool) {
        self.status = None;
        let (step, page) = self.scroll_step_page();
        let p = self.active_mut();
        let Some(last) = p.lines.len().checked_sub(1) else {
            return;
        };
        let (from, idx) = (p.scroll + p.cursor, idx.min(last));
        p.reveal(idx, step, page);
        if !extend {
            self.mark_anchor = None;
            return;
        }
        let anchor = *self.mark_anchor.get_or_insert(from);
        self.active_mut()
            .mark_range(anchor.min(idx), anchor.max(idx));
    }

    /// Home / End / Page Up / Page Down, and arrows with Shift.
    fn move_key(&mut self, key: &Key, extend: bool) -> bool {
        let (step, page) = self.scroll_step_page();
        let explorer = self.view_mode == ViewMode::Explorer;
        let p = self.active();
        let at = p.scroll + p.cursor;
        let last = p.lines.len().saturating_sub(1);
        let to = match key {
            Key::Home => 0,
            Key::End => last,
            // A full page of tiles keeps the column.
            Key::PageUp => at.checked_sub(page).unwrap_or(at % step),
            Key::PageDown => (at + page).min(last),
            Key::Up if extend => at.checked_sub(step).unwrap_or(at),
            Key::Down if extend => {
                if at + step <= last {
                    at + step
                } else {
                    at
                }
            },
            Key::Left if extend && explorer => at.saturating_sub(1),
            Key::Right if extend && explorer => at + 1,
            _ => return false,
        };
        self.select_entry(to, extend);
        true
    }

    /// Select the next entry whose name starts with `ch`, wrapping.
    fn select_starting_with(&mut self, ch: char) -> bool {
        let p = self.active();
        let (at, n) = (p.scroll + p.cursor, p.lines.len());
        let starts = |idx: &usize| {
            p.entry(*idx).is_some_and(|e| {
                let first = e.name.chars().next();
                e.kind != EntryKind::ParentDir
                    && first.is_some_and(|c| c.to_lowercase().eq(ch.to_lowercase()))
            })
        };
        let found = (1..=n).map(|d| (at + d) % n).find(starts);
        if let Some(idx) = found {
            self.select_entry(idx, false);
        }
        found.is_some()
    }

    /// Edit the selected file: pictures Paint can save in Paint, anything
    /// else as text.
    fn edit_selected(&mut self) -> AppAction {
        let p = self.active();
        let Some(entry) = p.selected_entry().filter(|e| e.kind == EntryKind::File) else {
            return AppAction::None;
        };
        let picture = split_ext(&entry.name).1.eq_ignore_ascii_case(".bmp");
        AppAction::LaunchAppWithFile {
            app_title: if picture { "Paint" } else { "Text Editor" }.to_string(),
            file_path: join_path(&p.browse_dir, &entry.name),
        }
    }

    /// List the active panel again after its order or filter changed,
    /// keeping the selected entry selected.
    pub(crate) fn apply_relist(&mut self, vfs: &dyn Vfs) {
        if !std::mem::take(&mut self.relist) {
            return;
        }
        let (step, page) = self.scroll_step_page();
        let p = self.active_mut();
        let selected = p.selected_entry().map(|e| e.name.clone());
        p.refresh(vfs);
        let at = |name: String| {
            p.entries
                .iter()
                .position(|e| e.as_ref().is_some_and(|e| e.name == name))
        };
        let idx = selected.and_then(at).unwrap_or(0);
        p.scroll = 0;
        p.reveal(idx, step, page);
        self.last_click_tile = None;
    }

    /// Apply every queued [`FileOp`], then re-list both panels so the
    /// result shows up immediately. Returns `true` if anything ran.
    pub(crate) fn apply_pending_ops(&mut self, vfs: &mut dyn Vfs) -> bool {
        if self.pending_ops.is_empty() {
            return false;
        }
        let ops = std::mem::take(&mut self.pending_ops);
        let mut done: Vec<String> = Vec::new();
        let mut errors: Vec<String> = Vec::new();
        for op in &ops {
            match apply_file_op(vfs, op) {
                Ok(msg) if msg.is_empty() => {},
                Ok(msg) => done.push(msg),
                Err(e) => errors.push(e),
            }
        }
        // A failure is what the user has to know about, however many of
        // the other items went well.
        match (errors.len(), errors.pop(), done.len(), done.pop()) {
            (1, Some(msg), ..) => self.fail(tr!("files.error", msg = msg)),
            (n, Some(msg), ..) => self.fail(tr!("files.error_more", msg = msg, n = n)),
            (_, None, 1, Some(msg)) => self.say(msg),
            (_, None, n, Some(_)) => self.say(batch_message(&ops[0], n)),
            _ => {},
        }
        for panel in &mut self.panels {
            // A panel whose directory vanished (deleted / moved) falls
            // back to the nearest surviving ancestor.
            let mut dir = panel.browse_dir.clone();
            while dir != "/" && !vfs.exists(&dir) {
                dir = parent_dir(&dir);
            }
            if dir == panel.browse_dir {
                panel.refresh(vfs);
            } else {
                panel.navigate_to(&dir, vfs);
            }
        }
        self.content.browse_dir = Some(self.active().browse_dir.clone());
        true
    }
}
