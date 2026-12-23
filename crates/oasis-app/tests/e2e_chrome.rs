#![allow(clippy::unwrap_used)] // Test code -- unwrap is acceptable.
//! The shell around the apps, driven the way a user does: start menu search,
//! taskbar with many windows, window switcher, context menus, dashboard
//! pages, minimized windows and toasts.

use oasis_app::Mode;
use oasis_app::harness::Harness;
use oasis_core::bottombar::MediaTab;
use oasis_core::input::{Button, InputEvent, Key, Modifiers, Trigger};
use oasis_core::skin::builtin::builtin_names;
use oasis_core::toast::ToastLevel;

fn boot(skin: &str) -> Harness {
    let mut h = Harness::new(skin);
    h.settle();
    h
}

fn open_all(h: &mut Harness) -> usize {
    let mut titles: Vec<String> = h.state().content.apps.titles().map(Into::into).collect();
    titles.push("Browser".into());
    for t in &titles {
        h.open_app(t);
    }
    h.settle();
    // (Skins without a window manager open the Terminal fullscreen.)
    let open = h.windows().len();
    assert!(open >= titles.len() - 1, "{open} of {}", titles.len());
    open
}

fn active_title(h: &Harness) -> Option<String> {
    let id = h.active_window()?;
    h.windows()
        .into_iter()
        .find(|w| w.id == id)
        .map(|w| w.title)
}

fn center((x, y, w, h): (i32, i32, u32, u32)) -> (i32, i32) {
    (x + w as i32 / 2, y + h as i32 / 2)
}

/// Centers a click on the SDI object `name`.
fn click_object(h: &mut Harness, name: &str) {
    let rect = h.sdi_rect(name).unwrap_or_else(|| panic!("no {name}"));
    let (x, y) = center(rect);
    h.click(x, y);
}

fn popup_labels(h: &Harness) -> Vec<String> {
    let popup = h.state().ui.popup.as_ref();
    popup.map_or_else(Vec::new, |p| {
        p.items().iter().map(|i| i.label.clone()).collect()
    })
}

/// Click the row of the open pop-up list labelled `label`.
fn pick(h: &mut Harness, label: &str) {
    h.run_frames(1);
    let (x, y, w, hh) = h.find_sdi_text(label).unwrap_or_else(|| {
        panic!("no row {label:?} in {:?}", popup_labels(h));
    });
    h.click(x + w.max(4) as i32 / 2, y + hh.max(4) as i32 / 2);
}

/// Taskbar labels used to be drawn at the position their button had before
/// more windows opened, and the buttons ran on over the clock.
#[test]
fn a_full_taskbar_stays_clear_of_itself_and_the_clock() {
    let runs: Vec<_> = builtin_names()
        .iter()
        .map(|skin| std::thread::spawn(move || check_full_taskbar(skin)))
        .collect();
    for run in runs {
        run.join().unwrap();
    }
}

fn check_full_taskbar(skin: &str) {
    let mut h = boot(skin);
    let total = open_all(&mut h);
    let active = h.active_window().unwrap();
    let ui = &h.state().ui;
    let (_, end) = ui.bottom_bar.taskbar_span();
    let mut right = 0;
    let mut shown = 0;
    for i in 0..total {
        let Some((x, _, w, _)) = h.sdi_rect(&format!("taskbar_btn_{i}")) else {
            break;
        };
        let obj = h.shell.sdi.get(&format!("taskbar_btn_{i}")).unwrap();
        if !obj.visible {
            break;
        }
        assert!(x >= right, "{skin}: button {i} overlaps its neighbour");
        let label = h.shell.sdi.get(&format!("taskbar_btn_{i}_text")).unwrap();
        let text = label.text.as_deref().unwrap_or("");
        let text_w = oasis_core::text_fit::text_width(text, label.font_size) as i32;
        assert!(
            label.x >= x && label.x + text_w <= x + w as i32,
            "{skin}: label {text:?} leaves button {i}"
        );
        right = x + w as i32;
        shown += 1;
    }
    assert!(shown > 0 && right <= end, "{skin}: {right} > {end}");
    // The active window keeps a button, and the rest are one click away.
    let y = h.sdi_rect("taskbar_btn_0").map(center).unwrap().1;
    assert!(
        (0..right).any(|x| ui.taskbar.hit_test(x, y) == Some(active.as_str())),
        "{skin}: the active window has no button"
    );
    let more = h.shell.sdi.get("taskbar_more").is_ok_and(|o| o.visible);
    assert_eq!(more, shown < total, "{skin}: {shown} of {total}");
    if more {
        let (x, _, w, _) = h.sdi_rect("taskbar_more").unwrap();
        assert!(x + w as i32 <= end + 1, "{skin}: +N over the clock");
        click_object(&mut h, "taskbar_more");
        assert_eq!(popup_labels(&h).len(), total, "{skin}");
        // The last row is the window used longest ago.
        h.button(Button::Up);
        h.button(Button::Confirm);
        assert_ne!(h.active_window().unwrap(), active, "{skin}");
        assert!(h.state().ui.popup.is_none());
    }
}

#[test]
fn resting_on_a_cut_taskbar_label_shows_the_whole_title() {
    let mut h = boot("classic");
    open_all(&mut h);
    let (x, y) = center(h.sdi_rect("taskbar_btn_0").unwrap());
    h.move_to(x, y);
    let shown = |h: &Harness| h.shell.sdi.get("taskbar_tip").is_ok_and(|o| o.visible);
    assert!(!shown(&h), "not at once");
    h.run_frames(40);
    assert!(shown(&h));
    h.move_to(x, 100);
    h.run_frames(2);
    assert!(!shown(&h));
}

#[test]
fn typing_in_the_start_menu_finds_and_launches_an_app() {
    for skin in ["classic", "xp", "desktop", "vaporwave"] {
        let mut h = boot(skin);
        h.key_with(Key::F(1), Modifiers::ALT);
        assert!(h.state().ui.start_menu.open, "{skin}");
        // "q" and "e" are also the trigger keys.
        h.type_text("pack");
        assert_eq!(h.state().ui.start_menu.shown_labels(), ["Package Manager"]);
        h.key(Key::Enter);
        h.settle();
        assert!(h.find_window("Package Manager").is_some(), "{skin}");
        assert!(!h.state().ui.start_menu.open, "{skin}");
        // The search starts afresh next time, over an app window too.
        h.key_with(Key::Escape, Modifiers::CTRL);
        assert_eq!(h.state().ui.start_menu.query(), "");
        h.type_text("zzz");
        assert!(h.state().ui.start_menu.shown_labels().is_empty());
        h.key(Key::Enter);
        assert_eq!(h.windows().len(), 1, "{skin}: no match launches nothing");
        for _ in 0..3 {
            h.key(Key::Backspace);
        }
        assert!(!h.state().ui.start_menu.is_listing_apps(), "{skin}");
        h.key(Key::Escape);
        h.settle();
        assert!(!h.state().ui.start_menu.open);
        assert_eq!(h.windows().len(), 1, "{skin}: the window kept its input");
    }
}

#[test]
fn every_app_is_in_the_start_menu_by_mouse_and_by_dpad() {
    let mut h = boot("desktop");
    let total = h.state().content.apps.titles().count() + 1;
    click_object(&mut h, "start_btn_bg");
    h.settle();
    click_object(&mut h, "sm_apps_line");
    assert_eq!(h.state().ui.start_menu.shown_labels().len(), total);
    h.scroll(1);
    h.run_frames(2);
    assert!(h.state().ui.start_menu.open, "the wheel scrolls the list");
    h.button(Button::Cancel);
    assert!(!h.state().ui.start_menu.is_listing_apps());
    // D-pad: down past the pinned items to "All apps".
    for _ in 0..8 {
        h.button(Button::Down);
    }
    h.button(Button::Confirm);
    assert!(h.state().ui.start_menu.is_listing_apps());
    for _ in 0..total {
        h.button(Button::Down);
    }
    h.button(Button::Confirm);
    h.settle();
    assert_eq!(h.windows().len(), 1);
}

#[test]
fn the_app_list_stays_on_screen_in_every_skin() {
    for skin in builtin_names() {
        let mut h = boot(skin);
        if h.mode() == Mode::Terminal || !h.state().skin.features.start_menu {
            continue;
        }
        h.key_with(Key::F(1), Modifiers::ALT);
        h.type_text("a");
        h.run_frames(40);
        let (_, y, _, _) = h.sdi_rect("sm_bg").unwrap();
        assert!(y >= 0, "{skin}: the menu starts at {y}");
    }
}

#[test]
fn alt_tab_shows_the_windows_in_the_order_used() {
    let mut h = boot("classic");
    for app in ["Calculator", "Paint", "Settings"] {
        h.open_app(app);
    }
    h.settle();
    h.key_with(Key::Tab, Modifiers::ALT);
    h.run_frames(1);
    assert_eq!(active_title(&h).as_deref(), Some("Paint"));
    assert!(h.shell.sdi.get("popup_bg").unwrap().visible, "list shown");
    h.key_with(Key::Tab, Modifiers::ALT);
    assert_eq!(active_title(&h).as_deref(), Some("Calculator"));
    h.key_with(Key::Tab, Modifiers::ALT | Modifiers::SHIFT);
    assert_eq!(active_title(&h).as_deref(), Some("Paint"));
    h.run_frames(90);
    assert!(!h.shell.sdi.get("popup_bg").unwrap().visible, "list gone");
    // After the pause one step goes back to the window before.
    h.key_with(Key::Tab, Modifiers::ALT);
    assert_eq!(active_title(&h).as_deref(), Some("Settings"));
    h.run_frames(90);
    // The gamepad's shoulder buttons do the same.
    h.trigger(Trigger::Right);
    assert_eq!(active_title(&h).as_deref(), Some("Paint"));
}

#[test]
fn alt_tab_reaches_minimized_windows_and_leaves_the_passed_ones_alone() {
    let mut h = boot("classic");
    for app in ["Calculator", "Paint", "Settings"] {
        h.open_app(app);
        h.settle();
        if app != "Settings" {
            h.key_with(Key::Down, Modifiers::SUPER);
            h.settle();
        }
    }
    let minimized = |h: &Harness, t: &str| h.find_window(t).unwrap().minimized;
    assert!(minimized(&h, "Paint") && minimized(&h, "Calculator"));
    h.key_with(Key::Tab, Modifiers::ALT);
    let first = active_title(&h).unwrap();
    assert!(!minimized(&h, &first));
    h.key_with(Key::Tab, Modifiers::ALT);
    let second = active_title(&h).unwrap();
    h.settle();
    assert_ne!(first, second);
    assert!(minimized(&h, &first), "passed over: minimized again");
    assert!(!minimized(&h, &second));
}

#[test]
fn close_shortcuts_close_the_window_and_then_quit() {
    let mut h = boot("classic");
    h.open_app("Calculator");
    h.open_app("Text Editor");
    h.settle();
    h.type_text("unsaved");
    // Unsaved text: the editor asks first.
    h.key_with(Key::F(4), Modifiers::ALT);
    h.settle();
    assert!(h.find_window("Text Editor").is_some());
    h.key(Key::Char('d'));
    h.settle();
    assert!(h.find_window("Text Editor").is_none());
    h.key_with(Key::Char('w'), Modifiers::SUPER);
    h.settle();
    assert!(h.windows().is_empty());
    assert!(!h.quit_requested());
    h.key_with(Key::F(4), Modifiers::ALT);
    assert!(h.quit_requested());
}

#[test]
fn right_click_opens_menus_instead_of_launching() {
    let mut h = boot("classic");
    let (x, y) = center(h.app_icon_rect("Calculator").unwrap());
    h.right_click(x, y);
    h.settle();
    assert!(h.windows().is_empty(), "a right click must not launch");
    pick(&mut h, "Open");
    h.settle();
    let win = h.find_window("Calculator").unwrap();

    // Titlebar menu, then its keyboard twin.
    h.right_click(win.frame.0 + 30, win.frame.1 + 4);
    assert!(popup_labels(&h).contains(&"Minimize".to_string()));
    pick(&mut h, "Maximize");
    h.settle();
    h.key_with(Key::Space, Modifiers::SUPER);
    assert_eq!(popup_labels(&h)[0], "Restore");
    h.key(Key::Enter);
    h.settle();
    let back = h.find_window("Calculator").unwrap();
    assert_eq!(
        (back.frame.0, back.frame.1, back.frame.2),
        (win.frame.0, win.frame.1, win.frame.2)
    );

    // Taskbar button.
    let (x, y) = center(h.sdi_rect("taskbar_btn_0").unwrap());
    h.right_click(x, y);
    pick(&mut h, "Close");
    h.settle();
    assert!(h.windows().is_empty());

    // Clicking elsewhere only dismisses the menu.
    let (x, y) = center(h.app_icon_rect("Paint").unwrap());
    h.right_click(5, 100);
    assert!(h.state().ui.popup.is_some());
    h.click(x, y);
    h.settle();
    assert!(h.state().ui.popup.is_none() && h.windows().is_empty());
}

#[test]
fn dragged_icons_can_be_arranged_again() {
    let mut h = boot("xp");
    let app = h.dashboard_apps()[0].clone();
    let home = h.app_icon_rect(&app).unwrap();
    h.drag(center(home), (500, 400), 6);
    h.settle();
    assert_ne!(h.app_icon_rect(&app).unwrap(), home);
    h.right_click(700, 300);
    pick(&mut h, "Arrange icons");
    h.settle();
    assert_eq!(h.app_icon_rect(&app).unwrap(), home);
}

#[test]
fn dashboard_pages_turn_by_dot_wheel_key_and_dpad() {
    let mut h = boot("psix-hifi");
    h.run_frames(200); // the bars fade in after the boot splash
    let page = |h: &Harness| h.state().ui.dashboard.page;
    // Four, or five when the build includes the YouTube app.
    let last = h.state().ui.dashboard.page_count() - 1;
    assert!(last >= 3);
    let dots: Vec<_> = h
        .shell
        .sdi
        .names()
        .filter(|n| n.starts_with("bar_page_"))
        .map(str::to_string)
        .collect();
    assert!(dots.len() > last, "{dots:?}");
    let mut centers: Vec<_> = dots
        .iter()
        .filter(|n| h.shell.sdi.get(n).unwrap().visible)
        .map(|n| center(h.sdi_rect(n).unwrap()))
        .collect();
    centers.sort_unstable();
    h.click(centers[last - 1].0, centers[last - 1].1);
    h.settle();
    assert_eq!(page(&h), last - 1);
    h.move_to(200, 120);
    h.run_frames(30); // the wheel waits for a page to arrive
    h.scroll(1);
    h.settle();
    assert_eq!(page(&h), last);
    h.run_frames(30);
    h.scroll(1);
    assert_eq!(page(&h), last, "no wrap-around");
    h.key(Key::PageUp);
    h.settle();
    assert_eq!(page(&h), last - 1);
    h.click(centers[2].0, centers[2].1);
    h.settle();
    assert_eq!(page(&h), 2);

    // The d-pad walks through every icon of a page and on to the next.
    let mut seen = std::collections::BTreeSet::new();
    for _ in 0..12 {
        let dash = &h.state().ui.dashboard;
        seen.insert(dash.selected_app().unwrap().title.clone());
        h.button(Button::Up);
        h.settle();
    }
    assert_eq!(page(&h), 0);
    assert_eq!(seen.len(), 7, "{seen:?}");
}

#[test]
fn media_tabs_are_clickable() {
    let mut h = boot("classic");
    h.state_mut().skin.features.show_media_tabs = true;
    h.settle();
    click_object(&mut h, "bar_btab_0");
    h.settle();
    assert_eq!(h.state().ui.bottom_bar.active_tab, MediaTab::Audio);
    click_object(&mut h, "bar_btab_0");
    h.settle();
    assert_eq!(h.state().ui.bottom_bar.active_tab, MediaTab::None);
}

/// A media page hides the icons. Most skins draw no tab to leave it by, so
/// it looked as if every app was gone.
#[test]
fn a_media_page_is_left_with_escape_and_with_the_skin() {
    let mut h = boot("xp");
    h.send(&[InputEvent::TriggerPress(Trigger::Right)]);
    h.settle();
    assert_eq!(h.state().ui.bottom_bar.active_tab, MediaTab::Audio);
    h.key(Key::Escape);
    h.settle();
    assert!(!h.quit_requested(), "Escape goes back to the icons first");
    assert_eq!(h.state().ui.bottom_bar.active_tab, MediaTab::None);

    let mut h = boot("psix-hifi");
    h.send(&[InputEvent::TriggerPress(Trigger::Right)]);
    h.terminal("skin xp");
    h.settle();
    assert_eq!(h.state().ui.bottom_bar.active_tab, MediaTab::None);
}

/// With every window minimized the dashboard came back without its taskbar:
/// the windows could not be reached, and Escape quit with their unsaved work.
#[test]
fn minimized_windows_stay_reachable_from_the_dashboard() {
    for skin in ["classic", "xp", "psix-hifi"] {
        let mut h = boot(skin);
        h.open_app("Text Editor");
        h.settle();
        h.type_text("draft");
        h.key_with(Key::Down, Modifiers::SUPER);
        h.settle();
        assert_eq!(h.mode(), Mode::Dashboard, "{skin}");
        h.key(Key::Escape);
        assert!(!h.quit_requested(), "{skin}: first Escape only warns");
        assert!(h.sdi_text_contains("Open windows: 1"), "{skin}");
        click_object(&mut h, "taskbar_btn_0");
        h.settle();
        assert_eq!(h.mode(), Mode::Desktop, "{skin}");
        assert!(!h.find_window("Text Editor").unwrap().minimized);
        h.key_with(Key::Down, Modifiers::SUPER);
        h.settle();
        h.run_frames(300);
        h.key(Key::Escape);
        h.key(Key::Escape);
        assert!(h.quit_requested(), "{skin}: the second Escape quits");
    }
}

/// Closing the host's window quit on the spot, unsaved work and all.
#[test]
fn closing_the_host_window_asks_about_unsaved_work() {
    let mut h = boot("xp");
    h.open_app("Text Editor");
    h.settle();
    h.type_text("draft");
    h.key_with(Key::Down, Modifiers::SUPER);
    h.open_app("Calculator");
    h.settle();
    h.send(&[InputEvent::Quit]);
    h.settle();
    assert!(!h.quit_requested(), "the first close asks");
    assert_eq!(h.active_window().as_deref(), Some("text_editor"));
    assert!(!h.find_window("Text Editor").unwrap().minimized);
    assert!(
        h.text_drawn_contains("Save changes to"),
        "{:?}",
        h.frame_text()
    );
    h.key(Key::Char('d'));
    h.settle();
    assert!(h.find_window("Text Editor").is_none());
    h.send(&[InputEvent::Quit]);
    assert!(h.quit_requested(), "nothing unsaved is left");

    let mut h = boot("xp");
    h.open_app("Text Editor");
    h.settle();
    h.type_text("draft");
    h.send(&[InputEvent::Quit, InputEvent::Quit]);
    assert!(h.quit_requested(), "closing again insists");
}

/// "Exit" in the start menu quit on the spot, unsaved work and all.
#[test]
fn start_menu_exit_asks_about_unsaved_work() {
    let mut h = boot("xp");
    h.open_app("Text Editor");
    h.settle();
    h.type_text("draft");
    let exit = |h: &mut Harness| {
        click_object(h, "start_btn_bg");
        h.run_frames(40);
        assert!(h.click_sdi_text("Exit"));
    };
    exit(&mut h);
    h.settle();
    assert!(!h.quit_requested(), "the first time asks");
    assert!(h.text_drawn_contains("Save changes to"));
    h.key(Key::Char('d'));
    h.settle();
    exit(&mut h);
    assert!(h.quit_requested(), "nothing unsaved is left");
}

/// A right click on the open start menu acted on the desktop behind it.
#[test]
fn right_click_on_the_start_menu_stays_there_and_elsewhere_closes_it() {
    let mut h = boot("xp");
    click_object(&mut h, "start_btn_bg");
    h.settle();
    let (x, y) = center(h.sdi_rect("sm_bg").unwrap());
    h.right_click(x, y);
    assert!(h.state().ui.start_menu.is_open());
    assert!(h.state().ui.popup.is_none());
    // On the taskbar's empty end there is no menu to open.
    let (w, bottom) = (h.size().0 as i32, h.size().1 as i32);
    h.right_click(w / 2, bottom - 4);
    assert!(h.state().ui.popup.is_none());
    assert!(!h.state().ui.start_menu.is_open());
}

/// The start menu showed plain squares where the icons go.
#[test]
fn start_menu_items_show_icons() {
    use std::collections::HashSet;
    for skin in ["xp", "classic", "win95", "gnome", "psix-tribute"] {
        let mut h = boot(skin);
        click_object(&mut h, "start_btn_bg");
        h.run_frames(60);
        h.render_now();
        for item in 0..6 {
            let name = format!("sm_item_icon_{item}");
            let (x, y, w, ht) = h.sdi_rect(&name).unwrap();
            // Along the middle, so a tile's round corners do not count.
            let mid = (y + ht as i32 / 2) as u32;
            let row: HashSet<_> = (x..x + w as i32).map(|x| h.pixel(x as u32, mid)).collect();
            assert!(row.len() > 1, "{skin}: item {item} is a flat square");
        }
    }
}

/// Found by the fuzz: the terminal opened behind the fullscreen app, and the
/// screen was blank.
#[test]
fn the_terminal_opened_from_a_fullscreen_app_is_visible() {
    let mut h = boot("vaporwave");
    h.open_app("Games");
    h.settle();
    h.key(Key::F(11));
    h.settle();
    h.button(Button::Start);
    h.settle();
    h.render_now();
    assert_eq!(h.mode(), Mode::Terminal);
    assert!(h.text_drawn_contains("Type"), "{:?}", h.frame_text());
}

#[test]
fn clicking_a_toast_dismisses_it_and_long_ones_are_cut() {
    let mut h = boot("classic");
    let text = "word ".repeat(60);
    h.state_mut()
        .toasts
        .show(text.clone(), ToastLevel::Info, 600);
    h.run_frames(30);
    assert!(!h.sdi_text_contains(text.trim_end()), "cut to the toast");
    // Newest at the bottom, below the skin's own greeting.
    let mut slots: Vec<String> = (0..4).map(|i| format!("toast_bg_{i}")).collect();
    slots.retain(|n| h.shell.sdi.get(n).is_ok_and(|o| o.visible));
    let shown = slots.len();
    click_object(&mut h, &slots[shown - 1]);
    h.run_frames(60);
    assert!(!h.sdi_text_contains("word word"));
    assert!(h.windows().is_empty(), "the click stopped at the toast");
}

#[test]
fn a_reopened_window_comes_back_where_it_was_left() {
    let mut h = boot("xp");
    h.open_app("Calculator");
    h.settle();
    let win = h.find_window("Calculator").unwrap();
    let grip = (win.frame.0 + 40, win.frame.1 + 5);
    h.drag(grip, (grip.0 + 120, grip.1 + 90), 6);
    h.settle();
    let moved = h.find_window("Calculator").unwrap();
    assert_ne!((moved.frame.0, moved.frame.1), (win.frame.0, win.frame.1));
    assert!(h.close_window("Calculator"));
    h.settle();
    h.open_app("Calculator");
    h.settle();
    let back = h.find_window("Calculator").unwrap();
    assert_eq!((back.frame.0, back.frame.1), (moved.frame.0, moved.frame.1));
}

/// Found by the fuzz: the last window's close led to a dashboard the skin
/// does not have, an empty screen, instead of back to its terminal.
#[test]
fn closing_the_last_window_of_a_terminal_skin_returns_to_the_terminal() {
    for escape in [false, true] {
        let mut h = boot("corrupted");
        assert_eq!(h.mode(), Mode::Terminal);
        h.open_app("Calculator");
        h.settle();
        assert_eq!(h.mode(), Mode::Desktop);
        if escape {
            h.key(Key::Escape);
        } else {
            assert!(h.close_window("Calculator"));
        }
        h.settle();
        assert!(h.windows().is_empty());
        assert_eq!(h.mode(), Mode::Terminal);
    }
}

/// Skins without a window manager open the Terminal over the whole screen,
/// where only the keyboard used to lead back.
#[test]
fn a_click_leaves_the_fullscreen_terminal() {
    for skin in builtin_names() {
        let mut h = boot(skin);
        if h.mode() == Mode::Terminal {
            assert!(h.sdi_rect("term_close").is_none(), "{skin}: leads nowhere");
            continue;
        }
        h.button(Button::Start);
        h.settle();
        assert_eq!(h.mode(), Mode::Terminal, "{skin}");
        let (x, y, w, hh) = h.sdi_rect("term_close").unwrap();
        let (_, top, ..) = h.sdi_rect("terminal_bg").unwrap();
        // (The desktop skin has no status bar, so no strip above the text.)
        if h.state().active_theme.statusbar_height > 0 {
            assert!(y + hh as i32 <= top + 2, "{skin}: the button covers text");
        }
        assert!(w >= 14 && hh >= 12, "{skin}: too small to hit");
        h.click(x - 20, y + 2);
        h.settle();
        assert_eq!(h.mode(), Mode::Terminal, "{skin}: a click beside it");
        // The corner of the screen is part of it.
        h.click(h.size().0 as i32 - 1, 0);
        h.settle();
        assert_eq!(h.mode(), Mode::Dashboard, "{skin}");
        assert!(h.sdi_rect("term_close").is_none(), "{skin}: left behind");
    }
}
