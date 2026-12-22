//! System information apps for OASIS_OS: System Monitor, plus the
//! [`NetworkApp`] (network service status) and the [`PackageManagerApp`]
//! (what the build ships), which used to be separate placeholder crates.
//!
//! The System Monitor shows platform identification, active backend and VFS type, plus
//! history graphs for CPU, memory and frame time, battery and uptime. Live values come
//! from a [`SysStatus`] snapshot the host publishes to
//! [`status::STATUS_PATH`] (see [`probe::HostProbe`]); anything the host
//! cannot measure renders as an explicit "N/A" gauge.
//!
//! The app re-reads the status file from [`App::tick`] through
//! [`SystemMonitorApp::poll`], which throttles itself to one read every
//! [`POLL_INTERVAL_MS`] of wall time (~2 Hz) and reports a change only
//! when the file's bytes differ, so an idle monitor never forces redraws.

use oasis_app_core::{App, AppAction, ContentState};
use oasis_i18n::tr;
use oasis_skin::ActiveTheme;
use oasis_types::backend::SdiBackend;
use oasis_types::input::Button;
use oasis_vfs::Vfs;

mod card;
pub mod network;
pub mod packages;
pub mod probe;
mod render;
pub mod status;

pub use network::NetworkApp;
pub use packages::PackageManagerApp;
pub use render::SysmonColors;
pub use status::{Gauge, Level, STATUS_PATH, SysStatus};

/// Status file re-read interval in milliseconds of wall time (2 Hz).
pub const POLL_INTERVAL_MS: u32 = 500;

/// A snapshot whose uptime has not advanced for this long (ms of wall
/// time) is stale: the host stopped publishing (it rewrites the file every
/// second, and the uptime in it ticks with each write).
pub const STALE_AFTER_MS: u32 = 5_000;

/// Width of the text-mode gauge bars (`App::lines`).
const TEXT_BAR_W: usize = 16;

/// System Monitor app.
#[derive(Debug)]
pub struct SystemMonitorApp {
    content: ContentState,
    /// VFS implementation name.
    vfs_type: String,
    /// Values known at construction (platform / backend / uptime).
    base: SysStatus,
    /// Current snapshot: host-published values over `base`.
    status: SysStatus,
    /// Whether the host has published a status file.
    live: bool,
    /// The host's snapshot stopped changing (see [`STALE_AFTER_MS`]).
    stale: bool,
    /// Wall time the status file's bytes have stayed the same.
    unchanged_ms: u32,
    /// Wall time accumulated since the status file was last read.
    since_poll_ms: u32,
    /// Raw bytes of the last status file read (skip re-parsing unchanged
    /// data).
    last_raw: Option<Vec<u8>>,
}

impl SystemMonitorApp {
    /// Create a new System Monitor app for `platform` running on `backend`,
    /// using `vfs_type` (e.g. `"MemoryVfs"`, `"RealVfs"`, `"GameAssetVfs"`)
    /// and the given uptime in seconds (`0` = not known yet).
    ///
    /// Host-published values in [`STATUS_PATH`] take precedence once read.
    pub fn new(
        path: &str,
        platform: &str,
        backend: &str,
        vfs_type: &str,
        uptime_secs: u64,
    ) -> Self {
        let base = SysStatus {
            platform: Some(platform.to_string()),
            backend: Some(backend.to_string()),
            uptime_secs: (uptime_secs > 0).then_some(uptime_secs),
            ..SysStatus::default()
        };
        let mut app = Self {
            content: ContentState::new("System Monitor", path),
            vfs_type: vfs_type.to_string(),
            status: base.clone(),
            base,
            live: false,
            stale: false,
            unchanged_ms: 0,
            // Read on the first tick rather than waiting a full interval.
            since_poll_ms: POLL_INTERVAL_MS,
            last_raw: None,
        };
        app.rebuild_lines();
        app
    }

    /// The snapshot currently displayed.
    pub fn status(&self) -> &SysStatus {
        &self.status
    }

    /// Whether the host is publishing live data (a status file that is
    /// still being updated).
    pub fn is_live(&self) -> bool {
        self.live && !self.stale
    }

    /// Whether the host published a status file that then stopped
    /// updating (the values shown are its last ones).
    pub fn is_stale(&self) -> bool {
        self.stale
    }

    /// Advance the poll timer by `dt_ms` and re-read [`STATUS_PATH`] once
    /// [`POLL_INTERVAL_MS`] has elapsed. Returns `true` when the displayed
    /// data changed.
    pub fn poll(&mut self, dt_ms: u32, vfs: &dyn Vfs) -> bool {
        self.since_poll_ms = self.since_poll_ms.saturating_add(dt_ms);
        if self.since_poll_ms < POLL_INTERVAL_MS {
            return false;
        }
        // Reset rather than subtract: after a long stall one read catches
        // up, there is no backlog of reads to replay.
        let elapsed = std::mem::take(&mut self.since_poll_ms);
        if self.reload(vfs) {
            return true;
        }
        self.unchanged_ms = self.unchanged_ms.saturating_add(elapsed);
        // Only a snapshot carrying an uptime must change every publish.
        let stale =
            self.live && self.status.uptime_secs.is_some() && self.unchanged_ms >= STALE_AFTER_MS;
        if stale == self.stale {
            return false;
        }
        self.stale = stale;
        self.rebuild_lines();
        true
    }

    /// Read [`STATUS_PATH`] now. Returns `true` when the data changed.
    pub fn reload(&mut self, vfs: &dyn Vfs) -> bool {
        let raw = if vfs.exists(STATUS_PATH) {
            vfs.read(STATUS_PATH).ok()
        } else {
            None
        };
        if raw == self.last_raw {
            return false;
        }
        self.unchanged_ms = 0;
        self.stale = false;
        match &raw {
            Some(data) => {
                let live = SysStatus::parse(&String::from_utf8_lossy(data));
                self.status = merge(&self.base, live);
                self.live = true;
            },
            None => {
                self.status = self.base.clone();
                self.live = false;
            },
        }
        self.last_raw = raw;
        self.rebuild_lines();
        true
    }

    /// Info rows shown below the graphs: `(label, value)`.
    fn info_rows(&self) -> [(&'static str, String); 3] {
        let or_na = |v: &Option<String>| v.clone().unwrap_or_else(|| tr!("sysmon.na").to_string());
        [
            (tr!("sysmon.platform"), or_na(&self.status.platform)),
            (tr!("sysmon.backend"), or_na(&self.status.backend)),
            (tr!("sysmon.vfs"), self.vfs_type.clone()),
        ]
    }

    /// Status line at the bottom.
    fn footer(&self) -> &'static str {
        if self.stale {
            tr!("sysmon.stale")
        } else if self.live {
            tr!("sysmon.live")
        } else {
            tr!("sysmon.waiting")
        }
    }

    /// Rebuild the text lines (`App::lines`).
    fn rebuild_lines(&mut self) {
        let mut lines = Vec::new();
        for (label, value) in self.info_rows() {
            lines.push(format!("  {label:<10}{value}"));
        }
        lines.push(String::new());
        for g in self.status.gauges() {
            lines.push(format!("  {:<10}{}  {}", g.label, text_bar(&g), g.text));
        }
        lines.push(String::new());
        lines.push(format!("  {}", self.footer()));
        self.content.lines = lines;
    }
}

/// Live values take precedence; names fall back to the construction-time
/// values when the host leaves them out.
fn merge(base: &SysStatus, live: SysStatus) -> SysStatus {
    SysStatus {
        platform: live.platform.or_else(|| base.platform.clone()),
        backend: live.backend.or_else(|| base.backend.clone()),
        uptime_secs: live.uptime_secs.or(base.uptime_secs),
        ..live
    }
}

/// ASCII gauge for text mode: `[#####-----]`, or a blank track for N/A.
fn text_bar(g: &Gauge) -> String {
    let filled = g
        .fraction
        .map_or(0, |f| (f * TEXT_BAR_W as f32).round() as usize)
        .min(TEXT_BAR_W);
    let fill = if g.is_available() { '-' } else { ' ' };
    let mut bar = String::with_capacity(TEXT_BAR_W + 2);
    bar.push('[');
    bar.extend(std::iter::repeat_n('#', filled));
    bar.extend(std::iter::repeat_n(fill, TEXT_BAR_W - filled));
    bar.push(']');
    bar
}

impl App for SystemMonitorApp {
    fn title(&self) -> &str {
        &self.content.title
    }

    fn path(&self) -> &str {
        &self.content.app_path
    }

    fn handle_input(&mut self, button: &Button, vfs: &dyn Vfs) -> AppAction {
        if let Some(action) = self.content.handle_nav(button) {
            return action;
        }
        // Refresh now.
        if matches!(button, Button::Confirm | Button::Triangle) {
            self.reload(vfs);
        }
        AppAction::None
    }

    fn tick(&mut self, dt_ms: u32, vfs: &dyn Vfs) -> bool {
        self.poll(dt_ms, vfs)
    }

    fn draw_windowed(
        &self,
        cx: i32,
        cy: i32,
        cw: u32,
        ch: u32,
        backend: &mut dyn SdiBackend,
        at: &ActiveTheme,
    ) -> oasis_types::error::Result<()> {
        self.draw_monitor(cx, cy, cw, ch, backend, at)
    }

    fn lines(&self) -> &[String] {
        &self.content.lines
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use oasis_app_core::AsAny;
    use oasis_test_backend::{DrawCommand, RecordingBackend};
    use oasis_vfs::MemoryVfs;

    fn app() -> SystemMonitorApp {
        SystemMonitorApp::new("/apps/sysmon", "Desktop (SDL3)", "SDL3", "MemoryVfs", 0)
    }

    fn publish(vfs: &mut MemoryVfs, status: &SysStatus) {
        probe::publish_status(vfs, status).expect("publish");
    }

    fn drawn_texts(app: &SystemMonitorApp) -> Vec<String> {
        let mut backend = RecordingBackend::new(400, 260);
        let at = ActiveTheme::default();
        app.draw_windowed(0, 0, 400, 260, &mut backend, &at)
            .expect("draw");
        backend
            .commands()
            .iter()
            .filter_map(|c| match c {
                DrawCommand::DrawText { text, .. } => Some(text.clone()),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn title_and_path() {
        let app = app();
        assert_eq!(app.title(), "System Monitor");
        assert_eq!(app.path(), "/apps/sysmon");
    }

    #[test]
    fn lines_contain_platform_and_backend() {
        let app = app();
        assert!(app.lines().iter().any(|l| l.contains("Desktop (SDL3)")));
        assert!(app.lines().iter().any(|l| l.contains("SDL3")));
    }

    #[test]
    fn lines_show_passed_vfs_type() {
        let app = SystemMonitorApp::new("/apps/sysmon", "UE5", "UE5", "GameAssetVfs", 0);
        assert!(app.lines().iter().any(|l| l.contains("GameAssetVfs")));
    }

    #[test]
    fn uptime_formatted_as_hms() {
        let app = SystemMonitorApp::new("/apps/sysmon", "Desktop", "SDL3", "MemoryVfs", 3661);
        // 3661s = 1h 1m 1s
        assert!(app.lines().iter().any(|l| l.contains("1:01:01")));
    }

    #[test]
    fn without_host_data_every_gauge_is_na() {
        let app = app();
        assert!(!app.is_live());
        for label in ["CPU", "Memory", "Frame time", "Battery", "Uptime"] {
            let line = app
                .lines()
                .iter()
                .find(|l| l.trim_start().starts_with(label))
                .expect("gauge line");
            assert!(line.contains("N/A"), "{line}");
        }
        let texts = drawn_texts(&app);
        assert_eq!(texts.iter().filter(|t| t.starts_with("N/A")).count(), 5);
        assert!(texts.iter().any(|t| t.contains("Waiting for host status")));
    }

    #[test]
    fn na_gauges_draw_no_fill() {
        // An unavailable gauge draws only its track: no accent fill.
        let app = app();
        let mut backend = RecordingBackend::new(400, 260);
        let at = ActiveTheme::default();
        app.draw_windowed(0, 0, 400, 260, &mut backend, &at)
            .expect("draw");
        let accent = at.ui_theme.accent;
        assert!(!backend.commands().iter().any(|c| matches!(
            c,
            DrawCommand::FillRoundedRect { color, .. } | DrawCommand::FillRect { color, .. }
                if *color == accent
        )));
    }

    #[test]
    fn reads_published_status() {
        let mut vfs = MemoryVfs::new();
        let mut app = app();
        publish(
            &mut vfs,
            &SysStatus {
                cpu_percent: Some(50.0),
                mem_used_kb: Some(1024 * 1024),
                mem_total_kb: Some(4 * 1024 * 1024),
                battery_percent: Some(77),
                battery_state: Some(status::BatteryStatus::Discharging),
                uptime_secs: Some(3661),
                ..SysStatus::default()
            },
        );
        assert!(app.tick(16, &vfs));
        assert!(app.is_live());
        // Names fall back to the constructor values.
        assert_eq!(app.status().platform.as_deref(), Some("Desktop (SDL3)"));
        let texts = drawn_texts(&app);
        for want in ["50%", "1024 MB / 4096 MB (25%)", "77%", "1:01:01"] {
            assert!(texts.iter().any(|t| t == want), "missing {want}: {texts:?}");
        }
        assert!(
            app.lines()
                .iter()
                .any(|l| l.contains("[########--------]  50%"))
        );
        // Gauges with data draw an accent fill.
        let mut backend = RecordingBackend::new(400, 260);
        let at = ActiveTheme::default();
        app.draw_windowed(0, 0, 400, 260, &mut backend, &at)
            .expect("draw");
        // A rounded fill reaches the backend as several row spans (the
        // span-exact `fill_rounded_rect` default), so count gauges as
        // vertically separate bands of accent pixels.
        let mut rows: Vec<(i32, i32)> = backend
            .commands()
            .iter()
            .filter_map(|c| match c {
                DrawCommand::FillRoundedRect { y, h, color, .. }
                | DrawCommand::FillRect { y, h, color, .. }
                    if *color == at.ui_theme.accent =>
                {
                    Some((*y, *y + *h as i32))
                },
                _ => None,
            })
            .collect();
        rows.sort_unstable();
        let mut bands = 0;
        let mut end = i32::MIN;
        for (y0, y1) in rows {
            if y0 > end {
                bands += 1;
            }
            end = end.max(y1);
        }
        assert_eq!(bands, 2, "CPU and memory; a host without history gets bars");
    }

    #[test]
    fn poll_is_throttled_and_skips_unchanged_data() {
        let mut vfs = MemoryVfs::new();
        let mut app = app();
        publish(
            &mut vfs,
            &SysStatus {
                uptime_secs: Some(1),
                ..SysStatus::default()
            },
        );
        // The first tick reads immediately.
        assert!(app.tick(16, &vfs));
        publish(
            &mut vfs,
            &SysStatus {
                uptime_secs: Some(2),
                ..SysStatus::default()
            },
        );
        // Not re-read until POLL_INTERVAL_MS of wall time has elapsed,
        // regardless of how many frames that takes.
        let mut elapsed = 0;
        while elapsed + 16 < POLL_INTERVAL_MS {
            assert!(!app.tick(16, &vfs));
            elapsed += 16;
        }
        assert!(app.tick(16, &vfs));
        assert_eq!(app.status().uptime_secs, Some(2));
        // Unchanged bytes on the next interval: no change reported, so an
        // idle monitor does not force redraws.
        assert!(!app.tick(POLL_INTERVAL_MS, &vfs));
        assert!(!app.reload(&vfs));
    }

    /// A host that stops publishing leaves its last file behind: the
    /// footer used to keep saying "Live" over frozen values.
    #[test]
    fn frozen_snapshot_turns_stale_and_recovers() {
        let mut vfs = MemoryVfs::new();
        let mut app = app();
        let up = |secs| SysStatus {
            uptime_secs: Some(secs),
            ..SysStatus::default()
        };
        publish(&mut vfs, &up(1));
        assert!(app.tick(16, &vfs));
        assert!(app.is_live());
        let mut changed = false;
        for _ in 0..(STALE_AFTER_MS / POLL_INTERVAL_MS + 1) {
            changed |= app.tick(POLL_INTERVAL_MS, &vfs);
        }
        assert!(changed, "turning stale redraws");
        assert!(app.is_stale() && !app.is_live());
        assert!(app.lines().iter().any(|l| l.contains("Stale")));
        // Publishing again makes it live.
        publish(&mut vfs, &up(9));
        assert!(app.tick(POLL_INTERVAL_MS, &vfs));
        assert!(app.is_live() && !app.is_stale());
        // Without an uptime the snapshot need not change: never stale.
        publish(&mut vfs, &SysStatus::default());
        for _ in 0..(2 * STALE_AFTER_MS / POLL_INTERVAL_MS) {
            app.tick(POLL_INTERVAL_MS, &vfs);
        }
        assert!(app.is_live());
    }

    #[test]
    fn tick_rate_is_independent_of_frame_rate() {
        let mut vfs = MemoryVfs::new();
        let mut app = app();
        let mut changes = 0;
        // 2 s of wall time in large (slow-host) frames: ~2 Hz of reads,
        // each seeing new data.
        for i in 0..8u64 {
            publish(
                &mut vfs,
                &SysStatus {
                    uptime_secs: Some(i + 1),
                    ..SysStatus::default()
                },
            );
            if app.tick(250, &vfs) {
                changes += 1;
            }
        }
        assert_eq!(changes, 4);
    }

    #[test]
    fn status_file_removed_falls_back_to_na() {
        let mut vfs = MemoryVfs::new();
        let mut app = app();
        publish(
            &mut vfs,
            &SysStatus {
                cpu_percent: Some(10.0),
                ..SysStatus::default()
            },
        );
        assert!(app.reload(&vfs));
        vfs.remove(STATUS_PATH).expect("remove");
        assert!(app.reload(&vfs));
        assert!(!app.is_live());
        assert!(!app.status().cpu_gauge().is_available());
    }

    #[test]
    fn confirm_refreshes_immediately() {
        let mut vfs = MemoryVfs::new();
        let mut app = app();
        app.tick(0, &vfs);
        publish(
            &mut vfs,
            &SysStatus {
                battery_percent: Some(12),
                ..SysStatus::default()
            },
        );
        app.handle_input(&Button::Confirm, &vfs);
        assert_eq!(app.status().battery_percent, Some(12));
    }

    #[test]
    fn text_bar_clamps() {
        let full = Gauge {
            label: "X".to_string(),
            fraction: Some(1.0),
            text: String::new(),
            level: Level::Normal,
        };
        assert_eq!(text_bar(&full), format!("[{}]", "#".repeat(TEXT_BAR_W)));
        let na = Gauge {
            fraction: None,
            ..full
        };
        assert_eq!(text_bar(&na), format!("[{}]", " ".repeat(TEXT_BAR_W)));
    }

    #[test]
    fn tiny_window_does_not_panic() {
        let app = app();
        let mut backend = RecordingBackend::new(20, 20);
        let at = ActiveTheme::default();
        app.draw_windowed(0, 0, 20, 20, &mut backend, &at)
            .expect("draw");
    }

    #[test]
    fn cancel_exits() {
        let vfs = MemoryVfs::new();
        let mut app = app();
        assert_eq!(app.handle_input(&Button::Cancel, &vfs), AppAction::Exit);
    }

    #[test]
    fn downcast_works() {
        let app = app();
        let any = app.as_any();
        assert!(any.downcast_ref::<SystemMonitorApp>().is_some());
    }

    /// Published history draws as a graph; more samples fill more of it.
    #[test]
    fn history_is_drawn_as_a_graph() {
        let columns = |n: usize| {
            let mut vfs = MemoryVfs::new();
            let mut app = app();
            let status = SysStatus {
                cpu_percent: Some(50.0),
                cpu_history: (0..n).map(|i| (i % 100) as f32).collect(),
                ..SysStatus::default()
            };
            publish(&mut vfs, &status);
            app.tick(16, &vfs);
            let mut backend = RecordingBackend::new(400, 260);
            let at = ActiveTheme::default();
            app.draw_windowed(0, 0, 400, 260, &mut backend, &at)
                .expect("draw");
            let line = SysmonColors::from_theme(&at).line;
            let is_line = |c: &&DrawCommand| matches!(c, DrawCommand::FillRect { w: 1, color, .. } if *color == line);
            backend.commands().iter().filter(is_line).count()
        };
        let (short, full) = (columns(30), columns(status::HISTORY_LEN));
        assert!(short > 50 && full > 3 * short, "{short} / {full}");
    }
}
