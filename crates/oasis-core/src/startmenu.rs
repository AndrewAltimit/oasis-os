//! Start menu popup -- a PSIX-style overlay toggled by a bottom-bar button.
//!
//! Displays a 2-column grid of app categories anchored above the bottom bar.
//! The start button is always visible in Dashboard mode; the popup appears
//! when toggled open.
//!
//! The menu opens on a handful of pinned items. A host that gives it the full
//! app list ([`StartMenuState::set_apps`]) also gets an "All apps" row below
//! them, and typing while the menu is open searches that list.

use crate::active_theme::ActiveTheme;
use crate::backend::{Color, SdiBackend};
use crate::dashboard::draw_app_glyph;
use crate::error::Result;
use crate::input::Button;
use crate::sdi::SdiRegistry;
use crate::sdi::helpers::{
    ensure_border, ensure_rounded_fill, ensure_text, hide_indexed, hide_objects,
};
use crate::text_fit::ellipsize;
use oasis_types::bitmap_font::glyph_advance_scaled;
use oasis_types::color::{darken, with_alpha};
use oasis_types::easing::ease_out_cubic;

/// Pixel width of `s` rendered at `font_size`.
fn text_px(s: &str, font_size: u16) -> i32 {
    s.chars()
        .map(|c| glyph_advance_scaled(c, font_size) as i32)
        .sum()
}

// -- Layout constants ---------------------------------------------------------
// BTN_X and MENU_X are now themed via at.menu.button_x / at.menu.panel_x.

/// Z-order for menu objects (above bars at 900, below cursor).
const Z_MENU: i32 = 950;
/// Z-order for the start button (sits on the bottom bar layer).
const Z_BUTTON: i32 = 903;

/// Edge objects of a `button_shape = "bevel"` start button (top, left,
/// bottom, right).
const BEVEL_EDGES: [&str; 4] = [
    "start_btn_bevel_t",
    "start_btn_bevel_l",
    "start_btn_bevel_b",
    "start_btn_bevel_r",
];

/// Maximum items on screen at once (for SDI object naming); a longer app
/// list scrolls.
const MAX_ITEMS: usize = 32;
/// Least opacity of the panel.
const MIN_PANEL_ALPHA: u8 = 245;
/// Maximum separator rows.
const MAX_SEP_ROWS: usize = 16;

/// Objects of the "All apps" / search row and the app list's scroll thumb.
const APPS_ROW_OBJECTS: [&str; 5] = [
    "sm_apps_line",
    "sm_apps_hl",
    "sm_apps_text",
    "sm_empty",
    "sm_scroll",
];

// -- Types --------------------------------------------------------------------

/// Action returned when a menu item is activated.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StartMenuAction {
    /// Launch an app by title (matched against `AppEntry.title`).
    LaunchApp(String),
    /// Switch to the terminal.
    OpenTerminal,
    /// Run a terminal command.
    RunCommand(String),
    /// Exit the application.
    Exit,
    /// No action.
    None,
}

/// A single item in the start menu grid.
#[derive(Debug, Clone)]
pub struct StartMenuItem {
    pub label: String,
    pub action: StartMenuAction,
    pub color: Color,
}

/// What a pointer press came to for the start menu
/// ([`StartMenuState::press`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StartMenuPress {
    /// The press is not the menu's: whatever is under the pointer gets it.
    Miss,
    /// Used up: it opened or closed the menu, or changed what it lists.
    Toggled,
    /// Used up: it picked this item, and the menu is closing.
    Picked(StartMenuAction),
}

/// Runtime state for the start menu.
#[derive(Debug)]
pub struct StartMenuState {
    /// Whether the menu popup is on screen, including while it fades out
    /// after a close. Input goes by [`StartMenuState::is_open`].
    pub open: bool,
    /// The pinned items the menu opens on.
    pub items: Vec<StartMenuItem>,
    /// Every app, for the "All apps" list and search (empty: the host has
    /// not offered any, and the menu shows only `items`).
    apps: Vec<StartMenuItem>,
    /// Indices into `apps` that match `query`, best match first.
    found: Vec<usize>,
    /// What was typed to search the app list.
    query: String,
    /// Whether the app list (all, or the search results) replaces `items`.
    listing_apps: bool,
    /// Whether the keyboard selection is on the "All apps" row.
    on_apps_row: bool,
    /// First visible row of the app list.
    scroll_row: usize,
    /// Whether the last thing that moved the selection was the keyboard or
    /// d-pad: the selection is highlighted then, the pointer's item otherwise.
    keyboard: bool,
    /// Currently selected item index (drives Enter / keyboard activation).
    pub selected: usize,
    /// Item index currently under the mouse pointer, if any. Drives the
    /// visual highlight; cleared when the cursor leaves the panel.
    pub hovered: Option<usize>,
    /// Snapshot of the active theme for layout calculations.
    at: ActiveTheme,
    /// Computed menu panel height.
    menu_h: u32,
    /// Computed menu panel Y position.
    menu_y: i32,
    /// Y position of the start button.
    btn_y: i32,
    /// Header height (0 if no header).
    header_h: u32,
    /// Footer height (0 if no footer).
    footer_h: u32,
    /// Animation progress: 0.0 = closed, 1.0 = fully open.
    anim_progress: f32,
    /// Target state for animation.
    anim_target_open: bool,
    /// Smooth selection row position (lerps toward target row).
    visual_row: f32,
    /// Smooth selection column position (lerps toward target column).
    visual_col: f32,
}

impl StartMenuState {
    /// Create a new start menu with the given items (uses default theme).
    pub fn new(items: Vec<StartMenuItem>) -> Self {
        Self::new_with_theme(items, &ActiveTheme::default())
    }

    /// Create a new start menu with geometry derived from the active theme.
    pub fn new_with_theme(items: Vec<StartMenuItem>, at: &ActiveTheme) -> Self {
        let header_h = if at.menu.header_text.is_some() && at.menu.header_height > 0 {
            at.menu.header_height
        } else {
            0
        };
        let footer_h = if at.menu.footer_enabled && at.menu.footer_height > 0 {
            at.menu.footer_height
        } else {
            0
        };
        let bar_y = crate::bottombar::bottom_bar_y(at);
        // Centred in the bar (3 px down on the default 24 px bar with an
        // 18 px button; a tall dock bar no longer top-aligns it).
        let btn_slack = at.bottombar_height as i32 - at.menu.button_height as i32;
        let btn_y = bar_y + (btn_slack / 2).max(0);
        let mut menu = Self {
            open: false,
            items,
            apps: Vec::new(),
            found: Vec::new(),
            query: String::new(),
            listing_apps: false,
            on_apps_row: false,
            scroll_row: 0,
            keyboard: false,
            selected: 0,
            hovered: None,
            at: at.clone(),
            menu_h: 0,
            menu_y: 0,
            btn_y,
            header_h,
            footer_h,
            anim_progress: 0.0,
            anim_target_open: false,
            visual_row: 0.0,
            visual_col: 0.0,
        };
        menu.layout();
        menu
    }

    /// Offer every app in the menu: an "All apps" row, and search by typing.
    /// Hosts call this when they open the menu, so apps registered since the
    /// last time are in it.
    pub fn set_apps(&mut self, apps: Vec<StartMenuItem>) {
        self.apps = apps;
        self.refilter();
    }

    /// Menu items launching the apps titled `titles`, labelled and sorted in
    /// the active locale, for [`Self::set_apps`].
    pub fn app_items<'a>(
        titles: impl IntoIterator<Item = &'a str>,
        at: &ActiveTheme,
    ) -> Vec<StartMenuItem> {
        let colors = &at.menu.item_colors;
        let mut items: Vec<StartMenuItem> = titles
            .into_iter()
            .map(|title| StartMenuItem {
                label: oasis_i18n::translate_app_title(title).to_string(),
                action: StartMenuAction::LaunchApp(title.to_string()),
                color: at.menu.item_fallback_color,
            })
            .collect();
        items.sort_by_key(|item| item.label.to_lowercase());
        for (item, color) in items.iter_mut().zip(colors.iter().cycle()) {
            item.color = *color;
        }
        items
    }

    /// Item columns: the skin's for the pinned items, one for the app list,
    /// whose longer names would not fit in more (icon tiles keep their grid).
    fn columns(&self) -> usize {
        let tiles = self.at.menu.layout_mode == "tiles";
        if self.listing_apps && !tiles {
            1
        } else {
            self.at.menu.columns.max(1)
        }
    }

    /// Number of items in the current view (pinned, or the app list).
    fn shown_len(&self) -> usize {
        if self.listing_apps {
            self.found.len()
        } else {
            self.items.len()
        }
    }

    /// Item `idx` of the current view.
    fn shown(&self, idx: usize) -> Option<&StartMenuItem> {
        if self.listing_apps {
            self.found.get(idx).and_then(|&i| self.apps.get(i))
        } else {
            self.items.get(idx)
        }
    }

    /// Labels of the items on offer right now, in order: the pinned items,
    /// or the apps matching the search.
    pub fn shown_labels(&self) -> Vec<&str> {
        (0..self.shown_len())
            .filter_map(|i| self.shown(i))
            .map(|item| item.label.as_str())
            .collect()
    }

    /// The text typed to search for an app.
    pub fn query(&self) -> &str {
        &self.query
    }

    /// Whether the app list (or a search in it) replaces the pinned items.
    pub fn is_listing_apps(&self) -> bool {
        self.listing_apps
    }

    /// Height of the "All apps" / search row (0 without an app list).
    fn apps_row_h(&self) -> u32 {
        if self.apps.is_empty() {
            0
        } else {
            u32::from(self.at.font_small) * 2
        }
    }

    /// Item rows the panel has room for in the current view.
    fn visible_rows(&self) -> usize {
        let cols = self.columns();
        let pinned = self.items.len().div_ceil(self.at.menu.columns.max(1));
        if !self.listing_apps {
            return pinned;
        }
        // The app list keeps one height while the search narrows it, and
        // leaves the top third of the screen free.
        let chrome = self.header_h + self.footer_h + self.apps_row_h();
        let room = self.at.screen_h as i32 * 2 / 3
            - self.at.bottombar_height as i32
            - chrome as i32
            - 2 * self.at.menu.pad_inner;
        let fit = (room / self.at.menu.item_row_height.max(1)).max(1) as usize;
        self.apps
            .len()
            .div_ceil(cols)
            .min(fit)
            .max(pinned)
            .min((MAX_ITEMS / cols).max(1))
    }

    /// Recompute the panel's size and position for the current view.
    fn layout(&mut self) {
        let pad = self.at.menu.pad_inner;
        let rows = self.visible_rows() as i32;
        let items_h = (2 * pad + rows * self.at.menu.item_row_height).max(0) as u32;
        self.menu_h = self.header_h + items_h + self.apps_row_h() + self.footer_h;
        self.menu_y = crate::bottombar::bottom_bar_y(&self.at) - self.menu_h as i32 - 2;
    }

    /// Show the pinned items again.
    fn show_pinned(&mut self) {
        self.listing_apps = false;
        self.query.clear();
        self.on_apps_row = false;
        self.selected = 0;
        self.refilter();
    }

    /// Replace the pinned items with the list of all apps.
    fn show_apps(&mut self) {
        if self.apps.is_empty() {
            return;
        }
        self.listing_apps = true;
        self.on_apps_row = false;
        self.selected = 0;
        self.refilter();
    }

    /// Recompute the search results: apps whose name starts with the query,
    /// then those with a word that does, then those containing it anywhere.
    /// The English title matches as well as the label shown.
    fn refilter(&mut self) {
        let query = self.query.to_lowercase();
        let rank = |item: &StartMenuItem| -> Option<u8> {
            let of = |name: &str| {
                let name = name.to_lowercase();
                if name.starts_with(&query) {
                    Some(0)
                } else if name.split_whitespace().any(|w| w.starts_with(&query)) {
                    Some(1)
                } else {
                    name.contains(&query).then_some(2)
                }
            };
            let title = match &item.action {
                StartMenuAction::LaunchApp(title) => of(title),
                _ => None,
            };
            of(&item.label).into_iter().chain(title).min()
        };
        let mut ranked: Vec<(u8, usize)> = self
            .apps
            .iter()
            .enumerate()
            .filter_map(|(i, item)| Some((rank(item)?, i)))
            .collect();
        ranked.sort_unstable();
        self.found = ranked.into_iter().map(|(_, i)| i).collect();
        self.selected = self.selected.min(self.shown_len().saturating_sub(1));
        self.scroll_row = 0;
        self.hovered = None;
        self.layout();
        self.scroll_to_selected();
    }

    /// Scroll the app list so the selected item is on screen.
    fn scroll_to_selected(&mut self) {
        let row = self.selected / self.columns();
        let rows = self.visible_rows().max(1);
        self.scroll_row = self.scroll_row.clamp((row + 1).saturating_sub(rows), row);
    }

    /// A character was typed while the menu is open: search the apps for it.
    pub fn handle_text(&mut self, ch: char) {
        if !self.is_open() || self.apps.is_empty() || ch.is_control() {
            return;
        }
        if ch == ' ' && self.query.is_empty() {
            return;
        }
        self.query.push(ch);
        self.keyboard = true;
        self.show_apps();
    }

    /// Backspace while the menu is open: shorten the search, and with
    /// nothing left to delete go back to the pinned items.
    pub fn handle_backspace(&mut self) {
        if !self.is_open() || !self.listing_apps {
            return;
        }
        if self.query.pop().is_some() && !self.query.is_empty() {
            self.show_apps();
        } else {
            self.show_pinned();
        }
    }

    /// The wheel over the open menu scrolls the app list.
    pub fn scroll(&mut self, delta: i32) {
        let rows = self.shown_len().div_ceil(self.columns());
        let max = rows.saturating_sub(self.visible_rows());
        self.scroll_row = self
            .scroll_row
            .saturating_add_signed(delta.signum() as isize)
            .min(max);
        self.hovered = None;
    }

    /// Open the menu from the keyboard: the first item is highlighted.
    pub fn open_with_keyboard(&mut self) {
        if !self.is_open() {
            self.toggle();
        }
        self.keyboard = true;
    }

    /// Top edge of the "All apps" / search row.
    fn apps_row_y(&self) -> i32 {
        self.menu_y + self.menu_h as i32 - (self.footer_h + self.apps_row_h()) as i32
    }

    fn hit_apps_row(&self, x: i32, y: i32) -> bool {
        let top = self.apps_row_y();
        self.hit_test_panel(x, y) && y >= top && y < top + self.apps_row_h() as i32
    }

    /// Default set of start menu items with colors derived from the theme.
    ///
    /// Labels come from the active locale (`oasis_i18n`), so hosts rebuild
    /// the menu after a locale change. Launch actions keep the English app
    /// titles, which are identifiers.
    pub fn default_items(at: &ActiveTheme) -> Vec<StartMenuItem> {
        use oasis_i18n::tr;
        let colors = &at.menu.item_colors;
        let color = |idx: usize| -> Color {
            colors
                .get(idx)
                .copied()
                .unwrap_or(at.menu.item_fallback_color)
        };
        vec![
            StartMenuItem {
                label: tr!("shell.start_games").to_string(),
                action: StartMenuAction::LaunchApp("Games".to_string()),
                color: color(0),
            },
            StartMenuItem {
                label: tr!("shell.start_music").to_string(),
                action: StartMenuAction::LaunchApp("Music Player".to_string()),
                color: color(1),
            },
            StartMenuItem {
                label: tr!("shell.start_video").to_string(),
                action: StartMenuAction::LaunchApp("TV Guide".to_string()),
                color: color(2),
            },
            StartMenuItem {
                label: tr!("shell.start_photos").to_string(),
                action: StartMenuAction::LaunchApp("Photo Viewer".to_string()),
                color: color(3),
            },
            StartMenuItem {
                label: tr!("app.settings").to_string(),
                action: StartMenuAction::LaunchApp("Settings".to_string()),
                color: color(4),
            },
            StartMenuItem {
                label: tr!("ui.exit").to_string(),
                action: StartMenuAction::Exit,
                color: color(5),
            },
        ]
    }

    /// [`Self::default_items`] for a host that cannot be quit (a web page):
    /// the Terminal in place of Exit.
    pub fn embedded_items(at: &ActiveTheme) -> Vec<StartMenuItem> {
        let mut items = Self::default_items(at);
        for item in &mut items {
            if item.action == StartMenuAction::Exit {
                item.label = oasis_i18n::translate_app_title("Terminal").to_string();
                item.action = StartMenuAction::LaunchApp("Terminal".to_string());
            }
        }
        items
    }

    /// Toggle the menu open/closed (with animation).
    pub fn toggle(&mut self) {
        if self.anim_target_open {
            // Start closing.
            self.anim_target_open = false;
            // Keep `open = true` so SDI still renders during close anim.
        } else {
            // Start opening.
            self.anim_target_open = true;
            self.open = true;
            self.keyboard = false;
            self.show_pinned();
        }
    }

    /// Close the menu (with animation).
    pub fn close(&mut self) {
        self.anim_target_open = false;
        self.hovered = None;
        // Keep `open = true` so SDI still renders during close anim.
    }

    /// Whether the menu is open and takes input. A menu fading out does not:
    /// a click made in that quarter of a second belongs to what is under it.
    pub fn is_open(&self) -> bool {
        self.open && self.anim_target_open
    }

    /// A pointer press at `(x, y)`: the start button toggles the menu, an
    /// open menu picks the item there, lists the apps, or -- outside its
    /// panel -- closes. Skins without a start menu
    /// (`features.start_menu`) never draw one: hosts must not call this.
    pub fn press(&mut self, x: i32, y: i32) -> StartMenuPress {
        if self.hit_test_button(x, y) {
            self.toggle();
            return StartMenuPress::Toggled;
        }
        if !self.is_open() {
            return StartMenuPress::Miss;
        }
        if let Some(action) = self.hit_test_item(x, y) {
            self.close();
            return StartMenuPress::Picked(action);
        }
        if self.hit_apps_row(x, y) {
            if self.listing_apps {
                self.show_pinned();
            } else {
                self.show_apps();
            }
        } else if !self.hit_test_panel(x, y) {
            self.close();
        }
        StartMenuPress::Toggled
    }

    /// Update the hovered item based on cursor position. Sets `hovered` to
    /// the item index under the cursor, or `None` if the cursor is outside
    /// the panel or over empty space. The highlight only renders while
    /// hovered is `Some`.
    pub fn set_hover(&mut self, x: i32, y: i32) {
        self.hovered = self.cell_index_at(x, y);
        if self.hovered.is_some() {
            self.keyboard = false;
        }
    }

    /// Compute the item index for a panel-relative cell hit, or `None`.
    fn cell_index_at(&self, x: i32, y: i32) -> Option<usize> {
        if !self.is_open() {
            return None;
        }
        let menu_w = self.at.menu.panel_width as i32;
        let menu_x = self.at.menu.panel_x;
        let menu_bottom = self.menu_y + self.menu_h as i32;
        if x < menu_x || x >= menu_x + menu_w || y < self.menu_y || y >= menu_bottom {
            return None;
        }
        // Clamp pad to non-negative so a malformed TOML can't shift items_top
        // above the panel and produce spurious hover indices.
        let pad = self.at.menu.pad_inner.max(0);
        let items_top = self.menu_y + self.header_h as i32 + pad;
        let rel_y = y - items_top;
        let rel_x = x - menu_x - pad;
        if rel_y < 0 || rel_x < 0 {
            return None;
        }
        let cols = self.columns();
        let col_w = (menu_w - pad * 2) / cols as i32;
        if col_w <= 0 || self.at.menu.item_row_height <= 0 {
            return None;
        }
        let row = rel_y / self.at.menu.item_row_height;
        let col = rel_x / col_w;
        if col >= cols as i32 || row as usize >= self.visible_rows() {
            return None;
        }
        let idx = (row as usize + self.scroll_row) * cols + col as usize;
        if idx < self.shown_len() {
            Some(idx)
        } else {
            None
        }
    }

    /// Advance open/close animation by one frame.
    ///
    /// Lerps `anim_progress` toward the target at 0.15/frame (~7 frames).
    /// When close animation completes, sets `open = false`.
    pub fn tick_animation(&mut self) {
        let target = if self.anim_target_open { 1.0 } else { 0.0 };
        let diff = target - self.anim_progress;
        if diff.abs() < 0.01 {
            self.anim_progress = target;
        } else {
            self.anim_progress += diff * self.at.start_menu_anim_speed;
        }
        // When fully closed, mark as not open.
        if !self.anim_target_open && self.anim_progress <= 0.01 {
            self.anim_progress = 0.0;
            self.open = false;
        }
        // Lerp visual row/col toward current selected position.
        let cols = self.columns();
        let target_row = (self.selected / cols) as f32;
        let target_col = (self.selected % cols) as f32;
        let speed = self.at.start_menu_anim_speed;
        self.visual_row += (target_row - self.visual_row) * speed;
        self.visual_col += (target_col - self.visual_col) * speed;
    }

    /// Whether the menu is logically open (including during close animation).
    pub fn is_visible(&self) -> bool {
        self.open || self.anim_progress > 0.01
    }

    /// Handle D-pad / Confirm / Cancel input when menu is open.
    ///
    /// Returns an action if an item was activated, or `None`.
    /// Input is ignored during close animation.
    pub fn handle_input(&mut self, button: &Button) -> StartMenuAction {
        if !self.is_open() {
            return StartMenuAction::None;
        }
        let cols = self.columns();
        let row = self.selected / cols;
        let col = self.selected % cols;
        let len = self.shown_len();
        self.keyboard = true;

        match button {
            // The "All apps" row sits below the last row of pinned items.
            Button::Up if self.on_apps_row => self.on_apps_row = false,
            Button::Confirm if self.on_apps_row => self.show_apps(),
            Button::Down | Button::Left | Button::Right if self.on_apps_row => {},
            Button::Up if row > 0 => {
                self.selected -= cols;
            },
            Button::Down => {
                if self.selected + cols < len {
                    self.selected += cols;
                } else if row + 1 < len.div_ceil(cols) {
                    // The last row is short: its last item is the nearest.
                    self.selected = len - 1;
                } else if !self.listing_apps && !self.apps.is_empty() {
                    self.on_apps_row = true;
                }
            },
            Button::Left if col > 0 => {
                self.selected -= 1;
            },
            Button::Right if col + 1 < cols && self.selected + 1 < len => {
                self.selected += 1;
            },
            Button::Confirm => {
                if let Some(item) = self.shown(self.selected) {
                    let action = item.action.clone();
                    self.close();
                    return action;
                }
            },
            // Back out of the app list first.
            Button::Cancel if self.listing_apps => self.show_pinned(),
            Button::Cancel => {
                self.close();
            },
            _ => {},
        }
        self.scroll_to_selected();
        StartMenuAction::None
    }

    /// Test whether a pointer click hits the start button.
    pub fn hit_test_button(&self, x: i32, y: i32) -> bool {
        let btn_w = self.at.menu.button_width;
        let btn_h = self.at.menu.button_height;
        let btn_x = self.at.menu.button_x;
        x >= btn_x && x < btn_x + btn_w as i32 && y >= self.btn_y && y < self.btn_y + btn_h as i32
    }

    /// A right click at `(x, y)`: the open menu swallows one on itself, and
    /// one elsewhere closes it, as a left click does. Returns whether the
    /// click was the menu's.
    pub fn context_press(&mut self, x: i32, y: i32) -> bool {
        if self.is_open() && self.hit_test_panel(x, y) {
            return true;
        }
        self.close();
        false
    }

    /// Paint the app icons of the open menu, after the SDI pass:
    /// [`Self::update_sdi`] has placed them (icon tiles are its filled
    /// squares, which the glyph goes on).
    pub fn render_icons(
        &self,
        backend: &mut dyn SdiBackend,
        sdi: &SdiRegistry,
        at: &ActiveTheme,
    ) -> Result<()> {
        if !self.is_visible() {
            return Ok(());
        }
        let alpha = (ease_out_cubic(self.anim_progress) * 255.0) as u8;
        let tiles = at.menu.layout_mode == "tiles";
        let first = self.scroll_row * self.columns();
        for slot in 0..MAX_ITEMS {
            let Ok(place) = sdi.get(&format!("sm_item_icon_{slot}")) else {
                break;
            };
            let Some(item) = self.shown(first + slot) else {
                break;
            };
            if !place.visible {
                break;
            }
            let title = match &item.action {
                StartMenuAction::LaunchApp(title) => title.as_str(),
                StartMenuAction::OpenTerminal => "Terminal",
                StartMenuAction::Exit => "Power",
                StartMenuAction::RunCommand(_) | StartMenuAction::None => "",
            };
            let (color, inset) = if tiles {
                (Color::WHITE, place.w / 6)
            } else {
                (item.color, 0)
            };
            let square = (
                place.x + inset as i32,
                place.y + inset as i32,
                place.w - 2 * inset,
            );
            draw_app_glyph(backend, &at.icon, title, slot, color, square, alpha)?;
        }
        Ok(())
    }

    /// Test whether a pointer click hits a menu item. Returns the action if so.
    ///
    /// Uses the same cell mapping as the hover highlight, so a click lands
    /// on exactly the item that is highlighted under the pointer.
    pub fn hit_test_item(&self, x: i32, y: i32) -> Option<StartMenuAction> {
        self.cell_index_at(x, y)
            .and_then(|idx| self.shown(idx))
            .map(|item| item.action.clone())
    }

    /// Test whether a click is inside the open menu panel (for consuming clicks).
    pub fn hit_test_panel(&self, x: i32, y: i32) -> bool {
        let menu_w = self.at.menu.panel_width;
        let menu_x = self.at.menu.panel_x;
        self.open
            && x >= menu_x
            && x < menu_x + menu_w as i32
            && y >= self.menu_y
            && y < self.menu_y + self.menu_h as i32
    }

    /// Update SDI objects for the start button and (when open) the popup.
    pub fn update_sdi(&self, sdi: &mut SdiRegistry, at: &ActiveTheme) {
        // -- Start button (always visible) --
        self.update_button_sdi(sdi, at);

        // -- Menu popup (visible when open or animating) --
        if self.is_visible() {
            self.update_menu_sdi(sdi, at);
        } else {
            self.hide_menu_sdi(sdi);
        }
    }

    /// Hide all start menu SDI objects (button + popup).
    pub fn hide_sdi(&self, sdi: &mut SdiRegistry) {
        hide_objects(sdi, &["start_btn_bg", "start_btn_text"]);
        hide_objects(sdi, &BEVEL_EDGES);
        self.hide_menu_sdi(sdi);
    }

    // -- Private SDI helpers --------------------------------------------------

    fn update_button_sdi(&self, sdi: &mut SdiRegistry, at: &ActiveTheme) {
        let btn_w = at.menu.button_width;
        let btn_h = at.menu.button_height;
        let radius = match at.menu.button_shape.as_str() {
            "rect" => Some(2u16),
            "bevel" => None,
            _ => Some(btn_h as u16 / 2),
        };

        // Button background.
        if !sdi.contains("start_btn_bg") {
            let obj = sdi.create("start_btn_bg");
            obj.overlay = true;
            obj.z = Z_BUTTON;
        }
        let btn_x = at.menu.button_x;
        // Darken button when menu is open for a "pressed" look.
        let btn_color = if self.anim_target_open {
            darken(at.menu.button_bg, 0.85)
        } else {
            at.menu.button_bg
        };
        if let Ok(obj) = sdi.get_mut("start_btn_bg") {
            obj.x = btn_x;
            obj.y = self.btn_y;
            obj.w = btn_w;
            obj.h = btn_h;
            obj.color = btn_color;
            obj.visible = true;
            obj.border_radius = radius;
            obj.gradient_top = at.menu.button_gradient_top;
            obj.gradient_bottom = at.menu.button_gradient_bottom;
        }

        // "bevel": Win9x 3D edges -- raised (light top/left, dark
        // bottom/right), sunken while the menu is open. Without them a
        // button the color of its bar is indistinguishable from the bar.
        if at.menu.button_shape == "bevel" {
            let (light, dark) = (Color::rgb(255, 255, 255), Color::rgb(64, 64, 64));
            let (hi, lo) = if self.anim_target_open {
                (dark, light)
            } else {
                (light, dark)
            };
            let (x, y, w, h) = (btn_x, self.btn_y, btn_w, btn_h);
            let edges = [
                (x, y, w, 1, hi),
                (x, y, 1, h, hi),
                (x, y + h as i32 - 1, w, 1, lo),
                (x + w as i32 - 1, y, 1, h, lo),
            ];
            for (name, (ex, ey, ew, eh, color)) in BEVEL_EDGES.iter().zip(edges) {
                ensure_border(sdi, name, ex, ey, ew, eh, color);
                if let Ok(obj) = sdi.get_mut(name) {
                    obj.overlay = true;
                    obj.z = Z_BUTTON + 1;
                }
            }
        } else {
            hide_objects(sdi, &BEVEL_EDGES);
        }

        // Button text.
        if !sdi.contains("start_btn_text") {
            let obj = sdi.create("start_btn_text");
            obj.overlay = true;
            obj.z = Z_BUTTON + 1;
        }
        if let Ok(obj) = sdi.get_mut("start_btn_text") {
            // Proportional width: a fixed 8 px per char pushed every label
            // left of centre (most glyphs are narrower than 8 px).
            let text_w = text_px(&at.menu.button_label, at.font_small);
            obj.x = btn_x + (btn_w as i32 - text_w) / 2;
            obj.y = self.btn_y + (btn_h as i32 - at.font_small as i32) / 2;
            obj.font_size = at.font_small;
            obj.set_text(&at.menu.button_label);
            obj.text_color = at.menu.button_text;
            obj.visible = true;
        }
    }

    fn update_menu_sdi(&self, sdi: &mut SdiRegistry, at: &ActiveTheme) {
        let menu_w = at.menu.panel_width;
        let menu_x = at.menu.panel_x;
        let cols = self.columns();
        let pad = at.menu.pad_inner;
        let col_w = ((menu_w as i32 - pad * 2) / cols as i32).max(1);
        let item_row_h = at.menu.item_row_height.max(1);
        let icon_size = at.menu.item_icon_size;

        // Animation: eased progress controls alpha and vertical offset.
        let eased = ease_out_cubic(self.anim_progress);
        let y_offset = ((1.0 - eased) * 10.0) as i32;
        let alpha_scale = eased;
        let scale_alpha = |c: Color| -> Color { with_alpha(c, (c.a as f32 * alpha_scale) as u8) };

        let items_top = self.menu_y + self.header_h as i32 + y_offset;

        // Panel background.
        if !sdi.contains("sm_bg") {
            let obj = sdi.create("sm_bg");
            obj.overlay = true;
            obj.z = Z_MENU;
        }
        if let Ok(obj) = sdi.get_mut("sm_bg") {
            obj.x = menu_x;
            obj.y = self.menu_y + y_offset;
            obj.w = menu_w;
            obj.h = self.menu_h;
            // Themes may make the panel translucent, but the menu also opens
            // over windows, whose text must not show through its own.
            let solid = |c: Color| with_alpha(c, c.a.max(MIN_PANEL_ALPHA));
            obj.color = scale_alpha(solid(at.menu.panel_bg));
            obj.visible = true;
            obj.border_radius = Some(at.menu.panel_border_radius);
            obj.shadow_level = Some(at.menu.panel_shadow_level);
            obj.gradient_top = at.menu.panel_gradient_top.map(|c| scale_alpha(solid(c)));
            let bottom = at.menu.panel_gradient_bottom;
            obj.gradient_bottom = bottom.map(|c| scale_alpha(solid(c)));
        }

        // Panel border.
        if !sdi.contains("sm_border") {
            let obj = sdi.create("sm_border");
            obj.overlay = true;
            obj.z = Z_MENU + 1;
        }
        if let Ok(obj) = sdi.get_mut("sm_border") {
            obj.x = menu_x;
            obj.y = self.menu_y + y_offset;
            obj.w = menu_w;
            obj.h = self.menu_h;
            obj.color = Color::rgba(0, 0, 0, 0); // transparent fill
            obj.visible = true;
            obj.border_radius = Some(at.menu.panel_border_radius);
            obj.stroke_width = Some(1);
            obj.stroke_color = Some(scale_alpha(at.menu.panel_border));
        }

        // Header (if configured).
        if let Some(ref header_text) = at.menu.header_text
            && self.header_h > 0
        {
            if !sdi.contains("sm_header_bg") {
                let obj = sdi.create("sm_header_bg");
                obj.overlay = true;
                obj.z = Z_MENU + 1;
            }
            if let Ok(obj) = sdi.get_mut("sm_header_bg") {
                obj.x = menu_x;
                obj.y = self.menu_y + y_offset;
                obj.w = menu_w;
                obj.h = self.header_h;
                obj.color = scale_alpha(at.menu.header_bg);
                obj.visible = true;
                obj.border_radius = None;
            }
            if !sdi.contains("sm_header_text") {
                let obj = sdi.create("sm_header_text");
                obj.overlay = true;
                obj.z = Z_MENU + 2;
            }
            if let Ok(obj) = sdi.get_mut("sm_header_text") {
                obj.x = menu_x + pad;
                obj.y = self.menu_y + y_offset + (self.header_h as i32 - at.font_small as i32) / 2;
                obj.font_size = at.font_small;
                obj.text = Some(header_text.clone());
                obj.text_color = scale_alpha(at.menu.header_text_color);
                obj.visible = true;
            }
        }

        // Layout mode: "tiles" puts the icon on top with a centered label
        // (Activities-overview / Launchpad style). Anything else keeps the
        // legacy icon-left, label-right list layout (Win95 / XP style).
        let is_tiles = at.menu.layout_mode == "tiles";

        let first = self.scroll_row * cols;
        let slots = (self.visible_rows() * cols).min(MAX_ITEMS);

        // Highlight the item under the pointer, or the selection once the
        // keyboard or d-pad moved it. Opening the menu with the mouse shows
        // nothing until the user actually points at something.
        let highlighted = if self.keyboard {
            (!self.on_apps_row).then_some(self.selected)
        } else {
            self.hovered
        };
        if let Some(idx) = highlighted
            .filter(|&i| i < self.shown_len())
            .and_then(|i| i.checked_sub(first))
            .filter(|&i| i < slots)
        {
            let row = idx / cols;
            let col = idx % cols;
            let hl_inset = if is_tiles { 4 } else { 0 };
            let hl_x = menu_x + pad + col as i32 * col_w + hl_inset;
            let hl_y = items_top + pad + row as i32 * item_row_h + hl_inset;
            let hl_w = (col_w as u32).saturating_sub((hl_inset * 2 + 2) as u32);
            let hl_h = (item_row_h as u32).saturating_sub((hl_inset * 2 + 2) as u32);
            let hl_radius = if is_tiles {
                12
            } else {
                at.menu.panel_border_radius
            };
            ensure_rounded_fill(
                sdi,
                "sm_highlight",
                hl_x,
                hl_y,
                hl_w,
                hl_h,
                scale_alpha(at.menu.highlight_color),
                hl_radius,
            );
            if let Ok(obj) = sdi.get_mut("sm_highlight") {
                obj.z = Z_MENU + 2;
                obj.visible = true;
            }
        } else if let Ok(obj) = sdi.get_mut("sm_highlight") {
            obj.visible = false;
        }

        // Items: icon + label.
        let mut used = 0;
        for i in 0..slots {
            let Some(item) = self.shown(first + i) else {
                break;
            };
            used = i + 1;
            let row = i / cols;
            let col = i % cols;
            let cell_x = menu_x + pad + col as i32 * col_w;
            let cell_y = items_top + pad + row as i32 * item_row_h;

            let (ix, iy, label_x, label_y) = if is_tiles {
                // Icon centered horizontally, near the top of the cell.
                // Clamp to non-negative so an icon configured larger than the
                // tile cell does not draw left of the cell boundary.
                let ix = cell_x + ((col_w - icon_size as i32) / 2).max(0);
                let icon_top_pad = 10;
                let iy = cell_y + icon_top_pad;
                let tw = text_px(&item.label, at.font_small).min(col_w);
                // Clamp to non-negative so labels wider than the tile don't
                // draw to the left of the cell boundary (potentially into an
                // adjacent tile or off-screen).
                let label_x = cell_x + ((col_w - tw) / 2).max(0);
                let label_y = iy + icon_size as i32 + 6;
                (ix, iy, label_x, label_y)
            } else {
                // Legacy: icon on the left, label on the right.
                let ix = cell_x + 2;
                let iy = cell_y + (item_row_h - icon_size as i32) / 2;
                let label_x = ix + icon_size as i32 + 4;
                let label_y = iy + (icon_size as i32 - at.font_small as i32) / 2;
                (ix, iy, label_x, label_y)
            };

            // Icon: rounded fill. Tiles mode renders flat tiles with a
            // generous corner radius (Adwaita-style); the legacy list
            // layout keeps the small 2px rounding it always had.
            let icon_name = format!("sm_item_icon_{i}");
            // The icon itself is painted by `render_icons`.
            let icon_color = if is_tiles {
                scale_alpha(item.color)
            } else {
                Color::rgba(0, 0, 0, 0)
            };
            let icon_radius = if is_tiles { 10 } else { 2 };
            ensure_rounded_fill(
                sdi,
                &icon_name,
                ix,
                iy,
                icon_size,
                icon_size,
                icon_color,
                icon_radius,
            );
            if let Ok(obj) = sdi.get_mut(&icon_name) {
                obj.z = Z_MENU + 3;
                // Clear any gradient left from a previous frame so the tile
                // stays a flat single shade.
                obj.gradient_top = None;
                obj.gradient_bottom = None;
            }

            // Text label.
            let label_name = format!("sm_item_label_{i}");
            let text_color = if first + i == self.selected && !self.on_apps_row {
                scale_alpha(at.menu.item_text_active)
            } else {
                scale_alpha(at.menu.item_text)
            };
            ensure_text(
                sdi,
                &label_name,
                label_x,
                label_y,
                at.font_small,
                text_color,
            );
            if let Ok(obj) = sdi.get_mut(&label_name) {
                let room = (cell_x + col_w - label_x).max(0) as u32;
                obj.set_text(&ellipsize(&item.label, room, at.font_small));
                obj.z = Z_MENU + 3;
            }
        }

        // Hide unused item slots.
        for i in used..MAX_ITEMS {
            for prefix in &["sm_item_icon_", "sm_item_label_"] {
                let name = format!("{prefix}{i}");
                if let Ok(obj) = sdi.get_mut(&name) {
                    obj.visible = false;
                }
            }
        }

        self.update_apps_row_sdi(sdi, at, y_offset, &scale_alpha);

        // Item separators between rows.
        let rows = used.div_ceil(cols);
        if at.menu.item_separator && rows > 1 {
            for row in 1..rows.min(MAX_SEP_ROWS) {
                let sep_y = items_top + pad + row as i32 * item_row_h;
                ensure_border(
                    sdi,
                    &format!("sm_sep_{row}"),
                    menu_x + pad,
                    sep_y,
                    menu_w - pad as u32 * 2,
                    1,
                    scale_alpha(at.menu.item_separator_color),
                );
                if let Ok(obj) = sdi.get_mut(&format!("sm_sep_{row}")) {
                    obj.z = Z_MENU + 2;
                    obj.overlay = true;
                }
            }
        }
        // Hide unused separators.
        let start_hide = if at.menu.item_separator && rows > 1 {
            rows
        } else {
            1
        };
        for row in start_hide..MAX_SEP_ROWS {
            let name = format!("sm_sep_{row}");
            if let Ok(obj) = sdi.get_mut(&name) {
                obj.visible = false;
            }
        }

        // Footer (if configured).
        if at.menu.footer_enabled && self.footer_h > 0 {
            if !sdi.contains("sm_footer_bg") {
                let obj = sdi.create("sm_footer_bg");
                obj.overlay = true;
                obj.z = Z_MENU + 1;
            }
            if let Ok(obj) = sdi.get_mut("sm_footer_bg") {
                obj.x = menu_x;
                obj.y = self.menu_y + self.menu_h as i32 - self.footer_h as i32 + y_offset;
                obj.w = menu_w;
                obj.h = self.footer_h;
                obj.color = scale_alpha(at.menu.footer_bg);
                obj.visible = true;
                obj.border_radius = None;
            }
            if !sdi.contains("sm_footer_text") {
                let obj = sdi.create("sm_footer_text");
                obj.overlay = true;
                obj.z = Z_MENU + 2;
            }
            if let Ok(obj) = sdi.get_mut("sm_footer_text") {
                obj.x = menu_x + pad;
                obj.y = self.menu_y + self.menu_h as i32 - self.footer_h as i32
                    + y_offset
                    + (self.footer_h as i32 - at.font_small as i32) / 2;
                obj.font_size = at.font_small;
                obj.text = Some(at.menu.footer_text.clone());
                obj.text_color = scale_alpha(at.menu.footer_text_color);
                obj.visible = true;
            }
        }
    }

    /// The row below the items: "All apps", or the search field while the
    /// app list is open; plus the list's scroll thumb.
    fn update_apps_row_sdi(
        &self,
        sdi: &mut SdiRegistry,
        at: &ActiveTheme,
        y_offset: i32,
        scale_alpha: &dyn Fn(Color) -> Color,
    ) {
        if self.apps.is_empty() {
            hide_objects(sdi, &APPS_ROW_OBJECTS);
            return;
        }
        let pad = at.menu.pad_inner.max(2);
        let (x, w) = (at.menu.panel_x, at.menu.panel_width as i32);
        let (y, h) = (self.apps_row_y() + y_offset, self.apps_row_h());
        let line = if at.menu.item_separator {
            at.menu.item_separator_color
        } else {
            at.menu.panel_border
        };
        ensure_border(
            sdi,
            "sm_apps_line",
            x + pad,
            y,
            (w - 2 * pad).max(0) as u32,
            1,
            scale_alpha(line),
        );
        if self.keyboard && self.on_apps_row {
            ensure_rounded_fill(
                sdi,
                "sm_apps_hl",
                x + pad,
                y + 2,
                (w - 2 * pad).max(0) as u32,
                h.saturating_sub(4),
                scale_alpha(at.menu.highlight_color),
                at.menu.panel_border_radius,
            );
        } else {
            hide_objects(sdi, &["sm_apps_hl"]);
        }

        let font = at.font_small;
        let text = if !self.query.is_empty() {
            format!("{}_", self.query)
        } else if self.listing_apps {
            format!("< {}", oasis_i18n::tr!("shell.type_to_search"))
        } else {
            format!("{} >", oasis_i18n::tr!("shell.all_apps"))
        };
        let color = if self.listing_apps || self.on_apps_row {
            at.menu.item_text_active
        } else {
            at.menu.item_text
        };
        let text_x = x + pad + 2;
        let text_y = y + (h as i32 - i32::from(font)) / 2;
        ensure_text(
            sdi,
            "sm_apps_text",
            text_x,
            text_y,
            font,
            scale_alpha(color),
        );
        if let Ok(obj) = sdi.get_mut("sm_apps_text") {
            obj.set_text(&ellipsize(&text, (w - 2 * pad - 4).max(0) as u32, font));
        }

        let items_y = self.menu_y + self.header_h as i32 + at.menu.pad_inner + y_offset;
        if self.shown_len() == 0 {
            ensure_text(
                sdi,
                "sm_empty",
                text_x,
                items_y + 4,
                font,
                scale_alpha(at.menu.item_text),
            );
            if let Ok(obj) = sdi.get_mut("sm_empty") {
                obj.set_text(oasis_i18n::tr!("shell.no_matches"));
            }
        } else {
            hide_objects(sdi, &["sm_empty"]);
        }

        let rows = self.shown_len().div_ceil(self.columns());
        let visible = self.visible_rows();
        if rows > visible {
            let track = visible as i32 * at.menu.item_row_height;
            let thumb = (track * visible as i32 / rows as i32).max(4);
            ensure_rounded_fill(
                sdi,
                "sm_scroll",
                x + w - 5,
                items_y + track * self.scroll_row as i32 / rows as i32,
                3,
                thumb as u32,
                scale_alpha(at.menu.item_text),
                1,
            );
        } else {
            hide_objects(sdi, &["sm_scroll"]);
        }
        for (name, z) in APPS_ROW_OBJECTS.iter().zip([2, 2, 3, 3, 3]) {
            if let Ok(obj) = sdi.get_mut(name) {
                obj.z = Z_MENU + z;
            }
        }
    }

    fn hide_menu_sdi(&self, sdi: &mut SdiRegistry) {
        // Runs every frame while the menu is closed.
        if !sdi.get("sm_bg").is_ok_and(|bg| bg.visible) {
            return;
        }
        hide_objects(sdi, &APPS_ROW_OBJECTS);
        hide_objects(
            sdi,
            &[
                "sm_bg",
                "sm_border",
                "sm_highlight",
                "sm_header_bg",
                "sm_header_text",
                "sm_footer_bg",
                "sm_footer_text",
            ],
        );
        hide_indexed(sdi, "sm_item_icon_", MAX_ITEMS);
        hide_indexed(sdi, "sm_item_label_", MAX_ITEMS);
        // (There is no separator above the first row.)
        hide_indexed(sdi, "sm_sep_", MAX_SEP_ROWS);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_items_count() {
        let items = StartMenuState::default_items(&ActiveTheme::default());
        assert_eq!(items.len(), 6);
    }

    #[test]
    fn a_host_that_cannot_quit_offers_no_exit() {
        let at = ActiveTheme::default();
        let items = StartMenuState::embedded_items(&at);
        assert_eq!(items.len(), StartMenuState::default_items(&at).len());
        assert!(items.iter().all(|i| i.action != StartMenuAction::Exit));
        let terminal = StartMenuAction::LaunchApp("Terminal".into());
        assert_eq!(items.last().map(|i| &i.action), Some(&terminal));
    }

    #[test]
    fn toggle_opens_and_closes() {
        let mut sm = StartMenuState::new(StartMenuState::default_items(&ActiveTheme::default()));
        assert!(!sm.open);
        sm.toggle();
        assert!(sm.open);
        assert!(sm.anim_target_open);
        assert_eq!(sm.selected, 0);
        sm.toggle();
        // Menu stays visually open during close animation.
        assert!(sm.open);
        assert!(!sm.anim_target_open);
        // After enough ticks, menu fully closes.
        for _ in 0..50 {
            sm.tick_animation();
        }
        assert!(!sm.open);
    }

    #[test]
    fn dpad_navigation_2col() {
        let mut sm = StartMenuState::new(StartMenuState::default_items(&ActiveTheme::default()));
        sm.toggle();
        sm.anim_target_open = true;
        sm.anim_progress = 1.0;
        sm.selected = 0;

        // Right moves to col 1.
        sm.handle_input(&Button::Right);
        assert_eq!(sm.selected, 1);

        // Down moves to next row.
        sm.handle_input(&Button::Down);
        assert_eq!(sm.selected, 3);

        // Left moves back to col 0.
        sm.handle_input(&Button::Left);
        assert_eq!(sm.selected, 2);

        // Up moves to previous row.
        sm.handle_input(&Button::Up);
        assert_eq!(sm.selected, 0);
    }

    #[test]
    fn confirm_returns_action_and_closes() {
        let mut sm = StartMenuState::new(StartMenuState::default_items(&ActiveTheme::default()));
        sm.toggle();
        sm.anim_target_open = true;
        sm.anim_progress = 1.0;
        sm.selected = 5; // Exit item
        let action = sm.handle_input(&Button::Confirm);
        assert_eq!(action, StartMenuAction::Exit);
        // Close animation started -- menu stays open until animation completes.
        assert!(!sm.anim_target_open);
        for _ in 0..50 {
            sm.tick_animation();
        }
        assert!(!sm.open);
    }

    #[test]
    fn cancel_closes_menu() {
        let mut sm = StartMenuState::new(StartMenuState::default_items(&ActiveTheme::default()));
        sm.toggle();
        sm.anim_target_open = true;
        sm.anim_progress = 1.0;
        let action = sm.handle_input(&Button::Cancel);
        assert_eq!(action, StartMenuAction::None);
        assert!(!sm.anim_target_open);
        for _ in 0..50 {
            sm.tick_animation();
        }
        assert!(!sm.open);
    }

    #[test]
    fn hit_test_button() {
        let sm = StartMenuState::new(StartMenuState::default_items(&ActiveTheme::default()));
        assert!(sm.hit_test_button(sm.at.menu.button_x + 1, sm.btn_y + 1));
        assert!(!sm.hit_test_button(300, 100));
    }

    #[test]
    fn hit_test_item_when_closed() {
        let sm = StartMenuState::new(StartMenuState::default_items(&ActiveTheme::default()));
        assert!(
            sm.hit_test_item(sm.at.menu.panel_x + 10, sm.menu_y + 10)
                .is_none()
        );
    }

    #[test]
    fn hit_test_item_when_open() {
        let mut sm = StartMenuState::new(StartMenuState::default_items(&ActiveTheme::default()));
        sm.toggle();
        // Click on first item area (items start after header).
        let pad = sm.at.menu.pad_inner;
        let y = sm.menu_y + sm.header_h as i32 + pad + 2;
        let x = sm.at.menu.panel_x + pad + 2;
        let action = sm.hit_test_item(x, y);
        assert!(action.is_some());
    }

    #[test]
    fn click_in_right_padding_hits_nothing_like_hover() {
        // Clicks past the last column (the right inner padding) used to
        // compute col == columns and launch the first item of the *next*
        // row, while the hover highlight showed nothing there.
        let mut sm = StartMenuState::new(StartMenuState::default_items(&ActiveTheme::default()));
        sm.toggle();
        sm.at.menu.columns = 2;
        sm.at.menu.pad_inner = 6;
        let y = sm.menu_y + sm.header_h as i32 + sm.at.menu.pad_inner + 2;
        let right_pad_x =
            sm.at.menu.panel_x + sm.at.menu.panel_width as i32 - sm.at.menu.pad_inner + 1;
        assert!(sm.items.len() > 2, "need a second row");
        assert_eq!(sm.cell_index_at(right_pad_x, y), None);
        assert_eq!(sm.hit_test_item(right_pad_x, y), None);
        // Inside the grid, click and hover agree.
        let x = sm.at.menu.panel_x + sm.at.menu.pad_inner + 2;
        let idx = sm.cell_index_at(x, y).expect("first cell");
        assert_eq!(sm.hit_test_item(x, y), Some(sm.items[idx].action.clone()));
    }

    #[test]
    fn update_sdi_creates_button_objects() {
        let sm = StartMenuState::new(StartMenuState::default_items(&ActiveTheme::default()));
        let mut sdi = SdiRegistry::new();
        let at = ActiveTheme::default();
        sm.update_sdi(&mut sdi, &at);
        assert!(sdi.contains("start_btn_bg"));
        assert!(sdi.contains("start_btn_text"));
        // Menu should be hidden.
        assert!(!sdi.contains("sm_bg") || !sdi.get("sm_bg").unwrap().visible);
    }

    #[test]
    fn bevel_button_draws_edges_only_for_bevel_shape() {
        let mut at = ActiveTheme::default();
        at.menu.button_shape = "bevel".to_string();
        let sm = StartMenuState::new(StartMenuState::default_items(&at));
        let mut sdi = SdiRegistry::new();
        sm.update_sdi(&mut sdi, &at);
        for name in BEVEL_EDGES {
            assert!(sdi.get(name).unwrap().visible, "{name}");
        }
        assert_eq!(sdi.get("start_btn_bg").unwrap().border_radius, None);
        // Switching shape (skin swap) hides the edges again.
        at.menu.button_shape = "pill".to_string();
        sm.update_sdi(&mut sdi, &at);
        for name in BEVEL_EDGES {
            assert!(!sdi.get(name).unwrap().visible, "{name}");
        }
    }

    #[test]
    fn button_label_is_centered() {
        let mut at = ActiveTheme::default();
        for label in ["START", "Finder", "Activities", "Menu"] {
            at.menu.button_label = label.to_string();
            let sm = StartMenuState::new(StartMenuState::default_items(&at));
            let mut sdi = SdiRegistry::new();
            sm.update_sdi(&mut sdi, &at);
            let bg = sdi.get("start_btn_bg").unwrap();
            let text = sdi.get("start_btn_text").unwrap();
            let left = text.x - bg.x;
            let right = bg.x + bg.w as i32 - (text.x + text_px(label, at.font_small));
            assert!(
                (left - right).abs() <= 1,
                "{label}: margins {left} / {right}"
            );
        }
    }

    #[test]
    fn update_sdi_shows_menu_when_open() {
        let mut sm = StartMenuState::new(StartMenuState::default_items(&ActiveTheme::default()));
        sm.toggle();
        sm.anim_target_open = true;
        sm.anim_progress = 1.0;
        // Simulate hover so the highlight is rendered.
        sm.hovered = Some(0);
        let mut sdi = SdiRegistry::new();
        let at = ActiveTheme::default();
        sm.update_sdi(&mut sdi, &at);
        assert!(sdi.get("sm_bg").unwrap().visible);
        assert!(sdi.get("sm_border").unwrap().visible);
        assert!(sdi.get("sm_highlight").unwrap().visible);
        assert!(sdi.contains("sm_item_icon_0"));
        assert!(sdi.contains("sm_item_label_0"));
    }

    #[test]
    fn highlight_hidden_without_hover() {
        let mut sm = StartMenuState::new(StartMenuState::default_items(&ActiveTheme::default()));
        sm.toggle();
        sm.anim_target_open = true;
        sm.anim_progress = 1.0;
        // No hover set: highlight should not be visible.
        let mut sdi = SdiRegistry::new();
        sm.update_sdi(&mut sdi, &ActiveTheme::default());
        // Either not created, or created and hidden.
        if let Ok(obj) = sdi.get("sm_highlight") {
            assert!(!obj.visible);
        }
    }

    #[test]
    fn navigation_clamps_at_boundaries() {
        let mut sm = StartMenuState::new(StartMenuState::default_items(&ActiveTheme::default()));
        sm.toggle();
        sm.anim_target_open = true;
        sm.anim_progress = 1.0;
        sm.selected = 0;
        // Up at row 0 should stay.
        sm.handle_input(&Button::Up);
        assert_eq!(sm.selected, 0);
        // Left at col 0 should stay.
        sm.handle_input(&Button::Left);
        assert_eq!(sm.selected, 0);
    }

    #[test]
    fn menu_geometry() {
        let at = ActiveTheme::default();
        let sm = StartMenuState::new(StartMenuState::default_items(&ActiveTheme::default()));
        // 6 items in 2 cols = 3 rows, default item_row_height = 22.
        let pad = at.menu.pad_inner;
        let expected_h = (pad + 3 * at.menu.item_row_height + pad) as u32;
        assert_eq!(sm.menu_h, expected_h);
        let bar_y = (at.screen_h - at.bottombar_height) as i32;
        assert!(sm.menu_y < bar_y);
    }

    /// The menu stays on screen for about 16 frames after a close; a click
    /// made meanwhile used to be swallowed by the fading menu.
    #[test]
    fn a_closing_menu_does_not_swallow_clicks() {
        let mut sm = StartMenuState::new(StartMenuState::default_items(&ActiveTheme::default()));
        let btn = (sm.at.menu.button_x + 1, sm.btn_y + 1);
        assert_eq!(sm.press(300, 40), StartMenuPress::Miss, "closed");
        assert_eq!(sm.press(btn.0, btn.1), StartMenuPress::Toggled);
        assert!(sm.is_open());
        let item = (
            sm.at.menu.panel_x + sm.at.menu.pad_inner + 2,
            sm.menu_y + sm.header_h as i32 + sm.at.menu.pad_inner + 2,
        );
        sm.tick_animation();
        assert!(matches!(
            sm.press(item.0, item.1),
            StartMenuPress::Picked(StartMenuAction::LaunchApp(_))
        ));
        sm.tick_animation();
        assert!(sm.open && !sm.is_open(), "still fading out");
        assert_eq!(sm.press(item.0, item.1), StartMenuPress::Miss);
        // Reopened, a click elsewhere only closes it.
        assert_eq!(sm.press(btn.0, btn.1), StartMenuPress::Toggled);
        assert_eq!(sm.press(300, 40), StartMenuPress::Toggled);
        assert!(!sm.is_open());
    }
}
