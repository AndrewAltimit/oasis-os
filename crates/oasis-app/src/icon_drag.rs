//! Desktop-icon position persistence.
//!
//! The press / drag / click state machine itself is shared by every host
//! and lives in `oasis_core::dashboard` ([`DashboardState::press_icon`] and
//! friends). Dropped positions are persisted here, per skin, in the
//! settings store under `icon_positions.<skin>.<app path>`.

use crate::settings::SettingsStore;
use oasis_core::dashboard::{DashboardState, IconRelease};
use oasis_core::vfs::MemoryVfs;

use crate::app_state::AppState;

/// Resolve a pointer release over the icons: persist a drop, or answer the
/// page index of the clicked icon to launch.
pub fn release(state: &mut AppState, vfs: &mut MemoryVfs, x: i32, y: i32) -> Option<usize> {
    let single_click = state.skin.features.launch_on_single_click;
    match state.ui.dashboard.release_icon(x, y, single_click) {
        IconRelease::Launch(idx) => Some(idx),
        released => {
            persist(state, vfs, released);
            None
        },
    }
}

/// End an armed or active drag without a pointer release (the mode changed
/// under it), persisting where a moved icon was left.
pub fn end_in_place(state: &mut AppState, vfs: &mut MemoryVfs) {
    let released = state.ui.dashboard.end_icon_drag();
    persist(state, vfs, released);
}

fn persist(state: &mut AppState, vfs: &mut MemoryVfs, released: IconRelease) {
    if let IconRelease::Moved { path, pos: (x, y) } = released {
        let key = position_key(&state.skin.manifest.name, &path);
        state.settings.set_string(key, format!("{x},{y}"));
        state.settings.save(vfs);
    }
}

/// Put the icons of the current skin back in their default places and forget
/// the persisted ones.
pub fn arrange(state: &mut AppState, vfs: &mut MemoryVfs) {
    if !state.ui.dashboard.arrange_icons() {
        return;
    }
    let prefix = position_key(&state.skin.manifest.name, "");
    let keys: Vec<String> = state
        .settings
        .keys()
        .filter(|key| key.starts_with(&prefix))
        .map(str::to_string)
        .collect();
    for key in keys {
        state.settings.remove(&key);
    }
    state.settings.save(vfs);
}

/// Settings key for one icon's stored position.
fn position_key(skin: &str, app_path: &str) -> String {
    format!("icon_positions.{skin}.{app_path}")
}

/// Load persisted icon positions for `skin` into the dashboard.
///
/// Invalid values are skipped; off-screen positions are clamped by the
/// layout pass, and apps without an entry auto-flow.
pub fn load_icon_positions(settings: &SettingsStore, skin: &str, dash: &mut DashboardState) {
    let prefix = format!("icon_positions.{skin}.");
    let keys: Vec<String> = settings
        .keys()
        .filter(|k| k.starts_with(prefix.as_str()))
        .map(String::from)
        .collect();
    for key in keys {
        let path = key[prefix.len()..].to_string();
        if path.is_empty() {
            continue;
        }
        if let Some(val) = settings.get_string(&key)
            && let Some((xs, ys)) = val.split_once(',')
            && let (Ok(x), Ok(y)) = (xs.trim().parse::<i32>(), ys.trim().parse::<i32>())
        {
            dash.positions.insert(path, (x, y));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use oasis_core::active_theme::ActiveTheme;
    use oasis_core::dashboard::{AppEntry, DashboardConfig};
    use oasis_core::skin::SkinFeatures;

    fn free_dashboard(n: usize) -> DashboardState {
        let features = SkinFeatures {
            icon_layout: "free".to_string(),
            ..Default::default()
        };
        let at = ActiveTheme::default();
        let config = DashboardConfig::from_features(&features, &at);
        let apps = (0..n)
            .map(|i| AppEntry {
                title: format!("App {i}"),
                path: format!("/apps/app{i}"),
                icon_png: Vec::new(),
                color: oasis_core::backend::Color::rgb(100, 100, 100),
            })
            .collect();
        DashboardState::new(config, apps)
    }

    #[test]
    fn load_positions_parses_and_filters_by_skin() {
        let mut settings = SettingsStore::new();
        settings.set_string("icon_positions.mytheme./apps/app0", "96, 128");
        settings.set_string("icon_positions.other./apps/app0", "10,10");
        settings.set_string("icon_positions.mytheme./apps/app1", "junk");
        let mut dash = free_dashboard(2);
        load_icon_positions(&settings, "mytheme", &mut dash);
        assert_eq!(dash.positions.get("/apps/app0"), Some(&(96, 128)));
        assert!(!dash.positions.contains_key("/apps/app1"));
        assert_eq!(dash.positions.len(), 1);
    }

    #[test]
    fn position_key_roundtrips_through_settings() {
        let mut vfs = MemoryVfs::new();
        let mut settings = SettingsStore::new();
        let key = position_key("mytheme", "/apps/browser");
        settings.set_string(key, "16,48");
        settings.save(&mut vfs);

        let mut reloaded = SettingsStore::new();
        reloaded.load(&vfs);
        let mut dash = free_dashboard(0);
        dash.apps.push(AppEntry {
            title: "Browser".to_string(),
            path: "/apps/browser".to_string(),
            icon_png: Vec::new(),
            color: oasis_core::backend::Color::rgb(1, 2, 3),
        });
        load_icon_positions(&reloaded, "mytheme", &mut dash);
        assert_eq!(dash.positions.get("/apps/browser"), Some(&(16, 48)));
    }
}
