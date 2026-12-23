//! Input routing for the desktop shell: [`handle_event`] is the per-event
//! entry point. Raw keys go to window-manager shortcuts, the start menu,
//! the terminal line editor or the focused app; every other event goes to
//! the handler of the current mode (`desktop`: the window manager;
//! `dashboard`: the dashboard, the fullscreen terminal and the OSK).

use oasis_core::apps::AppAction;
use oasis_core::bottombar::{BarHit, MediaTab};
use oasis_core::clipboard;
use oasis_core::input::{Button, InputEvent, Key, KeyTwinFilter, Modifiers};
use oasis_core::sdi::SdiRegistry;
use oasis_core::startmenu::{StartMenuAction, StartMenuPress};
use oasis_core::vfs::MemoryVfs;
use oasis_core::wm::WmShortcut;

use crate::app_state::{AppState, Mode};
use crate::launch::{BROWSER_WIN, LaunchOpts, TERMINAL_WIN};
use crate::ui_sound::UiSound;
use crate::windows::{CloseHow, close_app_window};

use crate::{icon_drag, launch, terminal_input};

mod dashboard;
mod desktop;
mod overlay;

pub use dashboard::{handle_default_input, handle_osk_input};
pub use desktop::handle_desktop_input;
pub use overlay::sync_window_mode;

/// Point the dashboard's hover highlight / lift at the icon under the
/// pointer. `reachable` is false when something (a window) covers the
/// icons at this point; an open start menu, the media tabs, or an icon
/// drag also clear the hover.
fn update_dashboard_hover(state: &mut AppState, x: i32, y: i32, reachable: bool) {
    let reachable = reachable
        && !state.ui.start_menu.is_open()
        && crate::render::dashboard_icons_visible(state);
    state.ui.dashboard.hover_icons(x, y, reachable);
}

/// Launch the dashboard app at page index `idx` as a floating window.
///
/// `fade` adds the fullscreen fade transition (used from dashboard mode
/// where the screen is otherwise idle; desktop mode skips it so open
/// windows aren't covered by the overlay).
fn launch_dashboard_icon(
    state: &mut AppState,
    sdi: &mut SdiRegistry,
    vfs: &mut MemoryVfs,
    idx: usize,
    fade: bool,
) {
    state.ui.dashboard.selected = idx;
    let Some(app) = state.ui.dashboard.selected_app().cloned() else {
        return;
    };
    let opts = if fade {
        LaunchOpts::USER
    } else {
        LaunchOpts::USER_NO_FADE
    };
    launch::launch(state, sdi, vfs, &app, opts);
}

/// Where leaving the fullscreen terminal lands (see [`Mode::home`]).
fn home_mode(state: &AppState) -> Mode {
    Mode::home(&state.wm, &state.skin.features)
}

/// Offer a pointer press to the start menu (its button, or the open menu);
/// `Some` when it was used up.
fn start_menu_press(
    x: i32,
    y: i32,
    state: &mut AppState,
    sdi: &mut SdiRegistry,
    vfs: &MemoryVfs,
) -> Option<InputResult> {
    // A skin without a start menu never draws it: its button's hit box must
    // not open an invisible menu that takes the d-pad.
    if !state.skin.features.start_menu {
        return None;
    }
    let on_button = state.ui.start_menu.hit_test_button(x, y);
    if on_button {
        overlay::offer_apps(state);
    }
    match state.ui.start_menu.press(x, y) {
        StartMenuPress::Miss => return None,
        StartMenuPress::Picked(StartMenuAction::Exit) => {
            return Some(overlay::quit(state, sdi, vfs));
        },
        StartMenuPress::Picked(action) => handle_start_menu_action(&action, state, sdi, vfs),
        StartMenuPress::Toggled if on_button => state.ui_sounds.push(UiSound::Click),
        StartMenuPress::Toggled => {},
    }
    Some(InputResult::Continue)
}

/// Carry out a click on a page dot, media tab or dock control of the bottom
/// bar.
fn bar_press(hit: BarHit, state: &mut AppState, sdi: &mut SdiRegistry, vfs: &mut MemoryVfs) {
    match hit {
        BarHit::Page(page) => {
            // The dots stay up on a media tab's page: go back to the icons.
            state.ui.bottom_bar.active_tab = MediaTab::None;
            if state.ui.dashboard.go_to_page(page) {
                icon_drag::page_changed(state);
            }
        },
        BarHit::Tab(tab) => {
            state.ui.bottom_bar.click_tab(tab);
            state.ui_sounds.push(UiSound::Click);
            state.active_transition = Some(launch::fade_transition(state));
        },
        BarHit::Dock(hit) => match hit.request(&state.media, state.audio_backend.as_ref()) {
            Some(request) => {
                if let Err(e) = crate::media_controller::queue_request(vfs, &request.to_line()) {
                    log::warn!("media dock: {e}");
                }
            },
            None => {
                let title = oasis_apps::titles::MUSIC_PLAYER;
                launch::launch_title(state, sdi, vfs, title, LaunchOpts::USER_NO_FADE);
            },
        },
    }
}

/// Drive the open start menu with a gamepad-style button (d-pad moves the
/// highlight, Confirm picks, Cancel closes).
fn start_menu_button(
    btn: Button,
    state: &mut AppState,
    sdi: &mut SdiRegistry,
    vfs: &MemoryVfs,
) -> InputResult {
    if matches!(btn, Button::Up | Button::Down) {
        state.ui_sounds.push_nav(state.frame_counter);
    }
    let action = state.ui.start_menu.handle_input(&btn);
    if action == StartMenuAction::Exit {
        return overlay::quit(state, sdi, vfs);
    }
    if action != StartMenuAction::None {
        handle_start_menu_action(&action, state, sdi, vfs);
    }
    InputResult::Continue
}

/// Whether the start menu is open and receiving the keyboard.
fn start_menu_focused(state: &AppState) -> bool {
    state.ui.start_menu.is_open() && matches!(state.mode, Mode::Dashboard | Mode::Desktop)
}

/// Result of handling a single input event.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InputResult {
    Continue,
    Quit,
}

/// End the pointer drags when the mode changed since `seen` (and record
/// the new mode): an icon drag and a WM window drag / resize are finished
/// where they are. The release handlers only run in the mode the drag
/// started in, so a drag interrupted by a mode switch (Start to the
/// terminal, an app launch, a remote `open`) used to survive it and resume
/// on the next pointer motion with no button held.
pub fn end_drags_on_mode_change(
    state: &mut AppState,
    sdi: &mut SdiRegistry,
    vfs: &mut MemoryVfs,
    seen: &mut Mode,
) {
    if state.mode == *seen {
        return;
    }
    *seen = state.mode;
    icon_drag::end_in_place(state, vfs);
    desktop::end_app_drag(state, vfs);
    if state.wm.is_dragging() {
        // The WM has no cancel: a release ends the drag in place.
        state
            .wm
            .handle_input(&InputEvent::PointerRelease { x: 0, y: 0 }, sdi);
    }
}

/// Close every open app that asked to close itself outside an input
/// handler ([`AppRunner::take_close_request`], e.g. the Text Editor after
/// "Save & close" is written). Call once per frame after the runners'
/// `apply_vfs_ops` and `tick`.
///
/// [`AppRunner::take_close_request`]: oasis_core::apps::AppRunner::take_close_request
pub fn apply_app_close_requests(state: &mut AppState, sdi: &mut SdiRegistry, vfs: &MemoryVfs) {
    let closing: Vec<String> = state
        .content
        .open_runners
        .iter_mut()
        .filter_map(|(id, runner)| runner.take_close_request().then(|| id.clone()))
        .collect();
    for id in closing {
        apply_window_action(AppAction::Exit, id, state, sdi, vfs);
    }
}

/// Apply an [`AppAction`] returned by the windowed runner `active_id`.
fn apply_window_action(
    action: AppAction,
    active_id: String,
    state: &mut AppState,
    sdi: &mut SdiRegistry,
    vfs: &MemoryVfs,
) {
    match action {
        AppAction::Exit => {
            close_app_window(state, sdi, vfs, &active_id, CloseHow::AppExit);
        },
        AppAction::RequestFullscreen => {
            if state.content.fullscreen_app.is_none() {
                let _ = state.wm.enter_fullscreen(&active_id, sdi);
                state.content.fullscreen_app = Some(active_id);
            }
        },
        AppAction::LaunchAppWithFile {
            app_title,
            file_path,
        } => {
            launch::launch_for_file(state, sdi, vfs, &app_title, &file_path);
        },
        AppAction::None => {},
    }
}

/// Whether the current input target is a text-entry surface: the terminal
/// (fullscreen or windowed), the browser while its URL bar / a form field
/// has focus, or an app whose [`App::accepts_text`] is true.
///
/// [`App::accepts_text`]: oasis_core::apps::App::accepts_text
pub fn text_focus(state: &AppState) -> bool {
    match state.mode {
        Mode::Terminal => true,
        Mode::Desktop => match state.wm.active_window() {
            Some(TERMINAL_WIN) => true,
            Some(BROWSER_WIN) => state
                .content
                .browser
                .as_ref()
                .is_some_and(|bw| bw.accepts_text()),
            Some(active_id) => state
                .content
                .open_runners
                .iter()
                .any(|(id, runner)| id == active_id && runner.accepts_text()),
            None => false,
        },
        Mode::Dashboard | Mode::Osk => false,
    }
}

/// Route a raw key press to the focused app's [`App::handle_key`].
///
/// Returns `true` when the app consumed the key (its action has been
/// applied and the key's gamepad-style twin must be dropped).
///
/// [`App::handle_key`]: oasis_core::apps::App::handle_key
fn route_key(
    key: &Key,
    mods: Modifiers,
    state: &mut AppState,
    sdi: &mut SdiRegistry,
    vfs: &mut MemoryVfs,
) -> bool {
    if state.mode != Mode::Desktop {
        return false;
    }
    // The browser takes its own keyboard shortcuts (reload, history, URL
    // bar, paging); everything else reaches it as the legacy twin events.
    if state.wm.active_window() == Some(BROWSER_WIN) {
        return state.content.browser.as_mut().is_some_and(|bw| {
            clipboard::browser_key(bw, *key, mods, vfs) || bw.handle_key(*key, mods, vfs)
        });
    }
    // The browser and terminal windows are not `App`s; they keep using the
    // legacy events.
    let Some(active_id) = state
        .wm
        .active_window()
        .filter(|id| *id != BROWSER_WIN && *id != TERMINAL_WIN)
        .map(str::to_string)
    else {
        return false;
    };
    let Some((_, runner)) = state
        .content
        .open_runners
        .iter_mut()
        .find(|(id, _)| *id == active_id)
    else {
        return false;
    };
    let Some(action) = runner.handle_key(key, mods, vfs) else {
        return false;
    };
    apply_window_action(action, active_id, state, sdi, vfs);
    true
}

/// Type the clipboard into the focused app's text field, for the apps with
/// no paste of their own. Returns whether there is one.
fn paste_into_app(state: &mut AppState, vfs: &MemoryVfs) -> bool {
    if state.mode != Mode::Desktop || !text_focus(state) {
        return false;
    }
    let Some(id) = state.wm.active_window() else {
        return false;
    };
    let runners = &mut state.content.open_runners;
    let Some((_, runner)) = runners.iter_mut().find(|(rid, _)| rid == id) else {
        return false;
    };
    for c in clipboard::paste_lines(vfs).join(" ").chars() {
        runner.handle_text_input(c);
    }
    true
}

/// Keyboard window management in desktop mode
/// ([`WindowManager::handle_shortcut`]). Returns `true` when the key was a
/// window-management shortcut (and has been handled).
///
/// [`WindowManager::handle_shortcut`]: oasis_core::wm::WindowManager::handle_shortcut
pub fn handle_wm_shortcut(
    key: &Key,
    mods: Modifiers,
    state: &mut AppState,
    sdi: &mut SdiRegistry,
) -> bool {
    // A kiosk-fullscreen app owns the whole screen (and its keys).
    if !state.skin.features.window_manager || state.content.fullscreen_app.is_some() {
        return false;
    }
    match state.wm.handle_shortcut(*key, mods, sdi) {
        WmShortcut::NotOurs => return false,
        WmShortcut::Handled => {},
        WmShortcut::Tiled(layout) => {
            state.toasts.show(
                WmShortcut::tiling_message(layout),
                oasis_core::toast::ToastLevel::Info,
                state.active_theme.toast.ttl,
            );
        },
    }
    true
}

/// Top-level per-event entry point used by the main loop.
///
/// Handles [`InputEvent::Key`] (routing it to the focused app and arming
/// `key_filter` so the key's gamepad-style twin is dropped when the app
/// consumed it or when it merely typed text into a text-entry target),
/// then dispatches every other event to the handler for the current mode.
pub fn handle_event(
    event: &InputEvent,
    key_filter: &mut KeyTwinFilter,
    state: &mut AppState,
    sdi: &mut SdiRegistry,
    vfs: &mut MemoryVfs,
) -> InputResult {
    if key_filter.should_drop(event) {
        return InputResult::Continue;
    }
    if *event == InputEvent::Quit {
        return overlay::quit(state, sdi, vfs);
    }
    // Anything but another step settles the window switcher.
    let settles = match event {
        InputEvent::Key { key, mods } => !overlay::is_switch_key(*key, *mods),
        InputEvent::ButtonPress(_)
        | InputEvent::TextInput(_)
        | InputEvent::PointerClick { .. }
        | InputEvent::ContextClick { .. } => true,
        _ => false,
    };
    if settles {
        state.ui.switcher.finish();
    }
    if let InputEvent::Key { key, mods } = event {
        if let Some(result) = overlay::shell_shortcut(*key, *mods, state, sdi, vfs) {
            key_filter.suppress_twin(*key, *mods);
            return result;
        }
        // Window-management shortcuts win over the focused app, like an
        // OS-level hotkey. They all need Ctrl/Alt/Super, so plain keys
        // (Tab, arrows, letters) still reach text-entry windows.
        if state.mode == Mode::Desktop && handle_wm_shortcut(key, *mods, state, sdi) {
            key_filter.suppress_twin(*key, *mods);
            return InputResult::Continue;
        }
        // An open start menu takes the keyboard: the key's gamepad twin
        // (arrows, Enter, Escape) navigates it instead of the focused app.
        // Letters are typed into its search instead. An open pop-up list
        // takes the keyboard the same way.
        if start_menu_focused(state) || state.ui.popup.is_some() {
            if key.produces_text(*mods) {
                key_filter.suppress_twin(*key, *mods);
            }
            return InputResult::Continue;
        }
        // Q / E are the L / R triggers, which switch windows when there is
        // one virtual desktop: too easy to hit by accident in an app.
        if state.mode == Mode::Desktop
            && state.ui.desktops.desktop_count() == 1
            && matches!(key, Key::Char('q' | 'e'))
        {
            key_filter.suppress_twin(*key, *mods);
        }
        // Terminal line-editing shortcuts (Home/End/Delete, Ctrl+A/E/K/...,
        // Ctrl+R search). Their twins (e.g. Ctrl+E's R-trigger) are dropped.
        if terminal_input::focused(state)
            && terminal_input::handle_key(*key, *mods, state, sdi, vfs)
        {
            key_filter.suppress_twin(*key, *mods);
            return InputResult::Continue;
        }
        let typing = key.produces_text(*mods) && text_focus(state);
        let consumed = route_key(key, *mods, state, sdi, vfs)
            || clipboard::is_paste_key(*key, *mods) && paste_into_app(state, vfs);
        if consumed || typing {
            key_filter.suppress_twin(*key, *mods);
        }
        return InputResult::Continue;
    }
    if let Some(result) = overlay::popup_event(event, state, sdi, vfs) {
        return result;
    }
    if start_menu_focused(state) {
        match event {
            InputEvent::ButtonPress(btn) => return start_menu_button(*btn, state, sdi, vfs),
            InputEvent::TextInput(ch) => {
                state.ui.start_menu.handle_text(*ch);
                return InputResult::Continue;
            },
            InputEvent::Backspace => {
                state.ui.start_menu.handle_backspace();
                return InputResult::Continue;
            },
            InputEvent::MouseWheel { delta } => {
                state.ui.start_menu.scroll(*delta);
                return InputResult::Continue;
            },
            _ => {},
        }
    }
    if let InputEvent::ContextClick { x, y } = event {
        overlay::context_click(*x, *y, state);
        return InputResult::Continue;
    }
    match state.mode {
        Mode::Osk => handle_osk_input(event, state, sdi),
        Mode::Desktop => handle_desktop_input(event, state, sdi, vfs),
        Mode::Dashboard | Mode::Terminal => handle_default_input(event, state, sdi, vfs),
    }
}

/// Dispatch a start menu action (launch app, open terminal).
fn handle_start_menu_action(
    action: &StartMenuAction,
    state: &mut AppState,
    sdi: &mut SdiRegistry,
    vfs: &MemoryVfs,
) {
    match action {
        // Any registered app, whether or not the skin's dashboard shows a
        // tile for it (a lookup in the dashboard tiles dropped the pick
        // silently otherwise).
        StartMenuAction::LaunchApp(title) => {
            if let Err(msg) = launch::open_by_title(state, sdi, vfs, title, None, LaunchOpts::USER)
            {
                log::warn!("start menu: {msg}");
            }
        },
        StartMenuAction::OpenTerminal => {
            state.mode = Mode::Terminal;
            state.ui_sounds.push(UiSound::Open);
        },
        StartMenuAction::Exit => {
            log::info!("Start menu: Exit requested");
        },
        StartMenuAction::RunCommand(_) | StartMenuAction::None => {},
    }
}

#[cfg(test)]
mod tests;
