//! Shell chrome that takes input ahead of windows and icons, on the
//! dashboard and over windows alike: toasts, the start menu, the bottom bar,
//! pop-up lists, the window switcher and the shell's shortcuts.
//!
//! The counterpart of the desktop shell's `input/overlay.rs`; what an input
//! means is decided in [`oasis_core::shell_chrome`], for both.

use oasis_core::bottombar::BarHit;
use oasis_core::input::{Button, InputEvent, Key, Modifiers};
use oasis_core::popup::{PopupChoice, PopupEvent, PopupList};
use oasis_core::settings::clear_icon_positions;
use oasis_core::shell_chrome::{self, ShellShortcut};
use oasis_core::startmenu::{StartMenuAction, StartMenuPress, StartMenuState};
use oasis_core::window_switcher;

use crate::{Mode, OasisWasm};

impl OasisWasm {
    /// Whether the shell chrome is on screen and takes input: not in the
    /// terminal, the on-screen keyboard or behind a kiosk-fullscreen app.
    pub(crate) fn chrome_active(&self) -> bool {
        matches!(self.mode, Mode::Dashboard | Mode::Desktop) && self.fullscreen_app.is_none()
    }

    /// Whether the start menu is open and receiving the keyboard.
    pub(crate) fn start_menu_focused(&self) -> bool {
        self.start_menu.is_open() && matches!(self.mode, Mode::Dashboard | Mode::Desktop)
    }

    /// Give the start menu the list of launchable apps before it opens.
    pub(crate) fn offer_apps(&mut self) {
        if !self.start_menu.is_open() {
            let titles = self.apps.titles().chain([oasis_apps::titles::BROWSER]);
            let apps = StartMenuState::app_items(titles, &self.active_theme);
            self.start_menu.set_apps(apps);
        }
    }

    /// Open or close the start menu from the keyboard.
    fn toggle_start_menu(&mut self) {
        self.offer_apps();
        if self.start_menu.is_open() {
            self.start_menu.close();
        } else {
            self.start_menu.open_with_keyboard();
        }
        self.popup = None;
    }

    /// Carry out one of the shell's shortcuts. Returns whether `key` is one.
    pub(crate) fn shell_shortcut(&mut self, key: Key, mods: Modifiers) -> bool {
        if !self.chrome_active() {
            return false;
        }
        let Some(shortcut) = shell_chrome::shell_shortcut(key, mods) else {
            return false;
        };
        match shortcut {
            ShellShortcut::SwitchWindow { forward } => self.switch_window(forward),
            ShellShortcut::StartMenu if self.skin.features.start_menu => self.toggle_start_menu(),
            ShellShortcut::StartMenu => return false,
            // There is no quitting a web page.
            ShellShortcut::CloseWindow { .. } => {
                if let Some(id) = self.wm.active_window().map(str::to_string) {
                    self.request_close_window(&id);
                }
            },
            ShellShortcut::WindowMenu => {
                if let Some(menu) = shell_chrome::active_window_menu(&self.wm, &self.active_theme) {
                    self.popup = Some(menu);
                }
            },
            ShellShortcut::TurnPage { forward }
                if self.mode == Mode::Dashboard
                    && self.popup.is_none()
                    && !self.start_menu.is_open() =>
            {
                let step = if forward { 1 } else { -1 };
                let page = self.dashboard.page.checked_add_signed(step);
                if self.dashboard_icons_visible()
                    && page.is_some_and(|page| self.dashboard.go_to_page(page))
                {
                    self.page_changed();
                }
            },
            ShellShortcut::TurnPage { .. } => return false,
        }
        true
    }

    /// Focus the next window in the order they were used, showing the list.
    pub(crate) fn switch_window(&mut self, forward: bool) {
        self.popup = None;
        self.start_menu.close();
        self.switcher
            .step(forward, &mut self.wm, &mut self.sdi, &self.active_theme);
    }

    /// End the window switcher unless `event` is another step of it.
    pub(crate) fn settle_switcher(&mut self, event: &InputEvent) {
        let settles = match event {
            InputEvent::Key { key, mods } => !matches!(
                shell_chrome::shell_shortcut(*key, *mods),
                Some(ShellShortcut::SwitchWindow { .. })
            ),
            InputEvent::ButtonPress(_)
            | InputEvent::TextInput(_)
            | InputEvent::PointerClick { .. }
            | InputEvent::ContextClick { .. } => true,
            _ => false,
        };
        if settles {
            self.switcher.finish();
        }
    }

    /// A click on the chrome shared by the dashboard and the desktop.
    /// Returns whether it hit any; otherwise it belongs to a window or icon.
    pub(crate) fn chrome_click(&mut self, x: i32, y: i32) -> bool {
        if !self.chrome_active() {
            return false;
        }
        if self.toasts.dismiss_at(&self.sdi, &self.active_theme, x, y) {
            return true;
        }
        // The start menu takes priority over everything else so it stays
        // reachable while app windows are open.
        if self.start_menu_click(x, y) {
            return true;
        }
        if let Some(hit) = self.taskbar.desktop_hit_test(x, y) {
            match hit {
                oasis_core::taskbar::DesktopHit::Prev => self.desktops.switch_prev(),
                oasis_core::taskbar::DesktopHit::Next => self.desktops.switch_next(),
            };
            return true;
        }
        // Windows without a taskbar button of their own are in a list.
        if let Some(left) = self.taskbar.overflow_hit(x, y) {
            self.popup = window_switcher::window_list(&self.wm, left, &self.active_theme);
            return true;
        }
        if let Some(id) = self.taskbar.hit_test(x, y).map(str::to_string) {
            shell_chrome::taskbar_click(&mut self.wm, &id, &mut self.sdi);
            return true;
        }
        match self.bottom_bar.hit_test(&self.sdi, x, y) {
            // The media tabs' pages only show without windows; the icons
            // behind the windows are live.
            Some(BarHit::Tab(_)) if self.mode == Mode::Desktop => false,
            Some(hit) => {
                self.bar_press(hit);
                true
            },
            None => false,
        }
    }

    /// A click while the start menu may take it: its button toggles the
    /// menu, an open menu picks an item or closes. Returns whether the
    /// click was used up. A skin without a start menu never draws one, so
    /// its button must not open an invisible menu.
    fn start_menu_click(&mut self, x: i32, y: i32) -> bool {
        if !self.skin.features.start_menu {
            return false;
        }
        if self.start_menu.hit_test_button(x, y) {
            self.offer_apps();
        }
        match self.start_menu.press(x, y) {
            StartMenuPress::Miss => return false,
            StartMenuPress::Toggled => {},
            StartMenuPress::Picked(action) => self.handle_start_menu_action(&action),
        }
        true
    }

    /// Input for the open start menu: the d-pad moves the highlight, Confirm
    /// picks, Cancel closes, text searches. Returns whether it took `event`.
    pub(crate) fn start_menu_event(&mut self, event: &InputEvent) -> bool {
        match event {
            InputEvent::ButtonPress(btn) => self.start_menu_button(btn),
            InputEvent::TextInput(ch) => self.start_menu.handle_text(*ch),
            InputEvent::Backspace => self.start_menu.handle_backspace(),
            InputEvent::MouseWheel { delta } => self.start_menu.scroll(*delta),
            _ => return false,
        }
        true
    }

    fn start_menu_button(&mut self, btn: &Button) {
        let action = self.start_menu.handle_input(btn);
        if action != StartMenuAction::None {
            self.handle_start_menu_action(&action);
        }
    }

    /// Input while a pop-up list is open; `false` when `event` is not for
    /// it.
    pub(crate) fn popup_event(&mut self, event: &InputEvent) -> bool {
        // A right click elsewhere opens the menu there instead.
        if matches!(event, InputEvent::ContextClick { .. }) {
            self.popup = None;
        }
        let Some(outcome) = self.popup.as_mut().and_then(|p| p.handle_event(event)) else {
            return false;
        };
        if outcome != PopupEvent::Open {
            self.popup = None;
        }
        if let PopupEvent::Picked(choice) = outcome {
            self.apply_choice(choice);
        }
        true
    }

    fn apply_choice(&mut self, choice: PopupChoice) {
        match choice {
            PopupChoice::RaiseWindow(id) => {
                shell_chrome::raise_window(&mut self.wm, &id, &mut self.sdi);
            },
            PopupChoice::Window(id, action) => {
                self.exit_kiosk(&id);
                if !window_switcher::apply_window_action(&mut self.wm, &id, action, &mut self.sdi) {
                    self.request_close_window(&id);
                }
            },
            PopupChoice::LaunchIcon(idx) => self.launch_dashboard_icon(idx),
            PopupChoice::LaunchApp(title) => self.launch_app(&title),
            PopupChoice::ArrangeIcons => {
                if self.dashboard.arrange_icons() {
                    clear_icon_positions(&mut self.settings, &self.skin.manifest.name);
                    self.settings.save(&mut self.vfs);
                }
            },
        }
    }

    fn context_menu_at(&mut self, x: i32, y: i32) -> Option<PopupList> {
        if !self.chrome_active() {
            return None;
        }
        let icons_shown = self.dashboard_icons_visible();
        shell_chrome::context_menu(
            (x, y),
            &self.wm,
            &self.taskbar,
            &mut self.dashboard,
            icons_shown,
            &self.active_theme,
        )
    }

    /// A right click, or a finger held down: open the menu of what is there,
    /// if it has one.
    pub(crate) fn context_click(&mut self, x: i32, y: i32) {
        if self.chrome_active() && self.start_menu.context_press(x, y) {
            return;
        }
        if let Some(menu) = self.context_menu_at(x, y) {
            self.popup = Some(menu);
        }
    }

    /// Whether `event` is a finger's press that may turn into a long press:
    /// one on something with a menu, and no other menu open.
    pub(crate) fn holdable(&mut self, event: &InputEvent) -> bool {
        let InputEvent::PointerClick { x, y } = *event else {
            return false;
        };
        if !self.input.is_touch() || self.popup.is_some() || self.start_menu.is_open() {
            return false;
        }
        // Looking for the menu selects the icon; the press does that itself.
        let selected = self.dashboard.selected;
        let found = self.context_menu_at(x, y).is_some();
        self.dashboard.selected = selected;
        found
    }
}
