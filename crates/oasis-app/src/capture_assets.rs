//! Shared skin-asset setup for the screenshot capture binaries.
//!
//! Mirrors the runtime `refresh_skin_assets` path in the main binary:
//! layout `texture =` uploads, top-tab pill textures, image decal layers,
//! WM nine-patch chrome, and the themed software cursor — so captures
//! exercise the same skin features the live shell renders. Every helper
//! is a no-op for skins without the corresponding assets.
//!
//! [`render_scene`] draws one frame the way the live shell does.

use oasis_backend_sdl::SdlBackend;
use oasis_core::active_theme::ActiveTheme;
use oasis_core::backend::{SdiCore, TextureId};
use oasis_core::dashboard::DashboardState;
use oasis_core::nine_patch::NinePatchSlices;
use oasis_core::sdi::SdiRegistry;
use oasis_core::skin::Skin;
use oasis_core::startmenu::StartMenuState;
use oasis_core::statusbar::StatusBar;

/// Upload layout `texture =` / `nine_patch` assets, top-tab pill
/// textures, and image decal layers. Call after `skin.apply_layout`.
pub fn setup(
    skin: &Skin,
    at: &ActiveTheme,
    sdi: &mut SdiRegistry,
    backend: &mut SdlBackend,
    status_bar: &mut StatusBar,
) {
    let _ = skin.upload_layout_textures(sdi, backend);
    status_bar.tab_texture_active =
        upload_asset(skin, at.bar.tab_texture_active.as_deref(), backend);
    status_bar.tab_texture_inactive =
        upload_asset(skin, at.bar.tab_texture_inactive.as_deref(), backend);
    let _ = oasis_core::image_layers::create_image_layers(
        sdi,
        backend,
        &at.image_layers,
        &skin.assets,
        at.screen_w,
        at.screen_h,
        1.0, // captures render at the skin's native resolution
    );
}

/// Create the static wallpaper object and return its texture, or -- when a
/// shader paints the background -- hide the layout backdrop that would
/// cover it.
pub fn setup_wallpaper(
    skin: &Skin,
    at: &ActiveTheme,
    sdi: &mut SdiRegistry,
    backend: &mut SdlBackend,
) -> anyhow::Result<Option<TextureId>> {
    if oasis_core::vector_overlay::get_shader_layer(at).is_some() {
        if let Ok(obj) = sdi.get_mut("content_bg") {
            obj.visible = false;
        }
        return Ok(None);
    }
    let (w, h) = (at.screen_w, at.screen_h);
    let pixels = oasis_core::wallpaper::generate_with_assets(w, h, at, &skin.assets);
    let tex = backend.load_texture(w, h, &pixels)?;
    oasis_core::terminal_sdi::setup_wallpaper(sdi, tex, w, h);
    Ok(Some(tex))
}

/// Upload a named skin asset as a texture (screenshot runs never destroy
/// textures — the process exits after the capture).
pub fn upload_asset(
    skin: &Skin,
    asset_key: Option<&str>,
    backend: &mut SdlBackend,
) -> Option<TextureId> {
    let asset = skin.assets.get(asset_key?)?;
    backend
        .load_texture(asset.width, asset.height, &asset.rgba)
        .ok()
}

/// Resolve the theme's `titlebar_nine_patch` / `frame_nine_patch` configs
/// into uploaded textures + slice metrics on a `WmTheme`.
pub fn resolve_wm_patches(
    skin: &Skin,
    theme: &mut oasis_core::wm::WmTheme,
    backend: &mut SdlBackend,
) {
    theme.titlebar_patch = upload_patch(skin, theme.titlebar_nine_patch.as_ref(), backend);
    theme.frame_patch = upload_patch(skin, theme.frame_nine_patch.as_ref(), backend);
}

fn upload_patch(
    skin: &Skin,
    config: Option<&(String, [u16; 4])>,
    backend: &mut SdlBackend,
) -> Option<(TextureId, NinePatchSlices)> {
    let (key, insets) = config?;
    let asset = skin.assets.get(key)?;
    let tex = backend
        .load_texture(asset.width, asset.height, &asset.rgba)
        .ok()?;
    let [left, top, right, bottom] = *insets;
    Some((
        tex,
        NinePatchSlices {
            tex_width: asset.width,
            tex_height: asset.height,
            left,
            top,
            right,
            bottom,
        },
    ))
}

/// Themed `[cursor]` pixels when the skin opts into a software cursor
/// with a texture; `None` means keep the procedural arrow.
pub fn themed_cursor(skin: &Skin, at: &ActiveTheme) -> Option<(Vec<u8>, u32, u32)> {
    if !skin.features.software_cursor {
        return None;
    }
    let asset = skin.assets.get(at.cursor_texture.as_ref()?)?;
    Some((asset.rgba.clone(), asset.width, asset.height))
}

/// The theme of a scene with open windows: the shell keeps the shader
/// wallpaper behind them but drops the vector background layers.
pub fn behind_windows(at: &ActiveTheme) -> ActiveTheme {
    let mut at = at.clone();
    at.background_layers.retain(|layer| {
        matches!(
            layer.kind,
            oasis_core::vector::background::LayerKind::Shader { .. }
        )
    });
    at
}

/// Draw the scene like the shell's frame -- shader wallpaper, SDI base
/// layer, vector background, dashboard glyphs (when `dashboard` is on
/// screen), SDI overlay, vector chrome, status glyphs -- and read it back
/// as RGBA.
///
/// `OASIS_FIXED_FRAME` overrides the animation frame for deterministic
/// captures.
pub fn render_scene(
    backend: &mut SdlBackend,
    sdi: &mut SdiRegistry,
    at: &ActiveTheme,
    dashboard: Option<&DashboardState>,
    start_menu: Option<&StartMenuState>,
) -> anyhow::Result<Vec<u8>> {
    use oasis_backend_sdl::shader_bridge::SdlShaderBridge;
    use oasis_core::vector_overlay as overlay;

    let (w, h) = (at.screen_w, at.screen_h);
    let frame: u32 = std::env::var("OASIS_FIXED_FRAME")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(30);
    let mut shader =
        overlay::get_shader_layer(at).and_then(|info| Some((SdlShaderBridge::new(w, h)?, info)));
    let split = at.icon.style == "vector" || !at.background_layers.is_empty();

    // Twice: `read_pixels` after the first presented frame.
    for pass in 0..2 {
        backend.clear(at.clear_color)?;
        if let Some((bridge, info)) = shader.as_mut() {
            let time = f64::from(frame) / 60.0;
            bridge.render_and_blit(backend, &info.name, time, &info.params);
        }
        if split {
            sdi.draw_base_layer(backend)?;
            overlay::render_vector_background(backend, at, frame)?;
            if let Some(dash) = dashboard {
                dash.render_vector_icons(backend, at, frame)?;
            }
            sdi.draw_overlay_layer(backend)?;
        } else {
            sdi.draw(backend)?;
        }
        if !at.chrome_layers.is_empty() {
            let mut cache = overlay::LayerOpsCache::new();
            overlay::render_vector_chrome(backend, at, frame, &mut cache)?;
            // The cache is per-capture but the backend lives on: free any
            // baked layer textures before the cache drops.
            cache.release_targets(backend);
        }
        oasis_core::statusbar::render_status_glyphs(backend, sdi)?;
        if let Some(menu) = start_menu {
            menu.render_icons(backend, sdi, at)?;
        }
        if pass == 0 {
            backend.swap_buffers()?;
        }
    }
    Ok(backend.read_pixels(0, 0, w, h)?)
}
