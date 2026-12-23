//! Shell chrome that takes input ahead of windows and icons, the same on the
//! dashboard and over windows: toasts, the start menu, the bottom bar
//! (taskbar, page dots, media tabs), pop-up lists, the window switcher and
//! the shell's own shortcuts.

use oasis_core::bottombar::BarHit;
use oasis_core::input::{Button, InputEvent, Key, Modifiers};
use oasis_core::popup::{PopupAnchor, PopupChoice, PopupEvent, PopupItem, PopupList};
use oasis_core::sdi::SdiRegistry;
use oasis_core::startmenu::StartMenuState;
use oasis_core::toast::ToastLevel;
use oasis_core::vfs::MemoryVfs;
use oasis_core::window_switcher;

use crate::app_state::{AppState, Mode};
use crate::icon_drag;
use crate::launch::{self, LaunchOpts};
use crate::ui_sound::UiSound;
use crate::windows::{CloseHow, close_app_window, exit_kiosk};

use super::{InputResult, bar_press, desktop, launch_dashboard_icon, start_menu_press};

/// Frames within which a second Escape on the dashboard quits although
/// windows are open.
const QUIT_CONFIRM_FRAMES: u64 = 240;

/// Whether the shell chrome is on screen and takes input: not in the
/// terminal, the on-screen keyboard or behind a kiosk-fullscreen app.
fn chrome_active(state: &AppState) -> bool {
    matches!(state.mode, Mode::Dashboard | Mode::Desktop) && state.content.fullscreen_app.is_none()
}

/// Give the start menu the list of launchable apps before it opens.
pub(super) fn offer_apps(state: &mut AppState) {
    if !state.ui.start_menu.is_open() {
        let titles = launch::launchable_titles(state);
        let titles = titles.iter().map(String::as_str);
        let apps = StartMenuState::app_items(titles, &state.active_theme);
        state.ui.start_menu.set_apps(apps);
    }
}

/// Open or close the start menu from the keyboard.
fn toggle_start_menu(state: &mut AppState) {
    offer_apps(state);
    if state.ui.start_menu.is_open() {
        state.ui.start_menu.close();
    } else {
        state.ui.start_menu.open_with_keyboard();
    }
    state.ui.popup = None;
    state.ui_sounds.push(UiSound::Click);
}

/// The shell's shortcuts, available with and without windows:
///
/// | Shortcut | Action |
/// |---|---|
/// | Alt+Tab or Alt+\` (with Shift: backward) | Switch windows, minimized ones included |
/// | Alt+F1 or Ctrl+Escape | Open / close the start menu |
/// | Alt+F4, Super+W or Ctrl+Alt+W | Close the active window (the app may ask first) |
/// | Super+Space or Ctrl+Alt+Space | Menu of the active window |
/// | Page Up / Page Down | Dashboard pages |
///
/// Returns `None` when `key` is not one of them.
pub(super) fn shell_shortcut(
    key: Key,
    mods: Modifiers,
    state: &mut AppState,
    sdi: &mut SdiRegistry,
    vfs: &MemoryVfs,
) -> Option<InputResult> {
    if !chrome_active(state) {
        return None;
    }
    let alt = mods.only(Modifiers::ALT);
    let wm_mod = mods.only(Modifiers::SUPER) || mods.only(Modifiers::CTRL | Modifiers::ALT);
    match key {
        _ if is_switch_key(key, mods) => {
            switch_window(!mods.shift(), state, sdi);
        },
        Key::F(1) if alt && state.skin.features.start_menu => toggle_start_menu(state),
        Key::Escape if mods.only(Modifiers::CTRL) && state.skin.features.start_menu => {
            toggle_start_menu(state);
        },
        Key::F(4) if alt => {
            if state.wm.window_count() == 0 {
                return Some(InputResult::Quit);
            }
            close_active(state, sdi, vfs);
        },
        Key::Char('w') if wm_mod => close_active(state, sdi, vfs),
        Key::Space if wm_mod => {
            if let Some(win) = state
                .wm
                .active_window()
                .and_then(|id| state.wm.get_window(id))
            {
                let below = state.wm.theme().titlebar_height as i32;
                let anchor = PopupAnchor::At(win.x, win.y.saturating_add(below));
                let id = win.id.to_string();
                open_window_menu(&id, anchor, state);
            }
        },
        Key::PageDown | Key::PageUp
            if mods.is_empty()
                && state.mode == Mode::Dashboard
                && state.ui.popup.is_none()
                && !state.ui.start_menu.is_open() =>
        {
            let step = if key == Key::PageDown { 1 } else { -1 };
            let page = state.ui.dashboard.page.checked_add_signed(step);
            if crate::render::dashboard_icons_visible(state)
                && page.is_some_and(|page| state.ui.dashboard.go_to_page(page))
            {
                icon_drag::page_changed(state);
            }
        },
        _ => return None,
    }
    Some(InputResult::Continue)
}

/// Whether this key press steps the window switcher.
pub(super) fn is_switch_key(key: Key, mods: Modifiers) -> bool {
    matches!(key, Key::Tab | Key::Char('`'))
        && (mods.only(Modifiers::ALT) || mods.only(Modifiers::ALT | Modifiers::SHIFT))
}

/// Focus the next window in the order they were used, showing the list.
pub(super) fn switch_window(forward: bool, state: &mut AppState, sdi: &mut SdiRegistry) {
    state.ui.popup = None;
    state.ui.start_menu.close();
    state
        .ui
        .switcher
        .step(forward, &mut state.wm, sdi, &state.active_theme);
}

fn close_active(state: &mut AppState, sdi: &mut SdiRegistry, vfs: &MemoryVfs) {
    if let Some(id) = state.wm.active_window().map(str::to_string) {
        close_app_window(state, sdi, vfs, &id, CloseHow::UserChrome);
    }
}

/// Escape on the dashboard quits, but not at once while (minimized) windows
/// are still open: their unsaved work would go with them.
pub(super) fn dashboard_cancel(state: &mut AppState) -> InputResult {
    let open = state.wm.window_count();
    let confirmed = state
        .ui
        .quit_warned_at
        .is_some_and(|at| state.frame_counter.saturating_sub(at) <= QUIT_CONFIRM_FRAMES);
    if open == 0 || confirmed {
        return InputResult::Quit;
    }
    state.ui.quit_warned_at = Some(state.frame_counter);
    state.toasts.show(
        oasis_core::i18n::tr!("shell.quit_open_windows", count = open),
        ToastLevel::Warning,
        state.active_theme.toast.ttl,
    );
    InputResult::Continue
}

/// A click on the chrome shared by the dashboard and the desktop. `None`
/// when it hit none of it and belongs to a window or an icon.
pub(super) fn chrome_click(
    x: i32,
    y: i32,
    state: &mut AppState,
    sdi: &mut SdiRegistry,
    vfs: &MemoryVfs,
) -> Option<InputResult> {
    if state.content.fullscreen_app.is_some() {
        return None;
    }
    if state.toasts.dismiss_at(sdi, &state.active_theme, x, y) {
        return Some(InputResult::Continue);
    }
    // The start menu takes priority over everything else so it stays
    // reachable while app windows are open.
    if let Some(result) = start_menu_press(x, y, state, sdi, vfs) {
        return Some(result);
    }
    // Desktop indicator (prev/next arrows).
    if let Some(hit) = state.ui.taskbar.desktop_hit_test(x, y) {
        match hit {
            oasis_core::taskbar::DesktopHit::Prev => state.ui.desktops.switch_prev(),
            oasis_core::taskbar::DesktopHit::Next => state.ui.desktops.switch_next(),
        };
        return Some(InputResult::Continue);
    }
    if let Some(left) = state.ui.taskbar.overflow_hit(x, y) {
        state.ui.popup = window_switcher::window_list(&state.wm, left, &state.active_theme);
        state.ui_sounds.push(UiSound::Click);
        return Some(InputResult::Continue);
    }
    if let Some(id) = state.ui.taskbar.hit_test(x, y).map(str::to_string) {
        desktop::taskbar_click(&id, state, sdi);
        return Some(InputResult::Continue);
    }
    match state.ui.bottom_bar.hit_test(sdi, x, y) {
        // The media tabs' pages only show without windows; the icons behind
        // the windows are live.
        Some(BarHit::Tab(_)) if state.mode == Mode::Desktop => None,
        Some(hit) => {
            bar_press(hit, state);
            Some(InputResult::Continue)
        },
        None => None,
    }
}

/// Input while a pop-up list is open. `None` when the event is not for it.
pub(super) fn popup_event(
    event: &InputEvent,
    state: &mut AppState,
    sdi: &mut SdiRegistry,
    vfs: &mut MemoryVfs,
) -> Option<InputResult> {
    let popup = state.ui.popup.as_mut()?;
    // A right click elsewhere opens the menu there instead.
    if matches!(event, InputEvent::ContextClick { .. }) {
        state.ui.popup = None;
        return None;
    }
    let outcome = popup.handle_event(event)?;
    if matches!(event, InputEvent::ButtonPress(Button::Up | Button::Down)) {
        state.ui_sounds.push_nav(state.frame_counter);
    }
    match outcome {
        PopupEvent::Open => {},
        PopupEvent::Dismissed => state.ui.popup = None,
        PopupEvent::Picked(choice) => {
            state.ui.popup = None;
            apply_choice(choice, state, sdi, vfs);
        },
    }
    Some(InputResult::Continue)
}

fn apply_choice(
    choice: PopupChoice,
    state: &mut AppState,
    sdi: &mut SdiRegistry,
    vfs: &mut MemoryVfs,
) {
    match choice {
        PopupChoice::RaiseWindow(id) => launch::raise_window(&mut state.wm, &id, sdi),
        PopupChoice::Window(id, action) => {
            exit_kiosk(state, sdi, &id);
            if !window_switcher::apply_window_action(&mut state.wm, &id, action, sdi) {
                close_app_window(state, sdi, vfs, &id, CloseHow::UserChrome);
            }
        },
        PopupChoice::LaunchIcon(idx) => {
            let fade = state.mode == Mode::Dashboard;
            launch_dashboard_icon(state, sdi, vfs, idx, fade);
        },
        PopupChoice::LaunchApp(title) => {
            let opts = LaunchOpts::USER_NO_FADE;
            if let Err(msg) = launch::open_by_title(state, sdi, vfs, &title, None, opts) {
                log::warn!("desktop menu: {msg}");
            }
        },
        PopupChoice::ArrangeIcons => icon_drag::arrange(state, vfs),
    }
}

fn open_window_menu(id: &str, anchor: PopupAnchor, state: &mut AppState) {
    state.ui.popup = window_switcher::window_menu(&state.wm, id, anchor, &state.active_theme);
}

/// A right click: the menu of the taskbar button, titlebar, icon or desktop
/// under the pointer. Window content has none.
pub(super) fn context_click(x: i32, y: i32, state: &mut AppState) {
    if !chrome_active(state) || state.wm.has_modal() {
        return;
    }
    state.ui.start_menu.close();
    let at = PopupAnchor::At(x, y);
    if let Some(id) = state.ui.taskbar.hit_test(x, y).map(str::to_string) {
        open_window_menu(&id, at, state);
        return;
    }
    let theme = &state.active_theme;
    let on_bars =
        y >= oasis_core::bottombar::bottom_bar_y(theme) || y < theme.statusbar_height as i32;
    if on_bars {
        return;
    }
    if let Some(id) = state.wm.window_at(x, y).map(str::to_string) {
        let titlebar = state
            .wm
            .get_window(&id)
            .and_then(|w| w.titlebar_rect(state.wm.theme()));
        if titlebar.is_some_and(|(tx, ty, tw, th)| {
            x >= tx && x < tx + tw as i32 && y >= ty && y < ty + th as i32
        }) {
            open_window_menu(&id, at, state);
        }
        return;
    }
    if !crate::render::dashboard_icons_visible(state) {
        return;
    }
    let dashboard = &mut state.ui.dashboard;
    let mut title = String::new();
    let mut items = Vec::new();
    if let Some(idx) = dashboard.icon_at(x, y) {
        dashboard.selected = idx;
        if let Some(app) = dashboard.selected_app() {
            title = oasis_core::i18n::translate_app_title(&app.title).to_string();
            let open = oasis_core::i18n::tr!("ui.open");
            items.push(PopupItem::new(open, PopupChoice::LaunchIcon(idx)));
        }
    }
    if dashboard.config.free_layout && !dashboard.positions.is_empty() {
        let label = oasis_core::i18n::tr!("shell.arrange_icons");
        items.push(PopupItem::new(label, PopupChoice::ArrangeIcons));
    }
    if title.is_empty() {
        let label = oasis_core::i18n::tr!("app.settings");
        let choice = PopupChoice::LaunchApp("Settings".to_string());
        items.push(PopupItem::new(label, choice));
    }
    state.ui.popup = Some(PopupList::new(title, items, 0, at, &state.active_theme));
}

/// Keep the mode in step with the windows on screen: the dashboard (whose
/// icons take the d-pad and Enter) while every window is minimized, the
/// desktop as soon as one is visible. A skin without a dashboard to go to
/// stays on the desktop, where its taskbar is.
pub fn sync_window_mode(state: &mut AppState) {
    let visible = state.wm.topmost_visible().is_some();
    if state.mode == Mode::Dashboard && visible {
        state.mode = Mode::Desktop;
    } else if state.mode == Mode::Desktop
        && !visible
        && state.wm.window_count() > 0
        && !state.wm.is_animating()
        && Mode::idle_for(&state.skin.features) == Mode::Dashboard
    {
        state.mode = Mode::Dashboard;
    }
}
