//! Browser subsystem: HTML/CSS parsing, layout, and rendering.
//!
//! This module ties together the HTML/CSS pipeline (tokenizer, parser,
//! DOM, style cascade, layout, paint) with navigation, scroll state,
//! resource loading, reader mode, and Gemini protocol support into the
//! [`BrowserWidget`] -- the top-level component that the window manager
//! drives.
//!
//! See `docs/` (in the crate root) for architecture, CSS coverage, and
//! contributor guides. Start with `docs/README.md`.
//!
//! # Crates
//!
//! The HTML parser and DOM ([`oasis_html`]), the CSS parser and cascade
//! ([`oasis_css`]) and the resource loader ([`oasis_http`]) are separate
//! crates. This crate aliases the first two as its private `html` /
//! `css` modules and re-exports the loader as [`loader`]; benches and
//! fuzzers reach the parsers through [`internals`].
//!
//! # Feature flags
//!
//! - `web-fonts` (default) — `@font-face` web fonts: fontdue TTF/OTF
//!   rasterizer, font registry and glyph texture cache (forwards to
//!   `oasis-css/web-fonts`).
//! - `canvas` (default) — the `<canvas>` 2D context JS bindings; only
//!   has an effect together with `javascript`.
//! - `javascript` — enables QuickJS-NG via `oasis-js` for inline
//!   `<script>` execution, `fetch`, `setTimeout`, event dispatch, and
//!   DOM bindings. The PSP backend now compiles the same QuickJS C
//!   sources via pspdev's `psp-gcc` (wiring in
//!   `crates/oasis-backend-psp/.cargo/config.toml`), so `oasis-js` and
//!   its full `JsEngine` API are available on `mipsel-sony-psp` too.
//!   The PSP backend enables `javascript`
//!   (`oasis-backend-psp/Cargo.toml`), so inline `<script>` and the DOM
//!   bindings run there as on desktop/WASM/UE5. Script time and heap
//!   are bounded by [`BrowserConfig::js_max_exec_ms`] and
//!   [`BrowserConfig::js_memory_limit_bytes`] (smaller defaults under
//!   `psp`).
//! - `webp` — enables WebP image decoding via the `image` crate.
//! - `parallel-style` — parallel style cascade via rayon (desktop only;
//!   forwards to `oasis-css/parallel-style`).
//! - `psp` — enables PSP-specific shrink-the-footprint code paths and
//!   disables features that rely on desktop-only crates (forwards to
//!   `oasis-http/psp`, which swaps in the PSP HTTP client).
//!
//! # Rendering
//!
//! There is one renderer: the layout tree is recorded into a display
//! list (`paint::record`), compacted and optimized, and replayed into
//! the `SdiBackend`. `BrowserWidget::paint` caches the list across
//! frames; `internals::paint_page` records and replays once and is
//! what the goldens, corpus tests and paint bench run. See
//! `docs/paint.md` (in the crate root).
//!
//! # Compositor
//!
//! Desktop backends (SDL3, WASM, UE5) support offscreen compositing
//! via `SdiRenderTarget`, so on those backends a compositing layer is
//! drawn into a render target and composited back:
//!
//! - `mix-blend-mode` — composited by the backend's
//!   `composite_render_target`: WASM uses Canvas2D
//!   `globalCompositeOperation` (all 16 modes), UE5 blends in
//!   software, SDL3 approximates Normal/Multiply and draws the other
//!   modes as alpha over. Layers that also carry a filter or mask are
//!   blended on CPU (`filter_chain::cpu_blend_composite`).
//! - box-level `filter` — opacity, grayscale, invert, brightness,
//!   contrast, sepia, saturate, hue-rotate and blur (separable 3-pass
//!   box blur) run on CPU via read_render_target → apply → upload →
//!   blit, on backends with render-target readback.
//! - `mask-*` — linear / radial gradient and `url()` masks are
//!   rasterized and applied to the layer alpha when the layer pops
//!   (`paint/display_list/mask.rs`), also via readback.
//! - `isolation: isolate` and `will-change` — create a stacking
//!   context and a real compositing layer.
//! - `backdrop-filter` — the painted surface under the box is read back,
//!   filtered and drawn again before the box itself.
//!
//! PSP opts out: the backend reports `supports_render_targets() = false`
//! so replay falls back to plain opacity stacking — pages still render,
//! but blend modes, filters, and masks do not apply. See
//! `docs/archive/compositor-overhaul-plan.md` §3.6 for the phased revisit plan.

/// Bind `$m: &dyn TextMeasurer` to the widget's layout text measurer:
/// the shared width cache over [`SimpleTextMeasurer`], wrapped in the
/// web-font measurer once `@font-face` faces have loaded, so text in a
/// web font is laid out with the widths it is painted with. A macro
/// (not a method) so callers can keep borrowing other fields mutably.
macro_rules! layout_measurer {
    ($self:ident, $m:ident) => {
        let caching = $crate::layout::text_cache::CachingMeasurer::with_shared(
            &$crate::SimpleTextMeasurer,
            std::rc::Rc::clone(&$self.text_cache),
        );
        #[cfg(feature = "web-fonts")]
        let font_aware = $crate::font::FontAwareTextMeasurer::new(&caching, &$self.font_registry);
        #[cfg(feature = "web-fonts")]
        let $m: &dyn $crate::layout::block::TextMeasurer =
            if $self.font_registry.borrow().has_fonts() {
                &font_aware
            } else {
                &caching
            };
        #[cfg(not(feature = "web-fonts"))]
        let $m: &dyn $crate::layout::block::TextMeasurer = &caching;
    };
}

pub mod config;
pub(crate) use oasis_css as css;
pub(crate) mod forms;
pub mod gemini;
pub(crate) use oasis_html as html;
pub mod image;
pub(crate) mod layout;
pub use oasis_http as loader;
pub mod nav;
pub(crate) mod paint;
pub mod reader;
pub mod scroll;
pub mod svg;
pub(crate) mod transform;

pub mod canvas;
pub mod font;

pub(crate) mod image_atlas;
mod widget;

pub use widget::file_url;

#[cfg(feature = "javascript")]
mod js_dom;

#[cfg(test)]
pub(crate) mod test_utils;

// -----------------------------------------------------------------------
// Public re-exports
// -----------------------------------------------------------------------

pub use config::BrowserConfig;
pub use loader::{ContentType, ResourceResponse, ResourceSource, Url};
pub use nav::{Bookmark, BrowserHistoryEntry, NavigationController};
pub use scroll::ScrollState;

/// Map from img src URL -> (intrinsic_width, intrinsic_height) for decoded images.
pub type ImageInfoMap = HashMap<String, (u32, u32)>;

// -----------------------------------------------------------------------
// Bench/fuzz re-exports (not part of public API)
// -----------------------------------------------------------------------

/// Internal types exposed for benchmarks and fuzz targets.
///
/// These are implementation details and may change without notice.
#[doc(hidden)]
pub mod internals {
    pub use crate::css::cascade::{
        CascadeContext, set_cascade_progress_hook, set_cascade_yield_hook, style_tree,
    };
    pub use crate::css::default::default_stylesheet;
    pub use crate::css::parser::{
        Declaration as ParsedDeclaration, MediaViewport, Stylesheet, parse_inline_style,
    };
    pub use crate::css::values::{
        ComputedStyle, Display, SharedStyle, TextDecoration, TextDecorationLine,
    };
    pub use crate::html::dom::{Document, NodeKind, TagName};
    pub use crate::html::tokenizer::{
        Tokenizer, set_tokenize_progress_hook, set_tokenize_yield_hook,
    };
    pub use crate::html::tree_builder::{
        ParseOptions, TreeBuilder, set_tree_builder_progress_hook, set_tree_builder_raw_log_hook,
        set_tree_builder_yield_hook,
    };
    pub use crate::layout::block::{TextMeasurer, build_layout_tree, relayout_tree};
    pub use crate::layout::box_model::{BoxType, LayoutBox};
    pub use crate::layout::text_cache::CachingMeasurer;
    pub use crate::paint::PaintViewport;
    pub use crate::paint::paint as paint_page;
}

// -----------------------------------------------------------------------
// Imports
// -----------------------------------------------------------------------

/// Which history entry a page gets.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Landing {
    /// A new one after the current.
    New,
    /// The current one.
    Same,
    /// The one before or after the current.
    Back,
    Forward,
}

/// A page being fetched.
#[cfg(native_net)]
#[derive(Debug)]
struct PendingPage {
    id: loader::io_thread::IoRequestId,
    /// What was asked for: an error page is shown under this URL.
    url: String,
    landing: Landing,
    initiator: Option<String>,
    /// Where to scroll to.
    scroll_y: i32,
}

/// Width of the button in the URL bar that bookmarks the page.
pub(crate) const STAR_WIDTH: i32 = 20;

use std::collections::{HashMap, HashSet};

use html::dom::NodeId;
use loader::ResourceRequest;
use loader::cache::ResourceCache;
#[cfg(native_net)]
use loader::cookies::CookieJar;
use oasis_types::backend::TextureId;
use paint::LinkRegion;

// -----------------------------------------------------------------------
// LoadingState
// -----------------------------------------------------------------------

/// Current loading state of the browser.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoadingState {
    /// No load in progress.
    Idle,
    /// A resource load is in progress.
    Loading,
    /// The most recent load failed.
    Error,
}

// -----------------------------------------------------------------------
// BrowserError
// -----------------------------------------------------------------------

/// An error recorded during page loading, parsing, or rendering.
#[derive(Debug, Clone)]
pub struct BrowserError {
    /// The category of error.
    pub kind: BrowserErrorKind,
    /// Human-readable description.
    pub message: String,
}

/// Category of a [`BrowserError`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BrowserErrorKind {
    /// Network or resource loading error.
    Network,
    /// HTML/CSS parse error.
    Parse,
    /// JavaScript execution error.
    Script,
}

// -----------------------------------------------------------------------
// SimpleTextMeasurer
// -----------------------------------------------------------------------

/// A text measurer that approximates glyph widths as 8 pixels per
/// character, matching the 8x8 bitmap font used by OASIS backends.
pub struct SimpleTextMeasurer;

impl layout::block::TextMeasurer for SimpleTextMeasurer {
    fn measure_text(&self, text: &str, font_size: u16) -> u32 {
        oasis_types::backend::bitmap_measure_text(text, font_size)
    }
}

// -----------------------------------------------------------------------
// Focus
// -----------------------------------------------------------------------

/// Which part of the browser chrome has keyboard focus.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Focus {
    /// Keyboard input goes to content (link navigation, scrolling).
    Content,
    /// Keyboard input goes to the URL bar for editing.
    UrlBar,
    /// Keyboard input goes to the find bar.
    Find,
}

// -----------------------------------------------------------------------
// BrowserWidget
// -----------------------------------------------------------------------

/// Top-level browser component driven by the window manager.
///
/// Owns the full browser pipeline: resource loading, HTML parsing, CSS
/// cascade, layout, paint, navigation, scroll, reader mode, and Gemini
/// protocol support.
pub struct BrowserWidget {
    /// Visual and feature configuration.
    pub config: BrowserConfig,

    /// Navigation controller (history, bookmarks).
    nav: NavigationController,

    /// Scroll state for the content viewport.
    scroll: ScrollState,

    /// Resource cache (LRU, bounded by byte size).
    cache: ResourceCache,

    /// Session-scoped cookie jar for HTTP requests.
    #[cfg(native_net)]
    cookie_jar: CookieJar,

    /// Current loading state.
    state: LoadingState,

    /// The most recent error message (if any).
    error_message: Option<String>,

    /// Parsed DOM of the current page.
    document: Option<html::dom::Document>,

    /// Computed styles indexed by `NodeId`.
    styles: Vec<Option<css::values::SharedStyle>>,

    /// Layout tree root for the current page.
    layout_root: Option<layout::box_model::LayoutBox>,

    /// Link regions from the most recent paint pass.
    link_map: Vec<LinkRegion>,

    /// Map from DOM `NodeId` to `href` for `<a>` elements.
    href_map: HashMap<NodeId, String>,

    /// Index of the currently focused link (-1 = none).
    selected_link: i32,

    /// Which part of the chrome has keyboard focus.
    focus: Focus,

    /// What is in the URL bar while it is edited.
    url_edit: forms::TextEdit,

    /// The find bar, while it is open.
    find: Option<widget::input::chrome::FindBar>,

    /// The text control with the focus, being edited.
    edit: Option<widget::input::control::ControlEdit>,

    /// The open list of a `<select>`.
    popup: Option<widget::input::control::Popup>,

    /// A message being shown.
    notice: Option<widget::input::control::Notice>,

    /// Time and place of the last click, to find double clicks.
    last_click: Option<(web_time::Instant, i32, i32)>,

    /// The address of the link under the pointer.
    hovered_href: Option<String>,

    /// Numbers the documents that were loaded, for the history.
    document_id: u32,

    /// Whether reader mode is active.
    reader_mode: bool,

    /// Reader-mode article HTML (re-parsed when toggled).
    reader_html: Option<String>,

    /// Window position and size set by the window manager.
    window_x: i32,
    window_y: i32,
    window_w: u32,
    window_h: u32,

    /// Whether the layout tree needs rebuilding.
    layout_dirty: bool,

    /// When true, the next `load_html` call skips pushing to the
    /// navigation history. Used by back/forward cache restore.
    skip_nav_push: bool,

    /// Viewport width used for the most recent layout pass.
    last_layout_w: u32,

    /// Set of URLs that have been navigated to (for `:visited`).
    visited_urls: HashSet<String>,

    /// DOM node currently under the cursor (for `:hover`).
    hover_node: Option<NodeId>,

    /// Last pointer position (screen coordinates) seen via
    /// `CursorMove`, used to route wheel events to the nested scroll
    /// container under the pointer.
    last_cursor: Option<(i32, i32)>,

    /// DOM node that currently has keyboard/tab focus (for `:focus`).
    focused_node: Option<NodeId>,
    /// Which node with that id it is: see [`Self::node_age`].
    focused_age: u32,

    /// DOM node ID of the `<body>` element (fallback target for key events).
    body_node_id: Option<NodeId>,

    /// Decoded image data keyed by resolved src URL.
    decoded_images: HashMap<String, image::DecodedImage>,

    /// URLs whose fetch or decode failed and were substituted with
    /// the broken-image placeholder. `<img>` still renders the red-X
    /// placeholder (so users see dead assets), but CSS
    /// `background-image: url(...)` silently falls through to
    /// `background-color` instead of tiling the placeholder across
    /// the element (which looked like garbage on, e.g., Google's
    /// button sprites).
    broken_image_urls: std::collections::HashSet<String>,

    /// Arc-wrapped views of `decoded_images` entries used as
    /// `mask-image: url(...)` sources. Lazily populated by
    /// `ensure_image_textures` so each unique mask URL clones its
    /// pixel buffer exactly once, then layout boxes cheaply carry a
    /// shared reference to the decoded bytes without round-tripping
    /// through the GPU.
    mask_image_arcs: HashMap<String, std::sync::Arc<image::DecodedImage>>,

    /// Background I/O thread for non-blocking HTTP requests.
    /// Lazily created on first network request.
    ///
    /// The worker owns an `Arc` clone of `tls`, so replacing or
    /// dropping `tls` never frees a provider the worker still uses.
    #[cfg(native_net)]
    io_thread: Option<loader::io_thread::IoThread>,

    /// Optional TLS provider for HTTPS and Gemini connections.
    ///
    /// Reference-counted so the I/O thread and page `fetch()` handlers
    /// can share it safely.
    tls: Option<std::sync::Arc<dyn oasis_net::tls::TlsProvider>>,

    /// The page in flight on the I/O thread. The one before it stays, and
    /// can be used, until it has arrived.
    #[cfg(native_net)]
    pending_page: Option<PendingPage>,

    /// In-flight image requests on the I/O thread, keyed by request ID
    /// mapped to the resolved image URL.
    #[cfg(native_net)]
    pending_io_images: std::collections::HashMap<loader::io_thread::IoRequestId, String>,

    /// Channel to send `(url, raw_bytes)` to the background decode thread.
    #[cfg(native_net)]
    image_decode_tx: Option<std::sync::mpsc::Sender<(String, Vec<u8>)>>,

    /// Channel to receive `(url, DecodedImage)` from the background decode thread.
    #[cfg(native_net)]
    image_decode_rx: Option<std::sync::mpsc::Receiver<(String, image::DecodedImage)>>,

    /// Number of images sent to the decode thread but not yet received back.
    #[cfg(native_net)]
    image_decode_in_flight: usize,

    /// GPU textures for decoded images, keyed by src URL.
    image_textures: HashMap<String, TextureId>,
    /// Whether the layout tree may hold boxes without their image texture
    /// or mask: set when the tree is replaced and when a texture or mask
    /// becomes available, cleared by the walk that assigns them. Painting
    /// (every scroll step included) skips that walk otherwise.
    image_assign_pending: bool,

    /// Texture atlas for packing small images (reduces GPU bind switches).
    image_atlas: image_atlas::ImageAtlas,

    /// Image / atlas textures of a page navigated away from. Navigation
    /// has no backend handle, so they are destroyed on the next paint.
    retired_textures: Vec<TextureId>,

    /// Pending image requests to be processed in time-sliced batches.
    pending_images: Vec<(String, ResourceRequest)>,

    /// Images deferred because they are far below the viewport.
    /// Re-evaluated on scroll events, not every tick.
    deferred_images: Vec<(String, ResourceRequest)>,

    /// Total bytes of decoded image RGBA data currently held.
    decoded_image_bytes: usize,

    /// LRU order for decoded images (front = most recent).
    /// Used for eviction when over `IMAGE_MEMORY_BUDGET`.
    decoded_image_lru: std::collections::VecDeque<String>,

    /// Cached image info map (URL -> intrinsic dimensions). Rebuilt
    /// only when `image_info_dirty` is set (after new image decodes).
    cached_image_info: ImageInfoMap,

    /// Whether the cached image info map needs rebuilding.
    image_info_dirty: bool,

    /// Cached author stylesheets (from `<style>` blocks). Re-parsed only
    /// on navigation, not on hover.
    cached_author_sheets: Vec<css::parser::Stylesheet>,

    /// DOM node index for each entry in `cached_author_sheets`. Used
    /// together with `external_stylesheet_positions` to interleave
    /// inline and external sheets in true DOM order when rebuilding
    /// the cascade after an external fetch arrives — otherwise a page
    /// with `<link>` before `<style>` would invert author-origin
    /// precedence.
    cached_author_sheet_positions: Vec<NodeId>,

    /// Parsed external stylesheets from `<link rel="stylesheet">`. Stored
    /// in document order so ordered cascade precedence matches HTML.
    /// `None` slots are in-flight or failed fetches; present once the I/O
    /// thread response has been parsed.
    external_stylesheets: Vec<Option<css::parser::Stylesheet>>,

    /// DOM node index for each entry in `external_stylesheets`, mirroring
    /// `cached_author_sheet_positions` so the two lists can be merged
    /// back into DOM order at cascade time.
    external_stylesheet_positions: Vec<NodeId>,

    /// Raw CSS text of each arrived `external_stylesheets` entry, kept
    /// so the sheet can be re-parsed when the viewport changes (media
    /// queries are evaluated at parse time).
    external_stylesheet_sources: Vec<Option<String>>,

    /// Window size the current author sheets were parsed for.
    styled_viewport: (u32, u32),

    /// Whether any author sheet of the current page uses `@media`, i.e.
    /// a viewport change may change which rules apply.
    media_dependent_css: bool,

    /// In-flight external stylesheet requests on the I/O thread, keyed
    /// by request ID mapped to the `external_stylesheets` slot index.
    #[cfg(native_net)]
    pending_io_stylesheets: std::collections::HashMap<loader::io_thread::IoRequestId, usize>,

    /// VFS-scheme stylesheets queued during `load_html`. Drained by
    /// `tick()` which holds the active VFS handle.
    #[cfg(native_net)]
    pending_vfs_stylesheets: Vec<(usize, ResourceRequest)>,

    /// `@import`ed stylesheet URLs already requested for the current
    /// page (dedupes imports and bounds import chains and cycles).
    #[cfg(native_net)]
    imported_stylesheet_urls: HashSet<String>,

    /// Set once any external stylesheet has arrived that was not yet
    /// applied to the cascade. A later `tick` call re-runs cascade +
    /// layout so the new styles land on-screen.
    pending_external_css_apply: bool,

    /// Cached inline `style=""` declarations. Re-parsed only on navigation.
    cached_inline_styles: Vec<(NodeId, Vec<css::parser::Declaration>)>,

    /// Cached selector index built from UA + author sheets. Reused
    /// across hover/focus restyles to avoid rebuilding per mouse move.
    /// Invalidated on navigation when stylesheets change.
    cached_selector_index: Option<css::cascade::SelectorIndex>,

    /// Snapshot of post-layout container sizes used to evaluate
    /// `@container` rules during cascade. Built from the layout tree
    /// after the first layout pass and reused by hover/focus restyles
    /// until the next full reload.
    container_lookup: Option<css::cascade::ContainerLookup>,

    /// Last time a hover restyle was performed (for throttling).
    last_hover_time: Option<web_time::Instant>,

    /// Retained JS engine for event dispatch after page load.
    #[cfg(feature = "javascript")]
    js_engine: Option<oasis_js::JsEngine>,

    /// Shared document reference held by the JS engine's closures.
    /// Kept alive so the engine can access the DOM for event handlers.
    #[cfg(feature = "javascript")]
    js_doc: Option<js_dom::SharedDoc>,

    /// Scripts with the `defer` attribute, executed after the first paint
    /// rather than blocking the initial render.
    #[cfg(feature = "javascript")]
    deferred_scripts: Vec<String>,

    /// Shared computed styles for `getComputedStyle()` in JS.
    /// Updated after CSS cascade so event handlers see current values.
    #[cfg(feature = "javascript")]
    js_styles: js_dom::SharedStyles,

    /// Pending navigation actions from JavaScript (`location.assign`,
    /// `history.back`/`forward`).
    #[cfg(feature = "javascript")]
    js_nav_actions: js_dom::SharedNavActions,

    /// The focus, address and layout as the page's scripts see them.
    #[cfg(feature = "javascript")]
    js_page: js_dom::SharedPage,

    /// Whether the page was laid out since scripts were last told where
    /// its elements are.
    #[cfg(feature = "javascript")]
    js_boxes_stale: std::cell::Cell<bool>,

    /// The window size and scroll position scripts were last told about.
    #[cfg(feature = "javascript")]
    js_view: ((u32, u32), i32),

    /// Whether the pointer was over the page.
    #[cfg(feature = "javascript")]
    pointer_inside: bool,

    /// Persistent localStorage data shared across page navigations.
    #[cfg(feature = "javascript")]
    js_local_storage: js_dom::SharedLocalStorage,

    /// Shared flag set by DOM-mutating JS bindings (innerHTML, classList,
    /// style, setAttribute, …). Checked after every JS event dispatch so
    /// the widget can re-cascade + relayout when a handler mutated the
    /// page. Without this, clicking `<a onclick="this.classList.add(…)">`
    /// would update the DOM but leave rendering unchanged until the next
    /// navigation — the bug that broke old.reddit comment collapse.
    #[cfg(feature = "javascript")]
    js_dom_dirty: js_dom::SharedDirty,

    /// Shared canvas states keyed by DOM `NodeId`. Populated during
    /// layout for `<canvas>` elements, accessed by JS canvas bindings.
    #[cfg(feature = "javascript")]
    canvas_states: canvas::SharedCanvasMap,

    /// CSS transition engine for smooth property interpolation.
    transition_engine: css::transition::TransitionEngine,

    /// CSS animation engine for `@keyframes` animations.
    animation_engine: css::animation::AnimationEngine,

    /// Timestamp of the last `tick()` call for computing animation deltas.
    last_tick_time: Option<web_time::Instant>,

    /// Content Security Policy for the current page (parsed from HTTP
    /// response headers).
    page_csp: Option<loader::csp::CspPolicy>,

    /// What the current document is held to: `page_csp` plus its
    /// `<meta http-equiv>` policies, by position. Set by `load_html`.
    csp: widget::pipeline::page_csp::PageCsp,

    /// Page that started the load in progress, `None` for the user;
    /// `load_html` moves it to the new history entry.
    load_initiator: Option<String>,

    /// The page's CSP while reader mode shows our own generated page
    /// (whose `<style>` a `style-src 'self'` policy would block); put back
    /// when reader mode is toggled off.
    reader_saved_csp: Option<loader::csp::CspPolicy>,

    /// Persistent text measurement cache shared across layout passes.
    /// Cleared only when the effective font size changes (e.g. zoom).
    text_cache: layout::text_cache::SharedTextCache,

    /// Web font registry: loaded @font-face fonts for the current page.
    #[cfg(feature = "web-fonts")]
    font_registry: std::cell::RefCell<font::FontRegistry>,

    /// Cached glyph textures for web font rendering.
    /// Used by `render_web_font_text` during display list replay.
    #[cfg(feature = "web-fonts")]
    glyph_tex_cache: font::GlyphTextureCache,

    /// Whether `load_web_fonts` has already been attempted for the
    /// current page. Prevents re-issuing network fetches every tick
    /// when font loading fails (404, parse error).
    #[cfg(feature = "web-fonts")]
    fonts_load_attempted: bool,

    /// Last font size used for layout (base * zoom). When this changes
    /// the text cache is invalidated.
    last_effective_font_size: f32,

    /// Accumulated errors from page loading, parsing, and JS execution
    /// for the current page. Cleared on each new navigation.
    page_errors: Vec<BrowserError>,

    /// Cached display list for the current page content.
    /// Rebuilt only when layout changes; replayed on each frame.
    display_list: paint::display_list::DisplayList,

    /// Set when the display list was invalidated (navigation, restyle)
    /// and not yet re-recorded by `paint`. Tracked separately from
    /// `display_list.is_empty()`: a page that records no items at all
    /// (an empty `<body>`, a page of blank space) has an empty list
    /// after recording too, and must not keep requesting frames.
    display_list_stale: bool,

    /// Scroll Y position at which the display list was last recorded.
    /// When scroll changes, we replay with adjusted offsets instead of
    /// rebuilding. A full rebuild is forced when layout changes.
    display_list_scroll_y: i32,

    /// Scroll X position at which the display list was last recorded.
    display_list_scroll_x: i32,

    /// Scroll Y position that link_map regions are currently adjusted to.
    /// Used to compute per-frame deltas when shifting link regions during
    /// scroll-only replay (without re-recording the display list).
    link_map_scroll_y: i32,

    /// Scroll X position that link_map regions are currently adjusted to.
    link_map_scroll_x: i32,

    /// Per-element scroll offsets for nested scroll containers.
    /// Elements with `overflow: auto/scroll` whose content exceeds their
    /// box dimensions get an entry here, keyed by DOM node ID.
    nested_scroll_offsets: HashMap<NodeId, (f32, f32)>,

    /// When true, the entire viewport needs repainting even though
    /// the layout may not have changed (e.g. a hover colour).
    full_repaint_needed: bool,

    /// Optional diagnostic log hook. When set, the browser fires it
    /// at key milestones during navigation and image loading: page
    /// fetch start/end, response processing, image fetch start/end
    /// with sizes, etc. PSP wires this to its on-disk `eboot.log` so
    /// remote diagnostics can capture where a synchronous
    /// `navigate_vfs` is spending its time (or hanging).
    pub(crate) diag_log: Option<DiagLogFn>,
}

/// The styles to lay a page out with, at a zoom level.
pub(crate) fn zoomed(
    styles: &[Option<css::values::SharedStyle>],
    zoom: f32,
) -> std::borrow::Cow<'_, [Option<css::values::SharedStyle>]> {
    if zoom == 1.0 {
        return styles.into();
    }
    let mut styles = styles.to_vec();
    styles.iter_mut().flatten().for_each(|s| s.zoom(zoom));
    styles.into()
}

fn media_viewport(width: f32, height: f32) -> css::parser::MediaViewport {
    css::parser::MediaViewport {
        width,
        height,
        dark_mode: false,
        prefers_reduced_motion: false,
        hover: true,
        pointer: "fine",
    }
}

/// Boxed callback type for [`BrowserWidget::set_diag_log`].
pub type DiagLogFn = Box<dyn Fn(&str) + Send + Sync>;

impl BrowserWidget {
    /// Create a new browser widget with the given configuration.
    pub fn new(config: BrowserConfig) -> Self {
        let home = config.features.home_url.clone();
        let cache_bytes = config.cache_size_bytes();
        let smooth = config.smooth_scroll;
        let effective_font = config.default_font_size * config.zoom_level;
        Self {
            config,
            nav: NavigationController::new(&home),
            scroll: ScrollState::new(238, smooth), // 272 - 34
            cache: ResourceCache::new(cache_bytes),
            #[cfg(native_net)]
            cookie_jar: CookieJar::new(),
            state: LoadingState::Idle,
            error_message: None,
            document: None,
            styles: Vec::new(),
            layout_root: None,
            link_map: Vec::new(),
            href_map: HashMap::new(),
            selected_link: -1,
            focus: Focus::Content,
            url_edit: forms::TextEdit::default(),
            find: None,
            edit: None,
            popup: None,
            notice: None,
            last_click: None,
            hovered_href: None,
            document_id: 0,
            reader_mode: false,
            reader_html: None,
            window_x: 0,
            window_y: 0,
            window_w: 480,
            window_h: 272,
            layout_dirty: false,
            skip_nav_push: false,
            last_layout_w: 480,
            visited_urls: HashSet::new(),
            hover_node: None,
            last_cursor: None,
            focused_node: None,
            focused_age: 0,
            body_node_id: None,
            decoded_images: HashMap::new(),
            broken_image_urls: std::collections::HashSet::new(),
            mask_image_arcs: HashMap::new(),
            #[cfg(native_net)]
            io_thread: None,
            tls: None,
            #[cfg(native_net)]
            pending_page: None,
            #[cfg(native_net)]
            pending_io_images: HashMap::new(),
            #[cfg(native_net)]
            image_decode_tx: None,
            #[cfg(native_net)]
            image_decode_rx: None,
            #[cfg(native_net)]
            image_decode_in_flight: 0,
            image_textures: HashMap::new(),
            image_assign_pending: false,
            image_atlas: image_atlas::ImageAtlas::new(),
            retired_textures: Vec::new(),
            pending_images: Vec::new(),
            deferred_images: Vec::new(),
            decoded_image_bytes: 0,
            decoded_image_lru: std::collections::VecDeque::new(),
            cached_image_info: HashMap::new(),
            image_info_dirty: false,
            cached_author_sheets: Vec::new(),
            cached_author_sheet_positions: Vec::new(),
            external_stylesheets: Vec::new(),
            external_stylesheet_positions: Vec::new(),
            external_stylesheet_sources: Vec::new(),
            styled_viewport: (480, 272),
            media_dependent_css: false,
            #[cfg(native_net)]
            pending_io_stylesheets: std::collections::HashMap::new(),
            #[cfg(native_net)]
            pending_vfs_stylesheets: Vec::new(),
            #[cfg(native_net)]
            imported_stylesheet_urls: HashSet::new(),
            pending_external_css_apply: false,
            cached_inline_styles: Vec::new(),
            cached_selector_index: None,
            container_lookup: None,
            last_hover_time: None,
            #[cfg(feature = "javascript")]
            js_engine: None,
            #[cfg(feature = "javascript")]
            js_doc: None,
            #[cfg(feature = "javascript")]
            deferred_scripts: Vec::new(),
            #[cfg(feature = "javascript")]
            js_styles: std::rc::Rc::new(std::cell::RefCell::new(Vec::new())),
            #[cfg(feature = "javascript")]
            js_nav_actions: std::rc::Rc::new(std::cell::RefCell::new(Vec::new())),
            #[cfg(feature = "javascript")]
            js_page: js_dom::SharedPage::default(),
            #[cfg(feature = "javascript")]
            js_boxes_stale: std::cell::Cell::new(false),
            #[cfg(feature = "javascript")]
            js_view: ((480, 272), 0),
            #[cfg(feature = "javascript")]
            pointer_inside: false,
            #[cfg(feature = "javascript")]
            js_local_storage: std::rc::Rc::default(),
            #[cfg(feature = "javascript")]
            js_dom_dirty: std::rc::Rc::new(std::cell::Cell::new(false)),
            #[cfg(feature = "javascript")]
            canvas_states: std::rc::Rc::new(std::cell::RefCell::new(HashMap::new())),
            transition_engine: css::transition::TransitionEngine::new(),
            animation_engine: css::animation::AnimationEngine::new(),
            last_tick_time: None,
            page_csp: None,
            csp: Default::default(),
            load_initiator: None,
            reader_saved_csp: None,
            text_cache: layout::text_cache::new_shared_cache(),
            #[cfg(feature = "web-fonts")]
            font_registry: std::cell::RefCell::new(font::FontRegistry::new()),
            #[cfg(feature = "web-fonts")]
            glyph_tex_cache: font::GlyphTextureCache::new(),
            #[cfg(feature = "web-fonts")]
            fonts_load_attempted: false,
            last_effective_font_size: effective_font,
            page_errors: Vec::new(),
            display_list: paint::display_list::DisplayList::new(),
            display_list_stale: false,
            display_list_scroll_y: 0,
            display_list_scroll_x: 0,
            link_map_scroll_y: 0,
            link_map_scroll_x: 0,
            nested_scroll_offsets: HashMap::new(),
            full_repaint_needed: true,
            diag_log: None,
        }
    }

    /// Attach a TLS provider for HTTPS and Gemini support.
    ///
    /// Safe to call at any time, including while the background I/O
    /// thread is running: the thread holds its own `Arc` clone, so the
    /// previous provider stays alive until the thread is done with it.
    /// If the I/O thread is idle it is retired so the next network
    /// request respawns it with the new provider; if requests are in
    /// flight it keeps the old provider until it is next recreated.
    pub fn set_tls_provider(&mut self, provider: Box<dyn oasis_net::tls::TlsProvider>) {
        self.tls = Some(std::sync::Arc::from(provider));
        #[cfg(native_net)]
        if self
            .io_thread
            .as_ref()
            .is_some_and(|io| io.in_flight() == 0)
        {
            // Idle worker is parked in `recv()`; dropping closes its
            // channel and the join returns promptly.
            self.io_thread = None;
        }
    }

    /// Install a diagnostic log hook. The browser fires it at key
    /// milestones during navigation and image loading so an embedder
    /// can capture where a synchronous `navigate_vfs` is spending its
    /// time. Used by the PSP backend to write to its on-disk
    /// `eboot.log` for remote diagnostics.
    pub fn set_diag_log(&mut self, hook: DiagLogFn) {
        self.diag_log = Some(hook);
    }

    /// Internal: fire the diagnostic log hook if installed.
    pub(crate) fn diag(&self, msg: &str) {
        if let Some(ref hook) = self.diag_log {
            hook(msg);
        }
    }

    /// Update the window position and size (called by the WM).
    ///
    /// Marks layout dirty if the viewport width changed, since layout
    /// depends on the available width for line breaking and block sizing.
    pub fn set_window(&mut self, x: i32, y: i32, w: u32, h: u32) {
        if w != self.window_w || h != self.window_h {
            self.layout_dirty = true;
        }
        // Position change requires display list rebuild (absolute coords).
        if x != self.window_x || y != self.window_y {
            self.full_repaint_needed = true;
        }
        self.window_x = x;
        self.window_y = y;
        self.window_w = w;
        self.window_h = h;
        let vh = self.config.content_height(h) as i32;
        self.scroll.set_viewport_height(vh);
        self.scroll.set_viewport_width(w as i32);
    }

    /// Adopt the chrome colors of `themed` (a config built for a new
    /// skin theme, [`BrowserConfig::from_skin_theme`]) while keeping this
    /// session's features, zoom and limits. Hosts call it on a skin swap
    /// so an open browser doesn't keep the previous skin's chrome.
    pub fn apply_chrome_theme(&mut self, themed: &BrowserConfig) {
        let c = &mut self.config;
        c.chrome_bg = themed.chrome_bg;
        c.chrome_text = themed.chrome_text;
        c.chrome_button_bg = themed.chrome_button_bg;
        c.chrome_button_hover = themed.chrome_button_hover;
        c.url_bar_bg = themed.url_bar_bg;
        c.url_bar_text = themed.url_bar_text;
        c.status_bar_bg = themed.status_bar_bg;
        c.status_bar_text = themed.status_bar_text;
        c.default_link_color = themed.default_link_color;
        c.use_themed_chrome = themed.use_themed_chrome;
        self.full_repaint_needed = true;
    }

    /// Returns whether the layout tree needs rebuilding.
    pub fn is_layout_dirty(&self) -> bool {
        self.layout_dirty
    }

    /// The size of the viewport in CSS pixels.
    pub(crate) fn css_viewport(&self) -> (f32, f32) {
        let zoom = self.config.zoom_level;
        let h = self.config.content_height(self.window_h);
        (self.window_w as f32 / zoom, h as f32 / zoom)
    }

    /// What the page's media queries are evaluated against.
    pub(crate) fn media_viewport(&self) -> css::parser::MediaViewport {
        let (width, height) = self.css_viewport();
        media_viewport(width, height)
    }

    /// Whether the next [`Self::paint`] would draw something different
    /// from the last one, i.e. the host must not elide the frame.
    ///
    /// Call after [`Self::tick`] (which folds finished image decodes,
    /// stylesheet arrivals, CSS animation/transition steps and fired JS
    /// timers into the dirty flags below) and after input dispatch. A
    /// page still loading counts as changing: the chrome shows progress
    /// and resources land without further input. Pending JS timers alone
    /// don't: `tick` keeps running them on elided frames, and one that
    /// fires marks the layout dirty.
    ///
    /// A fresh navigation or restyle invalidates the display list;
    /// the frame that re-records it is wanted, later ones are not (even
    /// when the page records no display items at all).
    pub fn wants_frame(&self) -> bool {
        let repaint_pending = self.layout_dirty
            || self.full_repaint_needed
            || self.image_info_dirty
            || (self.layout_root.is_some() && self.display_list_stale)
            // Scroll not yet painted (`paint` syncs the link-map offset
            // on every scroll replay or re-record).
            || self.link_map_scroll_y != self.scroll.scroll_y
            || self.link_map_scroll_x != self.scroll.scroll_x;
        let loading = self.state == LoadingState::Loading
            || !self.pending_images.is_empty()
            || self.pending_external_css_apply;
        #[cfg(native_net)]
        let loading = loading
            || self.pending_page.is_some()
            || !self.pending_io_images.is_empty()
            || self.image_decode_in_flight > 0
            || !self.pending_io_stylesheets.is_empty()
            || !self.pending_vfs_stylesheets.is_empty();
        let animating = self.animation_engine.has_active()
            || self.transition_engine.has_active()
            || self.scroll.is_animating();
        #[cfg(feature = "javascript")]
        let animating = animating || !self.deferred_scripts.is_empty();
        repaint_pending || loading || animating
    }

    /// Rebuild layout from cached DOM/styles if the viewport changed.
    /// Returns `true` if relayout was performed, `false` if skipped.
    pub fn relayout_if_dirty(&mut self) -> bool {
        if !self.layout_dirty {
            return false;
        }
        if self.document.is_none() || self.styles.is_empty() {
            self.layout_dirty = false;
            return false;
        }

        // A resize can flip `@media` conditions: re-parse and re-cascade
        // before laying out at the new size.
        self.restyle_for_viewport_if_needed();

        self.refresh_image_info();
        let doc = self
            .document
            .as_ref()
            .expect("guarded by is_none() early return above");
        let content_h = self.config.content_height(self.window_h);
        let base_url = self.nav.current_url().map(String::from);
        layout_measurer!(self, measurer);
        let viewport_w = self.window_w as f32;
        let viewport_h = content_h as f32;
        let zoom = self.config.zoom_level;
        let layout_root = layout::block::build_layout_tree(
            doc,
            &zoomed(&self.styles, zoom),
            measurer,
            viewport_w,
            viewport_h,
            base_url.as_deref(),
            &self.cached_image_info,
        );

        #[cfg(feature = "javascript")]
        {
            self.canvas_states.borrow_mut().clear();
            canvas::collect_canvas_states(&layout_root, &self.canvas_states);
        }

        self.layout_root = Some(layout_root);
        self.image_assign_pending = true;
        self.link_map.clear();
        self.last_layout_w = self.window_w;
        self.layout_dirty = false;
        #[cfg(feature = "javascript")]
        self.js_boxes_stale.set(true);
        self.scroll.set_content_height(
            self.layout_root
                .as_ref()
                .map_or(0, |l| l.scrollable_height() as i32),
        );
        self.search_page();
        self.follow_caret();
        true
    }

    // Navigation/loading methods → widget/pipeline/
    // Image loading methods → widget/images.rs
    // Paint methods → widget/paint.rs
    // Input handling methods → widget/input/

    // ---------------------------------------------------------------
    // Accessors
    // ---------------------------------------------------------------

    /// Get the window X position (set by the WM).
    pub fn window_x(&self) -> i32 {
        self.window_x
    }

    /// Get the window Y position (set by the WM).
    pub fn window_y(&self) -> i32 {
        self.window_y
    }

    /// Get the window width (set by the WM).
    pub fn window_w(&self) -> u32 {
        self.window_w
    }

    /// Get the window height (set by the WM).
    pub fn window_h(&self) -> u32 {
        self.window_h
    }

    /// Get the title of the current page.
    pub fn title(&self) -> Option<&str> {
        self.nav.current_title()
    }

    /// Get the URL of the current page.
    pub fn current_url(&self) -> Option<&str> {
        self.nav.current_url()
    }

    /// Get the current loading state.
    pub fn loading_state(&self) -> LoadingState {
        self.state
    }

    /// Check if reader mode is active.
    pub fn is_reader_mode(&self) -> bool {
        self.reader_mode
    }

    /// Get an immutable reference to the navigation controller.
    pub fn navigation(&self) -> &NavigationController {
        &self.nav
    }

    /// Get a mutable reference to the navigation controller.
    pub fn navigation_mut(&mut self) -> &mut NavigationController {
        &mut self.nav
    }

    /// Get the current error message, if any.
    pub fn error_message(&self) -> Option<&str> {
        self.error_message.as_deref()
    }

    /// Number of in-flight requests on the background I/O thread, or
    /// `None` if the thread was never spawned (WASM/PSP or a pure
    /// offline session).
    ///
    /// Exposed so screenshot tests and embedders can drive `tick()` to
    /// quiescence when external stylesheets and images are still in
    /// flight after `load_html()`.
    #[cfg(native_net)]
    pub fn io_thread_in_flight(&self) -> Option<usize> {
        self.io_thread.as_ref().map(|t| t.in_flight())
    }

    /// Stub for platforms without a dedicated I/O thread — always
    /// reports zero in-flight requests so drain loops terminate
    /// immediately.
    #[cfg(not(native_net))]
    pub fn io_thread_in_flight(&self) -> Option<usize> {
        None
    }

    /// Accumulated errors from the current page (network, parse, JS).
    ///
    /// Cleared on each new navigation. Useful for developer tooling
    /// or debugging pages that fail to load correctly.
    pub fn errors(&self) -> &[BrowserError] {
        &self.page_errors
    }

    /// Record a browser error for the current page.
    pub(crate) fn record_error(&mut self, kind: BrowserErrorKind, message: impl Into<String>) {
        self.page_errors.push(BrowserError {
            kind,
            message: message.into(),
        });
    }

    /// Get the scroll state.
    pub fn scroll(&self) -> &ScrollState {
        &self.scroll
    }

    /// Get a mutable reference to the scroll state.
    pub fn scroll_mut(&mut self) -> &mut ScrollState {
        &mut self.scroll
    }

    // ---------------------------------------------------------------
    // Zoom / text scaling
    // ---------------------------------------------------------------

    /// Current zoom level (1.0 = 100%).
    pub fn zoom_level(&self) -> f32 {
        self.config.zoom_level
    }

    /// Effective font size after applying zoom.
    pub fn effective_font_size(&self) -> f32 {
        self.config.default_font_size * self.config.zoom_level
    }

    /// Zoom in by 25% (max 3.0x).
    pub fn zoom_in(&mut self) {
        let new_zoom = (self.config.zoom_level * 1.25).min(3.0);
        self.set_zoom(new_zoom);
    }

    /// Zoom out by 20% (min 0.5x).
    pub fn zoom_out(&mut self) {
        let new_zoom = (self.config.zoom_level * 0.8).max(0.5);
        self.set_zoom(new_zoom);
    }

    /// Reset zoom to 1.0x.
    pub fn reset_zoom(&mut self) {
        self.set_zoom(1.0);
    }

    /// Set an explicit zoom level, clamped to 0.5..=3.0.
    ///
    /// Invalidates the text measurement cache and marks layout dirty.
    fn set_zoom(&mut self, level: f32) {
        let clamped = level.clamp(0.5, 3.0);
        if (clamped - self.config.zoom_level).abs() < f32::EPSILON {
            return;
        }
        let before = self.config.zoom_level;
        self.scroll.zoom(clamped / before);
        self.config.zoom_level = clamped;
        self.image_info_dirty = true;
        for (x, y) in self.nested_scroll_offsets.values_mut() {
            *x *= clamped / before;
            *y *= clamped / before;
        }
        // (The viewport has another size in CSS pixels.)
        self.styled_viewport = (0, 0);
        let new_effective = self.effective_font_size();
        if (new_effective - self.last_effective_font_size).abs() > f32::EPSILON {
            // Font size changed -- clear persistent text cache.
            self.text_cache.borrow_mut().clear();
            self.last_effective_font_size = new_effective;
        }
        self.layout_dirty = true;
    }
}

// -----------------------------------------------------------------------
// Tests -- extracted to browser_tests.rs to keep lib.rs focused on the
// BrowserWidget struct definition, accessors, and module wiring.
// -----------------------------------------------------------------------

#[cfg(test)]
#[path = "browser_tests.rs"]
mod tests;

#[cfg(test)]
mod pixel_tests;
#[cfg(test)]
mod relayout_tests;

#[cfg(test)]
mod sizing_tests;

#[cfg(all(test, native_net))]
mod e2e_tests;
