//! Desktop-icon position persistence.
//!
//! The press / drag / click state machine itself is shared by every host
//! and lives in `oasis_core::dashboard` ([`DashboardState::press_icon`] and
//! friends). Dropped positions are persisted here, per skin, in the
//! settings store under `icon_positions.<skin>.<app path>`
//! (`oasis_core::settings::store_icon_position`).

use crate::settings::{clear_icon_positions, store_icon_position};
use oasis_core::dashboard::IconRelease;
use oasis_core::transition;
use oasis_core::vfs::MemoryVfs;

use crate::app_state::AppState;

/// Resolve a pointer release over the icons: persist a drop, or answer the
/// page index of the clicked icon to launch.
pub fn release(state: &mut AppState, vfs: &mut MemoryVfs, x: i32, y: i32) -> Option<usize> {
    let single_click = state.skin.features.launch_on_single_click;
    match state.ui.dashboard.release_icon(x, y, single_click) {
        IconRelease::Launch(idx) => Some(idx),
        IconRelease::PageChanged => {
            page_changed(state);
            None
        },
        released => {
            persist(state, vfs, released);
            None
        },
    }
}

/// The dashboard shows another page: move the page dots, play the
/// navigation sound, and overlay a fade for skins with `[transition]
/// page_style = "fade"` (the icon slide is suppressed by
/// `DashboardConfig::page_style`).
pub fn page_changed(state: &mut AppState) {
    state.ui.bottom_bar.current_page = state.ui.dashboard.page;
    state.ui_sounds.push_nav(state.frame_counter);
    if state.active_theme.transition_page_style == "fade" {
        state.active_transition = Some(transition::fade_in_custom(
            state.config.screen_width,
            state.config.screen_height,
            state.active_theme.page_slide_duration.max(1),
        ));
    }
}

/// End an armed or active drag without a pointer release (the mode changed
/// under it), persisting where a moved icon was left.
pub fn end_in_place(state: &mut AppState, vfs: &mut MemoryVfs) {
    let released = state.ui.dashboard.end_icon_drag();
    persist(state, vfs, released);
}

fn persist(state: &mut AppState, vfs: &mut MemoryVfs, released: IconRelease) {
    if let IconRelease::Moved { path, pos } = released {
        store_icon_position(&mut state.settings, &state.skin.manifest.name, &path, pos);
        state.settings.save(vfs);
    }
}

/// Put the icons of the current skin back in their default places and forget
/// the persisted ones.
pub fn arrange(state: &mut AppState, vfs: &mut MemoryVfs) {
    if state.ui.dashboard.arrange_icons() {
        clear_icon_positions(&mut state.settings, &state.skin.manifest.name);
        state.settings.save(vfs);
    }
}
