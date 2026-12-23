//! Shared SDI object creation helpers.
//!
//! Consolidates the repeated patterns of create-if-missing + update for
//! common UI elements: text labels, thin borders, and metallic bezels.

use super::SdiRegistry;
use oasis_types::backend::Color;

/// Z-order constants for overlay layers.
pub const Z_BAR: i32 = 900;
pub const Z_BORDER: i32 = 901;
pub const Z_TEXT: i32 = 902;

/// Ensure an overlay text object exists and is visible.
///
/// Creates the object if missing, then places it at (`x`, `y`) with
/// `font_size` and `color` and marks it visible. Every call places it, not
/// only the first: labels move when their neighbours do (a taskbar title
/// next to a new button) and restyle on a skin change.
/// The caller should follow up with `sdi.get_mut(name)` to set `.text`.
pub fn ensure_text(
    sdi: &mut SdiRegistry,
    name: &str,
    x: i32,
    y: i32,
    font_size: u16,
    color: Color,
) {
    if !sdi.contains(name) {
        let obj = sdi.create(name);
        obj.w = 0;
        obj.h = 0;
        obj.overlay = true;
        obj.z = Z_TEXT;
    }
    if let Ok(obj) = sdi.get_mut(name) {
        obj.x = x;
        obj.y = y;
        obj.font_size = font_size;
        obj.text_color = color;
        obj.visible = true;
    }
}

/// Ensure a thin 1px border/line overlay exists and is visible.
pub fn ensure_border(
    sdi: &mut SdiRegistry,
    name: &str,
    x: i32,
    y: i32,
    w: u32,
    h: u32,
    color: Color,
) {
    if !sdi.contains(name) {
        let obj = sdi.create(name);
        obj.overlay = true;
        obj.z = Z_BORDER;
    }
    if let Ok(obj) = sdi.get_mut(name) {
        obj.x = x;
        obj.y = y;
        obj.w = w;
        obj.h = h;
        obj.color = color;
        obj.visible = true;
    }
}

/// Ensure a chrome/metallic bezel with all 4 edges.
///
/// Creates 5 SDI objects: fill (`name`), top (`{name}_t`), bottom (`{name}_b`),
/// left (`{name}_l`), and right (`{name}_r`).
pub fn ensure_chrome_bezel(
    sdi: &mut SdiRegistry,
    name: &str,
    x: i32,
    y: i32,
    w: u32,
    h: u32,
    style: &BezelStyle,
) {
    // Main fill.
    if !sdi.contains(name) {
        let obj = sdi.create(name);
        obj.overlay = true;
        obj.z = Z_BAR;
    }
    if let Ok(obj) = sdi.get_mut(name) {
        obj.x = x;
        obj.y = y;
        obj.w = w;
        obj.h = h;
        obj.color = style.fill;
        obj.visible = true;
    }

    // Four edges.
    let edges: [(&str, i32, i32, u32, u32, Color); 4] = [
        ("_t", x, y, w, 1, style.top),
        ("_b", x, y + h as i32 - 1, w, 1, style.bottom),
        ("_l", x, y, 1, h, style.left),
        ("_r", x + w as i32 - 1, y, 1, h, style.right),
    ];
    // One reusable buffer for the four suffixed names instead of a
    // format! allocation per edge per frame.
    let mut edge_name = String::with_capacity(name.len() + 2);
    edge_name.push_str(name);
    for (suffix, ex, ey, ew, eh, color) in &edges {
        edge_name.truncate(name.len());
        edge_name.push_str(suffix);
        ensure_border(sdi, &edge_name, *ex, *ey, *ew, *eh, *color);
    }
}

/// Style parameters for a chrome bezel.
pub struct BezelStyle {
    /// Fill color for the bezel interior.
    pub fill: Color,
    /// Color for the top edge highlight.
    pub top: Color,
    /// Color for the bottom edge shadow.
    pub bottom: Color,
    /// Color for the left edge highlight.
    pub left: Color,
    /// Color for the right edge shadow.
    pub right: Color,
}

impl BezelStyle {
    /// Chrome/silver metallic style matching PSIX.
    pub fn chrome() -> Self {
        Self {
            fill: Color::rgba(160, 170, 180, 80),
            top: Color::rgba(255, 255, 255, 120),
            bottom: Color::rgba(60, 70, 80, 140),
            left: Color::rgba(255, 255, 255, 80),
            right: Color::rgba(80, 90, 100, 120),
        }
    }
}

/// Hide a list of named SDI objects.
pub fn hide_objects(sdi: &mut SdiRegistry, names: &[&str]) {
    for name in names {
        if let Ok(obj) = sdi.get_mut(name) {
            obj.visible = false;
        }
    }
}

/// Hide a range of indexed SDI objects (`{prefix}0`, `{prefix}1`, ...).
pub fn hide_indexed(sdi: &mut SdiRegistry, prefix: &str, count: usize) {
    use std::fmt::Write as _;
    // Reuse one buffer across the loop instead of a format! per index.
    let mut name = String::with_capacity(prefix.len() + 4);
    for i in 0..count {
        name.clear();
        let _ = write!(name, "{prefix}{i}");
        if let Ok(obj) = sdi.get_mut(&name) {
            obj.visible = false;
        }
    }
}

/// Ensure a rounded filled overlay element exists and is visible.
///
/// Sets `border_radius` on the object for rounded rendering.
#[allow(clippy::too_many_arguments)]
pub fn ensure_rounded_fill(
    sdi: &mut SdiRegistry,
    name: &str,
    x: i32,
    y: i32,
    w: u32,
    h: u32,
    color: Color,
    radius: u16,
) {
    if !sdi.contains(name) {
        let obj = sdi.create(name);
        obj.overlay = true;
        obj.z = Z_BORDER;
    }
    if let Ok(obj) = sdi.get_mut(name) {
        obj.x = x;
        obj.y = y;
        obj.w = w;
        obj.h = h;
        obj.color = color;
        obj.visible = true;
        obj.border_radius = Some(radius);
    }
}

/// Ensure a pill-shaped tab element (rounded rect with stroke).
///
/// Creates a single SDI object with rounded corners and optional stroke.
/// Active tabs get a filled background; inactive tabs get stroke-only.
#[allow(clippy::too_many_arguments)]
pub fn ensure_pill(
    sdi: &mut SdiRegistry,
    name: &str,
    x: i32,
    y: i32,
    w: u32,
    h: u32,
    fill: Color,
    stroke_color: Color,
) {
    if !sdi.contains(name) {
        let obj = sdi.create(name);
        obj.overlay = true;
        obj.z = Z_BORDER;
    }
    if let Ok(obj) = sdi.get_mut(name) {
        obj.x = x;
        obj.y = y;
        obj.w = w;
        obj.h = h;
        obj.color = fill;
        obj.visible = true;
        obj.border_radius = Some(h as u16 / 2);
        obj.stroke_width = Some(1);
        obj.stroke_color = Some(stroke_color);
    }
}

/// Hide all bezel-related objects (fill + 4 edges).
pub fn hide_bezel(sdi: &mut SdiRegistry, name: &str) {
    if let Ok(obj) = sdi.get_mut(name) {
        obj.visible = false;
    }
    // One reusable buffer instead of five per-frame String allocations
    // (this runs every frame in the common no-bezel bottombar state).
    let mut buf = String::with_capacity(name.len() + 2);
    buf.push_str(name);
    for suffix in ["_t", "_b", "_l", "_r"] {
        buf.truncate(name.len());
        buf.push_str(suffix);
        if let Ok(obj) = sdi.get_mut(&buf) {
            obj.visible = false;
        }
    }
}

/// Ensure a focus ring (stroke-only outline) exists around a UI element.
///
/// Creates a single SDI object positioned around the target element with
/// the given offset, drawn as a stroke outline (no fill).
#[allow(clippy::too_many_arguments)]
pub fn ensure_focus_ring(
    sdi: &mut SdiRegistry,
    name: &str,
    x: i32,
    y: i32,
    w: u32,
    h: u32,
    color: Color,
    stroke_width: u16,
    offset: i32,
    radius: u16,
) {
    if !sdi.contains(name) {
        let obj = sdi.create(name);
        obj.overlay = true;
        obj.z = Z_BORDER + 1;
    }
    if let Ok(obj) = sdi.get_mut(name) {
        obj.x = x - offset;
        obj.y = y - offset;
        obj.w = w + (offset as u32) * 2;
        obj.h = h + (offset as u32) * 2;
        obj.color = Color::rgba(0, 0, 0, 0); // Transparent fill.
        obj.stroke_width = Some(stroke_width);
        obj.stroke_color = Some(color);
        obj.border_radius = Some(radius);
        obj.visible = true;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ensure_text_creates_and_shows() {
        let mut sdi = SdiRegistry::new();
        ensure_text(&mut sdi, "test_text", 10, 20, 8, Color::WHITE);
        assert!(sdi.contains("test_text"));
        assert!(sdi.get("test_text").unwrap().visible);
        assert_eq!(sdi.get("test_text").unwrap().x, 10);
    }

    /// Position, size and color used to stick to the first call's.
    #[test]
    fn ensure_text_moves_and_recolors_existing_text() {
        let mut sdi = SdiRegistry::new();
        ensure_text(&mut sdi, "t", 10, 20, 8, Color::WHITE);
        ensure_text(&mut sdi, "t", 30, 40, 16, Color::BLACK);
        let obj = sdi.get("t").unwrap();
        assert_eq!((obj.x, obj.y, obj.font_size), (30, 40, 16));
        assert_eq!(obj.text_color, Color::BLACK);
    }

    #[test]
    fn ensure_border_creates_and_shows() {
        let mut sdi = SdiRegistry::new();
        ensure_border(&mut sdi, "test_border", 5, 10, 100, 1, Color::WHITE);
        assert!(sdi.contains("test_border"));
        let obj = sdi.get("test_border").unwrap();
        assert_eq!(obj.w, 100);
        assert_eq!(obj.h, 1);
    }

    #[test]
    fn chrome_bezel_creates_five_objects() {
        let mut sdi = SdiRegistry::new();
        ensure_chrome_bezel(&mut sdi, "bz", 0, 0, 50, 20, &BezelStyle::chrome());
        assert!(sdi.contains("bz"));
        assert!(sdi.contains("bz_t"));
        assert!(sdi.contains("bz_b"));
        assert!(sdi.contains("bz_l"));
        assert!(sdi.contains("bz_r"));
    }

    #[test]
    fn hide_bezel_hides_all() {
        let mut sdi = SdiRegistry::new();
        ensure_chrome_bezel(&mut sdi, "bz", 0, 0, 50, 20, &BezelStyle::chrome());
        hide_bezel(&mut sdi, "bz");
        assert!(!sdi.get("bz").unwrap().visible);
        assert!(!sdi.get("bz_t").unwrap().visible);
    }

    #[test]
    fn hide_indexed_hides_range() {
        let mut sdi = SdiRegistry::new();
        for i in 0..3 {
            ensure_text(&mut sdi, &format!("item_{i}"), 0, 0, 8, Color::WHITE);
        }
        hide_indexed(&mut sdi, "item_", 3);
        assert!(!sdi.get("item_0").unwrap().visible);
        assert!(!sdi.get("item_2").unwrap().visible);
    }

    #[test]
    fn focus_ring_creates_stroke_object() {
        let mut sdi = SdiRegistry::new();
        ensure_focus_ring(
            &mut sdi,
            "ring",
            100,
            200,
            50,
            30,
            Color::rgba(100, 200, 255, 180),
            2,
            2,
            4,
        );
        assert!(sdi.contains("ring"));
        let obj = sdi.get("ring").unwrap();
        assert_eq!(obj.x, 98); // 100 - offset(2)
        assert_eq!(obj.y, 198); // 200 - offset(2)
        assert_eq!(obj.w, 54); // 50 + 2*2
        assert_eq!(obj.h, 34); // 30 + 2*2
        assert_eq!(obj.stroke_width, Some(2));
        assert_eq!(obj.border_radius, Some(4));
        assert_eq!(obj.color.a, 0); // Transparent fill.
    }
}
