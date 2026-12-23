//! `App` trait implementation for the TV Guide.
//!
//! Wraps `TvGuideState` so TV Guide can use the same delegate pattern
//! as all other apps in `AppRunner`.

use oasis_app_core::{App, AppAction, AppRequest};
use oasis_skin::active_theme::ActiveTheme;
use oasis_types::backend::SdiBackend;
use oasis_types::input::{Button, Key, Modifiers};
use oasis_vfs::Vfs;

use crate::catalog::ChannelCatalog;
use crate::channel::{ChannelConfig, DEFAULT_CHANNELS_TOML};
use crate::guide::TvGuideState;
use crate::{TV_CHANNELS_PATH, TV_REQUEST_PATH};

/// TV Guide application implementing the `App` trait.
///
/// Wraps `TvGuideState` and manages input handling, VFS IPC for tune
/// requests, and EPG grid rendering via the standard delegate pattern.
#[derive(Debug)]
pub struct TvGuideApp {
    /// The TV guide state (EPG grid, channel list, catalogs, etc.).
    pub guide: TvGuideState,
    /// Content-area size recorded by the last `App::layout` (click
    /// hit-testing).
    content_size: (u32, u32),
    /// VFS path for this app.
    path: String,
    /// Cached text lines for the content view.
    lines: Vec<String>,
    /// Queued VFS IPC requests (tune requests), handed to the host by
    /// `drain_requests`.
    pub requests: Vec<AppRequest>,
    /// Wall time since the guide clock was last re-read (`App::tick`).
    clock_ms: u32,
}

/// How often the open guide re-reads the clock, so the header time, the
/// "now" highlight and the grid window follow the wall clock.
const CLOCK_POLL_MS: u32 = 1000;

impl TvGuideApp {
    /// Create a new TV Guide app from VFS channel config.
    pub fn new(path: &str, vfs: &dyn Vfs) -> Self {
        let config = if vfs.exists(TV_CHANNELS_PATH) {
            log::debug!("TV: loading channel config from VFS");
            let data = vfs.read(TV_CHANNELS_PATH).unwrap_or_default();
            let text = String::from_utf8_lossy(&data);
            ChannelConfig::from_toml(&text).unwrap_or_else(|_| {
                ChannelConfig::from_toml(DEFAULT_CHANNELS_TOML)
                    .expect("default channels TOML is valid")
            })
        } else {
            log::debug!("TV: using default channel config");
            ChannelConfig::from_toml(DEFAULT_CHANNELS_TOML).expect("default channels TOML is valid")
        };

        log::debug!("TV: TvGuideApp::new with {} channels", config.channel.len());
        let guide = TvGuideState::new(&config);
        let lines = guide.text_content();

        Self {
            guide,
            content_size: (0, 0),
            path: path.to_string(),
            lines,
            requests: Vec::new(),
            clock_ms: 0,
        }
    }

    /// Refresh the cached text lines from the guide state.
    ///
    /// Called after catalog changes, tune/untune, or navigation to keep
    /// the `lines()` output in sync.
    pub fn refresh_text(&mut self) {
        self.lines = self.guide.text_content();
        log::debug!("TV: refresh_text -> {} lines", self.lines.len());
    }

    /// Tune to the selected channel, if it has anything on.
    fn tune(&mut self) -> AppAction {
        match self.guide.tune() {
            Some(req) => {
                self.requests.push(Self::make_tune_ipc(&req));
                AppAction::RequestFullscreen
            },
            None => AppAction::None,
        }
    }

    /// Move the channel selection; with the video filling the window, also
    /// switch to the channel, as a remote control does.
    fn change_channel(&mut self, down: bool) -> AppAction {
        if down {
            self.guide.select_down();
        } else {
            self.guide.select_up();
        }
        if self.guide.video_expanded {
            self.tune()
        } else {
            AppAction::None
        }
    }

    /// Build a tune request VFS IPC payload from a tune request.
    fn make_tune_ipc(req: &crate::guide::TuneRequest) -> AppRequest {
        let url = ChannelCatalog::download_url(&req.episode);
        let data = format!("tune_url {url} {}", req.seek_secs);
        log::info!("TV: tune CH{} -> {}", req.channel_index, req.episode.title,);
        AppRequest::new(TV_REQUEST_PATH, data)
    }
}

impl App for TvGuideApp {
    fn title(&self) -> &str {
        "TV Guide"
    }

    fn path(&self) -> &str {
        &self.path
    }

    fn handle_input(&mut self, button: &Button, _vfs: &dyn Vfs) -> AppAction {
        let mut action = AppAction::None;
        match button {
            Button::Cancel => {
                if self.guide.video_expanded {
                    self.guide.video_expanded = false;
                } else if self.guide.tuned_channel.is_some() {
                    self.guide.untune();
                } else {
                    action = AppAction::Exit;
                }
            },
            Button::Up => action = self.change_channel(false),
            Button::Down => action = self.change_channel(true),
            // With only the video in view, Left / Right are the volume.
            Button::Left if self.guide.video_expanded => self.guide.step_volume(false),
            Button::Right if self.guide.video_expanded => self.guide.step_volume(true),
            Button::Left => self.guide.scroll_left(),
            Button::Right => self.guide.scroll_right(),
            Button::Confirm => {
                let guide = &mut self.guide;
                if guide.tuned_channel == Some(guide.selected_channel) {
                    guide.video_expanded = !guide.video_expanded;
                } else {
                    action = self.tune();
                }
            },
            Button::Triangle if self.guide.tuned_channel.is_some() => self.guide.toggle_mute(),
            Button::Square => self.guide.jump_to_now(),
            Button::Select => self.guide.reset_for_retry(),
            _ => return AppAction::None,
        }
        self.lines = self.guide.text_content();
        action
    }

    fn handle_key(&mut self, key: &Key, mods: Modifiers, _vfs: &dyn Vfs) -> Option<AppAction> {
        if mods.has_command() {
            return None;
        }
        let tuned = self.guide.tuned_channel.is_some();
        match key {
            // `+` arrives as the unshifted `=` key.
            Key::Char('+' | '=') if tuned => self.guide.step_volume(true),
            Key::Char('-') if tuned => self.guide.step_volume(false),
            Key::Char('m') if tuned => self.guide.toggle_mute(),
            Key::Home | Key::Char('n') => self.guide.jump_to_now(),
            Key::Char('r') => self.guide.reset_for_retry(),
            _ => return None,
        }
        self.lines = self.guide.text_content();
        Some(AppAction::None)
    }

    /// The wheel moves through the channels, or sets the volume while the
    /// video fills the window.
    fn handle_scroll(&mut self, delta: i32, _vfs: &dyn Vfs) -> bool {
        for _ in 0..delta.unsigned_abs().min(oasis_app_core::MAX_WHEEL_STEPS) {
            if self.guide.video_expanded {
                self.guide.step_volume(delta < 0);
            } else {
                self.change_channel(delta > 0);
            }
        }
        self.lines = self.guide.text_content();
        delta != 0
    }

    fn handle_drag(&mut self, lx: i32, _ly: i32, _vfs: &dyn Vfs) -> bool {
        let (cw, ch) = self.content_size;
        self.guide.handle_drag(lx, cw, ch)
    }

    fn handle_drag_end(&mut self, _vfs: &dyn Vfs) -> bool {
        self.guide.end_drag();
        false
    }

    /// Re-read the clock once a second; only a new minute (what the guide
    /// shows) asks for a redraw.
    fn tick(&mut self, dt_ms: u32, _vfs: &dyn Vfs) -> bool {
        self.clock_ms = self.clock_ms.saturating_add(dt_ms);
        if self.clock_ms < CLOCK_POLL_MS {
            return false;
        }
        self.clock_ms = 0;
        let minute = self.guide.current_time / 60;
        self.guide.update_time();
        if self.guide.current_time / 60 == minute {
            return false;
        }
        self.lines = self.guide.text_content();
        true
    }

    fn layout(&mut self, cw: u32, ch: u32, _at: &ActiveTheme) {
        self.content_size = (cw, ch);
    }

    fn handle_click(&mut self, lx: i32, ly: i32, _vfs: &dyn Vfs) -> AppAction {
        let (cw, ch) = self.content_size;
        if let Some(req) = self.guide.handle_click(lx, ly, cw, ch) {
            self.requests.push(Self::make_tune_ipc(&req));
            self.lines = self.guide.text_content();
            return AppAction::RequestFullscreen;
        }
        self.lines = self.guide.text_content();
        AppAction::None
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
        self.guide.draw_windowed(cx, cy, cw, ch, backend, at)
    }

    fn drain_requests(&mut self, out: &mut Vec<AppRequest>) {
        out.append(&mut self.requests);
    }

    fn lines(&self) -> &[String] {
        &self.lines
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use oasis_vfs::MemoryVfs;

    #[test]
    fn tv_guide_app_implements_app_trait() {
        let vfs = MemoryVfs::new();
        let app = TvGuideApp::new("/apps/TV Guide", &vfs);
        assert_eq!(app.title(), "TV Guide");
        assert_eq!(app.path(), "/apps/TV Guide");
        assert!(!app.lines().is_empty());
    }

    #[test]
    fn open_guide_follows_the_wall_clock() {
        // The clock used to be read only when tuning, so an open guide's
        // header time and "now" column froze.
        let vfs = MemoryVfs::new();
        let mut app = TvGuideApp::new("/apps/TV Guide", &vfs);
        let now = app.guide.current_time;
        app.guide.current_time = now - 3600;
        assert!(!app.tick(500, &vfs), "polled at most once a second");
        assert!(app.tick(500, &vfs), "a new minute redraws");
        assert!(app.guide.current_time >= now);
        assert!(!app.tick(1000, &vfs), "same minute: no redraw");
    }

    #[test]
    fn tv_guide_app_is_send() {
        fn assert_send<T: Send>() {}
        assert_send::<TvGuideApp>();
    }

    #[test]
    fn tv_guide_app_cancel_exits_when_not_tuned() {
        let vfs = MemoryVfs::new();
        let mut app = TvGuideApp::new("/apps/TV Guide", &vfs);
        let action = app.handle_input(&Button::Cancel, &vfs);
        assert_eq!(action, AppAction::Exit);
    }

    #[test]
    fn tv_guide_app_navigation() {
        let vfs = MemoryVfs::new();
        let mut app = TvGuideApp::new("/apps/TV Guide", &vfs);
        app.handle_input(&Button::Down, &vfs);
        assert_eq!(app.guide.selected_channel, 1);
        app.handle_input(&Button::Up, &vfs);
        assert_eq!(app.guide.selected_channel, 0);
    }

    #[test]
    fn tv_guide_app_select_resets_fetch() {
        let vfs = MemoryVfs::new();
        let mut app = TvGuideApp::new("/apps/TV Guide", &vfs);
        app.guide.fetch_attempted = true;
        app.guide.fetch_error = Some("error".into());
        app.handle_input(&Button::Select, &vfs);
        assert!(!app.guide.fetch_attempted);
        assert!(app.guide.fetch_error.is_none());
    }

    #[test]
    fn tv_guide_app_downcast() {
        let vfs = MemoryVfs::new();
        let app = TvGuideApp::new("/apps/TV Guide", &vfs);
        let boxed: Box<dyn App> = Box::new(app);
        assert!(boxed.as_any().downcast_ref::<TvGuideApp>().is_some());
    }
}
