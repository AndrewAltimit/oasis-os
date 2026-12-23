//! File-browsing app for Music Player and Photo Viewer.
//!
//! Both apps share the same behavior: start in a directory, allow navigation
//! into subdirectories, and open files for viewing. `BrowsingApp` implements
//! the `App` trait with this shared logic.

use std::cell::{Cell, RefCell};

use oasis_app_core::file_viewer::{
    ListingEntry, ListingKind, join_path, list_directory_entries, parent_dir, view_audio_file,
    view_generic_file, view_image_file,
};
use oasis_app_core::render::draw_content_windowed;
use oasis_app_core::{App, AppAction, AppRequest, ContentState};
use oasis_skin::SimpleRng;
use oasis_types::backend::TextureId;
use oasis_types::input::{Button, Key, Modifiers};
use oasis_vfs::Vfs;

use metadata::TrackMeta;

pub mod image;
mod metadata;
mod music_ui;
pub mod palette;
mod photo_ui;

/// File-browsing app implementing the `App` trait.
///
/// Used for Music Player, Photo Viewer, and any app that browses a
/// directory tree and views files.
#[derive(Debug)]
pub struct BrowsingApp {
    pub content: ContentState,
    /// Which viewer to use when opening files.
    viewer_mode: ViewerMode,
    /// Playlist queue (music mode): list of file paths.
    playlist: Vec<String>,
    /// Current index in the playlist.
    playlist_index: usize,
    /// Whether playlist plays in shuffle order.
    shuffle: bool,
    /// PRNG picking the next shuffled track. Also stepped once per
    /// `tick`, so the sequence depends on when the user skips.
    rng: SimpleRng,
    /// Playlist indices played before the current one in shuffle mode,
    /// so "previous" retraces the shuffled order.
    shuffle_history: Vec<usize>,
    /// Zoom level for photo viewer (1 = fit, 2 = 2x, etc.).
    zoom_level: u32,
    /// Offset of the zoomed image's centre from the image area's centre,
    /// in pixels, kept so that the image covers the area.
    pan: (i32, i32),
    /// Content size of the last laid out frame.
    content_size: (u32, u32),
    /// Size of the image area (the content above the footer) in that frame.
    photo_area: (u32, u32),
    /// The button held on a zoomed photo.
    photo_press: Option<PhotoPress>,
    /// Image rotation in degrees (0, 90, 180, 270).
    rotation: u16,
    /// Whether slideshow mode is active.
    slideshow: bool,
    /// Milliseconds the current slide has been shown (slideshow mode).
    slideshow_timer: u32,
    /// Decoded pixel buffer for the currently viewed image (photo mode).
    /// Populated by `open_file`; the backend owns the GPU texture, keyed
    /// by the viewed file path.
    decoded_image: Option<image::DecodedImage>,
    /// Cached backend texture handle for the currently viewed image.
    /// Uploaded lazily in `photo_ui::draw` on first frame after `open_file`
    /// and reused across subsequent frames so we don't churn a GPU upload
    /// per redraw.
    pub(crate) cached_photo_texture: Cell<Option<TextureId>>,
    /// Textures from previous images that need to be destroyed on the
    /// next `photo_ui::draw` call. A queue — not a single slot — so
    /// that `BrowsingApp::inherit_textures_from` can hand off multiple
    /// pending textures when a runner is swapped out by
    /// `launch_app_window_for_file`.
    pub(crate) stale_photo_textures: RefCell<Vec<TextureId>>,
    /// Tags and duration of the open track (music mode), read once when
    /// the file is opened.
    track: Option<TrackMeta>,
    track_size_bytes: Option<usize>,
    /// What the audio host does with the open track, from
    /// [`MEDIA_STATUS_PATH`].
    transport: Transport,
    /// Host-reported `(position_ms, duration_ms)` of the current track,
    /// read from [`MEDIA_POSITION_PATH`] in `tick`. `None` until the
    /// host reports a position for *this* file (the progress bar is
    /// hidden meanwhile).
    playback: Option<(u64, u64)>,
    /// Listing line hit by the previous click: clicking the same line
    /// again opens it (double-click without timing info, as in the File
    /// Manager).
    last_click_line: Option<usize>,
    /// The directory entry behind each listing row (`content.lines`), so
    /// a selected row is never parsed back out of its display text.
    entries: Vec<Option<ListingEntry>>,
}

/// Playback state of the open track as the audio host reports it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Transport {
    /// Not loaded, finished, or the host plays something else.
    Stopped,
    Playing,
    Paused,
}

/// How files should be viewed when opened.
#[derive(Debug, Clone, Copy)]
#[allow(dead_code)]
enum ViewerMode {
    Audio,
    Image,
    Generic,
}

impl BrowsingApp {
    /// Create a new browsing app starting at the given directory.
    fn new(
        title: &str,
        path: &str,
        start_dir: &str,
        not_found_msg: &str,
        viewer: ViewerMode,
        vfs: &dyn Vfs,
    ) -> Self {
        let mut content = ContentState::new(title, path);
        content.browse_dir = Some(start_dir.to_string());
        let mut entries = Vec::new();
        if vfs.exists(start_dir) {
            let listing = list_directory_entries(vfs, start_dir);
            content.lines = listing.lines;
            entries = listing.entries;
        } else {
            content.lines = vec![
                format!("({not_found_msg})"),
                String::new(),
                format!("Create {start_dir}/ and add files."),
            ];
        }
        Self {
            content,
            viewer_mode: viewer,
            playlist: Vec::new(),
            playlist_index: 0,
            shuffle: false,
            rng: SimpleRng::new(0x05A1_5EED),
            shuffle_history: Vec::new(),
            zoom_level: 1,
            pan: (0, 0),
            content_size: (0, 0),
            photo_area: (0, 0),
            photo_press: None,
            rotation: 0,
            slideshow: false,
            slideshow_timer: 0,
            decoded_image: None,
            cached_photo_texture: Cell::new(None),
            stale_photo_textures: RefCell::new(Vec::new()),
            track: None,
            track_size_bytes: None,
            transport: Transport::Stopped,
            playback: None,
            last_click_line: None,
            entries,
        }
    }

    /// Host-reported `(position_ms, duration_ms)` for the open track, or
    /// `None` when no real position is known.
    pub fn playback(&self) -> Option<(u64, u64)> {
        self.playback
    }

    /// Record the host's playback position for the open track.
    ///
    /// A zero duration means "unknown" and clears the position. Hosts
    /// that hold the app directly can call this instead of the
    /// [`MEDIA_POSITION_PATH`] IPC file.
    pub fn set_playback(&mut self, position_ms: u64, duration_ms: u64) {
        self.playback = (duration_ms > 0).then_some((position_ms.min(duration_ms), duration_ms));
    }

    /// Poll [`MEDIA_POSITION_PATH`] (`<position_ms> <duration_ms> <path>`)
    /// and adopt it when it refers to the open track. A missing report
    /// leaves the position untouched (a host may use
    /// [`set_playback`](Self::set_playback) instead); a report for a
    /// different file clears it. Returns `true` when the displayed
    /// position changed.
    fn poll_playback(&mut self, vfs: &dyn Vfs) -> bool {
        let before = self.playback;
        let Some(viewing) = self.content.viewing_file.as_deref() else {
            self.playback = None;
            return self.playback != before;
        };
        let Ok(data) = vfs.read(MEDIA_POSITION_PATH) else {
            return false;
        };
        match parse_position_report(&String::from_utf8_lossy(&data), viewing) {
            Some((pos, dur)) => self.set_playback(pos, dur),
            None => self.playback = None,
        }
        self.playback != before
    }

    /// Poll [`MEDIA_STATUS_PATH`] for the state of the open track. Returns
    /// `true` when it changed.
    fn poll_transport(&mut self, vfs: &dyn Vfs) -> bool {
        let before = self.transport;
        self.transport = match (&self.content.viewing_file, vfs.read(MEDIA_STATUS_PATH)) {
            (Some(viewing), Ok(status)) => {
                parse_transport(&String::from_utf8_lossy(&status), viewing)
            },
            _ => Transport::Stopped,
        };
        self.transport != before
    }

    /// Pause or resume the open track; start it over when it is not loaded
    /// (it finished, or another track plays).
    fn toggle_playback(&mut self) {
        let Some(path) = self.content.viewing_file.clone() else {
            return;
        };
        // The host confirms through the status file; showing the expected
        // state at once makes a quick second press do the opposite.
        let (request, expected) = match self.transport {
            Transport::Playing => ("pause".to_string(), Transport::Paused),
            Transport::Paused => ("resume".to_string(), Transport::Playing),
            Transport::Stopped => (format!("play_file {path}"), Transport::Playing),
        };
        self.content.post_request(MEDIA_REQUEST_PATH, request);
        self.transport = expected;
    }

    /// Decoded image for the currently viewed photo, if any.
    pub fn decoded_image(&self) -> Option<&image::DecodedImage> {
        self.decoded_image.as_ref()
    }

    /// Move any pending GPU textures from `other` into this app's
    /// stale queue so they get destroyed on the next render frame.
    /// Used by `launch_app_window_for_file` when it swaps in a new
    /// `BrowsingApp` for the same window slot — without this the old
    /// app's cached texture would leak in the backend's texture map.
    pub fn inherit_textures_from(&self, other: &BrowsingApp) {
        if let Some(t) = other.cached_photo_texture.take() {
            self.stale_photo_textures.borrow_mut().push(t);
        }
        let mut drained: Vec<TextureId> =
            other.stale_photo_textures.borrow_mut().drain(..).collect();
        self.stale_photo_textures.borrow_mut().append(&mut drained);
    }

    /// Track display info for the currently open music track.
    pub fn track_info(&self) -> (Option<&str>, Option<&str>, Option<usize>) {
        let track = self.track.as_ref();
        (
            track.map(|t| t.title.as_str()),
            track.and_then(|t| t.duration.as_deref()),
            self.track_size_bytes,
        )
    }

    /// Tagged artist and album of the currently open music track.
    pub fn track_credits(&self) -> (Option<&str>, Option<&str>) {
        let track = self.track.as_ref();
        (
            track.and_then(|t| t.artist.as_deref()),
            track.and_then(|t| t.album.as_deref()),
        )
    }

    /// Create the Music Player app.
    pub fn music_player(path: &str, vfs: &dyn Vfs) -> Self {
        Self::new(
            "Music Player",
            path,
            "/home/user/music",
            "Music directory not found",
            ViewerMode::Audio,
            vfs,
        )
    }

    /// Create the Photo Viewer app.
    pub fn photo_viewer(path: &str, vfs: &dyn Vfs) -> Self {
        Self::new(
            "Photo Viewer",
            path,
            "/home/user/photos",
            "Photos directory not found",
            ViewerMode::Image,
            vfs,
        )
    }

    /// Create the Music Player app, pre-opening `file_path` so the viewer
    /// starts in track-view mode. The app's browse directory is set to the
    /// parent of the file so Cancel returns the user to a useful listing.
    pub fn music_player_at(path: &str, file_path: &str, vfs: &dyn Vfs) -> Self {
        let mut app = Self::new(
            "Music Player",
            path,
            parent_dir(file_path).as_str(),
            "Music directory not found",
            ViewerMode::Audio,
            vfs,
        );
        app.open_file(vfs, file_path);
        app
    }

    /// Create the Photo Viewer app, pre-opening `file_path`.
    pub fn photo_viewer_at(path: &str, file_path: &str, vfs: &dyn Vfs) -> Self {
        let mut app = Self::new(
            "Photo Viewer",
            path,
            parent_dir(file_path).as_str(),
            "Photos directory not found",
            ViewerMode::Image,
            vfs,
        );
        app.open_file(vfs, file_path);
        app
    }

    /// List `dir` into the browser (cursor on the first row).
    fn show_dir(&mut self, vfs: &dyn Vfs, dir: &str) {
        let listing = list_directory_entries(vfs, dir);
        self.content.browse_dir = Some(dir.to_string());
        self.content.lines = listing.lines;
        self.entries = listing.entries;
        self.content.scroll = 0;
        self.content.cursor = 0;
    }

    /// The selected listing row's entry and the browse directory.
    fn selected_entry(&self) -> Option<(&ListingEntry, &str)> {
        let abs_idx = self.content.scroll + self.content.cursor;
        let entry = self.entries.get(abs_idx)?.as_ref()?;
        Some((entry, self.content.browse_dir.as_deref()?))
    }

    /// Enter the selected directory or open the selected file.
    fn enter_selected(&mut self, vfs: &dyn Vfs) {
        let Some((entry, dir)) = self.selected_entry() else {
            return;
        };
        let is_file = entry.kind == ListingKind::File;
        let target = match entry.kind {
            ListingKind::ParentDir => parent_dir(dir),
            _ => join_path(dir, &entry.name),
        };
        if is_file {
            self.open_file(vfs, &target);
        } else {
            self.show_dir(vfs, &target);
        }
    }

    /// Add the selected file to the playlist (music mode).
    fn add_to_playlist(&mut self, vfs: &dyn Vfs) {
        if !matches!(self.viewer_mode, ViewerMode::Audio) {
            return;
        }
        let Some((entry, dir)) = self.selected_entry() else {
            return;
        };
        if entry.kind != ListingKind::File {
            return;
        }
        let file_path = join_path(dir, &entry.name);
        if vfs.exists(&file_path) && !self.playlist.contains(&file_path) {
            self.playlist.push(file_path);
        }
    }

    /// Play the next track in the playlist (a random other track when
    /// shuffle is on), or in the folder while the playlist is empty.
    fn playlist_next(&mut self, vfs: &dyn Vfs) {
        let len = self.playlist.len();
        if len == 0 {
            self.open_sibling(vfs, &AUDIO_EXTENSIONS, true);
            return;
        }
        self.playlist_index = if self.shuffle && len > 1 {
            // Uniform over the other len-1 tracks: never repeats the
            // current one. High LCG bits; the low ones cycle quickly.
            let pick = (self.rng.next_u32() >> 16) as usize % (len - 1);
            let next = if pick >= self.playlist_index {
                pick + 1
            } else {
                pick
            };
            self.shuffle_history.push(self.playlist_index);
            next
        } else {
            (self.playlist_index + 1) % len
        };
        let path = self.playlist[self.playlist_index].clone();
        self.open_file(vfs, &path);
    }

    /// Play the previous track in the playlist (retracing the shuffled
    /// order when shuffle is on).
    fn playlist_prev(&mut self, vfs: &dyn Vfs) {
        if self.playlist.is_empty() {
            self.open_sibling(vfs, &AUDIO_EXTENSIONS, false);
            return;
        }
        if self.shuffle
            && let Some(prev) = self.shuffle_history.pop()
            && prev < self.playlist.len()
        {
            self.playlist_index = prev;
        } else if self.playlist_index == 0 {
            self.playlist_index = self.playlist.len() - 1;
        } else {
            self.playlist_index -= 1;
        }
        let path = self.playlist[self.playlist_index].clone();
        self.open_file(vfs, &path);
    }

    fn toggle_shuffle(&mut self) {
        self.shuffle = !self.shuffle;
        self.shuffle_history.clear();
    }

    /// Click in the "now playing" screen.
    fn click_transport(&mut self, lx: i32, ly: i32, vfs: &dyn Vfs) {
        let (cw, ch) = self.content_size;
        match music_ui::transport_button_at(cw, ch, lx, ly) {
            Some(music_ui::TransportButton::Previous) => self.playlist_prev(vfs),
            Some(music_ui::TransportButton::PlayPause) => self.toggle_playback(),
            Some(music_ui::TransportButton::Next) => self.playlist_next(vfs),
            Some(music_ui::TransportButton::Shuffle) => self.toggle_shuffle(),
            None => {},
        }
    }

    /// Click on the photo.
    fn click_photo(&mut self, lx: i32, ly: i32, vfs: &dyn Vfs) {
        let (aw, ah) = (self.photo_area.0 as i32, self.photo_area.1 as i32);
        if !(0..aw).contains(&lx) || !(0..ah).contains(&ly) {
            return;
        }
        let edge = aw / 6;
        if lx < edge || lx >= aw - edge {
            self.open_sibling(vfs, &IMAGE_EXTENSIONS, lx >= edge);
        } else {
            self.cycle_zoom((lx - aw / 2, ly - ah / 2));
        }
    }

    /// Get the current playlist.
    pub fn playlist(&self) -> &[String] {
        &self.playlist
    }

    /// Whether shuffle mode is on (music mode).
    pub fn shuffle(&self) -> bool {
        self.shuffle
    }

    /// Get the current zoom level (photo viewer).
    pub fn zoom_level(&self) -> u32 {
        self.zoom_level
    }

    /// Get the current rotation in degrees (photo viewer).
    pub fn rotation(&self) -> u16 {
        self.rotation
    }

    /// Whether slideshow is active (photo viewer).
    pub fn slideshow_active(&self) -> bool {
        self.slideshow
    }

    /// Offset of the zoomed image from the centre (photo viewer).
    pub fn pan(&self) -> (i32, i32) {
        self.pan
    }

    /// Cycle zoom level: 1 -> 2 -> 4 -> 1.
    fn cycle_zoom(&mut self, center: (i32, i32)) {
        let next = match self.zoom_level {
            1 => 2,
            2 => 4,
            _ => 1,
        };
        self.set_zoom(next, center);
    }

    /// Change the zoom level and bring the image point at `center` (an
    /// offset from the middle of the image area) to the middle.
    fn set_zoom(&mut self, zoom: u32, center: (i32, i32)) {
        let zoom = zoom.clamp(1, MAX_ZOOM);
        let scale = |pan: i32, at: i32| (pan - at) * zoom as i32 / self.zoom_level as i32;
        self.pan = (scale(self.pan.0, center.0), scale(self.pan.1, center.1));
        self.zoom_level = zoom;
        self.clamp_pan();
    }

    /// How far the image can be panned in each direction.
    fn pan_limit(&self) -> (i32, i32) {
        let Some(img) = self.decoded_image.as_ref() else {
            return (0, 0);
        };
        let (aw, ah) = self.photo_area;
        let (w, h) = photo_ui::zoomed_size(img, self.zoom_level, self.photo_area);
        (
            (w.saturating_sub(aw) / 2) as i32,
            (h.saturating_sub(ah) / 2) as i32,
        )
    }

    fn clamp_pan(&mut self) {
        let (mx, my) = self.pan_limit();
        self.pan = (self.pan.0.clamp(-mx, mx), self.pan.1.clamp(-my, my));
    }

    /// Move the view of a zoomed image a quarter of the area in direction
    /// `(dx, dy)`. Returns `false` when the image fits in that direction.
    fn pan_view(&mut self, dx: i32, dy: i32) -> bool {
        let limit = self.pan_limit();
        if (dx != 0 && limit.0 == 0) || (dy != 0 && limit.1 == 0) {
            return false;
        }
        self.pan.0 -= dx * (self.photo_area.0 / 4) as i32;
        self.pan.1 -= dy * (self.photo_area.1 / 4) as i32;
        self.clamp_pan();
        true
    }

    /// Left / Right in the photo viewer: look around a zoomed image, else
    /// go to the previous / next one.
    fn pan_or_navigate(&mut self, vfs: &dyn Vfs, dx: i32) {
        if !self.pan_view(dx, 0) {
            self.open_sibling(vfs, &IMAGE_EXTENSIONS, dx > 0);
        }
    }

    /// Rotate image 90 degrees clockwise: the decoded pixels are turned
    /// and the uploaded texture is retired, so the next frame shows it.
    fn rotate_cw(&mut self) {
        self.rotation = (self.rotation + 90) % 360;
        if let Some(img) = self.decoded_image.as_mut() {
            *img = image::rotate_cw(img);
            self.pan = (0, 0);
            if let Some(t) = self.cached_photo_texture.take() {
                self.stale_photo_textures.borrow_mut().push(t);
            }
        }
    }

    /// Open the next / previous file of the browsed folder whose name has
    /// one of `extensions`, wrapping.
    fn open_sibling(&mut self, vfs: &dyn Vfs, extensions: &[&str], forward: bool) {
        let Some(dir) = self.content.browse_dir.clone() else {
            return;
        };
        // Files only, matched on the real name: `notes.png.txt` and a
        // `.jpgs/` folder are not images.
        let files: Vec<String> = list_directory_entries(vfs, &dir)
            .entries
            .into_iter()
            .flatten()
            .filter(|e| {
                let name = e.name.to_lowercase();
                e.kind == ListingKind::File && extensions.iter().any(|ext| name.ends_with(ext))
            })
            .map(|e| e.name)
            .collect();
        if files.is_empty() {
            return;
        }
        let current_file = self.content.viewing_file.as_deref().unwrap_or("");
        let current_name = current_file.rsplit('/').next().unwrap_or("");
        let cur_idx = files
            .iter()
            .position(|name| name == current_name)
            .unwrap_or(0);
        let next_idx = if forward {
            (cur_idx + 1) % files.len()
        } else if cur_idx == 0 {
            files.len() - 1
        } else {
            cur_idx - 1
        };
        let next_path = join_path(&dir, &files[next_idx]);
        self.open_file(vfs, &next_path);
    }

    /// Open a file for viewing.
    fn open_file(&mut self, vfs: &dyn Vfs, path: &str) {
        if !vfs.exists(path) {
            return;
        }
        self.content.viewing_file = Some(path.to_string());
        self.content.scroll = 0;
        self.content.cursor = 0;
        // The viewer's rows replace the listing (relisted on Cancel).
        self.entries.clear();
        // A track opened by hand becomes the playlist position, so
        // Next / Previous step from it.
        if let Some(i) = self.playlist.iter().position(|p| p == path) {
            self.playlist_index = i;
        }
        self.photo_press = None;
        // Clear any previous view-specific state. A new image is decoded
        // upright, so its rotation starts over.
        self.decoded_image = None;
        self.rotation = 0;
        self.zoom_level = 1;
        self.pan = (0, 0);
        // Hand the previous texture to the render path so it can be
        // destroyed on the next frame; clear the active slot so the new
        // image is re-uploaded.
        if let Some(prev) = self.cached_photo_texture.take() {
            self.stale_photo_textures.borrow_mut().push(prev);
        }
        self.track = None;
        self.track_size_bytes = None;
        self.transport = Transport::Stopped;
        self.playback = None;

        let data = match vfs.read(path) {
            Ok(d) => d,
            Err(e) => {
                self.content.lines = vec![
                    format!("Error reading file: {e}"),
                    "Cancel=back".to_string(),
                ];
                return;
            },
        };

        self.content.lines = match self.viewer_mode {
            ViewerMode::Audio => view_audio_file(path, &data),
            ViewerMode::Image => view_image_file(path, &data),
            ViewerMode::Generic => view_generic_file(path, &data),
        };

        match self.viewer_mode {
            ViewerMode::Image => {
                self.decoded_image = image::decode(&data);
                if self.decoded_image.is_none() {
                    log::warn!(
                        "photo viewer: unsupported or unreadable image at {path} ({} bytes)",
                        data.len(),
                    );
                }
            },
            ViewerMode::Audio => {
                self.track = Some(metadata::read(path, &data));
                self.track_size_bytes = Some(data.len());
                // Ask the host audio subsystem to load + play the
                // track. Consumed by `oasis-app::media_controller`.
                self.content
                    .post_request(MEDIA_REQUEST_PATH, format!("play_file {path}"));
            },
            ViewerMode::Generic => {},
        }
    }
}

/// VFS IPC path the Music Player sends `play_file <path>` / `stop`
/// requests to (the shared audio request file; the grammar is
/// [`oasis_types::ipc::MediaRequest`]).
pub const MEDIA_REQUEST_PATH: &str = oasis_types::ipc::AUDIO_REQUEST_PATH;

/// VFS path where the audio host reports the Music Player track's real
/// playback position, as `<position_ms> <duration_ms> <path>` (the
/// values of `AudioBackend::position_ms` / `duration_ms`). The path
/// field lets the app ignore a stale report for a previous track.
pub const MEDIA_POSITION_PATH: &str = oasis_types::ipc::AUDIO_POSITION_PATH;

/// VFS path where the audio host publishes its state (the document
/// `music status` prints: `State: paused`, `Path: <file>`, ...).
pub const MEDIA_STATUS_PATH: &str = oasis_types::ipc::AUDIO_STATUS_PATH;

/// A press on a zoomed photo: moving drags the picture, releasing without
/// having moved is the click.
#[derive(Debug, Clone, Copy)]
struct PhotoPress {
    at: (i32, i32),
    /// [`BrowsingApp::pan`] when the button went down.
    pan: (i32, i32),
    dragged: bool,
}

/// Pointer travel (px) that turns a press into a drag.
const DRAG_SLOP: i32 = 3;

/// Files Left / Right step through in the Photo Viewer.
const IMAGE_EXTENSIONS: [&str; 5] = [".png", ".jpg", ".jpeg", ".bmp", ".gif"];
/// Files Left / Right step through in the Music Player without a playlist.
const AUDIO_EXTENSIONS: [&str; 5] = [".mp3", ".wav", ".ogg", ".flac", ".m4a"];

/// Largest photo zoom level.
const MAX_ZOOM: u32 = 4;

/// State of the track `viewing` in a [`MEDIA_STATUS_PATH`] document.
fn parse_transport(status: &str, viewing: &str) -> Transport {
    let value = |key: &str| status.lines().find_map(|line| line.strip_prefix(key));
    match value("State: ") {
        _ if value("Path: ") != Some(viewing) => Transport::Stopped,
        Some("playing") => Transport::Playing,
        Some("paused") => Transport::Paused,
        _ => Transport::Stopped,
    }
}

/// Parse a [`MEDIA_POSITION_PATH`] report, returning
/// `(position_ms, duration_ms)` when it refers to `viewing` and the
/// duration is known (non-zero).
fn parse_position_report(report: &str, viewing: &str) -> Option<(u64, u64)> {
    let mut parts = report.trim().splitn(3, ' ');
    let pos = parts.next()?.parse::<u64>().ok()?;
    let dur = parts.next()?.parse::<u64>().ok()?;
    let path = parts.next()?;
    (path == viewing && dur > 0).then_some((pos, dur))
}

/// How long each photo stays on screen in slideshow mode.
pub const SLIDESHOW_INTERVAL_MS: u32 = 5_000;

impl App for BrowsingApp {
    fn title(&self) -> &str {
        &self.content.title
    }
    fn path(&self) -> &str {
        &self.content.app_path
    }
    fn layout(&mut self, cw: u32, ch: u32, at: &oasis_skin::ActiveTheme) {
        self.content_size = (cw, ch);
        self.photo_area = (cw, ch.saturating_sub(photo_ui::footer_height(at)));
        self.clamp_pan();
        // The file listing uses the shared line renderer (and its click
        // hit-testing); the viewers lay themselves out while drawing.
        if self.content.viewing_file.is_none() {
            self.content.update_layout_windowed(ch, at);
        }
    }
    fn draw_windowed(
        &self,
        cx: i32,
        cy: i32,
        cw: u32,
        ch: u32,
        backend: &mut dyn oasis_types::backend::SdiBackend,
        at: &oasis_skin::ActiveTheme,
    ) -> oasis_types::error::Result<()> {
        // File listing: default content renderer.
        if self.content.viewing_file.is_none() {
            return draw_content_windowed(&self.content, cx, cy, cw, ch, backend, at);
        }
        match self.viewer_mode {
            ViewerMode::Image => photo_ui::draw(self, cx, cy, cw, ch, backend, at),
            ViewerMode::Audio => music_ui::draw(self, cx, cy, cw, ch, backend, at),
            ViewerMode::Generic => {
                draw_content_windowed(&self.content, cx, cy, cw, ch, backend, at)
            },
        }
    }
    fn release_resources(&mut self, backend: &mut dyn oasis_types::backend::SdiBackend) {
        // The photo texture (and any parked stale ones) would otherwise
        // stay in the backend's texture table after the window closes.
        if let Some(t) = self.cached_photo_texture.take() {
            let _ = backend.destroy_texture(t);
        }
        for t in self.stale_photo_textures.get_mut().drain(..) {
            let _ = backend.destroy_texture(t);
        }
    }
    fn drain_requests(&mut self, out: &mut Vec<AppRequest>) {
        out.append(&mut self.content.requests);
    }
    fn lines(&self) -> &[String] {
        &self.content.lines
    }

    /// Listing: a click selects an entry, a second click on it (a
    /// double-click) opens it like Confirm. Music: the transport buttons.
    /// Photo: the left / right edge goes to the previous / next image, the
    /// middle zooms in on the clicked point; a zoomed photo can be dragged.
    fn handle_click(&mut self, lx: i32, ly: i32, vfs: &dyn Vfs) -> AppAction {
        self.photo_press = None;
        if self.content.viewing_file.is_some() {
            match self.viewer_mode {
                ViewerMode::Audio => self.click_transport(lx, ly, vfs),
                // Zoomed in, wait: this may become a drag.
                ViewerMode::Image if self.zoom_level > 1 => {
                    self.photo_press = Some(PhotoPress {
                        at: (lx, ly),
                        pan: self.pan,
                        dragged: false,
                    });
                },
                ViewerMode::Image => self.click_photo(lx, ly, vfs),
                ViewerMode::Generic => {},
            }
            return AppAction::None;
        }
        if self.content.browse_dir.is_none() {
            return AppAction::None;
        }
        let Some(idx) = self.content.line_at(ly) else {
            return AppAction::None;
        };
        if self.last_click_line == Some(idx) && idx == self.content.scroll + self.content.cursor {
            self.last_click_line = None;
            self.enter_selected(vfs);
            return AppAction::None;
        }
        self.last_click_line = Some(idx);
        if idx >= self.content.scroll {
            self.content.cursor = idx - self.content.scroll;
        } else {
            self.content.scroll = idx;
            self.content.cursor = 0;
        }
        AppAction::None
    }

    /// Dragging a zoomed photo moves it.
    fn handle_drag(&mut self, lx: i32, ly: i32, _vfs: &dyn Vfs) -> bool {
        let Some(press) = &mut self.photo_press else {
            return false;
        };
        let (dx, dy) = (lx - press.at.0, ly - press.at.1);
        press.dragged |= dx.abs().max(dy.abs()) > DRAG_SLOP;
        if !press.dragged {
            return false;
        }
        let before = self.pan;
        self.pan = (press.pan.0 + dx, press.pan.1 + dy);
        self.clamp_pan();
        self.pan != before
    }

    fn handle_drag_end(&mut self, vfs: &dyn Vfs) -> bool {
        let Some(press) = self.photo_press.take() else {
            return false;
        };
        if press.dragged || self.content.viewing_file.is_none() {
            return false;
        }
        self.click_photo(press.at.0, press.at.1, vfs);
        true
    }

    /// The wheel zooms a photo and moves the listing selection.
    fn handle_scroll(&mut self, delta: i32, vfs: &dyn Vfs) -> bool {
        if delta == 0 {
            return false;
        }
        if self.content.viewing_file.is_some() {
            if !matches!(self.viewer_mode, ViewerMode::Image) {
                return false;
            }
            let before = self.zoom_level;
            self.set_zoom(if delta < 0 { before * 2 } else { before / 2 }, (0, 0));
            return self.zoom_level != before;
        }
        let button = if delta < 0 { Button::Up } else { Button::Down };
        for _ in 0..delta.unsigned_abs().min(oasis_app_core::MAX_WHEEL_STEPS) {
            self.handle_input(&button, vfs);
        }
        true
    }

    /// `+` / `-` / `0` zoom a photo in / out / to fit.
    fn handle_key(&mut self, key: &Key, mods: Modifiers, _vfs: &dyn Vfs) -> Option<AppAction> {
        if !matches!(self.viewer_mode, ViewerMode::Image)
            || self.content.viewing_file.is_none()
            || mods.ctrl()
            || mods.alt()
        {
            return None;
        }
        let zoom = match key {
            Key::Char('+' | '=') => self.zoom_level * 2,
            Key::Char('-') => self.zoom_level / 2,
            Key::Char('0') => 1,
            _ => return None,
        };
        self.set_zoom(zoom, (0, 0));
        Some(AppAction::None)
    }

    fn handle_input(&mut self, button: &Button, vfs: &dyn Vfs) -> AppAction {
        match button {
            Button::Cancel => {
                if self.content.viewing_file.is_some() {
                    // Stop audio if we were playing a track.
                    if matches!(self.viewer_mode, ViewerMode::Audio) {
                        self.content.post_request(MEDIA_REQUEST_PATH, "stop");
                    }
                    let viewed = self.content.viewing_file.take().unwrap_or_default();
                    self.slideshow = false;
                    self.zoom_level = 1;
                    self.pan = (0, 0);
                    self.rotation = 0;
                    if let Some(dir) = self.content.browse_dir.clone() {
                        self.show_dir(vfs, &dir);
                        // Back on the row of the file just viewed (which a
                        // slideshow / Left / Right may have moved on).
                        let name = viewed.rsplit('/').next().unwrap_or("");
                        let row = self.entries.iter().position(|e| {
                            e.as_ref()
                                .is_some_and(|e| e.kind == ListingKind::File && e.name == name)
                        });
                        if let Some(row) = row {
                            self.content.select(row);
                        }
                    }
                    AppAction::None
                } else {
                    AppAction::Exit
                }
            },
            Button::Up | Button::Down if self.content.viewing_file.is_some() => {
                self.pan_view(0, if *button == Button::Up { -1 } else { 1 });
                AppAction::None
            },
            Button::Up => {
                self.content.navigate_up();
                AppAction::None
            },
            Button::Down => {
                self.content.navigate_down();
                AppAction::None
            },
            Button::Confirm => {
                if self.content.viewing_file.is_none() {
                    if self.content.browse_dir.is_some() {
                        self.enter_selected(vfs);
                    }
                } else {
                    match self.viewer_mode {
                        ViewerMode::Audio => self.toggle_playback(),
                        ViewerMode::Image => self.cycle_zoom((0, 0)),
                        ViewerMode::Generic => {},
                    }
                }
                AppAction::None
            },
            // Music mode: Triangle adds to playlist from listing.
            Button::Triangle if matches!(self.viewer_mode, ViewerMode::Audio) => {
                if self.content.viewing_file.is_none() {
                    self.add_to_playlist(vfs);
                }
                AppAction::None
            },
            // Music mode: L/R for prev/next track in playlist.
            Button::Left
                if matches!(self.viewer_mode, ViewerMode::Audio)
                    && self.content.viewing_file.is_some() =>
            {
                self.playlist_prev(vfs);
                AppAction::None
            },
            Button::Right
                if matches!(self.viewer_mode, ViewerMode::Audio)
                    && self.content.viewing_file.is_some() =>
            {
                self.playlist_next(vfs);
                AppAction::None
            },
            // Music mode: Select toggles shuffle.
            Button::Select if matches!(self.viewer_mode, ViewerMode::Audio) => {
                self.toggle_shuffle();
                AppAction::None
            },
            // Photo mode: Square rotates, Triangle zooms, L/R browse (or pan
            // when zoomed in), Start toggles the slideshow.
            Button::Square if matches!(self.viewer_mode, ViewerMode::Image) => {
                if self.content.viewing_file.is_some() {
                    self.rotate_cw();
                }
                AppAction::None
            },
            Button::Left
                if matches!(self.viewer_mode, ViewerMode::Image)
                    && self.content.viewing_file.is_some() =>
            {
                self.pan_or_navigate(vfs, -1);
                AppAction::None
            },
            Button::Right
                if matches!(self.viewer_mode, ViewerMode::Image)
                    && self.content.viewing_file.is_some() =>
            {
                self.pan_or_navigate(vfs, 1);
                AppAction::None
            },
            Button::Triangle
                if matches!(self.viewer_mode, ViewerMode::Image)
                    && self.content.viewing_file.is_some() =>
            {
                self.cycle_zoom((0, 0));
                AppAction::None
            },
            Button::Start if matches!(self.viewer_mode, ViewerMode::Image) => {
                if self.content.viewing_file.is_some() {
                    self.slideshow = !self.slideshow;
                    self.slideshow_timer = 0;
                }
                AppAction::None
            },
            _ => AppAction::None,
        }
    }

    fn tick(&mut self, dt_ms: u32, vfs: &dyn Vfs) -> bool {
        // Mix frame timing into the shuffle sequence.
        self.rng.next_u32();

        if matches!(self.viewer_mode, ViewerMode::Audio) {
            let moved = self.poll_playback(vfs);
            return self.poll_transport(vfs) || moved;
        }

        if !self.slideshow
            || !matches!(self.viewer_mode, ViewerMode::Image)
            || self.content.viewing_file.is_none()
        {
            return false;
        }
        self.slideshow_timer = self.slideshow_timer.saturating_add(dt_ms);
        if self.slideshow_timer < SLIDESHOW_INTERVAL_MS {
            return false;
        }
        // Restart the interval rather than carrying the remainder: after
        // a long stall this advances one slide, not a burst of them.
        self.slideshow_timer = 0;
        self.open_sibling(vfs, &IMAGE_EXTENSIONS, true);
        true
    }

    fn browse_dir(&self) -> Option<&str> {
        self.content.browse_dir.as_deref()
    }

    fn viewing_file(&self) -> Option<&str> {
        self.content.viewing_file.as_deref()
    }
}

#[cfg(test)]
mod tests;
