//! Instance lifecycle: `oasis_create` and `oasis_destroy`.

use std::collections::HashMap;
use std::os::raw::c_char;
use std::sync::Once;

use oasis_backend_ue5::{FfiInputBackend, Ue5AudioBackend, Ue5Backend};
use oasis_core::active_theme::ActiveTheme;
use oasis_core::backend::{AudioBackend, SdiCore};
use oasis_core::dashboard::{DashboardConfig, DashboardState, discover_apps};
use oasis_core::platform::DesktopPlatform;
use oasis_core::sdi::SdiRegistry;
use oasis_core::terminal::{CommandRegistry, register_builtins};
use oasis_core::vfs::{GameAssetVfs, Vfs};

use crate::handle::{ActiveHandle, OasisInstance, c_str_to_str, ffi_guard};

static INIT_LOGGER: Once = Once::new();

/// Default dashboard apps seeded into the VFS so `discover_apps` populates the
/// desktop. Mirrors the GUI app set seeded by the desktop app's `populate_demo_vfs`.
/// `discover_apps` only needs a directory per app; the active skin supplies icon art.
const DEMO_APPS: &[&str] = &[
    "Browser",
    "File Manager",
    "Internet Radio",
    "Music Player",
    "Settings",
    "TV Guide",
    "Terminal",
];

/// A fresh instance VFS: empty `/home`, `/etc`, `/tmp` and the dashboard
/// apps seeded under `/apps` (`discover_apps` scans `/apps` for one
/// subdirectory per app; without them the dashboard renders empty).
pub(crate) fn fresh_vfs() -> GameAssetVfs {
    let mut vfs = GameAssetVfs::new();
    vfs.add_base_dir("/home");
    vfs.add_base_dir("/etc");
    vfs.add_base_dir("/tmp");
    let _ = vfs.mkdir("/apps");
    for name in DEMO_APPS {
        let _ = vfs.mkdir(&format!("/apps/{name}"));
    }
    vfs
}

/// Create a new OASIS_OS instance.
///
/// `width` and `height` set the virtual screen resolution.
/// `skin_toml`, `layout_toml`, and `features_toml` are optional null-terminated
/// TOML strings. Pass null for any to use defaults.
///
/// This uses the default theme. To supply a skin's `theme.toml` and
/// `strings.toml` as well, use [`oasis_create_full`].
///
/// Returns an opaque handle, or null on failure.
///
/// # Safety
///
/// String pointers must be null or valid null-terminated C strings.
///
/// # Thread Safety
///
/// Caller must ensure single-threaded access to the returned handle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oasis_create(
    width: u32,
    height: u32,
    skin_toml: *const c_char,
    layout_toml: *const c_char,
    features_toml: *const c_char,
) -> *mut OasisInstance {
    ffi_guard("oasis_create", std::ptr::null_mut(), || {
        // SAFETY: Caller guarantees pointers are null or valid C strings per function safety contract.
        unsafe {
            create_instance(
                width,
                height,
                skin_toml,
                layout_toml,
                features_toml,
                std::ptr::null(),
                std::ptr::null(),
            )
        }
    })
}

/// Create a new OASIS_OS instance from a skin's full TOML set.
///
/// Identical to [`oasis_create`] but additionally accepts the skin's
/// `theme_toml` (color scheme) and `strings_toml` (localized display strings),
/// so the instance renders with the skin's real theme rather than the default.
///
/// All five TOML pointers are optional. A skin is only loaded when
/// `manifest_toml`, `layout_toml`, and `features_toml` are all non-null;
/// `theme_toml` and `strings_toml` fall back to defaults when null.
///
/// Returns an opaque handle, or null on failure.
///
/// # Safety
///
/// String pointers must be null or valid null-terminated C strings.
///
/// # Thread Safety
///
/// Caller must ensure single-threaded access to the returned handle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oasis_create_full(
    width: u32,
    height: u32,
    manifest_toml: *const c_char,
    layout_toml: *const c_char,
    features_toml: *const c_char,
    theme_toml: *const c_char,
    strings_toml: *const c_char,
) -> *mut OasisInstance {
    ffi_guard("oasis_create_full", std::ptr::null_mut(), || {
        // SAFETY: Caller guarantees pointers are null or valid C strings per function safety contract.
        unsafe {
            create_instance(
                width,
                height,
                manifest_toml,
                layout_toml,
                features_toml,
                theme_toml,
                strings_toml,
            )
        }
    })
}

/// Upload the skin's static wallpaper below the scene. Skins with a shader
/// background skip it (`render_frame` paints the shader first) and drop
/// their opaque content backdrop, as the desktop shell does.
fn setup_wallpaper(
    backend: &mut Ue5Backend,
    sdi: &mut SdiRegistry,
    at: &ActiveTheme,
    skin: &oasis_core::skin::Skin,
) {
    if oasis_core::vector_overlay::get_shader_layer(at).is_some() {
        if let Ok(obj) = sdi.get_mut("content_bg") {
            obj.visible = false;
        }
        return;
    }
    let (w, h) = (at.screen_w, at.screen_h);
    let pixels = oasis_core::wallpaper::generate_with_assets(w, h, at, &skin.assets);
    match backend.load_texture(w, h, &pixels) {
        Ok(tex) => oasis_core::terminal_sdi::setup_wallpaper(sdi, tex, w, h),
        Err(e) => log::warn!("oasis_create: wallpaper upload failed: {e}"),
    }
}

/// Shared instance construction for [`oasis_create`] and [`oasis_create_full`].
///
/// # Safety
///
/// All string pointers must be null or valid null-terminated C strings.
unsafe fn create_instance(
    width: u32,
    height: u32,
    manifest_toml: *const c_char,
    layout_toml: *const c_char,
    features_toml: *const c_char,
    theme_toml: *const c_char,
    strings_toml: *const c_char,
) -> *mut OasisInstance {
    INIT_LOGGER.call_once(|| {
        let _ = env_logger::try_init();
    });

    if width == 0 || height == 0 || width > 4096 || height > 4096 {
        log::error!(
            "oasis_create: invalid dimensions {}x{} (must be 1..=4096)",
            width,
            height,
        );
        return std::ptr::null_mut();
    }

    // SAFETY: Caller guarantees pointers are null or valid C strings per function safety contract.
    let manifest_str = unsafe { c_str_to_str(manifest_toml) };
    // SAFETY: Caller guarantees pointers are null or valid C strings per function safety contract.
    let layout_str = unsafe { c_str_to_str(layout_toml) };
    // SAFETY: Caller guarantees pointers are null or valid C strings per function safety contract.
    let features_str = unsafe { c_str_to_str(features_toml) };
    // SAFETY: Caller guarantees pointers are null or valid C strings per function safety contract.
    let theme_str = unsafe { c_str_to_str(theme_toml) };
    // SAFETY: Caller guarantees pointers are null or valid C strings per function safety contract.
    let strings_str = unsafe { c_str_to_str(strings_toml) };

    let mut backend = Ue5Backend::new(width, height);
    if backend.init(width, height).is_err() {
        return std::ptr::null_mut();
    }

    let input = FfiInputBackend::new();

    let mut audio = Ue5AudioBackend::new();
    let _ = audio.init();
    let mut sdi = SdiRegistry::new();
    let mut cmd_reg = CommandRegistry::new();
    register_builtins(&mut cmd_reg);
    // `cron` / `startup`: `oasis_tick` runs the due cron jobs.
    oasis_core::script::register_script_commands(&mut cmd_reg);

    let vfs = fresh_vfs();

    let platform = DesktopPlatform::new();

    // Try to load skin if the manifest, layout, and features TOML strings are
    // all provided. Theme and strings fall back to defaults when absent.
    let skin = match (manifest_str, layout_str, features_str) {
        (Some(m), Some(l), Some(f)) => oasis_core::skin::Skin::from_toml_full(
            m,
            l,
            f,
            theme_str.unwrap_or(""),
            strings_str.unwrap_or(""),
        )
        .inspect_err(|e| log::error!("oasis_create: skin rejected, running unskinned: {e}"))
        .ok(),
        (None, None, None) => None,
        _ => {
            log::error!(
                "oasis_create: a skin needs manifest, layout and features TOML (all \
                 non-null, valid UTF-8); running unskinned"
            );
            None
        },
    };

    // Scale the theme + layout to the requested buffer resolution (the desktop/
    // wasm app does the same via `Skin::active_theme` + `apply_layout_scaled`).
    // Without this the UI stays laid out for 480x272 regardless of buffer size.
    let active_theme = skin
        .as_ref()
        .map(|s| s.active_theme(width, height))
        .unwrap_or_else(|| ActiveTheme::default().with_screen_size(width, height));

    // Apply skin layout (scaled to the target resolution) if available.
    let dashboard = if let Some(ref skin) = skin {
        skin.apply_layout_scaled(&mut sdi, width, height);
        setup_wallpaper(&mut backend, &mut sdi, &active_theme, skin);
        let apps = discover_apps(&vfs, "/apps", None).unwrap_or_default();
        let dash_config = DashboardConfig::from_features(&skin.features, &active_theme);
        Some(DashboardState::new(dash_config, apps))
    } else {
        None
    };

    // Start button + menu, sized from the active theme. Items are empty for the
    // embedded demo (the button always renders; the popup is unused here).
    let start_menu =
        oasis_core::startmenu::StartMenuState::new_with_theme(Vec::new(), &active_theme);

    let instance = OasisInstance {
        backend,
        input,
        audio,
        sdi,
        cmd_reg,
        vfs,
        platform,
        skin,
        active_theme,
        dashboard,
        status_bar: oasis_core::statusbar::StatusBar::new(),
        bottom_bar: oasis_core::bottombar::BottomBar::new(),
        start_menu,
        cwd: "/".to_string(),
        background_layer_cache: oasis_core::vector_overlay::LayerOpsCache::new(),
        reported_render_errors: std::collections::BTreeSet::new(),
        callbacks: HashMap::new(),
        width,
        height,
        software_shader: None,
        clock: 0.0,
        shader_cache: Vec::new(),
        last_render_time: -1000.0,
        cron: oasis_core::script::CronScheduler::new(),
        #[cfg(feature = "_video")]
        video_state: None,
    };

    Box::into_raw(Box::new(instance))
}

/// Destroy an OASIS_OS instance and free its memory.
///
/// # Safety
///
/// `handle` must be a valid pointer returned by `oasis_create`, or null.
/// After this call, `handle` is invalid and must not be used.
///
/// # Thread Safety
///
/// Caller must ensure single-threaded access to the handle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oasis_destroy(handle: *mut OasisInstance) {
    ffi_guard("oasis_destroy", (), || {
        if handle.is_null() {
            return;
        }
        // Destroying from inside a callback would free the instance the
        // firing export is still using; refuse. The guard also stays held
        // through teardown, so a callback fired by it (audio `Shutdown`)
        // cannot re-enter.
        let Some(_active) = ActiveHandle::enter(handle, "oasis_destroy") else {
            return;
        };
        // SAFETY: Reclaiming ownership of handle allocated by `oasis_create` via
        // `Box::into_raw`; no other reference to it is live on this thread.
        let mut instance = unsafe { Box::from_raw(handle) };
        let _ = instance.audio.shutdown();
        let _ = instance.backend.shutdown();
        drop(instance);
    })
}
