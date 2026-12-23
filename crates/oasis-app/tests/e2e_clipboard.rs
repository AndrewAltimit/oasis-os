//! The clipboard between the shell's apps, its terminal and the system.

use oasis_app::app_state::Mode;
use oasis_app::harness::Harness;
use oasis_app::shell_backend::ShellBackend;
use oasis_core::input::{InputEvent, Key, Modifiers};
use oasis_core::vfs::Vfs;

fn set_system(h: &mut Harness, text: &str) {
    h.shell.backend.clipboard().copy(text);
}

fn system(h: &mut Harness) -> Option<String> {
    h.shell.backend.clipboard().paste()
}

fn open_terminal(h: &mut Harness) {
    h.key(Key::F(1));
    h.settle();
    assert_eq!(h.mode(), Mode::Terminal);
}

#[test]
fn the_terminal_pastes_and_copies() {
    let mut h = Harness::new("classic");
    open_terminal(&mut h);

    // One line waits at the prompt; the line break at its end does not run it.
    set_system(&mut h, "echo one\r\n");
    h.type_text(": ");
    h.key_with(Key::Char('v'), Modifiers::CTRL | Modifiers::SHIFT);
    assert_eq!(h.state().terminal.session.buffer(), ": echo one");
    // With text on the line, that is what copying takes.
    h.key_with(Key::Char('c'), Modifiers::CTRL | Modifiers::SHIFT);
    assert_eq!(system(&mut h).as_deref(), Some(": echo one"));
    h.key_with(Key::Char('c'), Modifiers::CTRL);
    assert_eq!(h.state().terminal.session.buffer(), "", "Ctrl+C interrupts");

    // Several lines wait too: pasting runs nothing.
    set_system(&mut h, "x=5\necho a$x\necho \tlast");
    h.key_with(Key::Insert, Modifiers::SHIFT);
    let ran = |h: &Harness| h.state().terminal.output_lines.iter().any(|l| l == "a5");
    assert!(!ran(&h));
    let session = &h.state().terminal.session;
    assert_eq!(session.buffer(), "x=5\necho a$x\necho  last");
    assert_eq!(session.display().0, "x=5¶echo a$x¶echo  last");
    h.key(Key::Enter);
    assert!(ran(&h), "{:?}", h.state().terminal.output_lines);
    let out = &h.state().terminal.output_lines;
    assert!(out.iter().any(|l| l == ". echo a$x"), "{out:?}");

    // On an empty line: the last command's output.
    h.terminal("seq 3");
    h.key_with(Key::Char('c'), Modifiers::CTRL | Modifiers::SHIFT);
    assert_eq!(system(&mut h).as_deref(), Some("1\n2\n3"));
}

#[test]
fn apps_and_the_system_share_one_clipboard() {
    let mut h = Harness::new("modern");
    h.vfs_mut()
        .write("/home/user/n.txt", b"first line")
        .unwrap();
    h.open_app_with_file("Text Editor", "/home/user/n.txt");
    h.settle();
    set_system(&mut h, "pasted ");
    h.key_with(Key::Char('v'), Modifiers::CTRL);
    h.key_with(Key::Char('a'), Modifiers::CTRL);
    h.key_with(Key::Char('c'), Modifiers::CTRL);
    assert_eq!(system(&mut h).as_deref(), Some("pasted first line"));
    // A script can put text there too.
    h.vfs_mut().write("/var/clipboard", b"from a file").unwrap();
    h.run_frames(1);
    assert_eq!(system(&mut h).as_deref(), Some("from a file"));
}

/// `/var/clipboard` can be read by scripts and remote users: a password
/// copied elsewhere must not land there because the window got the focus.
#[test]
fn the_system_clipboard_is_read_only_to_paste() {
    let mut h = Harness::new("modern");
    h.open_app("Text Editor");
    h.settle();
    set_system(&mut h, "secret");
    h.step(&[InputEvent::FocusGained]);
    h.type_text("a");
    assert!(!h.vfs().exists("/var/clipboard"));

    // Edit > Paste, by button: the open menu is what asks for the text.
    h.key(Key::F(10));
    assert!(!h.vfs().exists("/var/clipboard"));
    h.key(Key::Right);
    assert_eq!(h.vfs().read("/var/clipboard").unwrap(), b"secret");
}

#[test]
fn the_browser_pastes_into_its_url_bar_and_forms() {
    let mut h = Harness::new("modern");
    h.vfs_mut()
        .write(
            "/home/user/form.html",
            b"<body><form><input name=q autofocus></form></body>",
        )
        .unwrap();
    h.open_app("Browser");
    h.settle();
    h.key_with(Key::Char('l'), Modifiers::CTRL);
    set_system(&mut h, "vfs://home/user/form.html\n");
    h.key_with(Key::Char('v'), Modifiers::CTRL);
    h.key(Key::Enter);
    h.settle();
    let url = |h: &Harness| {
        let bw = h.state().content.browser.as_ref().unwrap();
        bw.current_url().map(str::to_string)
    };
    assert_eq!(url(&h).as_deref(), Some("vfs://home/user/form.html"));

    // The field is at the top left of the page, below the URL bar.
    let (x, y, _, _) = h.windows()[0].content;
    h.click(x + 40, y + 76);

    set_system(&mut h, "two\nwords");
    h.key_with(Key::Char('v'), Modifiers::CTRL);
    h.key_with(Key::Char('c'), Modifiers::CTRL);
    assert_eq!(system(&mut h).as_deref(), Some("two words"));
}

/// `open Browser <file>` and `browse <file>` said the Browser opens no files.
#[test]
fn the_terminal_opens_pages_in_the_browser() {
    let mut h = Harness::new("modern");
    h.vfs_mut()
        .write("/home/user/a.html", b"<title>A page</title>")
        .unwrap();
    h.vfs_mut().write("/home/user/b.html", b"<p>B").unwrap();
    for (command, url) in [
        ("open Browser /home/user/a.html", "vfs://home/user/a.html"),
        ("cd /home/user; browse a.html", "vfs://home/user/a.html"),
        (
            "open browser vfs://home/user/b.html",
            "vfs://home/user/b.html",
        ),
    ] {
        h.open_app("Terminal");
        h.terminal(command);
        h.settle();
        let bw = h.state().content.browser.as_ref().expect("browser open");
        assert_eq!(bw.current_url(), Some(url), "{command}");
    }
}

/// Tab went from link to link only, and `autofocus` did nothing.
#[test]
fn tab_goes_through_the_fields_of_a_page() {
    let mut h = Harness::new("modern");
    h.vfs_mut()
        .write(
            "/home/user/form.html",
            b"<form><input autofocus><a href=x>a link</a><input></form>",
        )
        .unwrap();
    h.open_app("Terminal");
    h.terminal("open Browser /home/user/form.html");
    h.settle();
    h.type_text("first");
    h.key_with(Key::Char('a'), Modifiers::CTRL);
    h.key_with(Key::Char('c'), Modifiers::CTRL);
    assert_eq!(system(&mut h).as_deref(), Some("first"));
    h.key(Key::Tab);
    h.key(Key::Tab);
    h.type_text("last");
    h.key_with(Key::Char('c'), Modifiers::CTRL);
    assert_eq!(system(&mut h).as_deref(), Some("last"));
    h.key_with(Key::Tab, Modifiers::SHIFT);
    h.key_with(Key::Tab, Modifiers::SHIFT);
    h.key_with(Key::Char('c'), Modifiers::CTRL);
    assert_eq!(system(&mut h).as_deref(), Some("first"));
}
