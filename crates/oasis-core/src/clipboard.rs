//! The hosts' side of the shared clipboard.
//!
//! Apps and terminal commands exchange text through one VFS file,
//! [`CLIPBOARD_PATH`]. [`ClipboardSync`] keeps that file and the system
//! clipboard the same: a host calls [`ClipboardSync::pull`] before input
//! that may paste and [`ClipboardSync::push`] after a frame's work.
//! The rest are the pieces every host's copy and paste shortcuts share.

use oasis_browser::BrowserWidget;
use oasis_types::backend::ClipboardBackend;
use oasis_types::input::{Button, InputEvent, Key, Modifiers};
use oasis_types::ipc::CLIPBOARD_PATH;
use oasis_vfs::Vfs;

/// Longest text taken over from the system clipboard.
const MAX_SYSTEM_TEXT: usize = 1024 * 1024;

/// Longest text pasted by typing it into a terminal or field.
const MAX_TYPED: usize = 16 * 1024;

/// Mirrors [`CLIPBOARD_PATH`] and the system clipboard.
#[derive(Debug, Default)]
pub struct ClipboardSync {
    /// The text last put on the shared clipboard from here, or seen there.
    shared: String,
    /// The text last seen on the system clipboard. Not `shared`: a copy the
    /// system refused must not be undone by the older text still there.
    system: String,
}

impl ClipboardSync {
    /// Take over the system clipboard's text if it changed since last time.
    pub fn pull(&mut self, system: &dyn ClipboardBackend, vfs: &mut dyn Vfs) {
        if let Some(text) = system.paste()
            && text != self.system
        {
            self.accept(&text, vfs);
            self.system = text;
        }
    }

    /// Hand what an app or command copied to the system clipboard. Without
    /// `thorough` only a change of its length is noticed, which costs no
    /// read.
    pub fn push(&mut self, vfs: &dyn Vfs, thorough: bool, system: &mut dyn ClipboardBackend) {
        if let Some(text) = self.take_copied(vfs, thorough) {
            system.copy(&text);
            self.system = system.paste().unwrap_or_default();
        }
    }

    /// Put text the user pasted from the system on the shared clipboard.
    pub fn accept(&mut self, system: &str, vfs: &mut dyn Vfs) {
        // Windows separates lines with CR LF.
        let mut text = system.replace("\r\n", "\n");
        text.truncate(text.floor_char_boundary(MAX_SYSTEM_TEXT));
        if text.is_empty() || text == self.shared {
            return;
        }
        match vfs.write(CLIPBOARD_PATH, text.as_bytes()) {
            Ok(()) => self.shared = text,
            Err(e) => log::warn!("clipboard: {e}"),
        }
    }

    /// The text an app or command has put on the shared clipboard since the
    /// last call (see [`ClipboardSync::push`] for `thorough`).
    pub fn take_copied(&mut self, vfs: &dyn Vfs, thorough: bool) -> Option<String> {
        let size = vfs.stat(CLIPBOARD_PATH).ok()?.size;
        if size == 0 || !thorough && size == self.shared.len() as u64 {
            return None;
        }
        let text = clipboard_text(vfs)?;
        if text == self.shared {
            return None;
        }
        self.shared.clone_from(&text);
        Some(text)
    }
}

/// The text on the shared clipboard, if any.
pub fn clipboard_text(vfs: &dyn Vfs) -> Option<String> {
    let data = vfs.read(CLIPBOARD_PATH).ok()?;
    let text = String::from_utf8_lossy(&data).into_owned();
    (!text.is_empty()).then_some(text)
}

/// Whether the key pastes: Ctrl+V, Ctrl+Shift+V or Shift+Insert (Cmd+V on
/// a Mac browser).
pub fn is_paste_key(key: Key, mods: Modifiers) -> bool {
    match key {
        Key::Char('v' | 'V') => (mods.ctrl() != mods.super_key()) && !mods.alt(),
        Key::Insert => mods.only(Modifiers::SHIFT),
        _ => false,
    }
}

/// Whether the key copies: Ctrl+C, Ctrl+Shift+C or Ctrl+Insert.
pub fn is_copy_key(key: Key, mods: Modifiers) -> bool {
    match key {
        Key::Char('c' | 'C') => (mods.ctrl() != mods.super_key()) && !mods.alt(),
        Key::Insert => mods.only(Modifiers::CTRL),
        _ => false,
    }
}

/// Whether the key copies in the terminal, where Ctrl+C interrupts.
pub fn is_terminal_copy_key(key: Key, mods: Modifiers) -> bool {
    is_copy_key(key, mods) && !(mods.only(Modifiers::CTRL) && key != Key::Insert)
}

/// The shared clipboard's text as lines to type: no final line break, tabs
/// as spaces, no other control characters, and at most 16 KiB.
pub fn paste_lines(vfs: &dyn Vfs) -> Vec<String> {
    let Some(mut text) = clipboard_text(vfs) else {
        return Vec::new();
    };
    text.truncate(text.floor_char_boundary(MAX_TYPED));
    text.trim_end_matches(['\n', '\r'])
        .lines()
        .map(|line| {
            line.chars()
                .map(|c| if c == '\t' { ' ' } else { c })
                .filter(|c| !c.is_control())
                .collect()
        })
        .collect()
}

/// The events that type the shared clipboard into the terminal: every line
/// but the last is entered, the last waits at the prompt.
pub fn paste_into_terminal(vfs: &dyn Vfs) -> Vec<InputEvent> {
    let mut events = Vec::new();
    for (i, line) in paste_lines(vfs).iter().enumerate() {
        if i > 0 {
            events.push(InputEvent::ButtonPress(Button::Confirm));
        }
        events.extend(line.chars().map(InputEvent::TextInput));
    }
    events
}

/// The clipboard keys in the browser: paste, copy and cut in the URL bar
/// and form fields. Returns whether the key was one that applied.
pub fn browser_key(bw: &mut BrowserWidget, key: Key, mods: Modifiers, vfs: &mut dyn Vfs) -> bool {
    if !bw.accepts_text() {
        return false;
    }
    if is_paste_key(key, mods) {
        if let Some(mut text) = clipboard_text(vfs) {
            text.truncate(text.floor_char_boundary(MAX_TYPED));
            bw.paste(&text);
        }
        return true;
    }
    let cut = key == Key::Char('x') && mods.only(Modifiers::CTRL);
    if !cut && !is_copy_key(key, mods) {
        return false;
    }
    if let Some(text) = bw.copy(cut) {
        copy(&text, vfs);
    }
    true
}

/// Put `text` on the shared clipboard.
pub fn copy(text: &str, vfs: &mut dyn Vfs) {
    if let Err(e) = vfs.write(CLIPBOARD_PATH, text.as_bytes()) {
        log::warn!("clipboard: {e}");
    }
}

/// The notice that `text` was copied from the terminal.
pub fn copied_message(text: &str) -> String {
    match text.lines().count() {
        1 => "Copied 1 line".to_string(),
        n => format!("Copied {n} lines"),
    }
}

/// What copying in the terminal copies: the line being typed, or when it is
/// empty the output of the last command in `scrollback`.
pub fn terminal_copy(input: &str, scrollback: &[String]) -> Option<String> {
    if !input.is_empty() {
        return Some(input.to_string());
    }
    let echoed = |line: &String| {
        line.starts_with(crate::terminal::PROMPT)
            || line.starts_with(crate::terminal::CONTINUATION_PROMPT)
    };
    let start = scrollback.iter().rposition(echoed).map_or(0, |i| i + 1);
    let lines: Vec<String> = scrollback[start..]
        .iter()
        .map(|line| crate::ansi::strip_sgr(line))
        .collect();
    let text = lines.join("\n");
    (!text.trim().is_empty()).then_some(text)
}

#[cfg(test)]
mod tests {
    use super::*;
    use oasis_types::backend::InMemoryClipboard;
    use oasis_vfs::MemoryVfs;

    fn vfs() -> MemoryVfs {
        let mut vfs = MemoryVfs::new();
        vfs.mkdir("/var").unwrap();
        vfs
    }

    #[test]
    fn each_side_sees_the_others_copies_once() {
        let mut vfs = vfs();
        let mut system = InMemoryClipboard::default();
        let mut sync = ClipboardSync::default();
        sync.push(&vfs, true, &mut system);
        assert_eq!(system.paste(), None);

        system.copy("from\r\noutside");
        sync.pull(&system, &mut vfs);
        assert_eq!(clipboard_text(&vfs).as_deref(), Some("from\noutside"));
        // What came from the system does not go back to it.
        sync.push(&vfs, true, &mut system);
        assert_eq!(system.paste().as_deref(), Some("from\r\noutside"));

        vfs.write(CLIPBOARD_PATH, b"from an app").unwrap();
        sync.push(&vfs, false, &mut system);
        assert_eq!(system.paste().as_deref(), Some("from an app"));
        // Same length: only a thorough look sees it.
        vfs.write(CLIPBOARD_PATH, b"FROM AN APP").unwrap();
        assert_eq!(sync.take_copied(&vfs, false), None);
        assert!(sync.take_copied(&vfs, true).is_some());
        // The same text copied outside once more counts again.
        system.copy("from\r\noutside");
        sync.pull(&system, &mut vfs);
        assert_eq!(clipboard_text(&vfs).as_deref(), Some("from\noutside"));
        // An empty system clipboard erases nothing.
        system.clear_clipboard();
        sync.pull(&system, &mut vfs);
        assert!(clipboard_text(&vfs).is_some());
    }

    /// A clipboard that never takes a copy (some Wayland setups).
    struct Refusing;

    impl ClipboardBackend for Refusing {
        fn copy(&mut self, _: &str) {}
        fn paste(&self) -> Option<String> {
            Some("old".into())
        }
        fn has_content(&self) -> bool {
            true
        }
        fn clear_clipboard(&mut self) {}
    }

    #[test]
    fn a_copy_the_system_refused_can_still_be_pasted() {
        let mut vfs = vfs();
        let mut sync = ClipboardSync::default();
        vfs.write(CLIPBOARD_PATH, b"new").unwrap();
        sync.push(&vfs, true, &mut Refusing);
        sync.pull(&Refusing, &mut vfs);
        assert_eq!(clipboard_text(&vfs).as_deref(), Some("new"));
    }

    #[test]
    fn pasted_text_is_typable() {
        let mut vfs = vfs();
        assert!(paste_lines(&vfs).is_empty());
        vfs.write(CLIPBOARD_PATH, "a\tb\r\n\x1b[31mc\u{7}\n\n".as_bytes())
            .unwrap();
        assert_eq!(paste_lines(&vfs), ["a b", "[31mc"]);
        vfs.write(CLIPBOARD_PATH, "é".repeat(MAX_TYPED).as_bytes())
            .unwrap();
        assert_eq!(paste_lines(&vfs)[0].len(), MAX_TYPED);
    }

    #[test]
    fn terminal_copies_the_line_or_the_last_output() {
        let lines: Vec<String> = ["> ls", "a", "> pwd", "\x1b[94m/home\x1b[39m", "x"]
            .map(String::from)
            .to_vec();
        assert_eq!(terminal_copy("typed", &lines).as_deref(), Some("typed"));
        assert_eq!(terminal_copy("", &lines).as_deref(), Some("/home\nx"));
        assert_eq!(terminal_copy("", &lines[..3]), None);
        let shift = Modifiers::CTRL | Modifiers::SHIFT;
        assert!(is_terminal_copy_key(Key::Char('c'), shift));
        assert!(!is_terminal_copy_key(Key::Char('c'), Modifiers::CTRL));
    }
}
