//! OASIS_OS coordination layer.
//!
//! Ties the subsystem crates into a shell a host can drive: the dashboard,
//! status / bottom bars, desktop taskbar and start menu, the terminal's SDI
//! scene ([`terminal_sdi`]) and the dashboard media pages ([`media_page`]),
//! the app runtime ([`apps`]: `AppRunner` + `AppRegistry`, with the `App`
//! trait from `oasis-app-core`), plugins, scripting, the agent / MCP
//! commands and transfers. It knows no concrete app (hosts get the
//! built-in apps from the `oasis-apps` bundle) and calls no platform API:
//! everything platform-specific goes through the backend traits.
//!
//! # Public API
//!
//! The [`prelude`] module re-exports the most commonly used types for
//! convenient single-import access. The foundation and subsystem crates
//! are re-exported as modules (`backend`, `sdi`, `skin`, `vfs`, `wm`, ...)
//! so hosts can depend on `oasis-core` alone.
//!
//! # Feature flags
//!
//! - `tls-rustls` (default) — TLS 1.3 through rustls for HTTPS / Gemini
//!   (`oasis-net/tls-rustls`). The PSP build uses embedded-tls instead.
//! - `skin-ttf` (default) — `skin lint` parses skin fonts with fontdue
//!   (`oasis-skin/ttf`); without it only existence and size are checked.
//! - `javascript` — QuickJS-NG in the browser (`oasis-browser/javascript`).
//!
//! The workspace dependency entry turns the defaults off, so hosts name the ones
//! they want (`oasis-app` enables `tls-rustls` + `skin-ttf`).

// -----------------------------------------------------------------------
// Re-exports from oasis-types (foundation types and traits)
// -----------------------------------------------------------------------

pub use oasis_types::backend;
pub use oasis_types::config;
pub use oasis_types::error;
pub use oasis_types::input;
pub use oasis_types::ipc;
pub use oasis_types::tls;

pub use oasis_types::bitmap_font;
pub use oasis_types::color;
pub use oasis_types::geometry;
pub use oasis_types::nine_patch;
#[doc(hidden)]
pub use oasis_types::pbp;
pub use oasis_types::shadow;

// -----------------------------------------------------------------------
// Sub-crate re-exports
// -----------------------------------------------------------------------

pub use oasis_audio as audio;
pub use oasis_browser as browser;
pub use oasis_i18n as i18n;
pub use oasis_net as net;
pub use oasis_platform as platform;
pub use oasis_sdi as sdi;
pub use oasis_skin as skin;
pub use oasis_skin::active_theme;
pub use oasis_ui as ui;
pub use oasis_vector as vector;
pub use oasis_vfs as vfs;
pub use oasis_wm as wm;

// -----------------------------------------------------------------------
// Core-owned modules
// -----------------------------------------------------------------------

pub mod agent;
pub mod ansi;
pub mod apps;
pub mod bottombar;
pub mod clipboard;
pub mod cursor;
pub mod dashboard;
pub mod image_layers;
pub mod media_page;
pub mod mode;
pub mod osk;
pub mod plugin;
pub mod popup;
pub mod script;
pub mod settings;
pub mod shell_chrome;
pub mod startmenu;
pub mod statusbar;
pub mod taskbar;
mod term_wrap;
pub mod terminal;
pub mod terminal_sdi;
pub mod text_fit;
pub mod toast;
pub mod transfer;
pub mod transition;
pub mod update;
pub mod vector_overlay;
pub mod wallpaper;
pub mod window_switcher;

// -----------------------------------------------------------------------
// Prelude -- curated public API surface
// -----------------------------------------------------------------------

/// Commonly used types and traits for embedding OASIS_OS.
///
/// ```ignore
/// use oasis_core::prelude::*;
/// ```
pub mod prelude {
    // Backend traits
    pub use oasis_types::backend::{
        AudioBackend, AudioTrackId, ClipboardBackend, Color, InMemoryClipboard, InputBackend,
        NetworkBackend, SdiBackend, SdiCore, TextureId,
    };

    // Error handling
    pub use oasis_types::error::{OasisError, Result};

    // Input
    pub use oasis_types::input::{Button, InputEvent, Key, Modifiers, Trigger};

    // Configuration
    pub use oasis_types::config::OasisConfig;

    // Scene graph
    pub use oasis_sdi::SdiRegistry;

    // Skin / theme
    pub use oasis_skin::active_theme::ActiveTheme;
    pub use oasis_skin::{Skin, SkinFeatures, resolve_skin};

    // VFS
    pub use oasis_vfs::{MemoryVfs, Vfs};

    // Platform
    pub use oasis_platform::DesktopPlatform;

    // Terminal
    pub use crate::terminal::{
        CommandOutput, CommandRegistry, CommandSignal, Environment, register_builtins,
    };

    // Apps / Dashboard
    pub use crate::apps::{AppAction, AppRunner};
    pub use crate::dashboard::{DashboardConfig, DashboardState, discover_apps};

    // Window management
    pub use oasis_wm::manager::WindowManager;
    pub use oasis_wm::window::{WindowConfig, WindowType};

    // UI chrome
    pub use crate::bottombar::BottomBar;
    pub use crate::cursor::CursorState;
    pub use crate::startmenu::StartMenuState;
    pub use crate::statusbar::StatusBar;
    pub use crate::taskbar::Taskbar;
}
