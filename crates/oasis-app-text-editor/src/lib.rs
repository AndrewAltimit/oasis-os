//! Text editor application with modal editing, selection, clipboard,
//! grouped undo/redo, find/replace and Save As.
//!
//! `TextEditorApp` is a Notepad-style editor. Keyboard hosts drive it
//! through `App::handle_key` (Ctrl+N/S/Shift+S/Z/Y/X/C/V/A/F/H/G, arrows
//! with Shift selection, Ctrl word jumps, Home/End, PageUp/PageDown,
//! Delete) and dragging selects; gamepad hosts reach every feature through `handle_input`
//! (Normal / Insert / Find / Replace / prompt modes).

use oasis_app_core::unsaved_prompt::UnsavedChoice;
use oasis_app_core::{App, AppAction, AppRequest, ContentState, MAX_WHEEL_STEPS};
use oasis_i18n::{Locale, get_locale, tr};
use oasis_skin::ActiveTheme;
use oasis_types::backend::{InMemoryClipboard, SdiBackend};
use oasis_types::input::{Button, Key, Modifiers};
use oasis_ui::menu_bar::{Menu, MenuBar, MenuEntry, MenuHit, MenuKey};
use oasis_vfs::Vfs;

pub mod buffer;
mod cache;
pub mod colors;
mod editor;
pub mod highlight;
mod input;
mod render;

pub use buffer::{EditOperation, EditorBuffer, Pos};
pub use highlight::{FileType, detect_file_type};

use editor::UndoGroup;

/// Lines one mouse-wheel notch scrolls the editor view.
const WHEEL_LINES: usize = 3;

// ---------------------------------------------------------------
// EditorMode
// ---------------------------------------------------------------

/// Modal editing mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EditorMode {
    /// Viewing and cursor movement.
    Normal,
    /// Typing text.
    Insert,
    /// Find bar active (typing edits the query).
    Find,
    /// Find + replace bar active (Tab / Triangle switches field).
    Replace,
    /// "Go to line" prompt.
    GoToLine,
    /// "Save as" path prompt.
    SaveAs,
    /// Save confirmation pending.
    Saving,
    /// "Unsaved changes: Save / Discard / Cancel" prompt.
    ConfirmDiscard,
    /// "The file exists. Replace it?" prompt after Save As.
    ConfirmReplace,
}

/// A write waiting for the host's mutable VFS.
#[derive(Debug)]
pub(crate) struct PendingSave {
    path: String,
    data: String,
    /// Buffer generation and content hash of `data`.
    generation: u64,
    hash: u64,
    /// The user agreed to replace an existing file.
    replace: bool,
}

/// What to do once unsaved changes are resolved.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PendingClose {
    /// Close the editor.
    Exit,
    /// Start a new, empty document.
    New,
}

// ---------------------------------------------------------------
// TextEditorApp
// ---------------------------------------------------------------

/// Text editor application with modal editing and undo/redo.
#[derive(Debug)]
pub struct TextEditorApp {
    pub(crate) content: ContentState,
    /// Content-area size recorded by the last `App::layout` (click
    /// hit-testing).
    pub(crate) content_size: (u32, u32),
    pub(crate) buffer: EditorBuffer,
    pub(crate) mode: EditorMode,
    pub(crate) cursor_line: usize,
    /// Byte column, always on a character boundary.
    pub(crate) cursor_col: usize,
    /// Selection anchor; the selection spans anchor..cursor.
    pub(crate) anchor: Option<Pos>,
    /// Character column Up / Down / PageUp / PageDown aim for: kept across
    /// consecutive vertical moves so a short line in between does not pull
    /// the caret left for good (`None` after any other motion or edit).
    pub(crate) goal_col: Option<usize>,
    pub(crate) file_path: Option<String>,
    /// Line terminator the file was opened with (`"\r\n"` or `"\n"`);
    /// saves write it back unchanged.
    pub(crate) line_ending: &'static str,
    /// The file was not valid UTF-8 and was decoded lossily: saving it in
    /// place would replace the undecodable bytes with U+FFFD, so Save to
    /// that path is refused (Save As to another path is allowed).
    pub(crate) read_only: bool,
    pub(crate) modified: bool,
    /// `EditorBuffer::content_hash` of the text as last loaded or saved:
    /// undo / redo back to it clears `modified`.
    pub(crate) saved_hash: u64,
    pub(crate) status_message: Option<String>,
    pub(crate) find_query: String,
    /// The query was carried over from the last search when Find / Replace
    /// opened: like a pre-selected field, the first typed character
    /// replaces it (and Backspace clears it) instead of appending.
    pub(crate) query_primed: bool,
    pub(crate) replace_text: String,
    /// In Replace mode: typing goes to the replacement (vs. the query).
    pub(crate) replace_focus: bool,
    pub(crate) find_active: bool,
    /// Text of the Go-to-line / Save-as prompt.
    pub(crate) prompt_input: String,
    /// The file name in the Save-as prompt is the suggestion, selected:
    /// typing replaces it and Backspace clears it, the folder stays.
    pub(crate) name_primed: bool,
    pub(crate) undo_stack: Vec<UndoGroup>,
    pub(crate) redo_stack: Vec<UndoGroup>,
    /// Whether the newest undo group may still absorb typing.
    pub(crate) group_open: bool,
    pub(crate) clipboard: InMemoryClipboard,
    pub(crate) file_type: FileType,
    /// The clipboard holds a copy not yet written to the shared file.
    pub(crate) clipboard_dirty: bool,
    /// Find / Replace tell upper from lower case.
    pub(crate) match_case: bool,
    /// Show line numbers left of the text.
    pub(crate) line_numbers: bool,
    /// Where a held pointer press started selecting.
    pub(crate) drag_anchor: Option<Pos>,
    /// Queued write, flushed by `apply_vfs_ops`.
    pub(crate) pending_save: Option<PendingSave>,
    /// The write the "Replace it?" prompt is about.
    pub(crate) replace_save: Option<PendingSave>,
    /// Close / New waiting on the unsaved-changes prompt or a save.
    pub(crate) pending_close: Option<PendingClose>,
    /// Set once "Save & close" finished; every input hook returns Exit.
    pub(crate) close_requested: bool,
    /// Whether `close_requested` was already handed to the host via
    /// `App::take_close_request`.
    pub(crate) close_reported: bool,
    /// A printable key consumed by `handle_key`; its `TextInput` twin
    /// (which hosts still deliver) must not also type.
    pub(crate) swallow_text: Option<char>,
    /// Text lines that fit the viewport of the last `App::layout` /
    /// fullscreen render (0 = not laid out yet).
    pub(crate) viewport_lines: usize,
    /// Row height of that viewport (0 = not laid out yet).
    pub(crate) viewport_line_h: i32,
    /// Top menu bar widget (File / Edit / View / Help) with drop-downs.
    pub(crate) menu: MenuBar,
    /// The language the menus are in.
    menu_locale: Locale,
    /// Glyph advances of the last draw, for click hit-testing.
    pub(crate) advances: std::cell::RefCell<render::Advances>,
}

/// Build the default Text-Editor menu.
fn default_menu_bar() -> MenuBar {
    MenuBar::new(vec![
        Menu::new(
            tr!("menu.file"),
            vec![
                MenuEntry::action(tr!("ui.new"), "file.new").with_shortcut("Ctrl+N"),
                MenuEntry::action(tr!("ui.save"), "file.save").with_shortcut("Ctrl+S"),
                MenuEntry::action(format!("{}…", tr!("ui.save_as")), "file.save_as")
                    .with_shortcut("Ctrl+Shift+S"),
                MenuEntry::Separator,
                MenuEntry::action(tr!("ui.exit"), "file.exit").with_shortcut("Esc"),
            ],
        ),
        Menu::new(
            tr!("menu.edit"),
            vec![
                MenuEntry::action(tr!("ui.undo"), "edit.undo").with_shortcut("Ctrl+Z"),
                MenuEntry::action(tr!("ui.redo"), "edit.redo").with_shortcut("Ctrl+Y"),
                MenuEntry::Separator,
                MenuEntry::action(tr!("ui.cut"), "edit.cut").with_shortcut("Ctrl+X"),
                MenuEntry::action(tr!("ui.copy"), "edit.copy").with_shortcut("Ctrl+C"),
                MenuEntry::action(tr!("ui.paste"), "edit.paste").with_shortcut("Ctrl+V"),
                MenuEntry::action(tr!("ui.select_all"), "edit.select_all").with_shortcut("Ctrl+A"),
                MenuEntry::Separator,
                MenuEntry::action(format!("{}…", tr!("ui.find")), "edit.find")
                    .with_shortcut("Ctrl+F"),
                MenuEntry::action(tr!("editor.find_next"), "edit.find_next").with_shortcut("F3"),
                MenuEntry::action(tr!("editor.match_case"), "edit.match_case")
                    .with_shortcut("Alt+C"),
                MenuEntry::action(format!("{}…", tr!("ui.replace")), "edit.replace")
                    .with_shortcut("Ctrl+H"),
                MenuEntry::action(format!("{}…", tr!("editor.goto")), "edit.goto")
                    .with_shortcut("Ctrl+G"),
            ],
        ),
        Menu::new(
            tr!("menu.view"),
            vec![MenuEntry::action(
                tr!("editor.line_numbers"),
                "view.line_numbers",
            )],
        ),
        Menu::new(
            tr!("menu.help"),
            vec![MenuEntry::action(tr!("ui.about"), "help.about")],
        ),
    ])
}

impl TextEditorApp {
    fn with_state(content: ContentState, buffer: EditorBuffer, path: Option<&str>) -> Self {
        let saved_hash = buffer.content_hash();
        let mut editor = Self {
            content,
            content_size: (0, 0),
            buffer,
            mode: EditorMode::Normal,
            cursor_line: 0,
            cursor_col: 0,
            anchor: None,
            goal_col: None,
            file_path: path.map(String::from),
            line_ending: "\n",
            read_only: false,
            modified: false,
            saved_hash,
            status_message: None,
            find_query: String::new(),
            query_primed: false,
            replace_text: String::new(),
            replace_focus: false,
            find_active: false,
            prompt_input: String::new(),
            name_primed: false,
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
            group_open: false,
            clipboard: InMemoryClipboard::new(),
            file_type: path.map_or(FileType::Plain, detect_file_type),
            clipboard_dirty: false,
            match_case: false,
            line_numbers: false,
            drag_anchor: None,
            pending_save: None,
            replace_save: None,
            pending_close: None,
            close_requested: false,
            close_reported: false,
            swallow_text: None,
            viewport_lines: 0,
            viewport_line_h: 0,
            advances: std::cell::RefCell::default(),
            menu: default_menu_bar(),
            menu_locale: get_locale(),
        };
        editor.rebuild_display_lines();
        editor
    }

    /// Create a new empty text editor.
    pub fn new(path: &str) -> Self {
        let content = ContentState::new("Text Editor", path);
        Self::with_state(content, EditorBuffer::new(), None)
    }

    /// Open a file from the VFS. If the file doesn't exist or can't be
    /// read, returns an editor with a status message rather than panicking.
    pub fn open_from_vfs(path: &str, vfs: &dyn Vfs) -> Self {
        match vfs.read(path) {
            Ok(bytes) => match String::from_utf8(bytes) {
                Ok(text) => Self::open_file(path, &text),
                Err(e) => {
                    let text = String::from_utf8_lossy(e.as_bytes()).into_owned();
                    let mut editor = Self::open_file(path, &text);
                    editor.read_only = true;
                    editor.status_message = Some(tr!("editor.not_utf8").into());
                    editor.rebuild_display_lines();
                    editor
                },
            },
            Err(e) => {
                let mut editor = Self::new("/apps/editor");
                editor.status_message = Some(tr!("editor.could_not_read", path = path, reason = e));
                editor.rebuild_display_lines();
                editor
            },
        }
    }

    /// Open a file with the given content.
    pub fn open_file(path: &str, content: &str) -> Self {
        let file_name = path.rsplit('/').next().unwrap_or(path);
        let title = format!("Text Editor - {file_name}");
        let cs = ContentState::new(&title, "/apps/editor");
        let mut editor = Self::with_state(cs, EditorBuffer::from_text(content), Some(path));
        // Keep CRLF files CRLF: the buffer stores bare lines, and saving
        // re-joins them with the ending the file was opened with.
        if content.contains("\r\n") {
            editor.line_ending = "\r\n";
        }
        editor
    }

    /// Execute a menu action by its registered id string. Returns an
    /// `AppAction` so the host can act on exit requests.
    pub(crate) fn run_menu_action(&mut self, id: &str) -> AppAction {
        match id {
            "file.new" => return self.request_close(PendingClose::New),
            "file.save" => self.save(),
            "file.save_as" => self.enter_mode(EditorMode::SaveAs),
            "file.exit" => return self.request_close(PendingClose::Exit),
            "edit.undo" => self.undo(),
            "edit.redo" => self.redo(),
            "edit.cut" => {
                self.cut();
            },
            "edit.copy" => {
                self.copy();
            },
            "edit.paste" => {
                self.paste();
            },
            "edit.select_all" => self.select_all(),
            "edit.find" => self.enter_mode(EditorMode::Find),
            "edit.find_next" => {
                self.find_next();
            },
            "edit.replace" => self.enter_mode(EditorMode::Replace),
            "edit.goto" => self.enter_mode(EditorMode::GoToLine),
            "edit.match_case" => self.toggle_match_case(),
            "view.line_numbers" => self.line_numbers = !self.line_numbers,
            "help.about" => {
                self.status_message = Some(tr!("editor.about").into());
                self.rebuild_display_lines();
            },
            _ => {},
        }
        AppAction::None
    }
}

impl TextEditorApp {
    /// A yes / no style prompt is up: the text cannot be clicked into.
    fn prompt_is_modal(&self) -> bool {
        matches!(
            self.mode,
            EditorMode::ConfirmDiscard | EditorMode::ConfirmReplace
        )
    }

    /// Buffer position nearest to content-local `(lx, ly)`: measured with
    /// the advances the backend reported while drawing (there is no backend
    /// here; the bitmap font's before the first draw) under the same
    /// horizontal scroll `draw_notepad` applies.
    fn pos_at(&self, lx: i32, ly: i32) -> Pos {
        let cw = self.content_size.0;
        let line_h = match self.viewport_line_h {
            0 => 14,
            h => h,
        };
        let relative_y = ly - render::NP_MENU_H as i32 - render::NP_PAD_TOP;
        let clicked_line = (relative_y / line_h).max(0) as usize;
        let target_line =
            (self.content.scroll + clicked_line).min(self.buffer.line_count().saturating_sub(1));
        let advances = self.advances.borrow();
        let measure = |s: &str| advances.width(s);
        let caret_line = self.buffer.get_line(self.cursor_line).unwrap_or("");
        let caret_px = measure(&caret_line[..caret_line.floor_char_boundary(self.cursor_col)]);
        let gutter = self.gutter_width(advances.advance('0'));
        let x = (lx - render::NP_PAD_LEFT - gutter as i32).max(0) as u32
            + render::h_scroll(caret_px, cw.saturating_sub(gutter));
        let line_text = self.buffer.get_line(target_line).unwrap_or("");
        let mut target_col = line_text.len();
        let mut acc = 0u32;
        for (i, c) in line_text.char_indices() {
            let adv = advances.advance(c);
            // Nearest boundary: past a glyph's midpoint means after it.
            if x < acc + adv / 2 {
                target_col = i;
                break;
            }
            acc += adv;
        }
        (target_line, target_col)
    }
}

// ---------------------------------------------------------------
// App trait implementation
// ---------------------------------------------------------------

impl App for TextEditorApp {
    fn title(&self) -> &str {
        &self.content.title
    }

    fn path(&self) -> &str {
        &self.content.app_path
    }

    fn handle_input(&mut self, button: &Button, vfs: &dyn Vfs) -> AppAction {
        // An open drop-down takes every button.
        if self.menu.is_open() {
            self.read_shared_clipboard(vfs);
        }
        match self.menu.handle_button(button, self.content_size.0) {
            MenuKey::Ignored => self.handle_button(button),
            MenuKey::Handled => AppAction::None,
            MenuKey::Activate(id) => self.run_menu_action(&id),
        }
    }

    fn handle_key(&mut self, key: &Key, mods: Modifiers, vfs: &dyn Vfs) -> Option<AppAction> {
        self.swallow_text = None;
        // Ctrl+V, or Edit > Paste from the keyboard.
        if self.menu.is_open() || (mods.has_command() && matches!(key, Key::Char('v' | 'V'))) {
            self.read_shared_clipboard(vfs);
        }
        let result = self.handle_key_impl(key, mods);
        if result.is_some() && !mods.has_command() {
            // The host still delivers the key's TextInput after a consumed
            // printable key (e.g. "s" in the unsaved-changes prompt).
            self.swallow_text = match key {
                Key::Char(c) => Some(*c),
                Key::Space => Some(' '),
                _ => None,
            };
        }
        result
    }

    fn handle_text_input(&mut self, ch: char) {
        if let Some(swallow) = self.swallow_text.take()
            && swallow.eq_ignore_ascii_case(&ch)
        {
            return;
        }
        // Typing while a drop-down is open cancels it rather than
        // inserting a glyph behind the menu.
        if self.menu.is_open() {
            self.menu.close();
            return;
        }
        // Non-printable control characters (Enter, Tab, etc. that
        // already come through as ButtonPress / Key events) are filtered
        // out so they don't produce spurious glyphs in the buffer.
        if ch.is_control() {
            return;
        }
        self.handle_text_impl(ch);
    }

    fn has_unsaved_changes(&self) -> bool {
        self.modified
    }

    fn on_close_requested(&mut self, _vfs: &dyn Vfs) -> AppAction {
        // Same as Cancel at top level: unsaved changes raise the prompt.
        self.menu.close();
        self.request_close(PendingClose::Exit)
    }

    fn accepts_text(&self) -> bool {
        // Typing is accepted in every mode (Normal auto-enters Insert), so
        // printable keys must never double as Triangle/trigger shortcuts.
        true
    }

    fn may_paste(&self) -> bool {
        self.menu.is_open()
    }

    fn handle_backspace(&mut self) {
        // Like typing: an open drop-down is closed, not edited behind.
        if self.menu.is_open() {
            self.menu.close();
            return;
        }
        self.handle_backspace_impl();
    }

    fn layout(&mut self, cw: u32, ch: u32, at: &ActiveTheme) {
        if self.menu_locale != get_locale() {
            self.menu = default_menu_bar();
            self.menu_locale = get_locale();
        }
        self.content_size = (cw, ch);
        self.menu.set_room(ch.saturating_sub(render::NP_MENU_H));
        let (lines, line_h) = render::notepad_viewport(ch, at);
        self.viewport_lines = lines.max(1);
        self.viewport_line_h = line_h;
    }

    /// The wheel scrolls the view three lines per notch without moving
    /// the caret (the next caret move scrolls it back into view).
    fn handle_scroll(&mut self, delta: i32, _vfs: &dyn Vfs) -> bool {
        let max_scroll = self
            .buffer
            .line_count()
            .saturating_sub(self.page_lines().max(1));
        let step = delta.unsigned_abs().min(MAX_WHEEL_STEPS) as usize * WHEEL_LINES;
        let scroll = if delta < 0 {
            self.content.scroll.saturating_sub(step)
        } else {
            self.content.scroll.saturating_add(step).min(max_scroll)
        };
        let changed = scroll != self.content.scroll;
        self.content.scroll = scroll;
        changed
    }

    fn handle_click(&mut self, lx: i32, ly: i32, vfs: &dyn Vfs) -> AppAction {
        self.drag_anchor = None;
        if self.menu.is_open() {
            self.read_shared_clipboard(vfs);
        }
        if self.close_requested {
            return AppAction::Exit;
        }
        let (cw, ch) = self.content_size;
        // Layout constants — must mirror `draw_notepad`: the menu bar sits
        // at the very top of the content area (no inner title bar — the WM
        // titlebar shows the app title), text area below it, status strip
        // at the bottom.
        let menu_h = 18i32;
        let menu_y = 0i32;
        let area_top = menu_h;
        let status_h = 18i32;
        let area_bottom = ch as i32 - status_h;

        // Route first through the menu-bar widget: clicks on labels
        // toggle the drop-down, clicks on drop-down items dispatch an
        // action, anything else just closes an open drop-down.
        let hit = self.menu.hit_test(lx, ly, 0, menu_y, cw, menu_h as u32);
        match hit {
            MenuHit::Label(i) => {
                if self.menu.open == Some(i) {
                    self.menu.close();
                } else {
                    self.menu.open = Some(i);
                    self.menu.hovered_item = None;
                }
                return AppAction::None;
            },
            MenuHit::Item { id } => {
                self.menu.close();
                return self.run_menu_action(&id);
            },
            MenuHit::NoOp => {
                // Click landed on a separator / disabled item — keep
                // the drop-down open.
                return AppAction::None;
            },
            MenuHit::Outside => {
                // If a drop-down was open, close it now and don't
                // also move the caret — avoids the user accidentally
                // typing where the menu just was.
                if self.menu.is_open() {
                    self.menu.close();
                    return AppAction::None;
                }
            },
        }

        if self.mode == EditorMode::ConfirmDiscard {
            return match UnsavedChoice::at(render::prompt_area(0, 0, cw, ch), lx, ly) {
                Some(choice) => self.answer_unsaved(choice),
                None => AppAction::None,
            };
        }

        // Clicks in the title / menu-bar / status strips outside the
        // menu labels are ignored, as are clicks while a prompt is up.
        if ly < area_top || ly >= area_bottom || self.prompt_is_modal() {
            return AppAction::None;
        }

        let target = self.pos_at(lx, ly);
        if matches!(self.mode, EditorMode::Normal | EditorMode::Saving) {
            self.mode = EditorMode::Insert;
        }
        self.move_to(target, false);
        self.drag_anchor = Some(target);
        AppAction::None
    }

    /// Dragging selects from where the button went down; past the top or
    /// bottom edge the view scrolls along.
    fn handle_drag(&mut self, lx: i32, ly: i32, _vfs: &dyn Vfs) -> bool {
        let Some(anchor) = self.drag_anchor else {
            return false;
        };
        if self.prompt_is_modal() {
            self.drag_anchor = None;
            return false;
        }
        let (scroll, page) = (self.content.scroll, self.page_lines());
        let mut pos = self.pos_at(lx, ly);
        if ly < render::NP_MENU_H as i32 {
            pos.0 = scroll.saturating_sub(1);
        } else {
            pos.0 = pos.0.min(scroll + page);
        }
        if pos == self.cursor() {
            return false;
        }
        self.move_to(pos, false);
        self.anchor = Some(anchor);
        self.rebuild_display_lines();
        true
    }

    fn handle_drag_end(&mut self, _vfs: &dyn Vfs) -> bool {
        self.drag_anchor = None;
        false
    }

    fn draw_windowed(
        &self,
        cx: i32,
        cy: i32,
        cw: u32,
        ch: u32,
        backend: &mut dyn SdiBackend,
        at: &ActiveTheme,
    ) -> oasis_types::error::Result<()> {
        // Windows-Notepad-style GUI: menu bar, text area, status bar.
        // The (shared with `draw_highlighted`) syntax-highlighting
        // pipeline is used for known file types; plain files render
        // with a single foreground colour.
        self.draw_notepad(cx, cy, cw, ch, backend, at)
    }

    fn drain_requests(&mut self, out: &mut Vec<AppRequest>) {
        out.append(&mut self.content.requests);
    }

    fn apply_vfs_ops(&mut self, vfs: &mut dyn Vfs) -> bool {
        self.publish_clipboard(vfs);
        self.flush_save(vfs)
    }

    fn take_close_request(&mut self) -> bool {
        // "Save & close" completes in `apply_vfs_ops`; the host polls this
        // right after, so the editor closes the same frame the file is
        // written instead of waiting for the next input event.
        self.close_requested && !std::mem::replace(&mut self.close_reported, true)
    }

    fn lines(&self) -> &[String] {
        &self.content.lines
    }

    fn viewing_file(&self) -> Option<&str> {
        self.file_path.as_deref()
    }
}

// ---------------------------------------------------------------
// Tests
// ---------------------------------------------------------------

#[cfg(test)]
mod tests;
