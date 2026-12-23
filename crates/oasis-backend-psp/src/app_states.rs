//! Per-app mutable state structs.
//!
//! Collects the scattered `let mut` state variables for each app into
//! organized structs so the main loop is cleaner.

use oasis_app_games::{GamesApp, HIGH_SCORES_PATH};
use oasis_backend_psp::{AudioHandle, Button, FileEntry, SdiBackend, TextureId};
use oasis_core::active_theme::ActiveTheme;
use oasis_core::apps::{AppAction, AppRunner};
use oasis_core::vfs::{MemoryVfs, Vfs};

// ---------------------------------------------------------------------------
// Terminal
// ---------------------------------------------------------------------------

pub(crate) struct TerminalState {
    pub(crate) lines: Vec<String>,
    pub(crate) input: String,
    /// Scroll offset: 0 means "show latest lines" (auto-scroll).
    /// Positive values scroll back into history.
    pub(crate) scroll: usize,
}

impl TerminalState {
    pub(crate) fn new(initial_lines: Vec<String>) -> Self {
        Self {
            lines: initial_lines,
            input: String::new(),
            scroll: 0,
        }
    }
}

// ---------------------------------------------------------------------------
// File Manager (dual-panel)
// ---------------------------------------------------------------------------

/// State for one panel of the dual-panel file manager.
pub(crate) struct FmPanel {
    pub(crate) path: String,
    pub(crate) entries: Vec<FileEntry>,
    pub(crate) selected: usize,
    pub(crate) scroll: usize,
    pub(crate) loaded: bool,
}

impl FmPanel {
    pub(crate) fn new(path: &str) -> Self {
        Self {
            path: String::from(path),
            entries: Vec::new(),
            selected: 0,
            scroll: 0,
            loaded: false,
        }
    }
}

pub(crate) struct FileManagerState {
    pub(crate) left: FmPanel,
    pub(crate) right: FmPanel,
    /// 0 = left panel, 1 = right panel.
    pub(crate) active_panel: usize,
    /// UMD drive activated flag.
    pub(crate) umd_activated: bool,
}

impl FileManagerState {
    pub(crate) fn new() -> Self {
        Self {
            left: FmPanel::new("ms0:/"),
            right: FmPanel::new("ms0:/"),
            active_panel: 0,
            umd_activated: false,
        }
    }

    /// Get mutable references to the active panel's fields.
    pub(crate) fn active_panel_mut(&mut self) -> &mut FmPanel {
        if self.active_panel == 0 {
            &mut self.left
        } else {
            &mut self.right
        }
    }

    /// Get a reference to the active panel.
    pub(crate) fn active_panel_ref(&self) -> &FmPanel {
        if self.active_panel == 0 {
            &self.left
        } else {
            &self.right
        }
    }
}

// ---------------------------------------------------------------------------
// Photo Viewer
// ---------------------------------------------------------------------------

pub(crate) struct PhotoViewerState {
    pub(crate) path: String,
    pub(crate) entries: Vec<FileEntry>,
    pub(crate) selected: usize,
    pub(crate) scroll: usize,
    pub(crate) loaded: bool,
    pub(crate) viewing: bool,
    pub(crate) loading: bool,
    pub(crate) tex: Option<TextureId>,
    pub(crate) img_w: u32,
    pub(crate) img_h: u32,
}

impl PhotoViewerState {
    pub(crate) fn new() -> Self {
        Self {
            path: String::from("ms0:/"),
            entries: Vec::new(),
            selected: 0,
            scroll: 0,
            loaded: false,
            viewing: false,
            loading: false,
            tex: None,
            img_w: 0,
            img_h: 0,
        }
    }
}

// ---------------------------------------------------------------------------
// Music Player
// ---------------------------------------------------------------------------

pub(crate) struct MusicPlayerState {
    pub(crate) path: String,
    pub(crate) entries: Vec<FileEntry>,
    pub(crate) selected: usize,
    pub(crate) scroll: usize,
    pub(crate) loaded: bool,
    pub(crate) file_name: String,
    /// The songs being played through (full paths) and the current one.
    queue: Vec<String>,
    queue_pos: usize,
}

impl MusicPlayerState {
    pub(crate) fn new() -> Self {
        Self {
            path: String::from("ms0:/"),
            entries: Vec::new(),
            selected: 0,
            scroll: 0,
            loaded: false,
            file_name: String::new(),
            queue: Vec::new(),
            queue_pos: 0,
        }
    }

    /// Play the selected song, then the ones after it in the list.
    pub(crate) fn play_selected(&mut self, audio: &AudioHandle) {
        let Some(selected) = self.entries.get(self.selected) else {
            return;
        };
        let name = selected.name.clone();
        let sep = if self.path.ends_with('/') { "" } else { "/" };
        self.queue = self
            .entries
            .iter()
            .filter(|e| !e.is_dir)
            .map(|e| format!("{}{sep}{}", self.path, e.name))
            .collect();
        self.queue_pos = self
            .entries
            .iter()
            .filter(|e| !e.is_dir)
            .position(|e| e.name == name)
            .unwrap_or(0);
        self.play_current(audio);
    }

    /// Play one file by path.
    pub(crate) fn play_path(&mut self, path: &str, audio: &AudioHandle) {
        self.queue = vec![path.to_string()];
        self.queue_pos = 0;
        self.play_current(audio);
    }

    /// Go on to the next song. `false` (and nothing changes) after the last.
    pub(crate) fn play_next(&mut self, audio: &AudioHandle) -> bool {
        if self.queue_pos + 1 >= self.queue.len() {
            return false;
        }
        self.queue_pos += 1;
        self.play_current(audio);
        true
    }

    /// Back to the start of the song or, within its first seconds, to the
    /// song before it.
    pub(crate) fn play_previous(&mut self, audio: &AudioHandle) {
        const RESTART_AFTER_MS: u64 = 3_000;
        if audio.position_ms() < RESTART_AFTER_MS {
            self.queue_pos = self.queue_pos.saturating_sub(1);
        }
        self.play_current(audio);
    }

    /// "2 / 14": place of the current song in the queue.
    pub(crate) fn queue_label(&self) -> String {
        format!("{} / {}", self.queue_pos + 1, self.queue.len().max(1))
    }

    fn play_current(&mut self, audio: &AudioHandle) {
        let Some(path) = self.queue.get(self.queue_pos) else {
            return;
        };
        self.file_name = path.rsplit('/').next().unwrap_or(path).to_string();
        oasis_backend_psp::vlog_force(&format!("[MUSIC] {}: {path}", self.queue_label()));
        audio.play_file(path.clone());
    }
}

// ---------------------------------------------------------------------------
// Games
// ---------------------------------------------------------------------------

/// The shared Games app, hosted fullscreen.
pub(crate) struct GamesState {
    /// Created when the app is first opened.
    runner: Option<AppRunner>,
    /// Holds the high-score file the app reads and writes; mirrored to
    /// [`GAMES_SCORES_PATH`].
    vfs: MemoryVfs,
    saved_scores: Vec<u8>,
    /// How long the D-pad direction held now has been down.
    held: Option<(Button, u32)>,
}

/// Where the high scores live on the Memory Stick.
const GAMES_SCORES_PATH: &str = "ms0:/PSP/GAME/OASISOS/games.toml";
/// D-pad auto-repeat: delay and interval (ms).
const REPEAT_DELAY_MS: u32 = 250;
const REPEAT_EVERY_MS: u32 = 70;

impl GamesState {
    pub(crate) fn new() -> Self {
        Self {
            runner: None,
            vfs: MemoryVfs::new(),
            saved_scores: Vec::new(),
            held: None,
        }
    }

    /// Create the app if this is the first time it is opened.
    pub(crate) fn open(&mut self) {
        if self.runner.is_some() {
            return;
        }
        let _ = self.vfs.mkdir("/home");
        let _ = self.vfs.mkdir("/home/user");
        if let Ok(scores) = psp::io::read_to_vec(GAMES_SCORES_PATH) {
            let _ = self.vfs.write(HIGH_SCORES_PATH, &scores);
            self.saved_scores = scores;
        }
        // SAFETY: argument-less clock read.
        let seed = unsafe { psp::sys::sceKernelGetSystemTimeWide() } as u64;
        let app = GamesApp::with_seed("/apps/games", seed);
        self.runner = Some(AppRunner::from_delegate(Box::new(app)));
    }

    /// Hand a button to the app. `true` when it wants to close.
    pub(crate) fn press(&mut self, button: Button) -> bool {
        let Some(runner) = self.runner.as_mut() else {
            return true;
        };
        self.held = matches!(
            button,
            Button::Up | Button::Down | Button::Left | Button::Right
        )
        .then_some((button, 0));
        let exit = matches!(runner.handle_input(&button, &self.vfs), AppAction::Exit);
        self.save_scores();
        exit
    }

    pub(crate) fn release(&mut self, button: Button) {
        if self.held.is_some_and(|(b, _)| b == button) {
            self.held = None;
        }
    }

    /// Advance the game, repeating a held direction.
    pub(crate) fn tick(&mut self, dt_ms: u32) {
        let Some(runner) = self.runner.as_mut() else {
            return;
        };
        if let Some((button, ms)) = &mut self.held {
            *ms += dt_ms;
            if *ms >= REPEAT_DELAY_MS + REPEAT_EVERY_MS {
                *ms -= REPEAT_EVERY_MS;
                runner.handle_input(button, &self.vfs);
            }
        }
        runner.tick(dt_ms, &self.vfs);
        self.save_scores();
    }

    /// Stop repeating (the app is no longer in front).
    pub(crate) fn release_all(&mut self) {
        self.held = None;
    }

    pub(crate) fn draw(
        &mut self,
        (x, y, w, h): (i32, i32, u32, u32),
        backend: &mut dyn SdiBackend,
        at: &ActiveTheme,
    ) -> oasis_backend_psp::OasisResult<()> {
        match &mut self.runner {
            Some(runner) => runner.draw_windowed(x, y, w, h, backend, at),
            None => Ok(()),
        }
    }

    fn save_scores(&mut self) {
        if let Some(runner) = self.runner.as_mut() {
            runner.apply_vfs_ops(&mut self.vfs);
        }
        let Ok(scores) = self.vfs.read(HIGH_SCORES_PATH) else {
            return;
        };
        if scores != self.saved_scores {
            if let Err(e) = psp::io::write_bytes(GAMES_SCORES_PATH, &scores) {
                oasis_backend_psp::vlog_force(&format!("[GAMES] scores not saved: {e:?}"));
            }
            self.saved_scores = scores;
        }
    }
}

// ---------------------------------------------------------------------------
// Browser (full oasis-browser engine)
// ---------------------------------------------------------------------------

pub(crate) struct BrowserState {
    /// Full browser engine widget -- lazily initialized to save RAM.
    /// Only allocated when the user first opens the browser.
    pub(crate) widget: Option<oasis_browser::BrowserWidget>,
    /// Minimal VFS for the browser (PSP has no oasis-vfs on disk).
    pub(crate) vfs: oasis_core::vfs::MemoryVfs,
    /// Status message for the SDI fallback display.
    pub(crate) status_msg: String,
    /// Whether the browser is currently loading (for loading indicator).
    pub(crate) loading: bool,
    /// Cached wrapped error lines to avoid per-frame allocation.
    pub(crate) cached_error_lines: Vec<String>,
    /// The raw error message that produced `cached_error_lines`.
    pub(crate) cached_error_msg: String,
}

impl BrowserState {
    pub(crate) fn new() -> Self {
        Self {
            widget: None,
            vfs: oasis_core::vfs::MemoryVfs::new(),
            status_msg: String::from("Press [] to enter URL, X to navigate"),
            loading: false,
            cached_error_lines: Vec::new(),
            cached_error_msg: String::new(),
        }
    }

    /// Ensure the BrowserWidget is initialized. Returns a mutable ref.
    pub(crate) fn ensure_widget(&mut self) -> &mut oasis_browser::BrowserWidget {
        if self.widget.is_none() {
            use oasis_browser::BrowserConfig;
            use oasis_browser::config::BrowserFeatures;

            let config = BrowserConfig {
                default_font_size: 8.0,
                max_image_dimension: 256, // PSP VRAM constraint
                url_bar_height: 14,
                status_bar_height: 10,
                smooth_scroll: false,
                features: BrowserFeatures {
                    enabled: true,
                    native_engine: true,
                    gemini: false,
                    reader_mode: true,
                    sandbox_only: false,
                    home_url: "https://info.cern.ch".to_string(),
                    max_cache_mb: 1, // PSP RAM budget -- keep small
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut widget = oasis_browser::BrowserWidget::new(config);
            widget.set_window(0, 14, 480, 244);
            // Attach TLS provider for HTTPS.
            widget.set_tls_provider(Box::new(oasis_backend_psp::PspTlsProvider::new()));
            // Diagnostic log hook → on-disk eboot.log so remote
            // testing can capture where a synchronous navigate_vfs is
            // spending its time. The hook fires on entry/exit of the
            // network fetch, response processing, and each image
            // fetch in the PSP synchronous batch loop.
            widget.set_diag_log(Box::new(|msg: &str| {
                oasis_backend_psp::vlog_force(msg);
            }));
            self.widget = Some(widget);
        }
        self.widget.as_mut().expect("just initialized above")
    }

    /// Get the current URL for display.
    pub(crate) fn url(&self) -> &str {
        self.widget
            .as_ref()
            .and_then(|w| w.current_url())
            .unwrap_or("https://info.cern.ch")
    }
}

// ---------------------------------------------------------------------------
// Radio
// ---------------------------------------------------------------------------

use crate::types::RadioStatus;

pub(crate) struct RadioState {
    pub(crate) selected: usize,
    pub(crate) scroll: usize,
    pub(crate) status: RadioStatus,
    pub(crate) station_name: String,
    pub(crate) now_playing: String,
    pub(crate) error_msg: String,
}

impl RadioState {
    pub(crate) fn new() -> Self {
        Self {
            selected: 0,
            scroll: 0,
            status: RadioStatus::Stopped,
            station_name: String::new(),
            now_playing: String::new(),
            error_msg: String::new(),
        }
    }
}

// ---------------------------------------------------------------------------
// Settings
// ---------------------------------------------------------------------------

/// Settings app: theme picker. Resolution is fixed at 480x272 on PSP, so
/// only theme switching is exposed.
pub(crate) struct SettingsState {
    /// Index into `PspSkinPreset::ALL`.
    pub(crate) selected: usize,
    /// Top row offset for scrolling.
    pub(crate) scroll: usize,
}

impl SettingsState {
    pub(crate) fn new() -> Self {
        Self {
            selected: 0,
            scroll: 0,
        }
    }
}

// ---------------------------------------------------------------------------
// TV Guide
// ---------------------------------------------------------------------------

pub(crate) struct TvGuideState {
    pub(crate) channels: Vec<oasis_app_tv_guide::Channel>,
    pub(crate) catalogs: Vec<Option<oasis_app_tv_guide::ChannelCatalog>>,
    pub(crate) selected: usize,
    pub(crate) scroll: usize,
    pub(crate) tuned: Option<usize>,
    pub(crate) downloading: bool,
    pub(crate) download_progress: f32,
    pub(crate) preview_tex: Option<TextureId>,
    pub(crate) error_msg: String,
    pub(crate) now_playing: String,
}

impl TvGuideState {
    pub(crate) fn new() -> Self {
        Self {
            channels: Vec::new(),
            catalogs: Vec::new(),
            selected: 0,
            scroll: 0,
            tuned: None,
            downloading: false,
            download_progress: 0.0,
            preview_tex: None,
            error_msg: String::new(),
            now_playing: String::new(),
        }
    }
}
