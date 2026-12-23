use oasis_types::backend::TextureId;

use crate::catalog::{ChannelCatalog, VideoEpisode};
use crate::channel::Channel;
use crate::grid_layout::{
    Area, GuideLayout, SLOT_DURATION, VISIBLE_ROWS, VOLUME_LABEL_W, current_unix_time,
    current_utc_offset_secs, truncate_title, volume_bar_rect,
};
use crate::schedule::{self, CachedSchedule, ScheduleSlot};
use oasis_i18n::tr;

/// Initial TV Guide video volume (0–100).
pub const DEFAULT_VOLUME: u8 = 25;

/// Volume change per key press or wheel notch.
const VOLUME_STEP: u8 = 5;

/// Runtime state for the TV Guide app.
pub struct TvGuideState {
    /// Channel configuration.
    pub channels: Vec<Channel>,
    /// Per-channel catalogs (same order as `channels`). `None` = not yet loaded.
    pub catalogs: Vec<Option<ChannelCatalog>>,
    /// Selected channel index (0-based, into `channels` vec).
    pub selected_channel: usize,
    /// Time offset in 30-min slot increments (0 = current time window).
    pub time_offset: i64,
    /// Whether the guide is in "tuned" mode (watching a channel).
    pub tuned_channel: Option<usize>,
    /// Current Unix timestamp (updated each frame from system time).
    pub current_time: u64,
    /// What the user's time zone is ahead of UTC by. Only what the guide
    /// shows is local; the schedules are worked out from Unix time, so
    /// everyone sees the same programme on.
    pub utc_offset_secs: i32,
    /// Pre-computed shuffled playlists (rebuilt when catalogs arrive).
    pub(crate) cached_schedules: Vec<Option<CachedSchedule>>,
    /// Whether a catalog fetch has been attempted (prevents infinite retry).
    pub fetch_attempted: bool,
    /// Whether a catalog fetch is currently in progress (background thread/future).
    pub fetch_in_progress: bool,
    /// Error message from a failed catalog fetch.
    pub fetch_error: Option<String>,
    /// First visible channel row (for paging when channels > VISIBLE_ROWS).
    pub scroll_offset: usize,
    /// Texture for the in-app video preview (set by the video player).
    pub preview_texture: Option<TextureId>,
    /// Download progress status text (e.g. "Downloading... 42% (1234/5678KB)").
    pub download_status: Option<String>,
    /// Whether the video is expanded to fill the entire content area.
    ///
    /// When `true`, the video covers the full screen and the EPG grid is
    /// hidden. Clicking the video toggles back to PIP mode with the guide
    /// visible below.
    pub video_expanded: bool,
    /// Video volume level (0–100). Changes are communicated to the backend
    /// via the `volume_changed` dirty flag.
    pub volume: u8,
    /// Set to `true` whenever `volume` changes so the backend can sync.
    pub volume_changed: bool,
    /// The level to go back to while muted.
    muted_volume: Option<u8>,
    /// Whether the pointer holds the volume bar.
    dragging_volume: bool,
    /// A moment in the programme picked with the mouse, whose details the
    /// header shows instead of what is on now.
    pub(crate) picked_time: Option<u64>,
}

impl std::fmt::Debug for TvGuideState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TvGuideState")
            .field("channels", &self.channels)
            .field("catalogs", &self.catalogs)
            .field("selected_channel", &self.selected_channel)
            .field("time_offset", &self.time_offset)
            .field("tuned_channel", &self.tuned_channel)
            .field("current_time", &self.current_time)
            .field("scroll_offset", &self.scroll_offset)
            .finish_non_exhaustive()
    }
}

impl TvGuideState {
    /// Create a new TV guide state from channel config.
    pub fn new(config: &crate::channel::ChannelConfig) -> Self {
        let channel_count = config.channel.len();
        Self {
            channels: config.channel.clone(),
            catalogs: vec![None; channel_count],
            selected_channel: 0,
            time_offset: 0,
            tuned_channel: None,
            current_time: current_unix_time(),
            utc_offset_secs: current_utc_offset_secs(),
            cached_schedules: (0..channel_count).map(|_| None).collect(),
            fetch_attempted: false,
            fetch_in_progress: false,
            fetch_error: None,
            scroll_offset: 0,
            preview_texture: None,
            download_status: None,
            video_expanded: false,
            volume: DEFAULT_VOLUME,
            volume_changed: false,
            muted_volume: None,
            dragging_volume: false,
            picked_time: None,
        }
    }

    /// Set the volume (0-100); ends muting.
    pub fn set_volume(&mut self, volume: u8) {
        self.volume = volume.min(100);
        self.volume_changed = true;
        self.muted_volume = None;
    }

    /// One step louder or quieter (from the level before muting).
    pub fn step_volume(&mut self, louder: bool) {
        let level = self.muted_volume.unwrap_or(self.volume);
        self.set_volume(if louder {
            level.saturating_add(VOLUME_STEP)
        } else {
            level.saturating_sub(VOLUME_STEP)
        });
    }

    /// Mute, or go back to the level before.
    pub fn toggle_mute(&mut self) {
        match self.muted_volume {
            Some(level) => self.set_volume(level),
            None => {
                let level = self.volume;
                self.set_volume(0);
                self.muted_volume = Some(if level == 0 { DEFAULT_VOLUME } else { level });
            },
        }
    }

    /// Whether [`Self::toggle_mute`] silenced the sound.
    pub fn is_muted(&self) -> bool {
        self.muted_volume.is_some()
    }

    /// Show the current time window again.
    pub fn jump_to_now(&mut self) {
        self.time_offset = 0;
        self.picked_time = None;
    }

    /// Nothing loaded and the last attempt failed: only a retry helps.
    pub(crate) fn needs_retry(&self) -> bool {
        !self.fetch_in_progress
            && self.fetch_attempted
            && self.catalogs.iter().all(|c| c.as_ref().is_none())
    }

    /// Reset fetch state so catalogs can be re-fetched from scratch.
    ///
    /// Clears existing catalogs and cached schedules so the fetch guard
    /// (`catalogs.iter().all(|c| c.is_none())`) will pass on retry.
    pub fn reset_for_retry(&mut self) {
        self.fetch_attempted = false;
        self.fetch_in_progress = false;
        self.fetch_error = None;
        self.catalogs.fill(None);
        // `CachedSchedule` is not `Clone`, so `fill(None)` can't be used.
        self.cached_schedules.fill_with(|| None);
    }

    /// Rebuild the cached schedule for a channel after its catalog changes.
    pub fn rebuild_cached_schedule(&mut self, index: usize) {
        if let Some(Some(catalog)) = self.catalogs.get(index) {
            let cached = CachedSchedule::new(catalog);
            if index < self.cached_schedules.len() {
                self.cached_schedules[index] = cached;
            }
        }
    }

    /// Update current time from system clock.
    pub fn update_time(&mut self) {
        self.current_time = current_unix_time();
        self.utc_offset_secs = current_utc_offset_secs();
    }

    /// Unix time `time` on the user's clock, for the `format_*` functions.
    pub(crate) fn local(&self, time: u64) -> u64 {
        time.saturating_add_signed(self.utc_offset_secs.into())
    }

    /// Navigate channel selection up (auto-scrolls).
    pub fn select_up(&mut self) {
        self.picked_time = None;
        if self.selected_channel > 0 {
            self.selected_channel -= 1;
            if self.selected_channel < self.scroll_offset {
                self.scroll_offset = self.selected_channel;
            }
        }
    }

    /// Navigate channel selection down (auto-scrolls).
    pub fn select_down(&mut self) {
        self.picked_time = None;
        if self.selected_channel + 1 < self.channels.len() {
            self.selected_channel += 1;
            if self.selected_channel >= self.scroll_offset + VISIBLE_ROWS {
                self.scroll_offset = self.selected_channel + 1 - VISIBLE_ROWS;
            }
        }
    }

    /// Scroll time window left (earlier).
    pub fn scroll_left(&mut self) {
        self.time_offset -= 1;
        self.picked_time = None;
    }

    /// Scroll time window right (later).
    pub fn scroll_right(&mut self) {
        self.time_offset += 1;
        self.picked_time = None;
    }

    /// Current page number (1-based).
    pub fn current_page(&self) -> usize {
        if self.channels.is_empty() {
            return 1;
        }
        // The rows scroll one at a time, so the window stops at
        // `len - VISIBLE_ROWS`, which need not be a page boundary: report
        // the last page once the last channel is visible (otherwise 12
        // channels showed "PAGE 2/3" at the bottom and never 3/3).
        if self.scroll_offset + VISIBLE_ROWS >= self.channels.len() {
            return self.total_pages();
        }
        self.scroll_offset / VISIBLE_ROWS + 1
    }

    /// Total number of pages.
    pub fn total_pages(&self) -> usize {
        if self.channels.is_empty() {
            return 1;
        }
        self.channels.len().div_ceil(VISIBLE_ROWS)
    }

    /// Tune to the currently selected channel.
    ///
    /// Returns `None` (no-op) if the selected channel is already playing.
    pub fn tune(&mut self) -> Option<TuneRequest> {
        if self.selected_channel >= self.channels.len() {
            return None;
        }
        // Ignore if already tuned to this channel.
        if self.tuned_channel == Some(self.selected_channel) {
            return None;
        }
        // Refresh time so the schedule reflects *now*, not the last render frame.
        self.update_time();
        let catalog = self.catalogs.get(self.selected_channel)?.as_ref()?;
        let slot = schedule::schedule_at(catalog, self.current_time)?;
        self.tuned_channel = Some(self.selected_channel);
        Some(TuneRequest {
            channel_index: self.selected_channel,
            episode: slot.episode,
            seek_secs: slot.elapsed_secs,
        })
    }

    /// Un-tune (return to guide view).
    pub fn untune(&mut self) {
        self.tuned_channel = None;
        self.preview_texture = None;
        self.download_status = None;
        self.video_expanded = false;
    }

    /// Get the grid's start time (aligned to a half hour of the user's
    /// clock, with offset).
    pub(crate) fn grid_start_time(&self) -> u64 {
        let local = self.local(self.current_time);
        let base = self.current_time - (local - schedule::align_to_slot(local));
        if self.time_offset >= 0 {
            base + (self.time_offset as u64) * SLOT_DURATION
        } else {
            base.saturating_sub((-self.time_offset) as u64 * SLOT_DURATION)
        }
    }

    /// Generate content lines for text-mode display (fallback rendering).
    pub fn text_content(&self) -> Vec<String> {
        let loaded = self.catalogs.iter().filter(|c| c.is_some()).count();
        log::debug!(
            "TV: text_content() channels={} loaded={} fetch_attempted={} error={:?}",
            self.channels.len(),
            loaded,
            self.fetch_attempted,
            self.fetch_error,
        );

        let mut lines = Vec::new();
        lines.push("=== TV Guide ===".to_string());
        lines.push(String::new());

        if self.channels.is_empty() {
            lines.push("(No channels configured)".to_string());
            return lines;
        }

        let any_loaded = self.catalogs.iter().any(|c| c.is_some());
        if !any_loaded {
            if let Some(ref err) = self.fetch_error {
                lines.push(format!("Error: {err}"));
            } else if self.fetch_in_progress || !self.fetch_attempted {
                let dots = ".".repeat((self.current_time % 4) as usize + 1);
                lines.push(format!("Loading channel catalogs{dots}"));
            } else {
                lines.push("No content available from any channel.".to_string());
            }
            lines.push(String::new());
        }

        // Show what's on now for each channel.
        lines.push("--- Now Playing ---".to_string());
        for (i, ch) in self.channels.iter().enumerate() {
            let now_text = if let Some(catalog) = self.catalogs.get(i).and_then(|c| c.as_ref()) {
                if let Some(slot) = schedule::schedule_at(catalog, self.current_time) {
                    let remaining = schedule::format_duration(slot.remaining_secs as f64);
                    format!(
                        "{} ({remaining} left)",
                        truncate_title(&slot.episode.title, 28),
                    )
                } else {
                    "(empty schedule)".to_string()
                }
            } else {
                "(loading...)".to_string()
            };
            let marker = if self.tuned_channel == Some(i) {
                ">"
            } else {
                " "
            };
            lines.push(format!(
                " {marker} CH {:>2} {:<5} {}",
                ch.number, ch.call_sign, now_text,
            ));
        }

        lines.push(String::new());
        lines.push("Up/Down=Channel  Confirm=Tune  Select=Retry  Cancel=Exit".to_string());

        lines
    }

    // ---------------------------------------------------------------
    // Header helpers
    // ---------------------------------------------------------------

    /// The channel being watched and what is on there, for the strip over
    /// the full-size video.
    pub(crate) fn watching_text(&self) -> String {
        let idx = self.tuned_channel.unwrap_or(self.selected_channel);
        let Some(ch) = self.channels.get(idx) else {
            return String::new();
        };
        match self.slot_at(idx, self.current_time) {
            Some(slot) => format!("{} {}  |  {}", ch.call_sign, ch.number, slot.episode.title),
            None => format!("{} {}", ch.call_sign, ch.number),
        }
    }

    /// Build channel info line for the header (e.g. "RETRO 2").
    pub(crate) fn build_channel_info(&self) -> String {
        if let Some(ch) = self.channels.get(self.selected_channel) {
            format!("{} {}", ch.call_sign, ch.number)
        } else {
            "TV Guide".to_string()
        }
    }

    /// The programme on channel `idx` at `time`.
    fn slot_at(&self, idx: usize, time: u64) -> Option<ScheduleSlot> {
        self.cached_schedules.get(idx)?.as_ref()?.at(time)
    }

    /// The programme the header describes: the picked one, else the one on
    /// now, or the first in view after scrolling to another time.
    pub(crate) fn detail_slot(&self) -> Option<ScheduleSlot> {
        let time = match self.picked_time {
            Some(time) => time,
            None if self.time_offset == 0 => self.current_time,
            None => self.grid_start_time(),
        };
        self.slot_at(self.selected_channel, time)
    }

    /// `"13m left  2:00 PM - 2:41 PM"` for a programme.
    pub(crate) fn slot_times(&self, slot: &ScheduleSlot) -> String {
        let end = slot.start_time + slot.episode.duration_secs as u64;
        // Whole minutes, as on the clock next to it, and never "0m".
        let span = |from: u64, to: u64| match (to - from).div_ceil(60) {
            minutes @ 0..60 => format!("{minutes}m"),
            minutes => format!("{}h {:02}m", minutes / 60, minutes % 60),
        };
        let when = if self.current_time >= end {
            tr!("tv.ended").to_string()
        } else if self.current_time >= slot.start_time {
            tr!("tv.time_left", time = span(self.current_time, end))
        } else {
            tr!(
                "tv.starts_in",
                time = span(self.current_time, slot.start_time)
            )
        };
        format!(
            "{when}  {} - {}",
            schedule::format_time(self.local(slot.start_time)),
            schedule::format_time(self.local(end))
        )
    }

    /// The title of [`Self::detail_slot`] in capitals, or why there is none.
    pub(crate) fn detail_title(&self) -> String {
        if let Some(slot) = self.detail_slot() {
            return slot.episode.title.to_uppercase();
        }
        let loaded = matches!(self.catalogs.get(self.selected_channel), Some(Some(_)));
        if !loaded {
            if let Some(ref err) = self.fetch_error {
                return tr!("tv.error", reason = err);
            }
            if self.fetch_in_progress || !self.fetch_attempted {
                return tr!("tv.loading").to_string();
            }
        }
        tr!("tv.no_content").to_string()
    }

    /// What a channel row without programmes says instead.
    pub(crate) fn row_status(&self, idx: usize) -> &'static str {
        if matches!(self.catalogs.get(idx), Some(Some(_))) {
            tr!("tv.no_programmes")
        } else if self.fetch_in_progress || !self.fetch_attempted {
            tr!("tv.loading_row")
        } else {
            tr!("tv.unavailable")
        }
    }

    /// The label beside the volume bar.
    pub(crate) fn volume_label(&self) -> String {
        if self.is_muted() {
            tr!("tv.muted").to_string()
        } else {
            tr!("tv.volume", pct = self.volume)
        }
    }

    /// Set the volume from a pointer at `lx` on the bar `bar`. Dividing by
    /// `w - 1` lets the rightmost pixel reach 100%.
    fn volume_from_pointer(&mut self, bar: Area, lx: i32) {
        let span = bar.w.saturating_sub(1).max(1) as f32;
        let frac = ((lx - bar.x) as f32 / span).clamp(0.0, 1.0);
        self.set_volume((frac * 100.0).round() as u8);
    }

    /// The pointer moved with the button held: follow the volume bar when
    /// the press was on it. Returns whether the volume changed.
    pub(crate) fn handle_drag(&mut self, lx: i32, cw: u32, ch: u32) -> bool {
        if !self.dragging_volume || self.tuned_channel.is_none() {
            return false;
        }
        let before = self.volume;
        self.volume_from_pointer(volume_bar_rect(cw, ch, self.video_expanded), lx);
        self.volume != before
    }

    /// The button was released.
    pub(crate) fn end_drag(&mut self) {
        self.dragging_volume = false;
    }

    /// Handle a click at content-local coordinates.
    ///
    /// `cw`/`ch` are the content area dimensions (needed to recompute the
    /// layout `draw_windowed` draws with).
    /// Returns `Some(TuneRequest)` if the click tuned a channel (caller should
    /// enter fullscreen), `None` if it only selected a channel or missed.
    ///
    /// When the video is expanded (fullscreen), any click collapses back to
    /// PIP mode. When in PIP mode, clicking the video preview area expands
    /// it to fullscreen. A programme that is not on now is not tuned to: a
    /// click shows its details in the header.
    pub fn handle_click(&mut self, lx: i32, ly: i32, cw: u32, ch: u32) -> Option<TuneRequest> {
        // Volume bar click (available in both expanded and PIP modes).
        self.dragging_volume = false;
        if self.tuned_channel.is_some() {
            let bar = volume_bar_rect(cw, ch, self.video_expanded);
            let label = Area {
                x: bar.x - VOLUME_LABEL_W,
                w: VOLUME_LABEL_W as u32,
                ..bar
            };
            if bar.contains(lx, ly) {
                self.volume_from_pointer(bar, lx);
                self.dragging_volume = true;
                return None;
            }
            if label.contains(lx, ly) {
                self.toggle_mute();
                return None;
            }
        }

        // Expanded video: click anywhere to collapse back to PIP.
        if self.video_expanded {
            self.video_expanded = false;
            return None;
        }

        // Check if clicking the video preview area (PIP) to expand.
        let layout = GuideLayout::new(cw, ch, self.channels.len());
        if self.tuned_channel.is_some()
            && self.preview_texture.is_some()
            && layout.preview.contains(lx, ly)
        {
            self.video_expanded = true;
            return None;
        }

        if self.channels.is_empty() || ly < 0 || lx < 0 {
            return None;
        }

        if layout.now_button().contains(lx, ly) {
            self.jump_to_now();
            return None;
        }
        if layout.earlier_button().contains(lx, ly) {
            self.scroll_left();
            return None;
        }
        if layout.later_button().contains(lx, ly) {
            self.scroll_right();
            return None;
        }

        let channel_idx = self.scroll_offset + layout.row_at(ly)?;
        if channel_idx >= self.channels.len() {
            return None;
        }
        if self.needs_retry() {
            self.selected_channel = channel_idx;
            self.reset_for_retry();
            return None;
        }

        // A programme that is on at another time only shows its details.
        let time = layout
            .secs_at(lx)
            .map(|secs| self.grid_start_time() + secs)
            .filter(|&time| {
                self.slot_at(channel_idx, time).is_some_and(|slot| {
                    let end = slot.start_time + slot.episode.duration_secs as u64;
                    !(slot.start_time..end).contains(&self.current_time)
                })
            });
        self.picked_time = time;
        if self.selected_channel == channel_idx {
            // Already selected -- tune (same as Confirm).
            if time.is_some() {
                return None;
            }
            self.tune()
        } else {
            // Select this channel.
            self.selected_channel = channel_idx;
            None
        }
    }
}

/// A request to tune to a specific channel and episode.
#[derive(Debug, Clone)]
pub struct TuneRequest {
    /// Index into the channels vec.
    pub channel_index: usize,
    /// The episode that should be playing.
    pub episode: VideoEpisode,
    /// How many seconds into the episode to seek.
    pub seek_secs: u64,
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;
    use crate::catalog::{ChannelCatalog, VideoEpisode};
    use crate::channel::{ChannelConfig, DEFAULT_CHANNELS_TOML};

    fn default_state() -> TvGuideState {
        let config = ChannelConfig::from_toml(DEFAULT_CHANNELS_TOML).unwrap();
        TvGuideState::new(&config)
    }

    fn make_episode(title: &str, duration: f64) -> VideoEpisode {
        VideoEpisode {
            item_id: "test-item".to_string(),
            filename: format!("{title}.mp4"),
            title: title.to_string(),
            duration_secs: duration,
            width: 640,
            height: 480,
            size_bytes: 50_000_000,
            format: "MPEG4".into(),
            original: None,
        }
    }

    fn state_with_catalog() -> TvGuideState {
        let config = ChannelConfig::from_toml(DEFAULT_CHANNELS_TOML).unwrap();
        let mut state = TvGuideState::new(&config);
        let mut catalog = ChannelCatalog::new(state.channels[0].number);
        catalog.add_episodes(vec![
            make_episode("Alpha", 1800.0),
            make_episode("Beta", 2400.0),
            make_episode("Gamma", 3600.0),
        ]);
        state.catalogs[0] = Some(catalog);
        state.rebuild_cached_schedule(0);
        state
    }

    // -- build_channel_info --

    #[test]
    fn build_channel_info_first_channel() {
        let state = default_state();
        let info = state.build_channel_info();
        assert_eq!(info, "RETRO 2");
    }

    #[test]
    fn build_channel_info_navigated() {
        let mut state = default_state();
        state.select_down(); // channel index 1
        let info = state.build_channel_info();
        assert_eq!(info, "TECH 5");
    }

    #[test]
    fn build_channel_info_empty_channels() {
        let config: ChannelConfig = toml::from_str("channel = []").unwrap();
        let state = TvGuideState::new(&config);
        assert_eq!(state.build_channel_info(), "TV Guide");
    }

    // -- detail_title --

    #[test]
    fn detail_title_no_catalog() {
        let state = default_state();
        // No catalogs loaded, not fetched yet.
        let title = state.detail_title();
        assert!(title.starts_with("Loading catalog"));
    }

    #[test]
    fn detail_title_with_error() {
        let mut state = default_state();
        state.fetch_attempted = true;
        state.fetch_error = Some("connection refused".into());
        let title = state.detail_title();
        assert_eq!(title, "Error: connection refused");
    }

    #[test]
    fn detail_title_fetch_done_no_content() {
        let mut state = default_state();
        state.fetch_attempted = true;
        let title = state.detail_title();
        assert_eq!(title, "No content available");
    }

    #[test]
    fn detail_title_with_catalog() {
        let state = state_with_catalog();
        let title = state.detail_title();
        // Should be uppercase and non-empty.
        assert!(!title.is_empty());
        assert_eq!(title, title.to_uppercase());
    }

    // -- reset_for_retry --

    #[test]
    fn reset_for_retry_clears_state() {
        let mut state = state_with_catalog();
        state.fetch_attempted = true;
        state.fetch_in_progress = true;
        state.fetch_error = Some("test error".into());

        state.reset_for_retry();

        assert!(!state.fetch_attempted);
        assert!(!state.fetch_in_progress);
        assert!(state.fetch_error.is_none());
        assert!(state.catalogs.iter().all(|c| c.is_none()));
        assert!(state.cached_schedules.iter().all(|c| c.is_none()));
    }

    // -- untune --

    #[test]
    fn untune_clears_playback_state() {
        let mut state = state_with_catalog();
        state.tuned_channel = Some(0);
        state.preview_texture = Some(oasis_types::backend::TextureId(42));
        state.download_status = Some("Downloading...".into());
        state.video_expanded = true;

        state.untune();

        assert!(state.tuned_channel.is_none());
        assert!(state.preview_texture.is_none());
        assert!(state.download_status.is_none());
        assert!(!state.video_expanded);
    }

    // -- tune --

    #[test]
    fn tune_returns_request_with_catalog() {
        let mut state = state_with_catalog();
        let req = state.tune();
        assert!(req.is_some());
        let req = req.unwrap();
        assert_eq!(req.channel_index, 0);
        assert!(req.episode.duration_secs > 0.0);
    }

    #[test]
    fn tune_noop_if_already_tuned() {
        let mut state = state_with_catalog();
        state.tune(); // first tune
        let req = state.tune(); // should be None (already tuned to same channel)
        assert!(req.is_none());
    }

    #[test]
    fn tune_different_channel() {
        let mut state = state_with_catalog();
        // Also add catalog for channel 1.
        let mut catalog = ChannelCatalog::new(state.channels[1].number);
        catalog.add_episodes(vec![make_episode("Other Show", 900.0)]);
        state.catalogs[1] = Some(catalog);
        state.rebuild_cached_schedule(1);

        state.tune(); // tune to channel 0
        state.select_down(); // select channel 1
        let req = state.tune(); // tune to channel 1
        assert!(req.is_some());
        assert_eq!(req.unwrap().channel_index, 1);
    }

    #[test]
    fn tune_without_catalog_returns_none() {
        let mut state = default_state();
        assert!(state.tune().is_none());
    }

    // -- grid_start_time --

    #[test]
    fn grid_start_time_no_offset() {
        let mut state = default_state();
        state.utc_offset_secs = 0;
        let start = state.grid_start_time();
        // Should be aligned to 30-minute boundary.
        assert_eq!(start % 1800, 0);
    }

    #[test]
    fn grid_start_time_positive_offset() {
        let mut state = default_state();
        let base = state.grid_start_time();
        state.scroll_right();
        assert_eq!(state.grid_start_time(), base + 1800);
        state.scroll_right();
        assert_eq!(state.grid_start_time(), base + 3600);
    }

    #[test]
    fn grid_start_time_negative_offset() {
        let mut state = default_state();
        let base = state.grid_start_time();
        state.scroll_left();
        assert_eq!(state.grid_start_time(), base - 1800);
    }

    // -- volume in handle_click --

    #[test]
    fn handle_click_volume_bar_expanded() {
        let mut state = state_with_catalog();
        state.tuned_channel = Some(0);
        state.video_expanded = true;

        let cw = 800u32;
        let ch = 600u32;
        let vr = crate::grid_layout::volume_bar_rect(cw, ch, true);
        // Click in the middle of the volume bar.
        let click_x = vr.x + (vr.w as i32 / 2);
        let click_y = vr.y + (vr.h as i32 / 2);

        let result = state.handle_click(click_x, click_y, cw, ch);
        assert!(result.is_none()); // volume click doesn't tune
        assert!(state.volume_changed);
        // Should be roughly 50%.
        assert!((45..=55).contains(&state.volume));
    }

    #[test]
    fn handle_click_volume_bar_left_edge() {
        let mut state = state_with_catalog();
        state.tuned_channel = Some(0);
        state.video_expanded = true;

        let cw = 800u32;
        let ch = 600u32;
        let vr = crate::grid_layout::volume_bar_rect(cw, ch, true);
        // Click at left edge of volume bar.
        let result = state.handle_click(vr.x, vr.y, cw, ch);
        assert!(result.is_none());
        assert!(state.volume_changed);
        assert!(state.volume <= 5); // should be near 0%
    }

    #[test]
    fn handle_click_volume_bar_right_edge_reaches_full() {
        let mut state = state_with_catalog();
        state.tuned_channel = Some(0);
        state.video_expanded = true;

        let (cw, ch) = (800u32, 600u32);
        let vr = crate::grid_layout::volume_bar_rect(cw, ch, true);
        state.handle_click(vr.x + vr.w as i32 - 1, vr.y, cw, ch);
        assert_eq!(state.volume, 100);
    }

    // -- video expand/collapse --

    #[test]
    fn handle_click_expanded_collapses() {
        let mut state = state_with_catalog();
        state.tuned_channel = Some(0);
        state.video_expanded = true;

        // Click outside volume bar should collapse.
        let result = state.handle_click(10, 10, 800, 600);
        assert!(result.is_none());
        assert!(!state.video_expanded);
    }

    // -- rebuild_cached_schedule --

    #[test]
    fn rebuild_cached_schedule_out_of_bounds() {
        let mut state = default_state();
        // Should not panic for out-of-bounds index.
        state.rebuild_cached_schedule(100);
    }

    #[test]
    fn rebuild_cached_schedule_no_catalog() {
        let mut state = default_state();
        // No catalog at index 0 -> cached_schedule should remain None.
        state.rebuild_cached_schedule(0);
        assert!(state.cached_schedules[0].is_none());
    }

    // -- text_content with tuned channel --

    #[test]
    fn text_content_shows_tuned_marker() {
        let mut state = state_with_catalog();
        state.tuned_channel = Some(0);
        state.fetch_attempted = true;
        let lines = state.text_content();
        // The tuned channel should have a ">" marker.
        assert!(lines.iter().any(|l| l.contains('>')));
    }

    #[test]
    fn text_content_no_channels() {
        let config: ChannelConfig = toml::from_str("channel = []").unwrap();
        let state = TvGuideState::new(&config);
        let lines = state.text_content();
        assert!(lines.iter().any(|l| l.contains("No channels configured")));
    }

    // -- select_up / select_down edge cases --

    #[test]
    fn select_down_single_channel() {
        let toml = r#"
            [[channel]]
            number = 1
            call_sign = "ONE"
            name = "Only"
            genre = "test"
            [[channel.source]]
            item_id = "test"
        "#;
        let config = ChannelConfig::from_toml(toml).unwrap();
        let mut state = TvGuideState::new(&config);
        state.select_down();
        assert_eq!(state.selected_channel, 0);
    }

    // -- time_offset --

    #[test]
    fn scroll_left_right_returns_to_origin() {
        let mut state = default_state();
        assert_eq!(state.time_offset, 0);
        state.scroll_right();
        state.scroll_right();
        state.scroll_left();
        state.scroll_left();
        assert_eq!(state.time_offset, 0);
    }

    #[test]
    fn scroll_left_goes_negative() {
        let mut state = default_state();
        state.scroll_left();
        assert_eq!(state.time_offset, -1);
        state.scroll_left();
        assert_eq!(state.time_offset, -2);
    }

    // -- initial state --

    #[test]
    fn new_state_defaults() {
        let state = default_state();
        assert_eq!(state.volume, DEFAULT_VOLUME);
        assert!(!state.volume_changed);
        assert!(!state.video_expanded);
        assert!(state.preview_texture.is_none());
        assert!(state.download_status.is_none());
        assert!(!state.fetch_attempted);
        assert!(!state.fetch_in_progress);
        assert!(state.fetch_error.is_none());
        assert_eq!(state.time_offset, 0);
    }
}
