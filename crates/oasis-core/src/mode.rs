//! What the windowed shells (`oasis-app`, the browser build) share about
//! their UI modes and skin swaps.

use crate::sdi::SdiRegistry;
use crate::skin::SkinFeatures;
use crate::wm::manager::WindowManager;

/// What the shell shows. Apps always run in windows (a "fullscreen" app is
/// a kiosk window).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// The dashboard, no window on screen.
    Dashboard,
    /// The fullscreen terminal.
    Terminal,
    /// The on-screen keyboard.
    Osk,
    /// App windows over the dashboard.
    Desktop,
}

impl Mode {
    /// The mode a skin rests in with no window on screen: the dashboard,
    /// or the fullscreen terminal on a terminal-only skin (no dashboard
    /// and no window manager, e.g. `corrupted`), which has nothing else
    /// to show.
    pub fn idle_for(features: &SkinFeatures) -> Self {
        if !features.dashboard && !features.window_manager && features.terminal {
            Mode::Terminal
        } else {
            Mode::Dashboard
        }
    }

    /// Where leaving the fullscreen terminal lands: back on the desktop
    /// while windows are on screen (the terminal can be entered from
    /// there), otherwise [`Self::idle_for`]. The dashboard mode does not
    /// route input to windows, so returning there with windows visible
    /// would leave them painted but unusable. A skin without a dashboard
    /// also goes to the desktop for minimized windows: their taskbar is
    /// there.
    pub fn home(wm: &WindowManager, features: &SkinFeatures) -> Self {
        let idle = Mode::idle_for(features);
        if wm.topmost_visible().is_some() || (idle == Mode::Terminal && wm.window_count() > 0) {
            Mode::Desktop
        } else {
            idle
        }
    }
}

/// Destroy every SDI object owned by a UI component (dashboard icons,
/// status/bottom bar, taskbar, start menu, toasts) so the next frame
/// recreates them with fresh default attributes. This avoids decorative
/// attribute bleed-through across skin swaps — the classic symptom is
/// an icon label object keeping a gradient/shadow from the previous
/// skin, which can render the label invisible under the new skin.
///
/// Layout objects owned by `skin.layout` are left alone; `Skin::swap_scaled`
/// already destroyed them.
pub fn clear_component_objects(sdi: &mut SdiRegistry) {
    const COMPONENT_PREFIXES: &[&str] = &[
        "icon_",            // dashboard icons (icon_label_*, icon_shadow_*, …)
        "cursor_highlight", // dashboard selection highlight
        "hover_highlight",  // dashboard pointer-hover highlight
        "bar_",             // status bar + bottom bar
        "taskbar_",         // taskbar buttons + desktop indicator
        "start_btn_",       // start menu button on the taskbar
        "sm_",              // start menu panel, items, footer
        "toast_",           // toast notifications
        "popup_",           // pop-up lists (window switcher, menus)
    ];
    let to_destroy: Vec<String> = sdi
        .names()
        .filter(|n| COMPONENT_PREFIXES.iter().any(|p| n.starts_with(p)))
        .map(|n| n.to_string())
        .collect();
    for name in to_destroy {
        let _ = sdi.destroy(&name);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn terminal_only_skins_rest_in_the_terminal() {
        let features = SkinFeatures {
            dashboard: false,
            window_manager: false,
            ..SkinFeatures::default()
        };
        assert_eq!(Mode::idle_for(&features), Mode::Terminal);
        assert_eq!(Mode::idle_for(&SkinFeatures::default()), Mode::Dashboard);
        let wm = WindowManager::new(480, 272);
        assert_eq!(Mode::home(&wm, &features), Mode::Terminal);
    }
}
