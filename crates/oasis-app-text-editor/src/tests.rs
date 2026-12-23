//! Text Editor unit tests (editing, undo, menus, clicks, save / open).

use super::EditorBuffer;
use super::EditorMode;
use super::TextEditorApp;
use oasis_app_core::App;
use oasis_app_core::AppAction;
use oasis_app_core::testing::click_at;
use oasis_skin::ActiveTheme;
use oasis_types::backend::Color;
use oasis_types::input::Button;
use oasis_vfs::MemoryVfs;

fn make_vfs() -> MemoryVfs {
    MemoryVfs::new()
}

/// Plain character input through the `handle_text_input` path
/// must reach the buffer — this was the core "only Enter types"
/// bug. Typing in Normal mode also auto-drops into Insert mode.
#[test]
fn text_input_inserts_chars_and_enters_insert_mode() {
    let mut app = TextEditorApp::new("/apps/editor");
    assert_eq!(app.mode, EditorMode::Normal);
    app.handle_text_input('h');
    app.handle_text_input('i');
    assert_eq!(app.mode, EditorMode::Insert);
    assert_eq!(app.buffer.get_line(0), Some("hi"));
    assert_eq!(app.cursor_col, 2);
}

/// Control characters (Tab, newline, etc.) must not produce
/// stray glyphs in the buffer — they're handled through the
/// ButtonPress path.
#[test]
fn text_input_ignores_control_chars() {
    let mut app = TextEditorApp::new("/apps/editor");
    app.handle_text_input('\n');
    app.handle_text_input('\t');
    assert_eq!(app.buffer.get_line(0), Some(""));
}

/// Backspace via the text-input channel must delete the last
/// character, matching Notepad behaviour when a user presses
/// backspace after typing.
#[test]
fn backspace_deletes_in_insert_mode() {
    let mut app = TextEditorApp::new("/apps/editor");
    app.handle_text_input('a');
    app.handle_text_input('b');
    app.handle_text_input('c');
    app.handle_backspace();
    assert_eq!(app.buffer.get_line(0), Some("ab"));
}

/// Clicking inside the text area places the caret at the
/// clicked position and switches to Insert mode so the next
/// keystroke types there.
#[test]
fn click_in_text_area_places_cursor_and_enters_insert() {
    let mut app = TextEditorApp::open_file("/test.txt", "hello world");
    // Click roughly at column 6 in the first line. Area top is
    // menu_h = 18 (menu bar sits at the top of the content area),
    // so ly = 18 + 6 (pad) + 2 puts us on line 0.
    let action = click_at(
        &mut app,
        8 + 6 * 7,
        26,
        400,
        300,
        &oasis_vfs::MemoryVfs::new(),
    );
    assert_eq!(action, AppAction::None);
    assert_eq!(app.mode, EditorMode::Insert);
    assert_eq!(app.cursor_line, 0);
    assert!(app.cursor_col > 0 && app.cursor_col <= 11);
}

/// Clicking on a menu label opens that menu's drop-down. Clicking
/// the same label again closes it.
#[test]
fn click_on_menu_label_toggles_dropdown() {
    let mut app = TextEditorApp::new("/apps/editor");
    assert!(!app.menu.is_open());
    // "File" label at x=6, menu strip y=0..18 so ly=8 hits it.
    let _ = click_at(&mut app, 10, 8, 400, 300, &oasis_vfs::MemoryVfs::new());
    assert_eq!(app.menu.open, Some(0), "File dropdown should be open");
    // Clicking File again toggles it closed.
    let _ = click_at(&mut app, 10, 8, 400, 300, &oasis_vfs::MemoryVfs::new());
    assert!(!app.menu.is_open(), "second click should close");
}

/// Clicking a File > Save item runs the save action, closes the
/// menu, and writes the file on the next `apply_vfs_ops`.
#[test]
fn click_file_save_item_emits_vfs_write() {
    use oasis_vfs::Vfs;
    let mut vfs = make_vfs();
    vfs.mkdir("/tmp").expect("mkdir");
    let mut app = TextEditorApp::open_file("/tmp/notes.txt", "hello");
    // Open the File menu.
    let _ = click_at(&mut app, 10, 8, 400, 300, &oasis_vfs::MemoryVfs::new());
    assert!(app.menu.is_open());
    // File dropdown starts just below the menu bar (y=18) with
    // 4px padding, so first item row is y=22..42. New, then
    // Save is the second entry (y=42..62).
    let action = click_at(&mut app, 20, 46, 400, 300, &oasis_vfs::MemoryVfs::new());
    assert_eq!(action, AppAction::None);
    assert!(!app.menu.is_open(), "menu should close after dispatch");
    assert!(app.apply_vfs_ops(&mut vfs), "save must be applied");
    assert_eq!(vfs.read("/tmp/notes.txt").expect("written"), b"hello");
}

/// Clicking File > Exit returns `AppAction::Exit` so the host
/// closes the editor window.
#[test]
fn click_file_exit_item_returns_exit() {
    let mut app = TextEditorApp::new("/apps/editor");
    let _ = click_at(&mut app, 10, 8, 400, 300, &oasis_vfs::MemoryVfs::new());
    // Exit is the 5th entry (New, Save, Save As, Separator, Exit):
    // y=22+20+20+20+6 = 88 is the exit row.
    let action = click_at(&mut app, 20, 92, 400, 300, &oasis_vfs::MemoryVfs::new());
    assert_eq!(action, AppAction::Exit);
}

/// When a drop-down is open, a plain key press closes it rather
/// than typing through to the buffer.
#[test]
fn key_closes_open_dropdown() {
    let vfs = make_vfs();
    let mut app = TextEditorApp::new("/apps/editor");
    app.menu.open = Some(0);
    app.handle_input(&Button::Cancel, &vfs);
    assert!(!app.menu.is_open());
}

// -- EditorBuffer tests --

#[test]
fn buffer_new_has_one_empty_line() {
    let buf = EditorBuffer::new();
    assert_eq!(buf.line_count(), 1);
    assert_eq!(buf.get_line(0), Some(""));
}

#[test]
fn buffer_from_text() {
    let buf = EditorBuffer::from_text("hello\nworld");
    assert_eq!(buf.line_count(), 2);
    assert_eq!(buf.get_line(0), Some("hello"));
    assert_eq!(buf.get_line(1), Some("world"));
}

#[test]
fn buffer_from_empty_text() {
    let buf = EditorBuffer::from_text("");
    assert_eq!(buf.line_count(), 1);
    assert_eq!(buf.get_line(0), Some(""));
}

#[test]
fn buffer_insert_char() {
    let mut buf = EditorBuffer::from_text("abc");
    buf.insert_char(0, 1, 'X');
    assert_eq!(buf.get_line(0), Some("aXbc"));
}

#[test]
fn buffer_insert_char_at_end() {
    let mut buf = EditorBuffer::from_text("abc");
    buf.insert_char(0, 3, 'Z');
    assert_eq!(buf.get_line(0), Some("abcZ"));
}

#[test]
fn buffer_insert_char_beyond_length_clamps() {
    let mut buf = EditorBuffer::from_text("ab");
    buf.insert_char(0, 99, 'X');
    assert_eq!(buf.get_line(0), Some("abX"));
}

#[test]
fn buffer_delete_char() {
    let mut buf = EditorBuffer::from_text("abc");
    let ch = buf.delete_char(0, 1);
    assert_eq!(ch, Some('b'));
    assert_eq!(buf.get_line(0), Some("ac"));
}

#[test]
fn buffer_delete_char_out_of_range() {
    let mut buf = EditorBuffer::from_text("abc");
    let ch = buf.delete_char(0, 5);
    assert_eq!(ch, None);
    assert_eq!(buf.get_line(0), Some("abc"));
}

#[test]
fn buffer_split_line() {
    let mut buf = EditorBuffer::from_text("abcdef");
    buf.split_line(0, 3);
    assert_eq!(buf.line_count(), 2);
    assert_eq!(buf.get_line(0), Some("abc"));
    assert_eq!(buf.get_line(1), Some("def"));
}

#[test]
fn buffer_split_line_at_start() {
    let mut buf = EditorBuffer::from_text("hello");
    buf.split_line(0, 0);
    assert_eq!(buf.line_count(), 2);
    assert_eq!(buf.get_line(0), Some(""));
    assert_eq!(buf.get_line(1), Some("hello"));
}

#[test]
fn buffer_split_line_at_end() {
    let mut buf = EditorBuffer::from_text("hello");
    buf.split_line(0, 5);
    assert_eq!(buf.line_count(), 2);
    assert_eq!(buf.get_line(0), Some("hello"));
    assert_eq!(buf.get_line(1), Some(""));
}

#[test]
fn buffer_join_lines() {
    let mut buf = EditorBuffer::from_text("abc\ndef");
    buf.join_lines(0);
    assert_eq!(buf.line_count(), 1);
    assert_eq!(buf.get_line(0), Some("abcdef"));
}

#[test]
fn buffer_join_lines_last_line_noop() {
    let mut buf = EditorBuffer::from_text("abc\ndef");
    buf.join_lines(1);
    assert_eq!(buf.line_count(), 2);
}

#[test]
fn buffer_insert_line() {
    let mut buf = EditorBuffer::from_text("a\nb");
    buf.insert_line(1);
    assert_eq!(buf.line_count(), 3);
    assert_eq!(buf.get_line(0), Some("a"));
    assert_eq!(buf.get_line(1), Some(""));
    assert_eq!(buf.get_line(2), Some("b"));
}

#[test]
fn buffer_delete_line() {
    let mut buf = EditorBuffer::from_text("a\nb\nc");
    let removed = buf.delete_line(1);
    assert_eq!(removed, Some("b".to_string()));
    assert_eq!(buf.line_count(), 2);
    assert_eq!(buf.get_line(0), Some("a"));
    assert_eq!(buf.get_line(1), Some("c"));
}

#[test]
fn buffer_delete_last_remaining_line_noop() {
    let mut buf = EditorBuffer::from_text("only");
    let removed = buf.delete_line(0);
    assert_eq!(removed, None);
    assert_eq!(buf.line_count(), 1);
}

#[test]
fn buffer_set_line() {
    let mut buf = EditorBuffer::from_text("old");
    buf.set_line(0, "new".to_string());
    assert_eq!(buf.get_line(0), Some("new"));
}

#[test]
fn buffer_text_roundtrip() {
    let text = "line1\nline2\nline3";
    let buf = EditorBuffer::from_text(text);
    assert_eq!(buf.text(), text);
}

#[test]
fn buffer_keeps_trailing_newlines() {
    for text in ["a\n", "a\n\n", "\n", "x\ny\n"] {
        assert_eq!(EditorBuffer::from_text(text).text(), text);
    }
    assert_eq!(EditorBuffer::from_text("a\r\nb\r\n").text(), "a\nb\n");
}

#[test]
fn buffer_line_len() {
    let buf = EditorBuffer::from_text("hello");
    assert_eq!(buf.line_len(0), 5);
    assert_eq!(buf.line_len(999), 0);
}

#[test]
fn buffer_get_line_out_of_range() {
    let buf = EditorBuffer::new();
    assert_eq!(buf.get_line(100), None);
}

// -- Cursor movement tests --

#[test]
fn cursor_up_at_top_stays() {
    let mut app = TextEditorApp::open_file("/test.txt", "a\nb\nc");
    app.content.cached_max_visible = 20;
    assert_eq!(app.cursor_line, 0);
    app.cursor_up();
    assert_eq!(app.cursor_line, 0);
}

#[test]
fn cursor_down_moves() {
    let mut app = TextEditorApp::open_file("/test.txt", "a\nb\nc");
    app.content.cached_max_visible = 20;
    app.cursor_down();
    assert_eq!(app.cursor_line, 1);
}

#[test]
fn cursor_down_at_bottom_stays() {
    let mut app = TextEditorApp::open_file("/test.txt", "a\nb\nc");
    app.content.cached_max_visible = 20;
    app.cursor_down();
    app.cursor_down();
    assert_eq!(app.cursor_line, 2);
    app.cursor_down();
    assert_eq!(app.cursor_line, 2);
}

#[test]
fn cursor_right_moves() {
    let mut app = TextEditorApp::open_file("/test.txt", "abc");
    app.content.cached_max_visible = 20;
    app.cursor_right();
    assert_eq!(app.cursor_col, 1);
}

#[test]
fn cursor_right_wraps_to_next_line() {
    let mut app = TextEditorApp::open_file("/test.txt", "ab\ncd");
    app.content.cached_max_visible = 20;
    app.cursor_right();
    app.cursor_right();
    // Now at end of line 0, col 2
    app.cursor_right();
    // Should wrap to line 1, col 0
    assert_eq!(app.cursor_line, 1);
    assert_eq!(app.cursor_col, 0);
}

#[test]
fn cursor_left_moves() {
    let mut app = TextEditorApp::open_file("/test.txt", "abc");
    app.content.cached_max_visible = 20;
    app.cursor_col = 2;
    app.cursor_left();
    assert_eq!(app.cursor_col, 1);
}

#[test]
fn cursor_left_wraps_to_previous_line() {
    let mut app = TextEditorApp::open_file("/test.txt", "ab\ncd");
    app.content.cached_max_visible = 20;
    app.cursor_line = 1;
    app.cursor_col = 0;
    app.cursor_left();
    assert_eq!(app.cursor_line, 0);
    assert_eq!(app.cursor_col, 2);
}

#[test]
fn cursor_left_at_origin_stays() {
    let mut app = TextEditorApp::open_file("/test.txt", "abc");
    app.cursor_left();
    assert_eq!(app.cursor_line, 0);
    assert_eq!(app.cursor_col, 0);
}

#[test]
fn cursor_home() {
    let mut app = TextEditorApp::open_file("/test.txt", "hello");
    app.cursor_col = 3;
    app.cursor_home();
    assert_eq!(app.cursor_col, 0);
}

#[test]
fn cursor_end() {
    let mut app = TextEditorApp::open_file("/test.txt", "hello");
    app.cursor_end();
    assert_eq!(app.cursor_col, 5);
}

#[test]
fn cursor_col_clamps_on_up() {
    let mut app = TextEditorApp::open_file("/test.txt", "long line\nhi");
    app.content.cached_max_visible = 20;
    app.cursor_line = 0;
    app.cursor_col = 8;
    app.cursor_down();
    // "hi" is only 2 chars, so col should clamp.
    assert_eq!(app.cursor_col, 2);
}

// -- Editing tests --

#[test]
fn insert_char_basic() {
    let mut app = TextEditorApp::open_file("/test.txt", "ac");
    app.cursor_col = 1;
    app.insert_char('b');
    assert_eq!(app.buffer.get_line(0), Some("abc"));
    assert_eq!(app.cursor_col, 2);
    assert!(app.modified);
}

#[test]
fn delete_char_backspace() {
    let mut app = TextEditorApp::open_file("/test.txt", "abc");
    app.cursor_col = 2;
    app.delete_char();
    assert_eq!(app.buffer.get_line(0), Some("ac"));
    assert_eq!(app.cursor_col, 1);
}

#[test]
fn delete_char_joins_lines() {
    let mut app = TextEditorApp::open_file("/test.txt", "abc\ndef");
    app.content.cached_max_visible = 20;
    app.cursor_line = 1;
    app.cursor_col = 0;
    app.delete_char();
    assert_eq!(app.buffer.line_count(), 1);
    assert_eq!(app.buffer.get_line(0), Some("abcdef"));
    assert_eq!(app.cursor_line, 0);
    assert_eq!(app.cursor_col, 3);
}

#[test]
fn delete_forward_basic() {
    let mut app = TextEditorApp::open_file("/test.txt", "abc");
    app.cursor_col = 1;
    app.delete_forward();
    assert_eq!(app.buffer.get_line(0), Some("ac"));
    assert_eq!(app.cursor_col, 1);
}

#[test]
fn delete_forward_joins_lines() {
    let mut app = TextEditorApp::open_file("/test.txt", "abc\ndef");
    app.content.cached_max_visible = 20;
    app.cursor_col = 3;
    app.delete_forward();
    assert_eq!(app.buffer.line_count(), 1);
    assert_eq!(app.buffer.get_line(0), Some("abcdef"));
}

#[test]
fn new_line_splits() {
    let mut app = TextEditorApp::open_file("/test.txt", "abcdef");
    app.content.cached_max_visible = 20;
    app.cursor_col = 3;
    app.new_line();
    assert_eq!(app.buffer.line_count(), 2);
    assert_eq!(app.buffer.get_line(0), Some("abc"));
    assert_eq!(app.buffer.get_line(1), Some("def"));
    assert_eq!(app.cursor_line, 1);
    assert_eq!(app.cursor_col, 0);
}

// -- Undo/Redo tests --

#[test]
fn undo_insert_char() {
    let mut app = TextEditorApp::open_file("/test.txt", "ab");
    app.cursor_col = 2;
    app.insert_char('c');
    assert_eq!(app.buffer.get_line(0), Some("abc"));
    app.undo();
    assert_eq!(app.buffer.get_line(0), Some("ab"));
    assert_eq!(app.cursor_col, 2);
}

#[test]
fn redo_insert_char() {
    let mut app = TextEditorApp::open_file("/test.txt", "ab");
    app.cursor_col = 2;
    app.insert_char('c');
    app.undo();
    assert_eq!(app.buffer.get_line(0), Some("ab"));
    app.redo();
    assert_eq!(app.buffer.get_line(0), Some("abc"));
    assert_eq!(app.cursor_col, 3);
}

#[test]
fn undo_delete_char() {
    let mut app = TextEditorApp::open_file("/test.txt", "abc");
    app.cursor_col = 3;
    app.delete_char();
    assert_eq!(app.buffer.get_line(0), Some("ab"));
    app.undo();
    assert_eq!(app.buffer.get_line(0), Some("abc"));
}

#[test]
fn undo_new_line() {
    let mut app = TextEditorApp::open_file("/test.txt", "abcdef");
    app.content.cached_max_visible = 20;
    app.cursor_col = 3;
    app.new_line();
    assert_eq!(app.buffer.line_count(), 2);
    app.undo();
    assert_eq!(app.buffer.line_count(), 1);
    assert_eq!(app.buffer.get_line(0), Some("abcdef"));
}

#[test]
fn undo_on_empty_stack_noop() {
    let mut app = TextEditorApp::open_file("/test.txt", "abc");
    app.undo();
    assert_eq!(app.buffer.get_line(0), Some("abc"));
}

#[test]
fn redo_on_empty_stack_noop() {
    let mut app = TextEditorApp::open_file("/test.txt", "abc");
    app.redo();
    assert_eq!(app.buffer.get_line(0), Some("abc"));
}

#[test]
fn new_edit_clears_redo_stack() {
    let mut app = TextEditorApp::open_file("/test.txt", "ab");
    app.cursor_col = 2;
    app.insert_char('c');
    app.undo();
    // Now insert a different char -- redo should be cleared.
    app.insert_char('X');
    app.redo();
    // Redo stack was cleared, so this should be a no-op.
    assert_eq!(app.buffer.get_line(0), Some("abX"));
}

// -- Find tests --

#[test]
fn find_basic() {
    let mut app = TextEditorApp::open_file("/test.txt", "hello world");
    app.content.cached_max_visible = 20;
    let found = app.find("world");
    assert!(found);
    assert_eq!(app.cursor_line, 0);
    assert_eq!(app.cursor_col, 6);
}

#[test]
fn find_not_found() {
    let mut app = TextEditorApp::open_file("/test.txt", "hello");
    app.content.cached_max_visible = 20;
    let found = app.find("xyz");
    assert!(!found);
}

#[test]
fn find_on_second_line() {
    let mut app = TextEditorApp::open_file("/test.txt", "aaa\nbbb\nccc");
    app.content.cached_max_visible = 20;
    let found = app.find("bbb");
    assert!(found);
    assert_eq!(app.cursor_line, 1);
    assert_eq!(app.cursor_col, 0);
}

#[test]
fn find_next_advances() {
    let mut app = TextEditorApp::open_file("/test.txt", "abab\nabab");
    app.content.cached_max_visible = 20;
    app.find("ab");
    assert_eq!(app.cursor_line, 0);
    assert_eq!(app.cursor_col, 0);
    app.find_next();
    assert_eq!(app.cursor_col, 2);
}

#[test]
fn find_next_wraps_around() {
    let mut app = TextEditorApp::open_file("/test.txt", "ab\ncd");
    app.content.cached_max_visible = 20;
    app.find("cd");
    assert_eq!(app.cursor_line, 1);
    // Find next should wrap to find "ab" if we search for
    // something at the start.
    let found = app.find("ab");
    assert!(found);
    assert_eq!(app.cursor_line, 0);
}

#[test]
fn find_empty_query_returns_false() {
    let mut app = TextEditorApp::open_file("/test.txt", "hello");
    assert!(!app.find(""));
}

#[test]
fn find_next_empty_query_returns_false() {
    let mut app = TextEditorApp::open_file("/test.txt", "hello");
    assert!(!app.find_next());
}

// -- File open/save roundtrip --

#[test]
fn open_and_save_roundtrip() {
    let text = "line1\nline2\nline3";
    let app = TextEditorApp::open_file("/test.txt", text);
    assert_eq!(app.save_content(), text);
}

#[test]
fn open_empty_content() {
    let app = TextEditorApp::open_file("/test.txt", "");
    assert_eq!(app.buffer.line_count(), 1);
    assert_eq!(app.save_content(), "");
}

#[test]
fn save_after_edit() {
    let mut app = TextEditorApp::open_file("/test.txt", "ab");
    app.cursor_col = 2;
    app.insert_char('c');
    assert_eq!(app.save_content(), "abc");
}

// -- Display formatting --

#[test]
fn display_lines_have_line_numbers() {
    let app = TextEditorApp::open_file("/test.txt", "hello\nworld");
    let lines = app.format_display_lines();
    assert_eq!(lines.len(), 2);
    assert!(lines[0].contains("1"));
    assert!(lines[0].contains("hello"));
    assert!(lines[1].contains("2"));
    assert!(lines[1].contains("world"));
}

#[test]
fn display_lines_mark_cursor_line() {
    let mut app = TextEditorApp::open_file("/test.txt", "a\nb\nc");
    app.content.cached_max_visible = 20;
    app.cursor_line = 1;
    let lines = app.format_display_lines();
    // Line at index 1 should start with '>'.
    assert!(lines[1].starts_with('>'));
    // Others should start with ' '.
    assert!(lines[0].starts_with(' '));
    assert!(lines[2].starts_with(' '));
}

#[test]
fn display_lines_contain_pipe_separator() {
    let app = TextEditorApp::open_file("/test.txt", "test");
    let lines = app.format_display_lines();
    assert!(lines[0].contains('|'));
}

// -- Edge cases --

#[test]
fn empty_buffer_cursor_stays() {
    let mut app = TextEditorApp::new("/apps/editor");
    app.cursor_up();
    assert_eq!(app.cursor_line, 0);
    app.cursor_down();
    assert_eq!(app.cursor_line, 0);
}

#[test]
fn single_line_operations() {
    let mut app = TextEditorApp::open_file("/test.txt", "x");
    app.content.cached_max_visible = 20;
    app.cursor_col = 1;
    app.delete_char();
    assert_eq!(app.buffer.get_line(0), Some(""));
    app.insert_char('y');
    assert_eq!(app.buffer.get_line(0), Some("y"));
}

#[test]
fn very_long_line() {
    let long = "a".repeat(500);
    let app = TextEditorApp::open_file("/test.txt", &long);
    assert_eq!(app.buffer.line_len(0), 500);
    let saved = app.save_content();
    assert_eq!(saved.len(), 500);
}

// -- App trait tests --

#[test]
fn title_without_file() {
    let app = TextEditorApp::new("/apps/editor");
    assert_eq!(app.title(), "Text Editor");
}

#[test]
fn title_with_file() {
    let app = TextEditorApp::open_file("/docs/readme.txt", "hi");
    assert!(app.title().contains("readme.txt"));
}

#[test]
fn cancel_exits_in_normal_mode() {
    let vfs = make_vfs();
    let mut app = TextEditorApp::new("/apps/editor");
    let action = app.handle_input(&Button::Cancel, &vfs);
    assert_eq!(action, AppAction::Exit);
}

#[test]
fn confirm_enters_insert_mode() {
    let vfs = make_vfs();
    let mut app = TextEditorApp::new("/apps/editor");
    app.handle_input(&Button::Confirm, &vfs);
    assert_eq!(app.mode, EditorMode::Insert);
}

#[test]
fn cancel_in_insert_returns_to_normal() {
    let vfs = make_vfs();
    let mut app = TextEditorApp::new("/apps/editor");
    app.handle_input(&Button::Confirm, &vfs);
    assert_eq!(app.mode, EditorMode::Insert);
    app.handle_input(&Button::Cancel, &vfs);
    assert_eq!(app.mode, EditorMode::Normal);
}

#[test]
fn triangle_enters_find_mode() {
    let vfs = make_vfs();
    let mut app = TextEditorApp::new("/apps/editor");
    app.handle_input(&Button::Triangle, &vfs);
    assert_eq!(app.mode, EditorMode::Find);
}

#[test]
fn start_enters_saving_mode() {
    let vfs = make_vfs();
    let mut app = TextEditorApp::new("/apps/editor");
    app.handle_input(&Button::Start, &vfs);
    assert_eq!(app.mode, EditorMode::Saving);
}

#[test]
fn lines_returns_display_lines() {
    let app = TextEditorApp::open_file("/test.txt", "hello\nworld");
    let lines = app.lines();
    // Should include display lines + status bar.
    assert!(lines.len() >= 2);
}

#[test]
fn viewing_file_returns_path() {
    let app = TextEditorApp::open_file("/test.txt", "hello");
    assert_eq!(app.viewing_file(), Some("/test.txt"));
}

#[test]
fn new_editor_not_modified() {
    let app = TextEditorApp::new("/apps/editor");
    assert!(!app.is_modified());
}

#[test]
fn modified_after_insert() {
    let mut app = TextEditorApp::open_file("/test.txt", "a");
    app.insert_char('b');
    assert!(app.is_modified());
}

#[test]
fn downcast_works() {
    let app: Box<dyn App> = Box::new(TextEditorApp::new("/apps/editor"));
    let any = app.as_any();
    assert!(any.downcast_ref::<TextEditorApp>().is_some());
}

#[test]
fn open_from_vfs_loads_existing_file() {
    use oasis_vfs::Vfs;
    let mut vfs = make_vfs();
    vfs.write("/notes.txt", b"line one\nline two\n").unwrap();
    let app = TextEditorApp::open_from_vfs("/notes.txt", &vfs);
    assert_eq!(app.viewing_file(), Some("/notes.txt"));
    assert_eq!(app.buffer.get_line(0), Some("line one"));
    assert_eq!(app.buffer.get_line(1), Some("line two"));
}

#[test]
fn open_from_vfs_missing_file_returns_editor_with_status() {
    let vfs = make_vfs();
    let app = TextEditorApp::open_from_vfs("/does_not_exist.txt", &vfs);
    // Empty editor + status message.
    assert!(app.viewing_file().is_none());
    assert!(app.status_message.is_some());
}

#[test]
fn no_pending_request_initially() {
    let mut app = TextEditorApp::new("/apps/editor");
    let mut out = Vec::new();
    app.drain_requests(&mut out);
    assert!(out.is_empty());
}

#[test]
fn save_via_start_confirm_writes_file() {
    use oasis_vfs::Vfs;
    let mut vfs = make_vfs();
    let mut app = TextEditorApp::open_file("/test.txt", "data");
    app.insert_char('!');
    // Enter saving mode and confirm.
    app.handle_input(&Button::Start, &vfs);
    app.handle_input(&Button::Confirm, &vfs);
    assert!(app.apply_vfs_ops(&mut vfs));
    assert_eq!(vfs.read("/test.txt").expect("written"), b"!data");
    assert!(!app.is_modified(), "a successful write clears the flag");
    assert!(!app.apply_vfs_ops(&mut vfs), "nothing left to apply");
}

#[test]
fn undo_redo_multiple_steps() {
    // Undo is grouped by word: each word (plus the spaces typed after
    // it) is one step.
    let mut app = TextEditorApp::open_file("/test.txt", "");
    for ch in "ab cd ef".chars() {
        app.insert_char(ch);
    }
    assert_eq!(app.buffer.get_line(0), Some("ab cd ef"));
    app.undo();
    assert_eq!(app.buffer.get_line(0), Some("ab cd "));
    app.undo();
    assert_eq!(app.buffer.get_line(0), Some("ab "));
    app.redo();
    assert_eq!(app.buffer.get_line(0), Some("ab cd "));
    app.redo();
    assert_eq!(app.buffer.get_line(0), Some("ab cd ef"));
    assert_eq!(app.cursor_col, 8);
}

#[test]
fn cursor_position_getter() {
    let mut app = TextEditorApp::open_file("/test.txt", "ab\ncd");
    app.content.cached_max_visible = 20;
    app.cursor_down();
    app.cursor_right();
    assert_eq!(app.cursor_position(), (1, 1));
}

#[test]
fn mode_getter() {
    let app = TextEditorApp::new("/apps/editor");
    assert_eq!(app.mode(), EditorMode::Normal);
}

#[test]
fn square_undoes_in_normal() {
    let vfs = make_vfs();
    let mut app = TextEditorApp::open_file("/test.txt", "ab");
    app.cursor_col = 2;
    app.insert_char('c');
    app.mode = EditorMode::Normal;
    app.handle_input(&Button::Square, &vfs);
    assert_eq!(app.buffer.get_line(0), Some("ab"));
}

#[test]
fn gamepad_redoes_through_the_menu() {
    let vfs = make_vfs();
    let mut app = TextEditorApp::open_file("/test.txt", "ab");
    app.cursor_col = 2;
    app.insert_char('c');
    app.undo();
    app.mode = EditorMode::Normal;
    app.layout(460, 240, &ActiveTheme::default());
    // Select opens File; Edit > Redo is one right, one down.
    for b in [Button::Select, Button::Right, Button::Down, Button::Confirm] {
        app.handle_input(&b, &vfs);
    }
    assert_eq!(app.buffer.get_line(0), Some("abc"));
}

#[test]
fn insert_mode_newline_via_confirm() {
    let vfs = make_vfs();
    let mut app = TextEditorApp::open_file("/test.txt", "abcd");
    app.content.cached_max_visible = 20;
    app.mode = EditorMode::Insert;
    app.cursor_col = 2;
    app.handle_input(&Button::Confirm, &vfs);
    assert_eq!(app.buffer.line_count(), 2);
    assert_eq!(app.buffer.get_line(0), Some("ab"));
    assert_eq!(app.buffer.get_line(1), Some("cd"));
}

#[test]
fn insert_mode_backspace_via_ltrigger() {
    let vfs = make_vfs();
    let mut app = TextEditorApp::open_file("/test.txt", "abc");
    app.mode = EditorMode::Insert;
    app.cursor_col = 3;
    app.handle_input(&Button::Select, &vfs);
    assert_eq!(app.buffer.get_line(0), Some("ab"));
}

#[test]
fn insert_mode_delete_forward_via_rtrigger() {
    let vfs = make_vfs();
    let mut app = TextEditorApp::open_file("/test.txt", "abc");
    app.mode = EditorMode::Insert;
    app.cursor_col = 1;
    app.handle_input(&Button::Square, &vfs);
    assert_eq!(app.buffer.get_line(0), Some("ac"));
}

/// Char column of the caret (the status bar's "Col" minus one).
fn char_col(app: &TextEditorApp) -> usize {
    app.cursor_char_col()
}

#[test]
fn vertical_moves_keep_the_character_column() {
    // Byte columns made `日本語` (9 bytes) land the caret at col 9 below.
    let mut app = TextEditorApp::open_file("/t.txt", "日本語\nabcdefghij");
    app.cursor_end();
    app.cursor_down();
    assert_eq!((app.cursor_line, char_col(&app)), (1, 3));
}

#[test]
fn vertical_moves_remember_the_goal_column_across_short_lines() {
    let mut app = TextEditorApp::open_file("/t.txt", "0123456789\n\n0123456789");
    app.cursor_end();
    app.cursor_down();
    assert_eq!((app.cursor_line, app.cursor_col), (1, 0));
    app.cursor_down();
    assert_eq!(
        (app.cursor_line, app.cursor_col),
        (2, 10),
        "goal column kept"
    );
    // Any horizontal move resets the goal.
    app.cursor_left();
    app.cursor_up();
    app.cursor_up();
    assert_eq!((app.cursor_line, app.cursor_col), (0, 9));
}

#[test]
fn page_down_never_scrolls_past_the_last_page() {
    let text: Vec<String> = (0..50).map(|i| format!("line {i}")).collect();
    let mut app = TextEditorApp::open_file("/t.txt", &text.join("\n"));
    app.layout(400, 300, &oasis_skin::ActiveTheme::default());
    let page = app.page_lines();
    for _ in 0..10 {
        app.motion(crate::editor::Motion::PageDown, false);
    }
    assert_eq!(app.cursor_line, 49);
    assert_eq!(
        app.content.scroll,
        50 - page,
        "last page fills the viewport"
    );
}

#[test]
fn click_places_the_caret_at_the_nearest_proportional_boundary() {
    use oasis_types::backend::bitmap_measure_text;
    // Narrow glyphs (`i`) followed by wide ones (`W`): a fixed 7 px/char
    // estimate lands far from the clicked character.
    let line = "iiiiiiiiiiWWWW";
    let mut app = TextEditorApp::open_file("/t.txt", line);
    let x_of = |n: usize| 8 + bitmap_measure_text(&line[..n], 12) as i32;
    let vfs = make_vfs();
    // Just right of the boundary after the 10th `i`.
    click_at(&mut app, x_of(10) + 1, 26, 400, 300, &vfs);
    assert_eq!(app.cursor_col, 10);
    // Just left of the boundary after the 2nd `W`.
    click_at(&mut app, x_of(12) - 1, 26, 400, 300, &vfs);
    assert_eq!(app.cursor_col, 12);
}

#[test]
fn long_lines_scroll_horizontally_to_keep_the_caret_visible() {
    use oasis_app_core::testing::AppHarness;
    let long = "x".repeat(300);
    let app = TextEditorApp::open_file("/t.txt", &format!("{long}END"));
    let mut h = AppHarness::new(Box::new(app));
    h.set_size(300, 200);
    h.key(oasis_types::input::Key::End);
    let b = h.draw();
    let (x0, w) = (8, 300);
    let caret_visible = b.rects().iter().any(|r| {
        r.w == 2
            && r.visible
                .is_some_and(|(vx, _, vw, _)| vx >= x0 && vx + vw as i32 <= x0 + w)
    });
    assert!(caret_visible, "caret drawn inside the window after End");
    // Clicking near the right edge now lands near the end of the line.
    h.click(w - 20, 26);
    let app = h.app_as::<TextEditorApp>();
    assert!(
        app.cursor_col > 280,
        "click mapped through the scroll: {}",
        app.cursor_col
    );
}

#[test]
fn click_hit_testing_uses_the_backend_font_widths() {
    // A TTF skin: every glyph 10 px wide, far from the bitmap font's
    // 3-8 px advances. The caret must land on the glyph drawn under the
    // click, which needs the widths the backend measured while drawing.
    use oasis_test_backend::NullBackend;
    let line = "iiiiiiiiiiWWWW";
    let mut app = TextEditorApp::open_file("/t.txt", line);
    let theme = oasis_skin::ActiveTheme::default();
    app.layout(400, 300, &theme);
    let mut ttf = NullBackend::default().with_measure_text_fn(|t, _| t.chars().count() as u32 * 10);
    app.draw_windowed(0, 0, 400, 300, &mut ttf, &theme).unwrap();
    let vfs = make_vfs();
    // Just right of the boundary after the 6th glyph (8 px text inset).
    click_at(&mut app, 8 + 60 + 1, 26, 400, 300, &vfs);
    assert_eq!(app.cursor_col, 6);
    click_at(&mut app, 8 + 120 - 1, 26, 400, 300, &vfs);
    assert_eq!(app.cursor_col, 12);
}

#[test]
fn a_large_paste_keeps_every_line_and_its_tail() {
    let mut buf = EditorBuffer::from_text("head\nab");
    let end = buf.insert_text((1, 1), "1\n2\n3");
    assert_eq!(buf.text(), "head\na1\n2\n3b");
    assert_eq!(end, (3, 1));
}

#[test]
fn find_ignores_case_unless_asked() {
    let mut app = TextEditorApp::open_file("/t.txt", "one\nTwo two\n\u{c9}t\u{e9}");
    assert!(app.find("TWO"));
    assert_eq!(app.selected_text().as_deref(), Some("Two"));
    assert!(app.find("\u{e9}T\u{c9}"));
    assert_eq!(app.selected_text().as_deref(), Some("\u{c9}t\u{e9}"));
    app.toggle_match_case();
    assert!(!app.find("TWO"));
    assert!(app.find("two"));
    assert_eq!(app.cursor_position(), (1, 4));
}

#[test]
fn replace_all_ignores_case_and_steps_over_its_own_output() {
    let mut app = TextEditorApp::open_file("/t.txt", "Cat cat CAT");
    app.find_query = "cat".into();
    app.replace_text = "catcat".into();
    assert_eq!(app.replace_all(), 3);
    assert_eq!(app.buffer.text(), "catcat catcat catcat");
    app.undo();
    assert_eq!(app.buffer.text(), "Cat cat CAT");
}

#[test]
fn syntax_colours_are_readable_on_a_light_page() {
    let mut at = ActiveTheme::default();
    at.app.bg = Color::rgb(192, 192, 192);
    at.ansi.colors[2] = Color::rgb(150, 230, 150);
    let colors = crate::colors::EditorColors::from_theme(&at);
    let ratio = oasis_skin::theme::contrast_ratio(colors.syntax.string_literal, colors.bg);
    assert!(ratio >= 4.0, "{ratio}");
}
