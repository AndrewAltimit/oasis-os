//! The Music Player: what plays, what plays next, and the conversation
//! with the audio host.
//!
//! The host ([`oasis_types::ipc::MediaRequest`] lines in, a status document
//! out) owns playback. The app hands it the play order as well, so the next
//! track starts when one ends even though this app only picks the first, and
//! follows whatever the host reports: a track it advanced to, or one started
//! with the `music` command.

use std::cell::Cell;

use oasis_app_core::file_viewer::{ListingKind, join_path, parent_dir, view_audio_file};
use oasis_types::ipc::{MediaRequest, RepeatMode};
use oasis_vfs::Vfs;

use crate::metadata::{self, TrackMeta};
use crate::{
    AUDIO_EXTENSIONS, BrowsingApp, MEDIA_POSITION_PATH, MEDIA_REQUEST_PATH, MEDIA_STATUS_PATH,
    files_in, image, music_ui,
};

/// Volume change of one key press or wheel step, in percent.
const VOLUME_STEP: i32 = 5;
/// How far `[` and `]` jump.
const SEEK_STEP_MS: i64 = 10_000;
/// How long position reports far from a requested position are taken to be
/// from before the jump.
const SEEK_SETTLE_MS: u32 = 1_000;

/// Playback state of the open track as the audio host reports it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Transport {
    /// Not loaded, finished, or the host plays something else.
    Stopped,
    Playing,
    Paused,
}

/// The control the pointer holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum MusicPress {
    /// The seek bar, at this position (ms). Releasing goes there.
    Seek(u64),
    Volume,
}

/// Settings and track of the last status report. The app takes a value over
/// when the report changes, so what the user just changed here is not undone
/// by a report from before.
#[derive(Debug, Default)]
struct Reported {
    path: Option<String>,
    volume: Option<u8>,
    repeat: Option<RepeatMode>,
    shuffle: Option<bool>,
}

/// Music Player state.
#[derive(Debug)]
pub(crate) struct Music {
    /// The open track. It stays open (and plays on) behind the listing.
    pub(crate) path: Option<String>,
    /// Its tags and duration, read once when it is opened.
    pub(crate) track: Option<TrackMeta>,
    pub(crate) size_bytes: Option<usize>,
    /// What the host does with it.
    pub(crate) transport: Transport,
    /// Host-reported `(position_ms, duration_ms)`; `None` while unknown.
    pub(crate) playback: Option<(u64, u64)>,
    pub(crate) repeat: RepeatMode,
    pub(crate) volume: u8,
    pub(crate) press: Option<MusicPress>,
    /// Width of the seek bar as last drawn (the time beside it varies).
    pub(crate) seek_bar_w: Cell<u32>,
    /// Requested position, and how long to wait for the host to get there.
    seek: Option<(u64, u32)>,
    /// Tracks played before the current one in shuffle mode, so "previous"
    /// retraces the shuffled order.
    history: Vec<String>,
    /// The play order the host was given.
    sent_queue: Vec<String>,
    reported: Reported,
}

impl Music {
    pub(crate) fn new() -> Self {
        Self {
            path: None,
            track: None,
            size_bytes: None,
            transport: Transport::Stopped,
            playback: None,
            repeat: RepeatMode::Off,
            volume: 80,
            press: None,
            seek_bar_w: Cell::new(0),
            seek: None,
            history: Vec::new(),
            sent_queue: Vec::new(),
            reported: Reported::default(),
        }
    }
}

impl BrowsingApp {
    fn post(&mut self, request: MediaRequest) {
        self.content
            .post_request(MEDIA_REQUEST_PATH, request.to_line());
    }

    /// Open a track and ask the host to play it.
    pub(crate) fn open_track(&mut self, vfs: &dyn Vfs, path: &str) {
        // Whatever the host still reports is what this replaces.
        self.music.reported.path = status_value(&read_text(vfs, MEDIA_STATUS_PATH), "Path: ");
        self.load_track(vfs, path);
        self.show_now_playing(vfs);
        self.post(MediaRequest::PlayFile(path.to_string()));
        self.send_queue(vfs);
    }

    /// Make `path` the current track (without asking for it to be played).
    fn load_track(&mut self, vfs: &dyn Vfs, path: &str) {
        // A track picked by hand becomes the playlist position.
        if let Some(i) = self.playlist.iter().position(|p| p == path) {
            self.playlist_index = i;
        }
        let data = vfs.read(path).unwrap_or_default();
        self.retire_image();
        self.decoded_image =
            oasis_app_core::id3::read_picture(&data).and_then(|picture| image::decode(&picture));
        self.music.track = Some(metadata::read(path, &data));
        self.music.size_bytes = Some(data.len());
        self.music.path = Some(path.to_string());
        self.music.transport = Transport::Stopped;
        self.music.playback = None;
        self.music.seek = None;
        self.music.press = None;
    }

    /// Show the current track full size.
    pub(crate) fn show_now_playing(&mut self, vfs: &dyn Vfs) {
        let Some(path) = self.music.path.clone() else {
            return;
        };
        self.content.lines = match vfs.read(&path) {
            Ok(data) => view_audio_file(&path, &data),
            Err(e) => vec![format!("Error reading file: {e}")],
        };
        self.content.viewing_file = Some(path);
        self.content.scroll = 0;
        self.content.cursor = 0;
        // The viewer's rows replace the listing (relisted on Cancel).
        self.entries.clear();
    }

    /// The tracks Next and Previous step through, and the host goes on with:
    /// the playlist, or the track's folder while that is empty.
    fn play_order(&self, vfs: &dyn Vfs) -> Vec<String> {
        if !self.playlist.is_empty() {
            let exists = |p: &&String| vfs.exists(p);
            return self.playlist.iter().filter(exists).cloned().collect();
        }
        let dir = match (&self.music.path, &self.content.browse_dir) {
            (Some(path), _) => parent_dir(path),
            (None, Some(dir)) => dir.clone(),
            (None, None) => return Vec::new(),
        };
        files_in(vfs, &dir, &AUDIO_EXTENSIONS)
            .iter()
            .map(|name| join_path(&dir, name))
            .collect()
    }

    /// Give the host the play order when it has another one.
    fn send_queue(&mut self, vfs: &dyn Vfs) {
        let mut queue = self.play_order(vfs);
        // Not expressible in a request line.
        queue.retain(|path| !path.contains(['\t', '\r', '\n']));
        if !queue.is_empty() && queue != self.music.sent_queue {
            self.music.sent_queue = queue.clone();
            self.post(MediaRequest::Queue(queue));
        }
    }

    /// Queue the selected file, or take it out of the playlist again.
    pub(crate) fn toggle_queued(&mut self, vfs: &dyn Vfs) {
        let Some((entry, dir)) = self.selected_entry() else {
            return;
        };
        if entry.kind != ListingKind::File {
            return;
        }
        let path = join_path(dir, &entry.name);
        if let Some(i) = self.playlist.iter().position(|p| *p == path) {
            self.playlist.remove(i);
            if i < self.playlist_index {
                self.playlist_index -= 1;
            }
        } else if vfs.exists(&path) {
            self.playlist.push(path);
        }
        let row = self.content.selected();
        if let Some(dir) = self.content.browse_dir.clone() {
            self.show_dir(vfs, &dir);
            self.content.select(row);
        }
        if self.music.path.is_some() {
            self.send_queue(vfs);
        }
    }

    /// Mark the queued files of the listing with their playlist position.
    pub(crate) fn mark_queued(&mut self) {
        let Some(dir) = self.content.browse_dir.as_deref() else {
            return;
        };
        for (line, entry) in self.content.lines.iter_mut().zip(&self.entries) {
            let Some(entry) = entry.as_ref().filter(|e| e.kind == ListingKind::File) else {
                continue;
            };
            let path = join_path(dir, &entry.name);
            if let Some(i) = self.playlist.iter().position(|p| *p == path) {
                line.push_str(&format!("  [{}]", i + 1));
            }
        }
    }

    /// Play the next (or previous) track of the play order, wrapping. With
    /// shuffle on, next is a random other track and previous retraces.
    pub(crate) fn step_track(&mut self, vfs: &dyn Vfs, forward: bool) {
        let order = self.play_order(vfs);
        let len = order.len();
        if len == 0 {
            return;
        }
        let current = order
            .iter()
            .position(|p| Some(p) == self.music.path.as_ref());
        let target = if self.shuffle && forward && len > 1 {
            // Uniform over the other tracks: never repeats the current one.
            // High LCG bits; the low ones cycle quickly.
            let current = current.unwrap_or(0);
            let pick = (self.rng.next_u32() >> 16) as usize % (len - 1);
            self.music.history.extend(self.music.path.clone());
            pick + usize::from(pick >= current)
        } else {
            let retraced = (self.shuffle && !forward)
                .then(|| self.music.history.pop())
                .flatten()
                .and_then(|prev| order.iter().position(|p| *p == prev));
            match (retraced, current, forward) {
                (Some(i), ..) => i,
                (None, Some(i), true) => (i + 1) % len,
                (None, Some(i), false) => (i + len - 1) % len,
                (None, None, true) => 0,
                (None, None, false) => len - 1,
            }
        };
        self.open_track(vfs, &order[target]);
    }

    /// Pause or resume the current track; start it over when it is not
    /// loaded (it finished, or another track plays).
    pub(crate) fn toggle_playback(&mut self) {
        let Some(path) = self.music.path.clone() else {
            return;
        };
        // The host confirms through the status file; showing the expected
        // state at once makes a quick second press do the opposite.
        let (request, expected) = match self.music.transport {
            Transport::Playing => (MediaRequest::Pause, Transport::Paused),
            Transport::Paused => (MediaRequest::Resume, Transport::Playing),
            Transport::Stopped => (MediaRequest::PlayFile(path), Transport::Playing),
        };
        self.post(request);
        self.music.transport = expected;
    }

    pub(crate) fn toggle_shuffle(&mut self) {
        self.set_shuffle(!self.shuffle);
        self.post(MediaRequest::Shuffle);
    }

    fn set_shuffle(&mut self, on: bool) {
        self.shuffle = on;
        self.music.history.clear();
    }

    /// Repeat: off, the play order, the track.
    pub(crate) fn cycle_repeat(&mut self) {
        self.music.repeat = match self.music.repeat {
            RepeatMode::Off => RepeatMode::All,
            RepeatMode::All => RepeatMode::One,
            RepeatMode::One => RepeatMode::Off,
        };
        self.post(MediaRequest::Repeat(self.music.repeat));
    }

    fn set_volume(&mut self, percent: i32) {
        let volume = percent.clamp(0, 100) as u8;
        if volume != self.music.volume {
            self.music.volume = volume;
            self.post(MediaRequest::Volume(volume));
        }
    }

    /// Turn the volume up or down by `steps`.
    pub(crate) fn step_volume(&mut self, steps: i32) {
        self.set_volume(i32::from(self.music.volume) + steps.saturating_mul(VOLUME_STEP));
    }

    /// Jump `steps` times ten seconds. Nothing while the length is unknown.
    pub(crate) fn step_position(&mut self, steps: i64) {
        if let Some((pos, dur)) = self.music.playback {
            let target = (pos as i64 + steps * SEEK_STEP_MS).clamp(0, dur as i64);
            self.seek_to(target as u64);
        }
    }

    fn seek_to(&mut self, ms: u64) {
        let Some((_, dur)) = self.music.playback else {
            return;
        };
        self.music.playback = Some((ms, dur));
        self.music.seek = Some((ms, SEEK_SETTLE_MS));
        self.post(MediaRequest::Seek(ms));
    }

    /// Press in the "now playing" screen.
    pub(crate) fn press_now_playing(&mut self, lx: i32, ly: i32, vfs: &dyn Vfs) {
        let (cw, ch) = self.content_size;
        if music_ui::on_seek_bar(ch, ly) && self.music.playback.is_some() {
            self.music.press = Some(MusicPress::Seek(0));
            self.drag_now_playing(lx);
            return;
        }
        match music_ui::transport_button_at(cw, ch, lx, ly) {
            Some(music_ui::TransportButton::Previous) => self.step_track(vfs, false),
            Some(music_ui::TransportButton::PlayPause) => self.toggle_playback(),
            Some(music_ui::TransportButton::Next) => self.step_track(vfs, true),
            Some(music_ui::TransportButton::Shuffle) => self.toggle_shuffle(),
            Some(music_ui::TransportButton::Repeat) => self.cycle_repeat(),
            Some(music_ui::TransportButton::Volume) => {
                self.music.press = Some(MusicPress::Volume);
                self.drag_now_playing(lx);
            },
            None => {},
        }
    }

    /// The pointer holds the seek or volume bar and is at `lx`.
    pub(crate) fn drag_now_playing(&mut self, lx: i32) -> bool {
        match self.music.press {
            Some(MusicPress::Volume) => {
                let before = self.music.volume;
                self.set_volume(music_ui::volume_at(self.content_size.0, lx));
                self.music.volume != before
            },
            Some(MusicPress::Seek(before)) => {
                let Some((_, dur)) = self.music.playback else {
                    return false;
                };
                let at = music_ui::seek_position_at(self.music.seek_bar_w.get(), dur, lx);
                self.music.press = Some(MusicPress::Seek(at));
                at != before
            },
            None => false,
        }
    }

    /// The pointer let go: a held seek bar jumps to where it is.
    pub(crate) fn release_now_playing(&mut self) -> bool {
        let press = self.music.press.take();
        if let Some(MusicPress::Seek(ms)) = press {
            self.seek_to(ms);
        }
        press.is_some()
    }

    /// Follow the host. Returns `true` when something on screen changed.
    pub(crate) fn poll_host(&mut self, dt_ms: u32, vfs: &dyn Vfs) -> bool {
        let status = read_text(vfs, MEDIA_STATUS_PATH);
        let changed = self.adopt_settings(&status);
        let switched = self.adopt_track(&status, vfs);

        let before = (self.music.transport, self.music.playback);
        self.music.transport = match &self.music.path {
            Some(path) => parse_transport(&status, path),
            None => Transport::Stopped,
        };
        self.poll_position(dt_ms, vfs);
        changed || switched || before != (self.music.transport, self.music.playback)
    }

    /// Take over volume, repeat and shuffle changed elsewhere.
    fn adopt_settings(&mut self, status: &str) -> bool {
        let value = |key: &str| status_value(status, key);
        let volume = value("Volume: ").and_then(|v| v.trim_end_matches('%').parse::<u8>().ok());
        let repeat = value("Repeat: ").and_then(|v| RepeatMode::parse(&v));
        let shuffle = value("Shuffle: ").map(|v| v == "on");
        let before = (self.music.volume, self.music.repeat, self.shuffle);
        if let Some(v) = news(&mut self.music.reported.volume, volume) {
            self.music.volume = v.min(100);
        }
        if let Some(mode) = news(&mut self.music.reported.repeat, repeat) {
            self.music.repeat = mode;
        }
        if let Some(on) = news(&mut self.music.reported.shuffle, shuffle)
            && on != self.shuffle
        {
            self.set_shuffle(on);
        }
        before != (self.music.volume, self.music.repeat, self.shuffle)
    }

    /// The host went on to another track, or something else started one.
    fn adopt_track(&mut self, status: &str, vfs: &dyn Vfs) -> bool {
        let path = status_value(status, "Path: ");
        let Some(path) = news(&mut self.music.reported.path, path) else {
            return false;
        };
        if self.music.path.as_deref() == Some(&path)
            || parse_transport(status, &path) == Transport::Stopped
            || !vfs.exists(&path)
        {
            return false;
        }
        self.load_track(vfs, &path);
        if self.content.viewing_file.is_some() {
            self.show_now_playing(vfs);
        }
        true
    }

    /// Take over the position reported for the current track. A missing
    /// report leaves it alone (a host may use
    /// [`set_playback`](Self::set_playback) instead).
    fn poll_position(&mut self, dt_ms: u32, vfs: &dyn Vfs) {
        let Some(path) = self.music.path.as_deref() else {
            self.music.playback = None;
            return;
        };
        let Ok(data) = vfs.read(MEDIA_POSITION_PATH) else {
            return;
        };
        let report = parse_position_report(&String::from_utf8_lossy(&data), path);
        if let (Some((target, left_ms)), Some((pos, _))) = (self.music.seek, report)
            && pos.abs_diff(target) > u64::from(SEEK_SETTLE_MS)
            && left_ms > dt_ms
        {
            self.music.seek = Some((target, left_ms - dt_ms));
            return;
        }
        self.music.seek = None;
        match report {
            Some((pos, dur)) => self.set_playback(pos, dur),
            None => self.music.playback = None,
        }
    }

    /// Host-reported `(position_ms, duration_ms)` for the open track, or
    /// `None` when no real position is known.
    pub fn playback(&self) -> Option<(u64, u64)> {
        self.music.playback
    }

    /// Record the host's playback position for the open track.
    ///
    /// A zero duration means "unknown" and clears the position. Hosts
    /// that hold the app directly can call this instead of the
    /// [`MEDIA_POSITION_PATH`] IPC file.
    pub fn set_playback(&mut self, position_ms: u64, duration_ms: u64) {
        self.music.playback =
            (duration_ms > 0).then_some((position_ms.min(duration_ms), duration_ms));
    }

    /// Track display info for the current music track.
    pub fn track_info(&self) -> (Option<&str>, Option<&str>, Option<usize>) {
        let track = self.music.track.as_ref();
        (
            track.map(|t| t.title.as_str()),
            track.and_then(|t| t.duration.as_deref()),
            self.music.size_bytes,
        )
    }

    /// Tagged artist and album of the current music track.
    pub fn track_credits(&self) -> (Option<&str>, Option<&str>) {
        let track = self.music.track.as_ref();
        (
            track.and_then(|t| t.artist.as_deref()),
            track.and_then(|t| t.album.as_deref()),
        )
    }

    /// Path of the current track, whether or not it is on screen.
    pub fn current_track(&self) -> Option<&str> {
        self.music.path.as_deref()
    }

    /// Volume in percent as shown (music mode).
    pub fn volume(&self) -> u8 {
        self.music.volume
    }

    /// Repeat mode as shown (music mode).
    pub fn repeat(&self) -> RepeatMode {
        self.music.repeat
    }
}

/// `new` when it is a value other than the `last` one, which it becomes.
fn news<T: Clone + PartialEq>(last: &mut Option<T>, new: Option<T>) -> Option<T> {
    if new.is_none() || new == *last {
        return None;
    }
    *last = new.clone();
    new
}

fn read_text(vfs: &dyn Vfs, path: &str) -> String {
    vfs.read(path)
        .map(|data| String::from_utf8_lossy(&data).into_owned())
        .unwrap_or_default()
}

/// Value of the line starting with `key` in a [`MEDIA_STATUS_PATH`] document.
fn status_value(status: &str, key: &str) -> Option<String> {
    status
        .lines()
        .find_map(|line| line.strip_prefix(key))
        .map(str::to_string)
}

/// State of the track `path` in a [`MEDIA_STATUS_PATH`] document.
fn parse_transport(status: &str, path: &str) -> Transport {
    if status_value(status, "Path: ").as_deref() != Some(path) {
        return Transport::Stopped;
    }
    match status_value(status, "State: ").as_deref() {
        Some("playing") => Transport::Playing,
        Some("paused") => Transport::Paused,
        _ => Transport::Stopped,
    }
}

/// Parse a [`MEDIA_POSITION_PATH`] report, returning
/// `(position_ms, duration_ms)` when it refers to `viewing` and the
/// duration is known (non-zero).
pub(crate) fn parse_position_report(report: &str, viewing: &str) -> Option<(u64, u64)> {
    let mut parts = report.trim().splitn(3, ' ');
    let pos = parts.next()?.parse::<u64>().ok()?;
    let dur = parts.next()?.parse::<u64>().ok()?;
    let path = parts.next()?;
    (path == viewing && dur > 0).then_some((pos, dur))
}
