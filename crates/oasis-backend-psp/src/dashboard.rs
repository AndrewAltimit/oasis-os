//! Dashboard initialization and SDI rendering orchestration.
//!
//! Wraps `oasis_core::dashboard::DashboardState` with PSP-specific setup:
//! converting the local `APPS` list to `CoreAppEntry`, creating the
//! `DashboardConfig` from skin features, and managing the SDI update cycle
//! (show/hide).

use oasis_backend_psp::SdiRegistry;

use oasis_core::active_theme::ActiveTheme;
use oasis_core::dashboard::{AppEntry as CoreAppEntry, DashboardConfig, DashboardState};
use oasis_core::skin::SkinFeatures;

use crate::types::APPS;

// ---------------------------------------------------------------------------
// Dashboard factory
// ---------------------------------------------------------------------------

/// Create a `DashboardState` populated with the PSP app list.
pub(crate) fn create_dashboard(
    skin_features: &SkinFeatures,
    active_theme: &ActiveTheme,
) -> DashboardState {
    let core_apps: Vec<CoreAppEntry> = APPS
        .iter()
        .map(|a| CoreAppEntry {
            title: a.title.to_string(),
            path: format!("/apps/{}", a.id),
            icon_png: Vec::new(),
            color: a.color,
        })
        .collect();
    let dash_config = DashboardConfig::from_features(skin_features, active_theme);
    DashboardState::new(dash_config, core_apps)
}

// ---------------------------------------------------------------------------
// SDI update helpers
// ---------------------------------------------------------------------------

/// Hide dashboard icons in the SDI registry.
pub(crate) fn hide_dashboard_sdi(dashboard: &mut DashboardState, sdi: &mut SdiRegistry) {
    dashboard.hide_sdi(sdi);
}
