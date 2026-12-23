//! Switching between windows: Alt+Tab with a visible list, the taskbar's
//! list of all windows, and the window menu.
//!
//! Hosts share this logic; they differ in which keys lead to it.

use crate::active_theme::ActiveTheme;
use crate::popup::{PopupAnchor, PopupChoice, PopupItem, PopupList, WindowAction};
use crate::sdi::SdiRegistry;
use crate::wm::SnapZone;
use crate::wm::manager::WindowManager;
use crate::wm::window::{Window, WindowState};
use oasis_i18n::tr;

/// Frames without another step before the switcher's list goes away.
const LINGER_FRAMES: u32 = 50;

/// Alt+Tab. Each [`step`](Self::step) focuses the next window of the order
/// they were last used in, minimized ones last, and shows the whole list with
/// that window highlighted. Two quick steps reach the window before last;
/// after a pause (or [`finish`](Self::finish)) the order starts afresh, so
/// single steps alternate between the last two windows.
#[derive(Debug, Default)]
pub struct WindowSwitcher {
    /// Window ids in the order used, most recent first, as of the first step.
    order: Vec<String>,
    index: usize,
    /// The highlighted window, when it was minimized before it was stepped
    /// onto: stepping past it minimizes it again.
    peeked: Option<String>,
    list: Option<PopupList>,
    frames_left: u32,
}

impl WindowSwitcher {
    /// Whether the list is on screen.
    pub fn is_active(&self) -> bool {
        self.list.is_some()
    }

    /// The list to draw, while active.
    pub fn list(&self) -> Option<&PopupList> {
        self.list.as_ref()
    }

    /// Focus the next (or previous) window. No-op without windows, and while
    /// a modal dialog holds the focus.
    pub fn step(
        &mut self,
        forward: bool,
        wm: &mut WindowManager,
        sdi: &mut SdiRegistry,
        at: &ActiveTheme,
    ) {
        if wm.window_count() == 0 || wm.has_modal() {
            self.finish();
            return;
        }
        // Start over when a window opened or closed meanwhile.
        let stale = self.order.len() != wm.window_count()
            || self.order.iter().any(|id| wm.get_window(id).is_none());
        if !self.is_active() || stale {
            self.order = recent_order(wm);
            self.peeked = None;
            // The first step leaves the active window; with nothing focused
            // it lands on the most recent one.
            let on_active = wm.active_window() == self.order.first().map(String::as_str);
            self.index = match (forward, on_active) {
                (true, true) => 0,
                (true, false) => self.order.len() - 1,
                (false, _) => 0,
            };
        }
        let len = self.order.len();
        self.index = if forward {
            (self.index + 1) % len
        } else {
            (self.index + len - 1) % len
        };
        let target = self.order[self.index].clone();

        if let Some(peeked) = self.peeked.take()
            && peeked != target
        {
            let _ = wm.minimize_window(&peeked, sdi);
        }
        // Put the windows stepped past back in their old order, so only the
        // window switched to moves to the front.
        for id in self.order.iter().rev() {
            if *id != target && !is_minimized(wm, id) {
                let _ = wm.focus_window(id, sdi);
            }
        }
        if is_minimized(wm, &target) {
            let _ = wm.restore_window(&target, sdi);
            self.peeked = Some(target.clone());
        }
        let _ = wm.focus_window(&target, sdi);

        let items = self
            .order
            .iter()
            .filter_map(|id| wm.get_window(id))
            .map(window_item)
            .collect();
        self.list = Some(PopupList::new(
            "",
            items,
            self.index,
            PopupAnchor::Center,
            at,
        ));
        self.frames_left = LINGER_FRAMES;
    }

    /// Advance one frame: the list goes away after a pause.
    pub fn tick(&mut self) {
        if self.is_active() {
            self.frames_left = self.frames_left.saturating_sub(1);
            if self.frames_left == 0 {
                self.finish();
            }
        }
    }

    /// Settle on the highlighted window (any other input does this).
    pub fn finish(&mut self) {
        self.order.clear();
        self.peeked = None;
        self.list = None;
    }
}

fn is_minimized(wm: &WindowManager, id: &str) -> bool {
    wm.get_window(id)
        .is_some_and(|w| w.state == WindowState::Minimized)
}

/// Window ids, most recently used first; minimized windows after the visible
/// ones.
fn recent_order(wm: &WindowManager) -> Vec<String> {
    let (minimized, visible): (Vec<&Window>, Vec<&Window>) = wm
        .windows()
        .iter()
        .rev()
        .partition(|w| w.state == WindowState::Minimized);
    visible
        .into_iter()
        .chain(minimized)
        .map(|w| w.id.to_string())
        .collect()
}

fn window_item(w: &Window) -> PopupItem {
    PopupItem {
        label: oasis_i18n::translate_window_title(&w.title).to_string(),
        dim: w.state == WindowState::Minimized,
        choice: PopupChoice::RaiseWindow(w.id.to_string()),
    }
}

/// The list of all windows, for the taskbar's overflow button (at `x`):
/// most recent first, the active one highlighted. `None` without windows.
pub fn window_list(wm: &WindowManager, x: i32, at: &ActiveTheme) -> Option<PopupList> {
    let items: Vec<PopupItem> = recent_order(wm)
        .iter()
        .filter_map(|id| wm.get_window(id))
        .map(window_item)
        .collect();
    (!items.is_empty()).then(|| {
        let title = tr!("shell.switch_windows");
        PopupList::new(title, items, 0, PopupAnchor::OnBottomBar(x), at)
    })
}

/// The menu of window `id` (right click on its titlebar or taskbar button):
/// only the actions that would change something.
pub fn window_menu(
    wm: &WindowManager,
    id: &str,
    anchor: PopupAnchor,
    at: &ActiveTheme,
) -> Option<PopupList> {
    let window = wm.get_window(id)?;
    let minimized = window.state == WindowState::Minimized;
    let floating = window.state == WindowState::Normal && window.snap_zone.is_none();
    let entries = [
        (!floating, "shell.restore", WindowAction::Restore),
        (
            !minimized && window.has_minimize_button(),
            "shell.minimize",
            WindowAction::Minimize,
        ),
        (
            window.state != WindowState::Maximized && window.has_maximize_button(),
            "shell.maximize",
            WindowAction::Maximize,
        ),
        (
            !minimized && window.has_maximize_button(),
            "shell.snap_left",
            WindowAction::SnapLeft,
        ),
        (
            !minimized && window.has_maximize_button(),
            "shell.snap_right",
            WindowAction::SnapRight,
        ),
        (true, "ui.close", WindowAction::Close),
    ];
    let items = entries
        .into_iter()
        .filter(|(offered, ..)| *offered)
        .map(|(_, key, action)| {
            PopupItem::new(tr!(key), PopupChoice::Window(id.to_string(), action))
        })
        .collect();
    let title = oasis_i18n::translate_window_title(&window.title);
    Some(PopupList::new(title, items, 0, anchor, at))
}

/// Carry out a window menu action. Returns `false` for
/// [`WindowAction::Close`], which the host does itself: the app is asked
/// first.
pub fn apply_window_action(
    wm: &mut WindowManager,
    id: &str,
    action: WindowAction,
    sdi: &mut SdiRegistry,
) -> bool {
    let done = match action {
        WindowAction::Restore => {
            if wm
                .get_window(id)
                .is_some_and(|w| w.state == WindowState::Normal && w.snap_zone.is_some())
            {
                wm.unsnap_window(id, sdi);
                Ok(())
            } else {
                wm.restore_window(id, sdi)
            }
        },
        WindowAction::Minimize => {
            if let Err(e) = wm.minimize_window(id, sdi) {
                log::warn!("window menu: {e}");
            }
            return true;
        },
        WindowAction::Maximize => wm.maximize_window(id, sdi),
        WindowAction::SnapLeft | WindowAction::SnapRight => {
            let zone = if action == WindowAction::SnapLeft {
                SnapZone::Left
            } else {
                SnapZone::Right
            };
            wm.snap_window(id, zone, sdi);
            Ok(())
        },
        WindowAction::Close => return false,
    };
    if let Err(e) = done.and_then(|()| wm.focus_window(id, sdi)) {
        log::warn!("window menu: {e}");
    }
    true
}
