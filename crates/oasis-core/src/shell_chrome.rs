//! The windowed shells' own shortcuts, taskbar clicks and right-click menus,
//! shared by the desktop shell and the browser build.
//!
//! Hosts ask here what an input means and carry it out themselves where it
//! involves their apps (closing, launching).

use oasis_i18n::{tr, translate_app_title};

use crate::active_theme::ActiveTheme;
use crate::backend::{Color, SdiBackend};
use crate::dashboard::DashboardState;
use crate::input::{InputEvent, Key, KeyTwinFilter, Modifiers};
use crate::mode::Mode;
use crate::popup::{PopupAnchor, PopupChoice, PopupItem, PopupList};
use crate::sdi::SdiRegistry;
use crate::skin::SkinFeatures;
use crate::taskbar::Taskbar;
use crate::window_switcher::window_menu;
use crate::wm::manager::WindowManager;
use crate::wm::window::WindowState;

/// What a shell shortcut asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShellShortcut {
    /// Step the window switcher.
    SwitchWindow {
        /// Towards less recently used windows.
        forward: bool,
    },
    /// Open or close the start menu.
    StartMenu,
    /// Close the active window.
    CloseWindow {
        /// Leave the shell when no window is open.
        or_quit: bool,
    },
    /// Open the menu of the active window.
    WindowMenu,
    /// Turn the dashboard's pages.
    TurnPage {
        /// To the next page rather than the previous one.
        forward: bool,
    },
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
/// Every action has a combination that browsers and the systems around them
/// leave to the page: Alt+\`, Alt+F1, Ctrl+Alt+W, Ctrl+Alt+Space.
pub fn shell_shortcut(key: Key, mods: Modifiers) -> Option<ShellShortcut> {
    let alt = mods.only(Modifiers::ALT);
    let wm_mod = mods.only(Modifiers::SUPER) || mods.only(Modifiers::CTRL | Modifiers::ALT);
    Some(match key {
        Key::Tab | Key::Char('`') if alt || mods.only(Modifiers::ALT | Modifiers::SHIFT) => {
            ShellShortcut::SwitchWindow {
                forward: !mods.shift(),
            }
        },
        Key::F(1) if alt => ShellShortcut::StartMenu,
        Key::Escape if mods.only(Modifiers::CTRL) => ShellShortcut::StartMenu,
        Key::F(4) if alt => ShellShortcut::CloseWindow { or_quit: true },
        Key::Char('w') if wm_mod => ShellShortcut::CloseWindow { or_quit: false },
        Key::Space if wm_mod => ShellShortcut::WindowMenu,
        Key::PageDown | Key::PageUp if mods.is_empty() => ShellShortcut::TurnPage {
            forward: key == Key::PageDown,
        },
        _ => return None,
    })
}

/// Draw the window manager's drag-to-snap preview: a translucent, outlined
/// rectangle (tinted with the skin's active titlebar color) showing where
/// the dragged window will land if released now. No-op when no window is
/// being dragged into a snap zone.
pub fn draw_snap_preview(
    wm: &WindowManager,
    backend: &mut dyn SdiBackend,
) -> crate::error::Result<()> {
    let Some(p) = wm.snap_preview() else {
        return Ok(());
    };
    let theme = wm.theme();
    let (fill, edge) = snap_preview_colors(theme.titlebar_active_color);
    // Inset slightly so the outline stays visible at screen edges.
    let inset = 4;
    let (x, y) = (p.x + inset, p.y + inset);
    let w = p.width.saturating_sub(inset as u32 * 2);
    let h = p.height.saturating_sub(inset as u32 * 2);
    if w == 0 || h == 0 {
        return Ok(());
    }
    let radius = theme.frame_border_radius.max(4);
    backend.fill_rounded_rect(x, y, w, h, radius, fill)?;
    backend.stroke_rounded_rect(x, y, w, h, radius, 2, edge)
}

/// Fill and outline colors for the snap preview, derived from `base`.
fn snap_preview_colors(base: Color) -> (Color, Color) {
    (
        Color::rgba(base.r, base.g, base.b, 70),
        Color::rgba(base.r, base.g, base.b, 200),
    )
}

/// Tells which device the user plays the shell with, so that key hints name
/// its keys (`oasis_i18n::hint!`). A keyboard backend sends a key's gamepad
/// twin right after the key: that is still the keyboard.
#[derive(Debug, Default)]
pub struct HintDevice {
    twin: KeyTwinFilter,
}

impl HintDevice {
    /// Note an input event, before anything handles it.
    pub fn observe(&mut self, event: &InputEvent) {
        let is_twin = self.twin.should_drop(event);
        match event {
            InputEvent::Key { key, mods } => {
                self.twin.suppress_twin(*key, *mods);
                oasis_i18n::set_keyboard_hints(true);
            },
            InputEvent::ButtonPress(_) | InputEvent::TriggerPress(_) if !is_twin => {
                oasis_i18n::set_keyboard_hints(false);
            },
            _ => {},
        }
    }
}

/// Bring an already-open window back to the user: restore it if it is
/// minimized, then focus it. (Focusing alone would make a minimized,
/// invisible window the keyboard target.)
pub fn raise_window(wm: &mut WindowManager, id: &str, sdi: &mut SdiRegistry) {
    if wm
        .get_window(id)
        .is_some_and(|w| w.state == WindowState::Minimized)
    {
        let _ = wm.restore_window(id, sdi);
    }
    let _ = wm.focus_window(id, sdi);
}

/// A click on the taskbar button of window `id`: minimize the active window,
/// restore a minimized one, raise any other.
pub fn taskbar_click(wm: &mut WindowManager, id: &str, sdi: &mut SdiRegistry) {
    if wm.active_window() == Some(id) {
        let _ = wm.minimize_window(id, sdi);
    } else {
        raise_window(wm, id, sdi);
    }
}

/// The active window's menu, hanging from its titlebar.
pub fn active_window_menu(wm: &WindowManager, at: &ActiveTheme) -> Option<PopupList> {
    let win = wm.active_window().and_then(|id| wm.get_window(id))?;
    let below = wm.theme().titlebar_height as i32;
    let anchor = PopupAnchor::At(win.x, win.y.saturating_add(below));
    window_menu(wm, win.id.as_str(), anchor, at)
}

/// The menu for a right click (or long press) at `(x, y)`: that of the
/// taskbar button, titlebar, icon or desktop there. Window content and the
/// bars have none. `icons_shown`: whether the dashboard's icons are on
/// screen; the one clicked gets selected.
pub fn context_menu(
    (x, y): (i32, i32),
    wm: &WindowManager,
    taskbar: &Taskbar,
    dashboard: &mut DashboardState,
    icons_shown: bool,
    at: &ActiveTheme,
) -> Option<PopupList> {
    if wm.has_modal() {
        return None;
    }
    let anchor = PopupAnchor::At(x, y);
    if let Some(id) = taskbar.hit_test(x, y) {
        return window_menu(wm, id, anchor, at);
    }
    if y >= crate::bottombar::bottom_bar_y(at) || y < at.statusbar_height as i32 {
        return None;
    }
    if let Some(id) = wm.window_at(x, y) {
        let (tx, ty, tw, th) = wm.get_window(id)?.titlebar_rect(wm.theme())?;
        let on_titlebar = x >= tx && x < tx + tw as i32 && y >= ty && y < ty + th as i32;
        return on_titlebar
            .then(|| window_menu(wm, id, anchor, at))
            .flatten();
    }
    if !icons_shown {
        return None;
    }
    let mut title = "";
    let mut items = Vec::new();
    if let Some(idx) = dashboard.icon_at(x, y) {
        dashboard.selected = idx;
        if let Some(app) = dashboard.selected_app() {
            title = translate_app_title(&app.title);
            items.push(PopupItem::new(tr!("ui.open"), PopupChoice::LaunchIcon(idx)));
        }
    }
    if dashboard.config.free_layout && !dashboard.positions.is_empty() {
        let label = tr!("shell.arrange_icons");
        items.push(PopupItem::new(label, PopupChoice::ArrangeIcons));
    }
    if title.is_empty() {
        let choice = PopupChoice::LaunchApp("Settings".to_string());
        items.push(PopupItem::new(tr!("app.settings"), choice));
    }
    Some(PopupList::new(title, items, 0, anchor, at))
}

/// The mode that fits the windows on screen: the dashboard (whose icons take
/// the d-pad and Enter) while every window is minimized, the desktop as soon
/// as one is visible. A skin without a dashboard to go to stays on the
/// desktop, where its taskbar is.
pub fn mode_for_windows(mode: Mode, wm: &WindowManager, features: &SkinFeatures) -> Mode {
    let visible = wm.topmost_visible().is_some();
    match mode {
        Mode::Dashboard if visible => Mode::Desktop,
        Mode::Desktop
            if !visible
                && wm.window_count() > 0
                && !wm.is_animating()
                && Mode::idle_for(features) == Mode::Dashboard =>
        {
            Mode::Dashboard
        },
        mode => mode,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dashboard::{AppEntry, DashboardConfig};
    use crate::wm::window::{WindowConfig, WindowType};

    fn shell() -> (WindowManager, SdiRegistry, DashboardState, ActiveTheme) {
        let at = ActiveTheme::default();
        let features = SkinFeatures::default();
        let mut wm = WindowManager::new(at.screen_w, at.screen_h);
        let mut sdi = SdiRegistry::new();
        for id in ["paint", "games"] {
            let config = WindowConfig {
                id: id.to_string(),
                title: id.to_string(),
                x: Some(150),
                y: Some(60),
                width: 200,
                height: 100,
                window_type: WindowType::AppWindow,
                always_on_top: false,
                modal: false,
            };
            wm.create_window(&config, &mut sdi).unwrap();
        }
        let config = DashboardConfig::from_features(&features, &at);
        let dash = DashboardState::new(config, vec![AppEntry::for_title("Paint")]);
        (wm, sdi, dash, at)
    }

    /// Browsers keep Alt+Tab, Alt+F4 and Ctrl+Escape for themselves.
    #[test]
    fn every_action_has_a_combination_a_browser_passes_on() {
        let ctrl_alt = Modifiers::CTRL | Modifiers::ALT;
        for (key, mods, want) in [
            (
                Key::Char('`'),
                Modifiers::ALT,
                ShellShortcut::SwitchWindow { forward: true },
            ),
            (
                Key::Char('`'),
                Modifiers::ALT | Modifiers::SHIFT,
                ShellShortcut::SwitchWindow { forward: false },
            ),
            (Key::F(1), Modifiers::ALT, ShellShortcut::StartMenu),
            (
                Key::Char('w'),
                ctrl_alt,
                ShellShortcut::CloseWindow { or_quit: false },
            ),
            (Key::Space, ctrl_alt, ShellShortcut::WindowMenu),
        ] {
            assert_eq!(shell_shortcut(key, mods), Some(want));
            assert_eq!(shell_shortcut(key, Modifiers::NONE), None);
        }
    }

    #[test]
    fn a_taskbar_click_minimizes_restores_and_raises() {
        let (mut wm, mut sdi, ..) = shell();
        assert_eq!(wm.active_window(), Some("games"));
        taskbar_click(&mut wm, "paint", &mut sdi);
        assert_eq!(wm.active_window(), Some("paint"));
        taskbar_click(&mut wm, "paint", &mut sdi);
        let state = |wm: &WindowManager| wm.get_window("paint").unwrap().state;
        assert_eq!(state(&wm), WindowState::Minimized);
        taskbar_click(&mut wm, "paint", &mut sdi);
        assert_eq!(state(&wm), WindowState::Normal);
        assert_eq!(wm.active_window(), Some("paint"));
    }

    #[test]
    fn context_menus_depend_on_what_is_under_the_pointer() {
        let (wm, _, mut dash, at) = shell();
        let bar = Taskbar::new();
        let mut menu = |x, y, icons| context_menu((x, y), &wm, &bar, &mut dash, icons, &at);
        let win = wm.get_window("games").unwrap();
        let (tx, ty, ..) = win.titlebar_rect(wm.theme()).unwrap();
        let titlebar = menu(tx + 5, ty + 3, true).expect("a titlebar has a menu");
        assert!(matches!(
            &titlebar.items()[0].choice,
            PopupChoice::Window(id, _) if id == "games"
        ));
        let (cx, cy, ..) = win.content_rect(wm.theme());
        assert!(menu(cx + 20, cy + 20, true).is_none(), "window content");
        assert!(menu(5, 2, true).is_none(), "the status bar");
        let desktop = menu(at.screen_w as i32 - 5, 200, true).expect("the desktop has a menu");
        assert_eq!(
            desktop.items().last().map(|i| &i.choice),
            Some(&PopupChoice::LaunchApp("Settings".to_string()))
        );
        assert!(menu(at.screen_w as i32 - 5, 200, false).is_none());
    }

    #[test]
    fn snap_preview_colors_are_translucent_tint_of_base() {
        let (fill, edge) = snap_preview_colors(Color::rgb(10, 20, 30));
        assert_eq!((fill.r, fill.g, fill.b), (10, 20, 30));
        assert!(fill.a < edge.a && edge.a < 255);
    }
}
