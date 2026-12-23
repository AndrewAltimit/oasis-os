//! Shell chrome that takes input ahead of windows and icons, the same on the
//! dashboard and over windows: toasts, the start menu, the bottom bar
//! (taskbar, page dots, media tabs), pop-up lists, the window switcher and
//! the shell's own shortcuts.

use oasis_core::bottombar::{BarHit, MediaTab};
use oasis_core::input::{Button, InputEvent, Key, Modifiers};
use oasis_core::popup::{PopupChoice, PopupEvent};
use oasis_core::sdi::SdiRegistry;
use oasis_core::shell_chrome::{self, ShellShortcut};
use oasis_core::startmenu::StartMenuState;
use oasis_core::toast::ToastLevel;
use oasis_core::vfs::MemoryVfs;
use oasis_core::window_switcher;

use crate::app_state::{AppState, Mode};
use crate::icon_drag;
use crate::launch::{self, LaunchOpts};
use crate::ui_sound::UiSound;
use crate::windows::{CloseHow, close_app_window, exit_kiosk};

use super::{InputResult, bar_press, launch_dashboard_icon, start_menu_press};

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

/// Carry out one of the shell's shortcuts ([`shell_chrome::shell_shortcut`]).
/// Returns `None` when `key` is not one of them here.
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
    match shell_chrome::shell_shortcut(key, mods)? {
        ShellShortcut::SwitchWindow { forward } => switch_window(forward, state, sdi),
        ShellShortcut::StartMenu if state.skin.features.start_menu => toggle_start_menu(state),
        ShellShortcut::StartMenu => return None,
        ShellShortcut::CloseWindow { or_quit: true } if state.wm.window_count() == 0 => {
            return Some(InputResult::Quit);
        },
        ShellShortcut::CloseWindow { .. } => close_active(state, sdi, vfs),
        ShellShortcut::WindowMenu => {
            if let Some(menu) = shell_chrome::active_window_menu(&state.wm, &state.active_theme) {
                state.ui.popup = Some(menu);
            }
        },
        ShellShortcut::TurnPage { forward }
            if state.mode == Mode::Dashboard
                && state.ui.popup.is_none()
                && !state.ui.start_menu.is_open() =>
        {
            let step = if forward { 1 } else { -1 };
            let page = state.ui.dashboard.page.checked_add_signed(step);
            if crate::render::dashboard_icons_visible(state)
                && page.is_some_and(|page| state.ui.dashboard.go_to_page(page))
            {
                icon_drag::page_changed(state);
            }
        },
        ShellShortcut::TurnPage { .. } => return None,
    }
    Some(InputResult::Continue)
}

/// Whether this key press steps the window switcher.
pub(super) fn is_switch_key(key: Key, mods: Modifiers) -> bool {
    matches!(
        shell_chrome::shell_shortcut(key, mods),
        Some(ShellShortcut::SwitchWindow { .. })
    )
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

/// Whether quitting was warned about just now, and the user insists.
fn quit_confirmed(state: &AppState) -> bool {
    state
        .ui
        .quit_warned_at
        .is_some_and(|at| state.frame_counter.saturating_sub(at) <= QUIT_CONFIRM_FRAMES)
}

/// The host window is being closed. The first app with unsaved changes asks
/// what to do with them instead; closing again right after quits anyway.
pub(super) fn quit(state: &mut AppState, sdi: &mut SdiRegistry, vfs: &MemoryVfs) -> InputResult {
    let runners = &state.content.open_runners;
    let unsaved = runners.iter().find(|(_, app)| app.has_unsaved_changes());
    let Some((id, _)) = unsaved.filter(|_| !quit_confirmed(state)) else {
        return InputResult::Quit;
    };
    let id = id.clone();
    state.ui.quit_warned_at = Some(state.frame_counter);
    if let Some(kiosk) = state.content.fullscreen_app.clone() {
        exit_kiosk(state, sdi, &kiosk);
    }
    if let Some(osk) = state.osk.take() {
        osk.hide_sdi(sdi);
    }
    state.ui.popup = None;
    state.ui.start_menu.close();
    shell_chrome::raise_window(&mut state.wm, &id, sdi);
    state.mode = Mode::Desktop;
    close_app_window(state, sdi, vfs, &id, CloseHow::UserChrome);
    InputResult::Continue
}

/// Escape on the dashboard leaves a media page for the icons. From there it
/// quits, but not at once while (minimized) windows are still open: their
/// unsaved work would go with them.
pub(super) fn dashboard_cancel(state: &mut AppState) -> InputResult {
    if state.ui.bottom_bar.active_tab != MediaTab::None {
        state.ui.bottom_bar.active_tab = MediaTab::None;
        return InputResult::Continue;
    }
    let open = state.wm.window_count();
    if open == 0 || quit_confirmed(state) {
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
    vfs: &mut MemoryVfs,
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
        state.ui_sounds.push(UiSound::Click);
        shell_chrome::taskbar_click(&mut state.wm, &id, sdi);
        return Some(InputResult::Continue);
    }
    match state.ui.bottom_bar.hit_test(sdi, x, y) {
        // The media tabs' pages only show without windows; the icons behind
        // the windows are live.
        Some(BarHit::Tab(_)) if state.mode == Mode::Desktop => None,
        Some(hit) => {
            bar_press(hit, state, sdi, vfs);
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
        PopupChoice::RaiseWindow(id) => shell_chrome::raise_window(&mut state.wm, &id, sdi),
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

/// A right click: open the menu of what is under the pointer, if it has one.
pub(super) fn context_click(x: i32, y: i32, state: &mut AppState) {
    if !chrome_active(state) || state.wm.has_modal() {
        return;
    }
    if state.ui.start_menu.context_press(x, y) {
        return;
    }
    let icons_shown = crate::render::dashboard_icons_visible(state);
    if let Some(menu) = shell_chrome::context_menu(
        (x, y),
        &state.wm,
        &state.ui.taskbar,
        &mut state.ui.dashboard,
        icons_shown,
        &state.active_theme,
    ) {
        state.ui.popup = Some(menu);
    }
}

/// Keep the mode in step with the windows on screen
/// ([`shell_chrome::mode_for_windows`]).
pub fn sync_window_mode(state: &mut AppState) {
    state.mode = shell_chrome::mode_for_windows(state.mode, &state.wm, &state.skin.features);
}
