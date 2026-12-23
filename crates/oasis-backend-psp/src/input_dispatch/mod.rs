//! Unified input event dispatch.
//!
//! Single dispatch function handles all input based on the current WM state:
//! - **Dashboard** (no kiosk app): cursor-based icon selection + WM windows.
//! - **Kiosk app**: Input routed to app-specific handler by window ID.

mod app_input;
mod helpers;

use psp::sys::CtrlButtons;

use oasis_backend_psp::threading::IoHandle;
use oasis_backend_psp::{
    AudioCmd, AudioHandle, Button, InputEvent, PspBackend, SdiRegistry, SfxId, Trigger,
    WindowManager,
};

use oasis_core::active_theme::ActiveTheme;
use oasis_core::dashboard::DashboardState;
use oasis_core::skin::SkinFeatures;
use oasis_core::taskbar::Taskbar;

use crate::app_states::{
    BrowserState, FileManagerState, GamesState, MusicPlayerState, PhotoViewerState, RadioState,
    SettingsState, TerminalState, TvGuideState,
};
use crate::desktop;
use crate::skins;
use crate::types::*;

pub(crate) use app_input::dispatch_app_input;

/// What a press of the shoulder buttons asked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TriggerAction {
    /// One trigger on its own: the open app to that side.
    Tap(Trigger),
    /// Both together.
    CloseAll,
}

/// Tells L, R, L+R and L+R+START apart. The action comes with the last
/// release: only then is it certain that a press of L was not the start of
/// L+R, or of L+R+START, which opens the PRX overlay and must do nothing here.
#[derive(Default)]
pub(crate) struct TriggerGesture {
    left: bool,
    right: bool,
    both: bool,
    start: bool,
}

impl TriggerGesture {
    fn press(&mut self, trigger: Trigger) {
        match trigger {
            Trigger::Left => self.left = true,
            Trigger::Right => self.right = true,
        }
        self.both |= self.left && self.right;
    }

    /// START went down.
    fn start_pressed(&mut self) {
        self.start = self.left || self.right;
    }

    fn release(&mut self, trigger: Trigger) -> Option<TriggerAction> {
        let was_down = match trigger {
            Trigger::Left => std::mem::take(&mut self.left),
            Trigger::Right => std::mem::take(&mut self.right),
        };
        if !was_down || self.left || self.right {
            return None;
        }
        let Self { both, start, .. } = std::mem::take(self);
        match (start, both) {
            (true, _) => None,
            (false, true) => Some(TriggerAction::CloseAll),
            (false, false) => Some(TriggerAction::Tap(trigger)),
        }
    }
}

/// The app on screen in front: the kiosk app or the active window.
fn current_app(kiosk_app: KioskApp, wm: &WindowManager) -> Option<String> {
    match kiosk_app.window_id() {
        Some(id) => Some(id.to_string()),
        None => desktop::front_window(wm),
    }
}

/// Return type for input dispatch.
pub(crate) enum DispatchResult {
    /// Continue processing the next event.
    Continue,
    /// Exit the main loop.
    Quit,
}

/// Handle a single input event in the unified desktop mode.
#[allow(clippy::too_many_arguments)]
pub(crate) fn dispatch_unified(
    event: &InputEvent,
    backend: &mut PspBackend,
    kiosk_app: &mut KioskApp,
    dashboard: &mut DashboardState,
    wm: &mut WindowManager,
    sdi: &mut SdiRegistry,
    audio: &AudioHandle,
    io: &IoHandle,
    term: &mut TerminalState,
    fm: &mut FileManagerState,
    pv: &mut PhotoViewerState,
    mp: &mut MusicPlayerState,
    br: &mut BrowserState,
    radio: &mut RadioState,
    tv: &mut TvGuideState,
    settings: &mut SettingsState,
    games: &mut GamesState,
    triggers: &mut TriggerGesture,
    taskbar: &Taskbar,
    usb_storage: &mut Option<psp::usb::UsbStorageMode>,
    config: &mut psp::config::Config,
    current_preset: &mut skins::PspSkinPreset,
    active_theme: &mut ActiveTheme,
    skin_features: &SkinFeatures,
    dbg_log: &dyn Fn(&str),
) -> DispatchResult {
    if matches!(event, InputEvent::ButtonPress(Button::Start)) {
        triggers.start_pressed();
    }
    match event {
        InputEvent::Quit => return DispatchResult::Quit,

        // -- Select: minimize the app in front --
        InputEvent::ButtonPress(Button::Select) => {
            if let Some(id) = current_app(*kiosk_app, wm) {
                desktop::put_away(wm, sdi, &id);
            }
            *kiosk_app = KioskApp::None;
        },

        // -- Start: toggle kiosk/windowed for focused app, or open terminal --
        // Ignore if ANY other button is held alongside START (e.g. L+R+START
        // is the PRX overlay combo and must not toggle windowing mode).
        InputEvent::ButtonPress(Button::Start)
            if !backend.is_any_other_button_held(CtrlButtons::START) =>
        {
            if *kiosk_app == KioskApp::Games {
                // Start pauses, as in every game.
                games.press(Button::Start);
            } else if *kiosk_app != KioskApp::None {
                // Kiosk → windowed: exit fullscreen but keep window visible.
                if let Some(wid) = kiosk_app.window_id() {
                    let _ = wm.exit_fullscreen(wid, sdi);
                }
                *kiosk_app = KioskApp::None;
            } else {
                // Try active window first, then cursor hit-test, then
                // topmost visible window.
                let target = wm
                    .active_window()
                    .map(|s| s.to_string())
                    .or_else(|| {
                        let (cx, cy) = backend.cursor_pos();
                        wm.window_at(cx, cy).map(|s| s.to_string())
                    })
                    .or_else(|| wm.topmost_visible().map(|s| s.to_string()));

                if let Some(win_id) = target {
                    let ka = KioskApp::from_window_id(&win_id);
                    if ka != KioskApp::None {
                        desktop::open_app_window(wm, sdi, &win_id, "", true);
                        *kiosk_app = ka;
                    } else if desktop::is_fullscreen(wm, &win_id) {
                        let _ = wm.exit_fullscreen(&win_id, sdi);
                    } else {
                        let _ = wm.enter_fullscreen(&win_id, sdi);
                    }
                } else {
                    // No windows at all: open terminal in kiosk.
                    desktop::open_app_window(wm, sdi, "terminal", "Terminal", true);
                    *kiosk_app = KioskApp::Terminal;
                }
            }
        },

        // -- L/R triggers: see `TriggerGesture` --
        InputEvent::TriggerPress(trigger) => triggers.press(*trigger),
        InputEvent::TriggerRelease(trigger) => {
            match triggers.release(*trigger) {
                Some(TriggerAction::CloseAll) => {
                    wm.close_all(sdi);
                    *kiosk_app = KioskApp::None;
                },
                // In the browser: the page before / after this one.
                Some(TriggerAction::Tap(side)) if *kiosk_app == KioskApp::Browser => {
                    if let Some(w) = br.widget.as_mut() {
                        match side {
                            Trigger::Left => w.go_back(&br.vfs),
                            Trigger::Right => w.go_forward(&br.vfs),
                        }
                    }
                },
                Some(TriggerAction::Tap(side)) => {
                    let current = current_app(*kiosk_app, wm);
                    let next = taskbar.neighbor(current.as_deref(), side == Trigger::Right);
                    if let Some(next) = next.filter(|n| Some(*n) != current.as_deref()) {
                        let mut fullscreen = false;
                        if let Some(id) = &current
                            && desktop::is_fullscreen(wm, id)
                        {
                            fullscreen = true;
                            desktop::put_away(wm, sdi, id);
                        }
                        *kiosk_app = desktop::show_app(wm, sdi, next, fullscreen);
                        dbg_log(&format!("[UI] switched to {next}"));
                        audio.send(AudioCmd::PlaySfx(SfxId::Click));
                    }
                },
                None => {},
            }
        },

        // -- Cursor movement forwarded to WM --
        InputEvent::CursorMove { x, y } => {
            let move_event = InputEvent::CursorMove { x: *x, y: *y };
            wm.handle_input(&move_event, sdi);
        },

        // All other events: route based on kiosk state.
        _ => {
            if *kiosk_app != KioskApp::None {
                return dispatch_app_input(
                    event,
                    backend,
                    kiosk_app,
                    dashboard,
                    wm,
                    sdi,
                    audio,
                    io,
                    term,
                    fm,
                    pv,
                    mp,
                    br,
                    radio,
                    tv,
                    settings,
                    games,
                    usb_storage,
                    config,
                    current_preset,
                    active_theme,
                    skin_features,
                    dbg_log,
                );
            }
            // -- Dashboard input (cursor-based) --
            return dispatch_dashboard(
                event,
                backend,
                kiosk_app,
                dashboard,
                wm,
                sdi,
                audio,
                io,
                fm,
                pv,
                mp,
                br,
                radio,
                tv,
                settings,
                games,
                current_preset,
                dbg_log,
            );
        },
    }
    DispatchResult::Continue
}

/// Handle dashboard-level input (cursor-based icon clicks + WM windows).
///
/// Z-order: WM windows get priority. If the cursor click doesn't hit a
/// window, fall through to desktop icon hit testing.
#[allow(clippy::too_many_arguments)]
fn dispatch_dashboard(
    event: &InputEvent,
    backend: &mut PspBackend,
    kiosk_app: &mut KioskApp,
    dashboard: &mut DashboardState,
    wm: &mut WindowManager,
    sdi: &mut SdiRegistry,
    audio: &AudioHandle,
    io: &IoHandle,
    fm: &mut FileManagerState,
    pv: &mut PhotoViewerState,
    mp: &mut MusicPlayerState,
    br: &mut BrowserState,
    radio: &mut RadioState,
    tv: &mut TvGuideState,
    settings: &mut SettingsState,
    games: &mut GamesState,
    current_preset: &skins::PspSkinPreset,
    dbg_log: &dyn Fn(&str),
) -> DispatchResult {
    match event {
        // Confirm = click at cursor position.
        InputEvent::ButtonPress(Button::Confirm) => {
            let (cx, cy) = backend.cursor_pos();

            // 1) Try WM windows first (z-order priority).
            let ptr_event = InputEvent::PointerClick { x: cx, y: cy };
            let wm_event = wm.handle_input(&ptr_event, sdi);
            match &wm_event {
                oasis_backend_psp::WmEvent::None
                | oasis_backend_psp::WmEvent::DesktopClick(_, _) => {
                    // Click didn't hit a window — try desktop icons.
                    if let Some(idx) = desktop::hit_test_dashboard_icon(cx, cy, dashboard.page) {
                        if idx < APPS.len() {
                            audio.send(AudioCmd::PlaySfx(SfxId::Navigate));
                            helpers::dispatch_dashboard_confirm(
                                APPS[idx].title,
                                kiosk_app,
                                dashboard,
                                wm,
                                sdi,
                                audio,
                                io,
                                fm,
                                pv,
                                mp,
                                br,
                                radio,
                                tv,
                                settings,
                                games,
                                current_preset,
                                backend,
                                dbg_log,
                            );
                        }
                    }
                },
                _ => {
                    // Window was clicked — handle WM event (close, content click, etc.).
                    desktop::handle_wm_event(
                        &wm_event,
                        &mut Vec::new(), // term_lines not needed here
                        wm,
                        sdi,
                        dashboard.page,
                    );
                },
            }
        },
        InputEvent::ButtonRelease(Button::Confirm) => {
            let (cx, cy) = backend.cursor_pos();
            let ptr_event = InputEvent::PointerRelease { x: cx, y: cy };
            wm.handle_input(&ptr_event, sdi);
        },

        // Cancel leaves the window in front: fullscreen first, then closes.
        InputEvent::ButtonPress(Button::Cancel) => {
            if let Some(id) = desktop::front_window(wm) {
                if desktop::is_fullscreen(wm, &id) {
                    let _ = wm.exit_fullscreen(&id, sdi);
                } else {
                    let _ = wm.close_window(&id, sdi);
                }
            }
        },

        // D-pad pages the dashboard when no windows are focused.
        InputEvent::ButtonPress(Button::Left) => {
            if dashboard.page > 0 {
                dashboard.page -= 1;
            }
        },
        InputEvent::ButtonPress(Button::Right) => {
            if dashboard.page + 1 < dashboard.page_count() {
                dashboard.page += 1;
            }
        },

        _ => {},
    }
    DispatchResult::Continue
}
