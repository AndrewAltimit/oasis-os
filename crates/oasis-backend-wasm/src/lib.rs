//! WebAssembly backend for OASIS_OS.
//!
//! Renders to an HTML `<canvas>` element using the Canvas 2D API,
//! maps DOM events to `InputEvent`, and plays audio through HTML `<audio>` elements.
//!
//! # Feature flags
//!
//! - `wasm-youtube` (default) — the YouTube search / embed app
//!   (`oasis-apps/video-embed`).

mod app_requests;
pub mod archive;
pub mod audio;
mod batch;
mod chrome;
mod clip;
mod device;
pub mod font;
mod frame;
mod glyphs;
mod gradients;
pub mod iframe;
pub mod input;
pub mod network;
mod persist;
pub mod platform;
pub mod renderer;
pub mod shader_bridge;
mod shapes;
mod skin_assets;
mod textures;
pub mod tv_catalog;
pub mod video;
#[cfg(feature = "wasm-youtube")]
pub mod youtube;

mod clipboard;
mod input_dispatch;
mod media;
mod settings_ipc;
mod vfs_content;

use wasm_bindgen::prelude::*;
use web_sys::HtmlCanvasElement;

use oasis_apps::TvGuideRunnerExt as _;
use oasis_core::active_theme::ActiveTheme;
use oasis_core::apps::content_scale::content_size;
use oasis_core::apps::{AppAction, AppRegistry, AppRunner, default_window_size, window_id};
use oasis_core::backend::{AudioBackend, Color, InputBackend, SdiCore, TextureId};
use oasis_core::bottombar::{BottomBar, DockMedia, MediaTab};
use oasis_core::browser::{BrowserConfig, BrowserWidget};
use oasis_core::cursor::{self, CursorState};
use oasis_core::dashboard::{AppEntry, DashboardConfig, DashboardState, discover_apps_themed};
use oasis_core::i18n::Locale;
use oasis_core::input::InputEvent;
use oasis_core::media_page;
use oasis_core::mode::Mode;
use oasis_core::osk::OskState;
use oasis_core::popup::PopupList;
use oasis_core::sdi::SdiRegistry;
use oasis_core::settings::{self, SettingsStore, UserPrefs};
use oasis_core::shell_chrome;
use oasis_core::skin::Skin;
use oasis_core::startmenu::{StartMenuAction, StartMenuState};
use oasis_core::statusbar::StatusBar;
use oasis_core::terminal::{
    CommandOutput, CommandRegistry, Environment, ShellSession, error_text,
    register_browser_commands, register_builtins,
};
use oasis_core::terminal_sdi;
use oasis_core::toast::{ToastLevel, ToastManager};
use oasis_core::transition::{self, TransitionState};
use oasis_core::vfs::{MemoryVfs, Vfs};
use oasis_core::window_switcher::WindowSwitcher;
use oasis_core::wm::manager::WindowManager;
use oasis_core::wm::window::{WindowConfig, WindowType};

use audio::WasmAudioBackend;
use iframe::IframeOverlay;
use input::WasmInputBackend;
use network::WasmNetworkBackend;
use platform::WasmPlatform;
use renderer::WasmBackend;

// ---------------------------------------------------------------------------
// Console logging for WASM
// ---------------------------------------------------------------------------

#[wasm_bindgen]
extern "C" {
    #[wasm_bindgen(js_namespace = console)]
    fn log(s: &str);
}

macro_rules! console_log {
    ($($t:tt)*) => (log(&format!($($t)*)))
}

// After console_log!, which the tick phases use.
mod tick;

/// Maximum consecutive radio failures before we stop the auto-advance
/// loop until the user manually picks a station again. Three is enough
/// to ride out a transient network blip but small enough that a
/// genuinely broken station (decoder mismatch, dead collection) doesn't
/// flood archive.org with catalog/files API hits.
const RADIO_FAILURE_LIMIT: u32 = 3;

/// Skin of a first visit without `?skin=` (the page's picker, in
/// `site/js/demo.js`, shows whatever the shell reports).
const DEFAULT_SKIN: &str = "xp";

/// Frames between two looks at whether there is something to save (~2 s).
const SAVE_INTERVAL_FRAMES: u64 = 120;

/// The languages the user's browser asks pages for, the favourite first.
fn browser_languages() -> Vec<String> {
    let languages = web_sys::window().map(|w| w.navigator().languages());
    let languages = languages.iter().flat_map(js_sys::Array::iter);
    languages.filter_map(|tag| tag.as_string()).collect()
}

/// Dashboard tiles: the apps installed under `/apps`, plus the YouTube
/// Video Embed app (feature `wasm-youtube`), which has no directory there.
fn dashboard_apps(vfs: &MemoryVfs, apps: &AppRegistry, at: &ActiveTheme) -> Vec<AppEntry> {
    #[allow(unused_mut)]
    let mut tiles =
        discover_apps_themed(vfs, "/apps", None, &at.icon.fallback_colors).unwrap_or_default();
    #[cfg(feature = "wasm-youtube")]
    if let Some(reg) = apps.get(oasis_apps::titles::VIDEO_EMBED) {
        tiles.push(reg.to_app_entry());
    }
    #[cfg(not(feature = "wasm-youtube"))]
    let _ = apps;
    tiles
}

// ---------------------------------------------------------------------------
// OasisWasm -- the wasm-bindgen entry point
// ---------------------------------------------------------------------------

/// OASIS_OS instance for the browser.
///
/// Create with `OasisWasm::new("canvas_id")`, then call `tick()` from
/// `requestAnimationFrame`.
#[wasm_bindgen]
pub struct OasisWasm {
    backend: WasmBackend,
    input: WasmInputBackend,
    audio: WasmAudioBackend,
    #[allow(dead_code)]
    network: WasmNetworkBackend,
    sdi: SdiRegistry,
    cmd_reg: CommandRegistry,
    vfs: MemoryVfs,
    platform: WasmPlatform,
    /// Preferences and icon positions (`/system/settings.toml`).
    settings: SettingsStore,
    /// Saves the user's files and settings in the browser.
    persist: persist::Persistence,
    skin: Skin,
    active_theme: ActiveTheme,
    browser_config: BrowserConfig,
    dashboard: DashboardState,
    status_bar: StatusBar,
    bottom_bar: BottomBar,
    taskbar: oasis_core::taskbar::Taskbar,
    /// The open pop-up list: the windows, or a right-click menu.
    popup: Option<PopupList>,
    /// Alt+` and its list of windows.
    switcher: WindowSwitcher,
    /// Makes right clicks out of long presses.
    long_press: input::LongPress,
    hint_device: shell_chrome::HintDevice,
    desktops: oasis_wm::DesktopManager,
    start_menu: StartMenuState,
    mouse_cursor: CursorState,
    cursor_texture: Option<TextureId>,
    wm: WindowManager,
    /// Launchable apps (the `oasis-apps` bundle).
    apps: AppRegistry,
    open_runners: Vec<(String, AppRunner)>,
    /// Requests drained from apps that closed or were replaced since the
    /// last tick; carried out ahead of the open apps' (see `app_requests`).
    closed_app_requests: Vec<oasis_core::apps::AppRequest>,
    /// Textures uploaded for the skin's layout `texture =` objects.
    skin_layout_textures: Vec<TextureId>,
    /// The skin's `kind = "image"` background decals (wordmarks, logos).
    image_layers: Vec<oasis_core::image_layers::ImageLayerObject>,
    /// Seconds of animation time, for image-layer drift / pulse.
    anim_secs: f32,
    browser: Option<BrowserWidget>,
    iframe: IframeOverlay,
    toasts: ToastManager,
    clipboard: clipboard::WebClipboard,
    osk: Option<OskState>,
    active_transition: Option<TransitionState>,
    mode: Mode,
    cwd: String,
    /// Terminal line editor, tab completion and persistent history.
    shell: ShellSession,
    output_lines: Vec<String>,
    terminal_scroll_offset: usize,
    frame_counter: u64,
    bg_color: Color,
    width: u32,
    height: u32,
    radio_manager: oasis_audio::RadioManager,
    radio_source: Option<Box<dyn oasis_audio::radio::RadioSource>>,
    archive_catalog: Option<oasis_audio::radio::ArchiveCatalog>,
    pending_catalog: Option<archive::WasmArchiveCatalogFetcher>,
    /// Circuit breaker: number of consecutive radio failures since the
    /// last user-initiated tune. Reset on every `tune <idx>` request,
    /// incremented on every error transition. When it reaches
    /// [`RADIO_FAILURE_LIMIT`] we stop the auto-advance loop until the
    /// user picks a station again — otherwise a station whose audio
    /// can't be decoded (e.g. Firefox MSE quirks) cascades into
    /// hundreds of catalog/track API requests in a few seconds.
    radio_consecutive_errors: u32,
    /// Music playlist + playback state behind `/var/audio/*` (the Music
    /// Player app and the `music` command), carried out by
    /// [`oasis_audio::MusicController`] in [`OasisWasm::tick_music`].
    media: oasis_audio::AudioManager,
    /// The loaded music track (an `<audio>` element in the audio backend).
    media_track: Option<oasis_core::backend::AudioTrackId>,
    video_player: video::VideoPlayer,
    pending_tv_catalog: Option<tv_catalog::WasmTvCatalogFetcher>,
    /// Next TV tune to start: a TV Guide
    /// `tune_url` request from the per-frame request drain, or an
    /// auto-advance. Consumed by the TV section of the same frame.
    pending_tv_tune: Option<oasis_core::ipc::TvTune>,
    shader_bridge: shader_bridge::WasmShaderBridge,
    /// Which frames get drawn, and the caches between them.
    frame: frame::FrameState,
    /// Window id of the currently fullscreen-kiosk app (if any).
    fullscreen_app: Option<String>,
    /// App window that got the pointer press still being held.
    pointer_app: Option<String>,
    /// Drops the gamepad-style twin of a key press already consumed as a
    /// shortcut or as typing (see `oasis_types::input::KeyTwinFilter`).
    key_filter: oasis_core::input::KeyTwinFilter,
    /// In-flight YouTube search; backend polls each tick and publishes
    /// results to `/tmp/video_embed_results` so the embed app can
    /// re-render.
    #[cfg(feature = "wasm-youtube")]
    pending_youtube_search: Option<youtube::WasmYoutubeSearchFetcher>,
    /// Textures allocated for the most recent search's thumbnails. Held
    /// here so the next search can free them up front instead of
    /// leaking offscreen `<canvas>` elements.
    #[cfg(feature = "wasm-youtube")]
    youtube_thumb_textures: Vec<TextureId>,
    /// Video id currently being shown in the iframe overlay (if any).
    /// `None` while the embed app is in search/results mode; set when
    /// `play:<id>` is received and cleared on `stop` or window close.
    #[cfg(feature = "wasm-youtube")]
    youtube_active_id: Option<String>,
    /// Pre-built embed URL for `youtube_active_id`, computed once on
    /// `play:<id>` and reused every frame so the per-frame iframe glue
    /// in `tick()` doesn't re-allocate `format!("…/embed/{id}…")`.
    #[cfg(feature = "wasm-youtube")]
    youtube_active_url: Option<String>,
}

/// Tell the page around the canvas something: a `kind` event on `window`.
fn notify_page(kind: &str, detail: &str) {
    let init = web_sys::CustomEventInit::new();
    init.set_detail(&JsValue::from_str(detail));
    if let Some(window) = web_sys::window()
        && let Ok(event) = web_sys::CustomEvent::new_with_event_init_dict(kind, &init)
    {
        let _ = window.dispatch_event(&event);
    }
}

#[wasm_bindgen]
impl OasisWasm {
    /// Create a new OASIS_OS instance attached to a canvas element.
    ///
    /// `canvas_id` is the DOM `id` of the target `<canvas>`.
    /// `skin_name` is an optional built-in skin name (e.g. "classic",
    /// "modern"); without one the skin picked in Settings on an earlier
    /// visit is used, or the default. Files and settings of earlier visits
    /// are restored from the browser's storage.
    #[wasm_bindgen(constructor)]
    pub fn new(canvas_id: &str, skin_name: Option<String>) -> Result<OasisWasm, JsValue> {
        // Route Rust panics through console.error with a readable stack
        // trace. Without this, WASM unwinds surface as "RuntimeError:
        // unreachable" with only the JS frame, making panics inside
        // tick() nearly impossible to diagnose from the browser.
        console_error_panic_hook::set_once();

        // Get canvas element.
        let document = web_sys::window()
            .ok_or_else(|| JsValue::from_str("no window"))?
            .document()
            .ok_or_else(|| JsValue::from_str("no document"))?;

        let canvas = document
            .get_element_by_id(canvas_id)
            .ok_or_else(|| JsValue::from_str(&format!("canvas '{canvas_id}' not found")))?
            .dyn_into::<HtmlCanvasElement>()
            .map_err(|_| JsValue::from_str("element is not a canvas"))?;

        let apps = oasis_apps::builtin_registry(
            &oasis_apps::HostInfo::new("Browser (WASM)", "WASM Canvas 2D")
                .with_clock(WasmPlatform::new()),
        );

        // VFS with demo content, then what the user changed on earlier
        // visits: their preferences decide the skin.
        let mut vfs = MemoryVfs::new();
        vfs_content::populate_wasm_vfs(&mut vfs, &vfs_content::installed_apps(&apps));
        let persist = persist::Persistence::restore(&mut vfs);
        let mut settings = SettingsStore::new();
        settings.load(&vfs);
        let prefs = UserPrefs::from_store(&settings);
        // Until the user picks a language, the browser's.
        let locale = prefs
            .locale
            .unwrap_or_else(|| Locale::preferred(browser_languages()));
        oasis_core::i18n::set_ui_locale(locale);
        // Until a gamepad is used, hints name keys.
        oasis_core::i18n::set_keyboard_hints(true);

        // Resolve skin first so we can use its declared resolution.
        let skin_ref = skin_name
            .as_deref()
            .or(prefs
                .skin
                .as_deref()
                .filter(|name| oasis_core::skin::builtin::is_builtin(name)))
            .unwrap_or(DEFAULT_SKIN);
        // Startup path: an unknown skin name falls back to classic (logged).
        let mut skin = oasis_skin::resolve_skin_or_classic(skin_ref)
            .map_err(|e| JsValue::from_str(&format!("skin: {e}")))?;
        prefs.patch_features(&mut skin.features);

        // Use the skin's declared resolution (e.g. classic=480x272,
        // desktop=800x600, xp=1024x768) so the WASM build matches the
        // desktop SDL version for each skin.
        let width = skin.manifest.screen_width;
        let height = skin.manifest.screen_height;

        // Resize the canvas to the skin's resolution. CSS handles the
        // visual scaling to fill the viewport.
        canvas.set_width(width);
        canvas.set_height(height);

        // Create backends.
        let mut backend = WasmBackend::new(canvas.clone())
            .map_err(|e| JsValue::from_str(&format!("renderer init: {e}")))?;
        backend
            .init(width, height)
            .map_err(|e| JsValue::from_str(&format!("backend init: {e}")))?;

        let input_backend = WasmInputBackend::new(&canvas, width, height);

        let mut audio = WasmAudioBackend::new();
        let _ = audio.init();
        let _ = audio.set_volume(prefs.volume);

        let network = WasmNetworkBackend::new();
        let platform = WasmPlatform::new();

        // Iframe overlay for real web page rendering.
        let iframe = IframeOverlay::new(&canvas, (width, height))
            .map_err(|e| JsValue::from_str(&format!("iframe overlay: {e:?}")))?;

        // In-canvas video player for TV Guide playback.
        let video_player = video::VideoPlayer::new();

        // Scene graph and commands.
        let mut sdi = SdiRegistry::new();
        let mut cmd_reg = CommandRegistry::new();
        register_builtins(&mut cmd_reg);
        oasis_apps::register_commands(&mut cmd_reg);
        register_browser_commands(&mut cmd_reg);

        let mut active_theme = skin.active_theme(width, height);
        prefs.apply_font_scale(&mut active_theme);
        let mut browser_config = BrowserConfig::from_skin_theme(&skin.theme);
        // In WASM mode, use Google's iframe-compatible search page as home
        // and delegate http(s) rendering to the <iframe> overlay. The
        // built-in engine can't sync-fetch over the network in a browser
        // and initialising QuickJS on the error page each navigation used
        // to crash the tab; iframe mode skips both.
        browser_config.features.home_url = "https://www.google.com/webhp?igu=1".to_string();
        browser_config.features.iframe_http_mode = true;

        // Apply skin layout and discover apps.
        skin.apply_layout(&mut sdi);
        let dash_config = DashboardConfig::from_features(&skin.features, &active_theme);
        let mut dashboard =
            DashboardState::new(dash_config, dashboard_apps(&vfs, &apps, &active_theme));
        settings::load_icon_positions(&settings, &skin.manifest.name, &mut dashboard);

        // Bars, start menu.
        let mut bottom_bar = BottomBar::new();
        bottom_bar.total_pages = dashboard.page_count();
        let start_menu = StartMenuState::new_with_theme(
            StartMenuState::embedded_items(&active_theme),
            &active_theme,
        );

        // Window manager.
        let mut wm = WindowManager::with_theme(width, height, skin.wm_theme(&active_theme));
        let (top, bottom) = oasis_core::apps::chrome_insets(&active_theme, &skin.features);
        wm.set_placement_insets(top, bottom);

        // Wallpaper texture (composites the skin's image for
        // `style = "image"`), then layout textures and image decals.
        let wp_data = skin_assets::wallpaper_pixels(width, height, &active_theme, &skin);
        let wallpaper_tex = backend
            .load_texture(width, height, &wp_data)
            .map_err(|e| JsValue::from_str(&format!("wallpaper: {e}")))?;
        terminal_sdi::setup_wallpaper(&mut sdi, wallpaper_tex, width, height);
        // Hide wallpaper SDI object when a shader layer replaces it.
        if oasis_core::vector_overlay::get_shader_layer(&active_theme).is_some()
            && let Ok(obj) = sdi.get_mut("wallpaper")
        {
            obj.visible = false;
        }
        let (skin_layout_textures, image_layers) =
            skin_assets::create_skin_assets(&mut sdi, &mut backend, &skin, &active_theme);

        // Mouse cursor texture.
        let mut mouse_cursor = CursorState::new(width, height);
        mouse_cursor.scale = active_theme.cursor_scale;
        let cursor_texture;
        {
            let (cursor_pixels, cw, ch) = cursor::generate_cursor_pixels_themed(
                active_theme.cursor_scale,
                active_theme.cursor_fill,
                active_theme.cursor_outline,
            );
            let cursor_tex = backend
                .load_texture(cw, ch, &cursor_pixels)
                .map_err(|e| JsValue::from_str(&format!("cursor: {e}")))?;
            cursor_texture = Some(cursor_tex);
            mouse_cursor.update_sdi(&mut sdi);
            if let Ok(obj) = sdi.get_mut("mouse_cursor") {
                obj.texture = Some(cursor_tex);
            }
        }

        // Boot transition: fade in from black.
        let fade_frames = skin.features.transition_fade_frames.unwrap_or(15);
        let active_transition = Some(transition::fade_in_custom(width, height, fade_frames));

        console_log!(
            "OASIS_OS WASM initialized ({}x{}, skin: {})",
            width,
            height,
            skin_ref
        );

        // Terminal line editor; restores history persisted in the VFS.
        let shell = ShellSession::new();
        shell.load_history(&cmd_reg, &vfs);

        let mode = Mode::idle_for(&skin.features);
        let mut shell_os = OasisWasm {
            backend,
            input: input_backend,
            audio,
            network,
            sdi,
            cmd_reg,
            vfs,
            platform,
            settings,
            persist,
            skin,
            active_theme,
            browser_config,
            dashboard,
            status_bar: StatusBar::new(),
            bottom_bar,
            taskbar: oasis_core::taskbar::Taskbar::new(),
            popup: None,
            switcher: WindowSwitcher::default(),
            long_press: input::LongPress::default(),
            hint_device: shell_chrome::HintDevice::default(),
            desktops: oasis_wm::DesktopManager::new(1),
            start_menu,
            mouse_cursor,
            cursor_texture,
            wm,
            apps,
            open_runners: Vec::new(),
            closed_app_requests: Vec::new(),
            skin_layout_textures,
            image_layers,
            anim_secs: 0.0,
            browser: None,
            iframe,
            toasts: ToastManager::new(),
            clipboard: clipboard::WebClipboard::default(),
            osk: None,
            active_transition,
            mode,
            cwd: "/".to_string(),
            shell,
            output_lines: vec![
                format!(
                    "OASIS_OS v{} -- Type 'help' for commands",
                    env!("CARGO_PKG_VERSION")
                ),
                "F1=terminal  F2=on-screen keyboard".to_string(),
                String::new(),
            ],
            terminal_scroll_offset: 0,
            frame_counter: 0,
            bg_color: Color::rgb(0, 0, 0),
            width,
            height,
            radio_manager: oasis_audio::RadioManager::new(),
            radio_source: None,
            archive_catalog: None,
            pending_catalog: None,
            radio_consecutive_errors: 0,
            media: oasis_audio::AudioManager::new(),
            media_track: None,
            video_player,
            pending_tv_catalog: None,
            pending_tv_tune: None,
            shader_bridge: shader_bridge::WasmShaderBridge::new(width, height),
            frame: frame::FrameState::default(),
            fullscreen_app: None,
            pointer_app: None,
            key_filter: oasis_core::input::KeyTwinFilter::default(),
            #[cfg(feature = "wasm-youtube")]
            pending_youtube_search: None,
            #[cfg(feature = "wasm-youtube")]
            youtube_thumb_textures: Vec::new(),
            #[cfg(feature = "wasm-youtube")]
            youtube_active_id: None,
            #[cfg(feature = "wasm-youtube")]
            youtube_active_url: None,
        };
        shell_os.publish_runtime_state();
        Ok(shell_os)
    }

    // -----------------------------------------------------------------------
    // Main loop
    // -----------------------------------------------------------------------

    /// Advance the OS state by one frame.
    ///
    /// Call this from `requestAnimationFrame`. Processes input events,
    /// updates the scene graph, and renders to the canvas if anything on it
    /// can have changed.
    pub fn tick(&mut self, delta_seconds: f32) {
        self.frame_counter += 1;
        self.anim_secs += delta_seconds.clamp(0.0, 1.0);
        self.frame.advance(delta_seconds);

        // Update system info on the first frame (so the clock never shows
        // a placeholder) and then every ~60 frames (~1s at 60fps).
        if self.frame_counter == 1 || self.frame_counter.is_multiple_of(60) {
            self.update_clock();
        }

        // Process queued input events.
        let events = self.input.poll_events();
        let had_input = !events.is_empty();
        if had_input {
            self.frame.touch();
        }
        if events.contains(&InputEvent::FocusGained) {
            self.clipboard.focus_gained();
        }
        if let Some(text) = self.input.take_pasted() {
            self.clipboard.paste(&text, &mut self.vfs);
        }
        let now = self.frame.now();
        for event in events {
            self.hint_device.observe(&event);
            let holdable = self.holdable(&event);
            for event in self.long_press.event(event, now, holdable) {
                self.mouse_cursor.handle_input(&event);
                self.handle_event(&event);
            }
        }
        if let Some(event) = self.long_press.poll(now) {
            self.frame.touch();
            self.handle_event(&event);
        }
        self.input.sync_keyboard(self.text_focus());

        self.tick_services(delta_seconds);
        self.clipboard.push(&self.vfs, had_input);
        if self.frame_counter.is_multiple_of(SAVE_INTERVAL_FRAMES) {
            self.save_state();
        }

        // Windows may have been minimized, or come back.
        let mode = shell_chrome::mode_for_windows(self.mode, &self.wm, &self.skin.features);
        if self.mode != mode {
            self.mode = mode;
            self.abandon_drags();
        }

        // Update SDI scene graph for the active mode.
        self.update_sdi();

        // Drive browser image streaming.
        if let Some(ref mut bw) = self.browser {
            bw.tick(&self.vfs);
        }

        if self.needs_redraw() {
            self.render_frame();
        }
    }

    // -----------------------------------------------------------------------
    // Video Embed + TV Guide auto-advance
    // -----------------------------------------------------------------------

    /// Handle a request from the Video Embed app: `search:<q>`,
    /// `play:<id>`, `stop`, or empty (alias for `stop`). Search kicks off
    /// the async fetcher; play+stop record the desired iframe state — the
    /// per-window draw callback applies it so dragging/resizing the
    /// containing window keeps the iframe glued in place.
    #[cfg(feature = "wasm-youtube")]
    fn handle_video_embed_request(&mut self, data: &str) {
        if data.is_empty() || data == "stop" {
            self.youtube_active_id = None;
            self.youtube_active_url = None;
            self.iframe.hide();
            return;
        }

        if let Some(query) = data.strip_prefix("search:") {
            self.kick_youtube_search(query);
            return;
        }

        if let Some(id) = data.strip_prefix("play:") {
            self.youtube_active_url = Some(oasis_apps::video_embed::embed_url(id));
            self.youtube_active_id = Some(id.to_string());
            self.iframe.set_youtube_mode();
        }
    }

    /// Free thumbnail textures from the previous search and start a new
    /// fetcher. Idempotent — calling repeatedly with the same query
    /// just discards the in-flight fetch.
    #[cfg(feature = "wasm-youtube")]
    fn kick_youtube_search(&mut self, query: &str) {
        for tex in self.youtube_thumb_textures.drain(..) {
            let _ = self.backend.destroy_texture(tex);
        }
        // Publish a "loading" placeholder immediately so the app's next
        // refresh() reflects in-flight state instead of stale results.
        let pending = oasis_apps::video_embed::SearchResults {
            query: query.to_string(),
            status: oasis_apps::video_embed::SearchStatus::Loading,
            error: None,
            results: Vec::new(),
        };
        if let Ok(json) = serde_json::to_string(&pending) {
            let _ = self.vfs.write(
                oasis_apps::video_embed::VIDEO_EMBED_RESULTS_PATH,
                json.as_bytes(),
            );
        }

        self.pending_youtube_search = Some(youtube::WasmYoutubeSearchFetcher::new(query));
    }

    /// Poll the YouTube search fetcher; when ready, allocate textures
    /// for thumbnails, kick off image loads, and publish the result blob
    /// over VFS IPC.
    #[cfg(feature = "wasm-youtube")]
    fn poll_youtube_search(&mut self) {
        let Some(fetcher) = self.pending_youtube_search.as_ref() else {
            return;
        };
        if !fetcher.is_ready() {
            return;
        }

        let query = fetcher.query.clone();
        let result = fetcher.take_results();
        self.pending_youtube_search = None;

        let blob = match result {
            Ok(hits) => {
                let (tw, th) = youtube::thumb_dimensions();
                let mut out = Vec::with_capacity(hits.len());
                for hit in hits {
                    let (tex, canvas) = match self.backend.allocate_paintable_texture(tw, th) {
                        Ok(p) => p,
                        Err(e) => {
                            console_log!("youtube: alloc texture: {e}");
                            continue;
                        },
                    };
                    self.youtube_thumb_textures.push(tex);
                    if let Err(e) = youtube::paint_canvas_from_url(canvas, &hit.thumbnail_url) {
                        console_log!("youtube: img load: {e:?}");
                    }
                    out.push(oasis_apps::video_embed::SearchResult {
                        id: hit.video_id,
                        title: hit.title,
                        author: hit.author,
                        duration: hit.duration,
                        thumb_tex: tex.0,
                    });
                }
                oasis_apps::video_embed::SearchResults {
                    query,
                    status: oasis_apps::video_embed::SearchStatus::Ready,
                    error: None,
                    results: out,
                }
            },
            Err(e) => oasis_apps::video_embed::SearchResults {
                query,
                status: oasis_apps::video_embed::SearchStatus::Error,
                error: Some(e),
                results: Vec::new(),
            },
        };

        if let Ok(json) = serde_json::to_string(&blob) {
            let _ = self.vfs.write(
                oasis_apps::video_embed::VIDEO_EMBED_RESULTS_PATH,
                json.as_bytes(),
            );
        }
    }

    /// When the current episode's `<video>` element fires `ended`, stop the
    /// player and tune to whatever the deterministic schedule says should be
    /// playing now (which will be the next episode).
    fn auto_advance_episode(&mut self) {
        // Gather schedule info from the guide state, then release the borrow.
        let tune_data = {
            let runner = vfs_content::find_tv_guide_runner_wasm(&mut self.open_runners);
            let Some(runner) = runner else { return };
            let Some(guide) = runner.tv_guide_state() else {
                return;
            };
            let Some(channel_idx) = guide.tuned_channel else {
                return;
            };

            // Clean up the guide's texture reference.
            guide.preview_texture = None;

            // Update the guide's clock so schedule_at returns the current slot.
            let now = (js_sys::Date::now() / 1000.0) as u64;
            guide.current_time = now;

            let catalog = guide.catalogs.get(channel_idx).and_then(|c| c.as_ref());
            let Some(catalog) = catalog else { return };

            // If the current slot has <5s remaining, skip ahead to avoid
            // re-tuning to the same nearly-finished episode.
            let query_time = {
                let Some(slot) = oasis_apps::tv_guide::schedule_at(catalog, now) else {
                    return;
                };
                if slot.remaining_secs < 5 {
                    now + slot.remaining_secs + 1
                } else {
                    now
                }
            };
            let Some(slot) = oasis_apps::tv_guide::schedule_at(catalog, query_time) else {
                return;
            };

            let url = oasis_apps::tv_guide::catalog::ChannelCatalog::download_url(&slot.episode);
            let seek_secs = slot.elapsed_secs;
            console_log!(
                "TV auto-advance -> {} (seek={}s, remaining={}s)",
                slot.episode.title,
                seek_secs,
                slot.remaining_secs,
            );
            oasis_core::ipc::TvTune { url, seek_secs }
        };

        // Stop the finished player (needs &mut self.video_player + backend).
        self.video_player.stop(&mut self.backend);

        // Queue the tune (same path as a manual tune from the guide).
        self.pending_tv_tune = Some(tune_data);
    }

    // -----------------------------------------------------------------------
    // SDI scene graph update (mirrors oasis-app render.rs)
    // -----------------------------------------------------------------------

    /// Show or hide the dashboard icons.
    fn sync_dashboard_icons(&mut self) {
        if self.dashboard_icons_visible() {
            self.dashboard.update_sdi(&mut self.sdi, &self.active_theme);
        } else {
            self.dashboard.hide_sdi(&mut self.sdi);
        }
    }

    /// Status bar, bottom bar with the taskbar, and start menu. The taskbar
    /// is there whenever a window is open, minimized ones on the dashboard
    /// included: it is the way back to them.
    fn sync_bars(&mut self) {
        let (sdi, at) = (&mut self.sdi, &self.active_theme);
        let features = &self.skin.features;
        let windows = self.wm.windows();
        self.status_bar.update_sdi(sdi, at, features);
        // The bar lays out first and leaves the taskbar its free span.
        self.bottom_bar.reserve_taskbar = !windows.is_empty();
        self.bottom_bar.media = DockMedia::of(&self.media, &self.audio);
        self.bottom_bar.update_sdi(sdi, at, features);
        self.taskbar.update_sdi_in(
            sdi,
            at,
            windows,
            self.wm.active_window(),
            self.bottom_bar.taskbar_span(),
        );
        if self.mode == Mode::Desktop {
            let (active, count) = (
                self.desktops.active_desktop(),
                self.desktops.desktop_count(),
            );
            self.taskbar
                .update_desktop_indicator(sdi, at, active, count);
        }
        if features.start_menu {
            self.start_menu.update_sdi(sdi, at);
        }
    }

    /// The open pop-up list, or the window switcher's.
    pub(crate) fn shown_popup(&self) -> Option<&PopupList> {
        self.popup.as_ref().or(self.switcher.list())
    }

    fn update_sdi(&mut self) {
        // Advance animations each frame.
        self.dashboard.tick_animation();
        self.start_menu.tick_animation();
        self.bottom_bar.tick_animation(&self.active_theme);
        self.toasts.tick();
        self.switcher.tick();
        self.tick_image_layers();

        match self.mode {
            Mode::Dashboard => {
                terminal_sdi::set_terminal_visible(&mut self.sdi, false);
                self.sync_dashboard_icons();
                if self.bottom_bar.active_tab == MediaTab::None {
                    media_page::hide_media_page(&mut self.sdi);
                } else {
                    media_page::update_media_page_with_vfs(
                        &mut self.sdi,
                        &self.bottom_bar,
                        &self.active_theme,
                        &self.vfs,
                    );
                }
                self.sync_bars();
            },
            Mode::Terminal => {
                self.dashboard.hide_sdi(&mut self.sdi);
                StatusBar::hide_sdi(&mut self.sdi);
                BottomBar::hide_sdi(&mut self.sdi);
                self.taskbar.hide_sdi(&mut self.sdi);
                self.start_menu.close();
                self.start_menu.hide_sdi(&mut self.sdi);
                media_page::hide_media_page(&mut self.sdi);
                let cursor_visible = self.active_theme.terminal_cursor_blink_rate == 0
                    || (self.frame_counter / self.active_theme.terminal_cursor_blink_rate as u64)
                        .is_multiple_of(2);
                let (input_text, cursor_col) = self.shell.display();
                terminal_sdi::setup_terminal_objects_with_cursor(
                    &mut self.sdi,
                    &self.output_lines,
                    // Further lines of a multi-line command.
                    if self.shell.block_lines() > 0 {
                        "..."
                    } else {
                        &self.cwd
                    },
                    &input_text,
                    cursor_col,
                    self.terminal_scroll_offset,
                    &self.active_theme,
                    cursor_visible,
                );
                let has_exit = self.home_mode() != Mode::Terminal;
                terminal_sdi::sync_close_button(&mut self.sdi, &self.active_theme, has_exit);
            },
            Mode::Desktop => {
                terminal_sdi::set_terminal_visible(&mut self.sdi, false);
                media_page::hide_media_page(&mut self.sdi);

                // Sync terminal output to the windowed terminal runner
                // (incremental: only new scrollback lines are cloned).
                let focused = self.wm.active_window() == Some("terminal");
                if let Some((_, runner)) = self
                    .open_runners
                    .iter_mut()
                    .find(|(id, _)| id == "terminal")
                {
                    let (input_text, cursor_col) = self.shell.display();
                    let prompt = format!("{}{input_text}", self.shell.prompt());
                    runner.sync_terminal_lines(
                        &self.output_lines,
                        &prompt,
                        self.terminal_scroll_offset,
                    );
                    runner.set_terminal_cursor(focused.then_some(2 + cursor_col));
                }

                // Keep dashboard icons visible behind windows.
                self.sync_dashboard_icons();
                if self.fullscreen_app.is_some() {
                    StatusBar::hide_sdi(&mut self.sdi);
                    BottomBar::hide_sdi(&mut self.sdi);
                    self.taskbar.hide_sdi(&mut self.sdi);
                    self.start_menu.close();
                    self.start_menu.hide_sdi(&mut self.sdi);
                    if let Ok(obj) = self.sdi.get_mut("wallpaper") {
                        obj.visible = false;
                    }
                } else {
                    self.sync_bars();
                }
            },
            Mode::Osk => {
                if let Some(ref mut osk_state) = self.osk {
                    osk_state.tick_animation();
                    osk_state.update_sdi(&mut self.sdi, &self.active_theme);
                }
            },
        }

        // Update toast overlays (visible in Dashboard, App, Desktop modes).
        match self.mode {
            Mode::Dashboard | Mode::Desktop => {
                self.toasts.update_sdi(&mut self.sdi, &self.active_theme);
            },
            _ => {
                ToastManager::hide_sdi(&mut self.sdi);
            },
        }

        if !self.chrome_active() {
            self.popup = None;
            self.switcher.finish();
        }
        match self.popup.as_ref().or(self.switcher.list()) {
            Some(list) => list.update_sdi(&mut self.sdi, &self.active_theme),
            None => PopupList::hide_sdi(&mut self.sdi),
        }

        // Update cursor SDI position (always on top).
        self.mouse_cursor.update_sdi(&mut self.sdi);

        // Ensure wallpaper is visible and at lowest z (skip during fullscreen kiosk
        // where we explicitly hide it to prevent bleed-through, and skip when a
        // shader layer replaces the wallpaper).
        let fullscreen_active = self.mode == Mode::Desktop && self.fullscreen_app.is_some();
        let shader_active =
            oasis_core::vector_overlay::get_shader_layer(&self.active_theme).is_some();
        if !fullscreen_active
            && !shader_active
            && let Ok(obj) = self.sdi.get_mut("wallpaper")
        {
            obj.visible = true;
        }
        // Hide opaque content_bg when shader provides the background.
        if shader_active && let Ok(obj) = self.sdi.get_mut("content_bg") {
            obj.visible = false;
        }
    }

    // -----------------------------------------------------------------------
    // App launching (mirrors oasis-app launch.rs)
    // -----------------------------------------------------------------------

    /// Raise window `id` (restoring it if minimized) or create it at the
    /// default size. Returns whether it already existed.
    fn open_or_raise_window(&mut self, id: &str, title: &str) -> bool {
        if self.wm.get_window(id).is_some() {
            shell_chrome::raise_window(&mut self.wm, id, &mut self.sdi);
            return true;
        }
        let (width, height) = default_window_size(&self.active_theme);
        let wc = WindowConfig {
            id: id.to_string(),
            title: title.to_string(),
            x: None,
            y: None,
            width,
            height,
            window_type: WindowType::AppWindow,
            always_on_top: false,
            modal: false,
        };
        let _ = self.wm.create_window(&wc, &mut self.sdi);
        false
    }

    fn launch_app_window(&mut self, app: &AppEntry) {
        // Terminal: fullscreen mode for non-WM skins; windowed for WM skins.
        if app.title == oasis_apps::titles::TERMINAL && !self.skin.features.window_manager {
            self.mode = Mode::Terminal;
            self.active_transition = Some(self.make_transition());
            return;
        }

        if app.title == oasis_apps::titles::BROWSER {
            if !self.open_or_raise_window("browser", oasis_apps::titles::BROWSER) {
                let (win_w, win_h) = default_window_size(&self.active_theme);
                let (win_w, win_h) = content_size(win_w, win_h, self.active_theme.ui_scale);
                let mut bw = BrowserWidget::new(self.browser_config.clone());
                bw.set_window(0, 0, win_w, win_h);
                let home = bw.config.features.home_url.clone();
                bw.navigate_vfs(&home, &self.vfs);
                self.browser = Some(bw);
            }
            self.mode = Mode::Desktop;
            self.active_transition = Some(self.make_transition());
            return;
        }

        let win_id = window_id(&app.title);
        if !self.open_or_raise_window(&win_id, &app.title) {
            let runner = AppRunner::launch(&self.apps, app, &self.vfs);
            self.open_runners.push((win_id, runner));
        }
        self.mode = Mode::Desktop;
        self.active_transition = Some(self.make_transition());
    }

    /// Launch entry for `title`: the registered app's own (title and path),
    /// or a bare tile-less entry for the Browser and unknown titles.
    fn entry_for_title(&self, title: &str) -> AppEntry {
        self.apps
            .get(title)
            .map_or_else(|| AppEntry::for_title(title), |reg| reg.to_app_entry())
    }

    /// Launch an app window pre-loaded with a file (File Manager's
    /// Confirm-on-typed-file hand-off to Photo Viewer / Music Player /
    /// Text Editor). An already-open window of that app is reused: its
    /// runner is replaced, and the old runner's backend resources
    /// (textures) are released before it is dropped -- unless it objects:
    /// an editor with unsaved changes comes to the front with its prompt,
    /// and the file is not opened. Returns whether it was.
    fn launch_app_window_for_file(&mut self, app_title: &str, file_path: &str) -> bool {
        let win_id = window_id(app_title);
        if let Some((_, old)) = self.open_runners.iter_mut().find(|(id, _)| *id == win_id)
            && old.request_close(&self.vfs) != AppAction::Exit
        {
            self.open_or_raise_window(&win_id, app_title);
            self.mode = Mode::Desktop;
            return false;
        }
        let entry = self.entry_for_title(app_title);
        let runner = AppRunner::launch_with_file(&self.apps, &entry, file_path, &self.vfs);
        self.open_or_raise_window(&win_id, app_title);
        match self.open_runners.iter_mut().find(|(id, _)| *id == win_id) {
            Some((_, slot)) => {
                let mut old = std::mem::replace(slot, runner);
                // The replaced app's last requests still get carried out.
                old.drain_requests(&mut self.closed_app_requests);
                old.release_resources(&mut self.backend);
            },
            None => self.open_runners.push((win_id, runner)),
        }
        self.mode = Mode::Desktop;
        true
    }

    fn make_transition(&self) -> TransitionState {
        transition::fade_in_custom(
            self.width,
            self.height,
            self.skin.features.transition_fade_frames.unwrap_or(15),
        )
    }

    // -----------------------------------------------------------------------
    // Start menu actions
    // -----------------------------------------------------------------------

    fn handle_start_menu_action(&mut self, action: &StartMenuAction) {
        match action {
            StartMenuAction::LaunchApp(title) => self.launch_app(title),
            StartMenuAction::OpenTerminal => {
                self.mode = Mode::Terminal;
            },
            // (The menu has no Exit here: there is no quitting a web page.)
            StartMenuAction::Exit | StartMenuAction::RunCommand(_) | StartMenuAction::None => {},
        }
    }

    // -----------------------------------------------------------------------
    // Terminal command execution
    // -----------------------------------------------------------------------

    fn execute_terminal_command(&mut self, line: &str) {
        let pending_skin_swap;
        {
            let mut env = Environment {
                cwd: self.cwd.clone(),
                vfs: &mut self.vfs,
                power: Some(&self.platform),
                time: Some(&self.platform),
                usb: Some(&self.platform),
                network: Some(&self.platform),
                tls: None,
                stdin: None,
                stderr: String::new(),
            };
            let result = self.cmd_reg.execute(line, &mut env);
            self.cwd = env.cwd;
            pending_skin_swap = self.process_command_output(result);
        }
        if let Some(name) = pending_skin_swap {
            self.apply_skin_swap(&name);
        }
        if let Err(e) = self.shell.save_history(&self.cmd_reg, &mut self.vfs) {
            log::warn!("terminal history not saved: {e}");
        }
    }

    /// Run the next queued background terminal job (`cmd &`), if any.
    fn poll_terminal_jobs(&mut self) {
        if self.cmd_reg.pending_jobs() == 0 {
            return;
        }
        let output = {
            let mut env = Environment {
                cwd: self.cwd.clone(),
                vfs: &mut self.vfs,
                power: Some(&self.platform),
                time: Some(&self.platform),
                usb: Some(&self.platform),
                network: Some(&self.platform),
                tls: None,
                stdin: None,
                stderr: String::new(),
            };
            let output = self.cmd_reg.poll_jobs(&mut env);
            self.cwd = env.cwd;
            output
        };
        if let Some(output) = output {
            if let Some(name) = self.process_command_output(Ok(output)) {
                self.apply_skin_swap(&name);
            }
            vfs_content::trim_output(&mut self.output_lines);
        }
    }

    /// Process a command result. Returns a pending skin swap name if applicable.
    fn process_command_output(
        &mut self,
        result: oasis_core::error::Result<CommandOutput>,
    ) -> Option<String> {
        match result {
            Ok(CommandOutput::Text(text)) => {
                for l in text.lines() {
                    self.output_lines.push(l.to_string());
                }
            },
            Ok(CommandOutput::Table { headers, rows }) => {
                self.output_lines.push(headers.join(" | "));
                for row in &rows {
                    self.output_lines.push(row.join(" | "));
                }
            },
            Ok(CommandOutput::Clear) => self.output_lines.clear(),
            Ok(CommandOutput::None) => {},
            Ok(CommandOutput::Signal(ref sig)) => {
                use oasis_core::terminal::CommandSignal;
                match sig {
                    CommandSignal::BrowserSandbox { enable } => {
                        let enable = *enable;
                        if let Some(ref mut bw) = self.browser {
                            bw.config.features.sandbox_only = enable;
                        }
                        let st = if enable {
                            "on (VFS only)"
                        } else {
                            "off (HTTP enabled)"
                        };
                        self.output_lines.push(format!("Browser sandbox: {st}"));
                    },
                    CommandSignal::SkinSwap { name } => {
                        return Some(name.clone());
                    },
                    CommandSignal::SdiInspect { name } => {
                        let text = terminal_sdi::inspect_sdi(&self.sdi, name.as_deref());
                        self.output_lines.extend(text.lines().map(str::to_string));
                    },
                    CommandSignal::ListenToggle { .. }
                    | CommandSignal::RemoteConnect { .. }
                    | CommandSignal::FtpToggle { .. }
                    | CommandSignal::McpToggle { .. } => {
                        self.output_lines
                            .push("Not available in browser.".to_string());
                    },
                }
            },
            Ok(CommandOutput::Multi(outputs)) => {
                let mut skin_swap = None;
                for output in outputs {
                    let result = self.process_command_output(Ok(output));
                    if result.is_some() {
                        skin_swap = result;
                    }
                }
                return skin_swap;
            },
            // Unwrapped by the executor; handled for completeness.
            Ok(CommandOutput::Status { output, .. }) => {
                return self.process_command_output(Ok(*output));
            },
            Err(e) => {
                self.output_lines.push(format!("error: {}", error_text(&e)));
            },
        }
        None
    }

    /// Apply a skin swap.
    ///
    /// `name` may also be a variant request (`"@variant:dark"`) that derives
    /// a Dark / Light / High-contrast variant of the currently active skin.
    fn apply_skin_swap(&mut self, name: &str) {
        match oasis_skin::resolve_skin_request(name, &self.skin) {
            Ok(new_skin) => self.apply_skin_object(new_skin),
            Err(e) => {
                self.output_lines.push(format!("skin: {}", error_text(&e)));
            },
        }
    }

    /// Make `new_skin` (a resolved skin, or a theme preview) the active one,
    /// at the canvas's current size.
    fn apply_skin_object(&mut self, new_skin: Skin) {
        let mut swapped =
            Skin::swap_scaled(&self.skin, new_skin, &mut self.sdi, self.width, self.height);
        let prefs = self.prefs();
        prefs.patch_features(&mut swapped.features);
        self.active_theme = swapped.active_theme(self.width, self.height);
        prefs.apply_font_scale(&mut self.active_theme);
        let home = self.browser_config.features.clone();
        self.browser_config = BrowserConfig::from_skin_theme(&swapped.theme);
        self.browser_config.features = home;
        self.wm.set_theme(swapped.wm_theme(&self.active_theme));
        let (top, bottom) = oasis_core::apps::chrome_insets(&self.active_theme, &swapped.features);
        self.wm.set_placement_insets(top, bottom);
        // Open windows take the new skin's chrome (and its scale).
        self.wm.restyle_windows(&mut self.sdi);
        self.wm.fit_to_screen(&mut self.sdi);
        // The new skin's bars, icons and menus start from fresh objects:
        // each sets only the attributes its own style uses.
        oasis_core::mode::clear_component_objects(&mut self.sdi);
        let name = swapped.manifest.name.clone();
        let dash_config = DashboardConfig::from_features(&swapped.features, &self.active_theme);
        self.dashboard = DashboardState::new(
            dash_config,
            dashboard_apps(&self.vfs, &self.apps, &self.active_theme),
        );
        settings::load_icon_positions(&self.settings, &name, &mut self.dashboard);
        self.bottom_bar.total_pages = self.dashboard.page_count();
        self.bottom_bar.current_page = 0;
        // The new skin may draw no tab to leave a media page by.
        self.bottom_bar.active_tab = MediaTab::None;
        self.popup = None;
        self.switcher.finish();
        self.start_menu = StartMenuState::new_with_theme(
            StartMenuState::embedded_items(&self.active_theme),
            &self.active_theme,
        );
        self.output_lines.push(format!("Switched to skin: {name}"));
        self.skin = swapped;
        // A terminal-only skin has no dashboard to rest on.
        if self.mode == Mode::Dashboard {
            self.mode = Mode::idle_for(&self.skin.features);
        }
        // New wallpaper (image or procedural), layout textures and image
        // decals; the old skin's are freed.
        self.refresh_skin_assets();
        self.publish_runtime_state();
        notify_page("oasis:skin", &name);
    }

    fn update_clock(&mut self) {
        use oasis_core::platform::TimeService;
        let time = self.platform.now().ok();
        self.status_bar.update_info(time.as_ref(), None);
        self.bottom_bar.update_info(time.as_ref());
    }

    // -----------------------------------------------------------------------
    // Public API (JS-facing)
    // -----------------------------------------------------------------------

    /// Execute a terminal command and return the output.
    ///
    /// Also pushes output to the in-canvas terminal display.
    pub fn send_command(&mut self, cmd: &str) -> String {
        self.frame.touch();
        self.output_lines.push(format!("> {cmd}"));
        let mut env = Environment {
            cwd: self.cwd.clone(),
            vfs: &mut self.vfs,
            power: Some(&self.platform),
            time: Some(&self.platform),
            usb: Some(&self.platform),
            network: Some(&self.platform),
            tls: None,
            stdin: None,
            stderr: String::new(),
        };

        let result = self.cmd_reg.execute(cmd, &mut env);
        self.cwd = env.cwd;

        let output = match &result {
            Ok(CommandOutput::Text(t)) => t.clone(),
            Ok(CommandOutput::Clear) => String::new(),
            Ok(CommandOutput::Table { headers, rows }) => {
                let mut out = headers.join(" | ");
                for row in rows {
                    out.push('\n');
                    out.push_str(&row.join(" | "));
                }
                out
            },
            Err(e) => format!("error: {}", error_text(e)),
            _ => String::new(),
        };

        let pending_skin_swap = self.process_command_output(result);
        if let Some(name) = pending_skin_swap {
            self.apply_skin_swap(&name);
        }
        vfs_content::trim_output(&mut self.output_lines);
        output
    }

    /// Name of the active skin.
    pub fn skin_name(&self) -> String {
        self.skin.manifest.name.clone()
    }

    /// Save the user's files and settings in the browser now, if they
    /// changed. `tick` does so every couple of seconds; the page calls this
    /// when it is about to go away.
    pub fn save_state(&mut self) {
        if let Some(message) = self.persist.save(&self.vfs) {
            self.toast(message, ToastLevel::Warning);
        }
    }

    /// Whether an open app holds changes the user has not saved to a file:
    /// the page asks before it goes away.
    pub fn has_unsaved_changes(&self) -> bool {
        self.persist.enabled()
            && self
                .open_runners
                .iter()
                .any(|(_, runner)| runner.has_unsaved_changes())
    }

    /// Forget the files and settings saved in the browser. The running
    /// shell keeps them but saves nothing more: reload to start afresh.
    pub fn reset_saved_state(&mut self) {
        self.persist.reset();
    }

    /// Read the current framebuffer as RGBA pixel data.
    ///
    /// Returns a flat `Vec<u8>` of length `width * height * 4` in RGBA order.
    /// Useful for screenshot capture from JavaScript (e.g. Playwright tests).
    pub fn read_pixels(&self) -> Vec<u8> {
        self.backend
            .read_pixels(0, 0, self.width, self.height)
            .unwrap_or_default()
    }

    /// Add a file to the in-memory VFS.
    pub fn add_vfs_file(&mut self, path: &str, data: &[u8]) {
        self.frame.touch();
        let _ = self.vfs.write(path, data);
    }

    /// Get the current screen width.
    pub fn screen_width(&self) -> u32 {
        self.width
    }

    /// Get the current screen height.
    pub fn screen_height(&self) -> u32 {
        self.height
    }

    /// What is on screen, as JSON, in virtual screen pixels: `mode`, the
    /// `icons` of the current dashboard page (empty when the skin shows
    /// none), the `page` number, the page `dots`, the open `windows`, bottom
    /// to top, the `start_button`, the `start_items` of an open start menu,
    /// the taskbar's `tasks` buttons and its `more_button` ("+N"), the rows
    /// of the open `popup` list (the window switcher's and right-click menus
    /// included), the `toasts` and the terminal's prompt and last lines. For automated tests
    /// (`scripts/wasm-smoke.mjs`), which click where this says things are.
    pub fn ui_state(&self) -> String {
        let icons: Vec<_> = if self.dashboard_icons_visible() {
            let apps = self.dashboard.current_page_apps();
            apps.iter()
                .enumerate()
                .filter_map(|(i, app)| {
                    let rect = self.dashboard.icon_rect(i)?;
                    let title = oasis_core::i18n::translate_app_title(&app.title);
                    Some(serde_json::json!({ "title": title, "rect": rect }))
                })
                .collect()
        } else {
            Vec::new()
        };
        let active = self.wm.active_window();
        let windows: Vec<_> = self
            .wm
            .windows()
            .iter()
            .map(|w| {
                serde_json::json!({
                    "id": w.id.to_string(),
                    "title": oasis_core::i18n::translate_window_title(&w.title),
                    "active": active.is_some_and(|a| w.id == *a),
                    "content": w.content_rect(self.wm.theme()),
                    "close": w.close_btn_rect(self.wm.theme()),
                })
            })
            .collect();
        let shown = |name: &str| self.sdi.get(name).ok().filter(|o| o.visible);
        let dots: Vec<_> = (0..self.dashboard.page_count())
            .filter_map(|i| shown(&format!("bar_page_{i}")))
            .map(|o| (o.x, o.y, o.w, o.h))
            .collect();
        let start_items: Vec<_> = (0..self.start_menu.items.len())
            .filter(|_| self.start_menu.is_open())
            .filter_map(|i| shown(&format!("sm_item_label_{i}")))
            .map(|o| serde_json::json!({ "title": o.text, "at": [o.x, o.y] }))
            .collect();
        let popup: Vec<_> = (0..self.shown_popup().map_or(0, |p| p.items().len()))
            .filter_map(|i| shown(&format!("popup_row_{i}")))
            .map(|o| serde_json::json!({ "title": o.text, "at": [o.x, o.y] }))
            .collect();
        let boxes = |prefix: &str| -> Vec<_> {
            (0..16)
                .filter_map(|i| shown(&format!("{prefix}{i}")))
                .map(|o| (o.x, o.y, o.w, o.h))
                .collect()
        };
        let dock: Vec<_> = ["prev", "play", "next", "progress_track", "vol_track"]
            .iter()
            .filter_map(|name| shown(&format!("bar_dock_{name}")))
            .map(|o| (o.x, o.y, o.w, o.h))
            .collect();
        let tail = self.output_lines.len().saturating_sub(5);
        serde_json::json!({
            "mode": format!("{:?}", self.mode),
            "size": [self.width, self.height],
            "icons": icons,
            "page": self.dashboard.page,
            "pages": self.dashboard.page_count(),
            "dots": dots,
            "windows": windows,
            "start_button": shown("start_btn_bg").map(|o| (o.x, o.y, o.w, o.h)),
            "start_items": start_items,
            "query": self.start_menu.query(),
            "tasks": boxes("taskbar_btn_"),
            "toasts": boxes("toast_bg_"),
            "dock": dock,
            "terminal_close": shown("term_close").map(|o| (o.x, o.y, o.w, o.h)),
            "more_button": shown("taskbar_more").map(|o| (o.x, o.y, o.w, o.h)),
            "popup": popup,
            "prompt": self.shell.buffer(),
            "output": &self.output_lines[tail..],
        })
        .to_string()
    }

    /// Launch an app by title (e.g. "TV Guide", "Browser", "File Manager";
    /// ASCII case-insensitive): any registered app, with or without a
    /// dashboard tile, the Browser, or the name shown on an icon.
    pub fn launch_app(&mut self, title: &str) {
        self.frame.touch();
        let entry = if title.eq_ignore_ascii_case(oasis_apps::titles::BROWSER) {
            AppEntry::for_title(oasis_apps::titles::BROWSER)
        } else if let Some(reg) = self.apps.find(title) {
            reg.to_app_entry()
        } else if let Some(tile) = self.dashboard.apps.iter().find(|a| {
            let shown = oasis_core::i18n::translate_app_title(&a.title);
            [&a.title, shown]
                .iter()
                .any(|t| t.eq_ignore_ascii_case(title))
        }) {
            // Named as its icon is ("YouTube", "Radio"), or a VFS-discovered
            // app the registry doesn't know (placeholder).
            tile.clone()
        } else {
            log::warn!("App not found: {title}");
            return;
        };
        self.launch_app_window(&entry);
    }
}
