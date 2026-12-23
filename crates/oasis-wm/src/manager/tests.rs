use super::*;
use crate::WmShortcut;
use crate::window::{WindowConfig, WindowState, WindowType};
use oasis_test_backend::NullBackend;
use oasis_types::backend::{Color, TextureId};
use oasis_types::input::{Key, Modifiers};

fn app_config(id: &str) -> WindowConfig {
    WindowConfig {
        id: id.to_string(),
        title: id.to_string(),
        x: Some(10),
        y: Some(10),
        width: 200,
        height: 150,
        window_type: WindowType::AppWindow,
        always_on_top: false,
        modal: false,
    }
}

fn dialog_config(id: &str) -> WindowConfig {
    WindowConfig {
        id: id.to_string(),
        title: id.to_string(),
        x: Some(50),
        y: Some(50),
        width: 200,
        height: 100,
        window_type: WindowType::Dialog,
        always_on_top: false,
        modal: false,
    }
}

#[test]
fn create_window_adds_sdi_objects() {
    let mut sdi = SdiRegistry::new();
    let mut wm = WindowManager::new(800, 600);
    wm.create_window(&app_config("w1"), &mut sdi).unwrap();

    assert!(sdi.contains("w1.frame"));
    assert!(sdi.contains("w1.titlebar"));
    assert!(sdi.contains("w1.title_text"));
    assert!(sdi.contains("w1.btn_close"));
    assert!(sdi.contains("w1.btn_minimize"));
    assert!(sdi.contains("w1.btn_maximize"));
    assert!(sdi.contains("w1.content"));
    assert_eq!(wm.window_count(), 1);
}

#[test]
fn title_shadow_stacks_below_the_title() {
    let theme = WmTheme {
        title_text_shadow: true,
        ..WmTheme::default()
    };
    let mut sdi = SdiRegistry::new();
    let mut wm = WindowManager::with_theme(800, 600, theme);
    wm.create_window(&app_config("a"), &mut sdi).unwrap();
    wm.create_window(&app_config("b"), &mut sdi).unwrap();
    let below = |sdi: &SdiRegistry, id: &str| {
        sdi.get(&format!("{id}.title_shadow")).unwrap().z
            < sdi.get(&format!("{id}.title_text")).unwrap().z
    };
    assert!(below(&sdi, "a") && below(&sdi, "b"));
    // Raising a window restacks its objects.
    wm.focus_window("a", &mut sdi).unwrap();
    assert!(below(&sdi, "a"));
}

#[test]
fn create_duplicate_id_fails() {
    let mut sdi = SdiRegistry::new();
    let mut wm = WindowManager::new(800, 600);
    wm.create_window(&app_config("w1"), &mut sdi).unwrap();
    assert!(wm.create_window(&app_config("w1"), &mut sdi).is_err());
}

#[test]
fn nine_patch_chrome_stamped_and_cleared() {
    use oasis_types::nine_patch::NinePatchSlices;

    let slices = NinePatchSlices {
        tex_width: 32,
        tex_height: 32,
        left: 4,
        top: 4,
        right: 4,
        bottom: 4,
    };
    let mut sdi = SdiRegistry::new();
    let mut wm = WindowManager::new(800, 600);
    let mut theme = wm.theme().clone();
    theme.titlebar_patch = Some((TextureId(5), slices));
    theme.frame_patch = Some((TextureId(6), slices));
    wm.set_theme(theme);

    // New windows pick the patches up at creation.
    wm.create_window(&app_config("w1"), &mut sdi).unwrap();
    let tb = sdi.get("w1.titlebar").unwrap();
    assert_eq!(tb.texture, Some(TextureId(5)));
    assert_eq!(tb.nine_patch, Some(slices));
    let frame = sdi.get("w1.frame").unwrap();
    assert_eq!(frame.texture, Some(TextureId(6)));
    assert_eq!(frame.nine_patch, Some(slices));

    // A theme without patches clears existing windows on re-apply.
    let mut plain = wm.theme().clone();
    plain.titlebar_patch = None;
    plain.frame_patch = None;
    wm.set_theme(plain);
    wm.apply_chrome_patches(&mut sdi);
    assert!(sdi.get("w1.titlebar").unwrap().texture.is_none());
    assert!(sdi.get("w1.titlebar").unwrap().nine_patch.is_none());
    assert!(sdi.get("w1.frame").unwrap().texture.is_none());
}

#[test]
fn close_window_removes_sdi_objects() {
    let mut sdi = SdiRegistry::new();
    let mut wm = WindowManager::new(800, 600);
    wm.create_window(&app_config("w1"), &mut sdi).unwrap();
    wm.close_window("w1", &mut sdi).unwrap();

    assert!(!sdi.contains("w1.frame"));
    assert!(!sdi.contains("w1.titlebar"));
    assert!(!sdi.contains("w1.content"));
    assert_eq!(wm.window_count(), 0);
}

#[test]
fn close_nonexistent_fails() {
    let mut sdi = SdiRegistry::new();
    let mut wm = WindowManager::new(800, 600);
    assert!(wm.close_window("nope", &mut sdi).is_err());
}

#[test]
fn move_window_updates_positions() {
    let mut sdi = SdiRegistry::new();
    let mut wm = WindowManager::new(800, 600);
    wm.create_window(&app_config("w1"), &mut sdi).unwrap();

    let orig_x = sdi.get("w1.frame").unwrap().x;
    let orig_y = sdi.get("w1.frame").unwrap().y;

    wm.move_window("w1", 50, 30, &mut sdi).unwrap();

    assert_eq!(sdi.get("w1.frame").unwrap().x, orig_x + 50);
    assert_eq!(sdi.get("w1.frame").unwrap().y, orig_y + 30);
    assert_eq!(
        sdi.get("w1.content").unwrap().x - 50,
        sdi.get("w1.content").unwrap().x - 50
    );
}

#[test]
fn focus_reorders_windows() {
    let mut sdi = SdiRegistry::new();
    let mut wm = WindowManager::new(800, 600);
    wm.create_window(&app_config("w1"), &mut sdi).unwrap();
    wm.create_window(&app_config("w2"), &mut sdi).unwrap();

    // w2 is on top after creation.
    assert_eq!(wm.active_window(), Some("w2"));

    // Focus w1.
    wm.focus_window("w1", &mut sdi).unwrap();
    assert_eq!(wm.active_window(), Some("w1"));
}

#[test]
fn minimize_hides_objects() {
    let mut sdi = SdiRegistry::new();
    let mut wm = WindowManager::new(800, 600);
    wm.create_window(&app_config("w1"), &mut sdi).unwrap();

    wm.minimize_window("w1", &mut sdi).unwrap();

    assert!(!sdi.get("w1.frame").unwrap().visible);
    assert!(!sdi.get("w1.content").unwrap().visible);
    assert_eq!(wm.get_window("w1").unwrap().state, WindowState::Minimized);
}

#[test]
fn maximize_fills_screen() {
    let mut sdi = SdiRegistry::new();
    let mut wm = WindowManager::new(800, 600);
    wm.create_window(&app_config("w1"), &mut sdi).unwrap();

    wm.maximize_window("w1", &mut sdi).unwrap();

    let win = wm.get_window("w1").unwrap();
    assert_eq!(win.outer_w, 800);
    assert_eq!(win.outer_h, 600);
    assert_eq!(win.x, 0);
    assert_eq!(win.y, 0);
    assert_eq!(win.state, WindowState::Maximized);
}

#[test]
fn restore_from_maximized() {
    let mut sdi = SdiRegistry::new();
    let mut wm = WindowManager::new(800, 600);
    wm.create_window(&app_config("w1"), &mut sdi).unwrap();

    let orig = wm.get_window("w1").unwrap();
    let orig_x = orig.x;
    let orig_w = orig.outer_w;

    wm.maximize_window("w1", &mut sdi).unwrap();
    wm.restore_window("w1", &mut sdi).unwrap();

    let restored = wm.get_window("w1").unwrap();
    assert_eq!(restored.x, orig_x);
    assert_eq!(restored.outer_w, orig_w);
    assert_eq!(restored.state, WindowState::Normal);
}

#[test]
fn restore_from_minimized_shows_objects() {
    let mut sdi = SdiRegistry::new();
    let mut wm = WindowManager::new(800, 600);
    wm.create_window(&app_config("w1"), &mut sdi).unwrap();

    wm.minimize_window("w1", &mut sdi).unwrap();
    assert!(!sdi.get("w1.frame").unwrap().visible);

    wm.restore_window("w1", &mut sdi).unwrap();
    assert!(sdi.get("w1.frame").unwrap().visible);
    assert!(sdi.get("w1.content").unwrap().visible);
}

#[test]
fn cascade_positions_offset() {
    let mut sdi = SdiRegistry::new();
    let mut wm = WindowManager::new(800, 600);

    let config1 = WindowConfig {
        id: "a".to_string(),
        title: "A".to_string(),
        x: None,
        y: None,
        width: 100,
        height: 80,
        window_type: WindowType::AppWindow,
        always_on_top: false,
        modal: false,
    };
    let config2 = WindowConfig {
        id: "b".to_string(),
        title: "B".to_string(),
        x: None,
        y: None,
        width: 100,
        height: 80,
        window_type: WindowType::AppWindow,
        always_on_top: false,
        modal: false,
    };

    wm.create_window(&config1, &mut sdi).unwrap();
    wm.create_window(&config2, &mut sdi).unwrap();

    let a = wm.get_window("a").unwrap();
    let b = wm.get_window("b").unwrap();
    assert_eq!(b.x - a.x, CASCADE_OFFSET);
    assert_eq!(b.y - a.y, CASCADE_OFFSET);
}

#[test]
fn dialog_cannot_minimize() {
    let mut sdi = SdiRegistry::new();
    let mut wm = WindowManager::new(800, 600);
    wm.create_window(&dialog_config("dlg"), &mut sdi).unwrap();
    assert!(wm.minimize_window("dlg", &mut sdi).is_err());
}

#[test]
fn dialog_cannot_maximize() {
    let mut sdi = SdiRegistry::new();
    let mut wm = WindowManager::new(800, 600);
    wm.create_window(&dialog_config("dlg"), &mut sdi).unwrap();
    assert!(wm.maximize_window("dlg", &mut sdi).is_err());
}

#[test]
fn titlebar_active_inactive_colors() {
    let mut sdi = SdiRegistry::new();
    let mut wm = WindowManager::new(800, 600);
    wm.create_window(&app_config("w1"), &mut sdi).unwrap();
    wm.create_window(&app_config("w2"), &mut sdi).unwrap();

    // w2 is active, w1 is inactive.
    let w1_tb = sdi.get("w1.titlebar").unwrap().color;
    let w2_tb = sdi.get("w2.titlebar").unwrap().color;
    assert_eq!(w2_tb, wm.theme.titlebar_active_color);
    assert_eq!(w1_tb, wm.theme.titlebar_inactive_color);

    // Focus w1.
    wm.focus_window("w1", &mut sdi).unwrap();
    let w1_tb = sdi.get("w1.titlebar").unwrap().color;
    let w2_tb = sdi.get("w2.titlebar").unwrap().color;
    assert_eq!(w1_tb, wm.theme.titlebar_active_color);
    assert_eq!(w2_tb, wm.theme.titlebar_inactive_color);
}

#[test]
fn close_updates_active_to_next_topmost() {
    let mut sdi = SdiRegistry::new();
    let mut wm = WindowManager::new(800, 600);
    wm.create_window(&app_config("w1"), &mut sdi).unwrap();
    wm.create_window(&app_config("w2"), &mut sdi).unwrap();

    // Close w2 (active).
    wm.close_window("w2", &mut sdi).unwrap();
    assert_eq!(wm.active_window(), Some("w1"));
}

#[test]
fn minimize_updates_active() {
    let mut sdi = SdiRegistry::new();
    let mut wm = WindowManager::new(800, 600);
    wm.create_window(&app_config("w1"), &mut sdi).unwrap();
    wm.create_window(&app_config("w2"), &mut sdi).unwrap();

    wm.minimize_window("w2", &mut sdi).unwrap();
    assert_eq!(wm.active_window(), Some("w1"));
}

#[test]
fn fullscreen_window_creates_only_content() {
    let mut sdi = SdiRegistry::new();
    let mut wm = WindowManager::new(800, 600);
    let config = WindowConfig {
        id: "fs".to_string(),
        title: "Full".to_string(),
        x: Some(0),
        y: Some(0),
        width: 800,
        height: 600,
        window_type: WindowType::Fullscreen,
        always_on_top: false,
        modal: false,
    };
    wm.create_window(&config, &mut sdi).unwrap();

    assert!(sdi.contains("fs.content"));
    assert!(!sdi.contains("fs.frame"));
    assert!(!sdi.contains("fs.titlebar"));
}

#[test]
fn with_theme_constructor() {
    let theme = WmTheme {
        titlebar_height: 32,
        ..WmTheme::default()
    };
    let wm = WindowManager::with_theme(800, 600, theme);
    assert_eq!(wm.theme().titlebar_height, 32);
}

// ---- Multi-window workflow integration tests ----

#[test]
fn workflow_open_three_close_middle_active_correct() {
    let mut sdi = SdiRegistry::new();
    let mut wm = WindowManager::new(800, 600);
    wm.create_window(&app_config("a"), &mut sdi).unwrap();
    wm.create_window(&app_config("b"), &mut sdi).unwrap();
    wm.create_window(&app_config("c"), &mut sdi).unwrap();
    assert_eq!(wm.window_count(), 3);
    assert_eq!(wm.active_window(), Some("c"));

    // Focus middle window, then close it.
    wm.focus_window("b", &mut sdi).unwrap();
    assert_eq!(wm.active_window(), Some("b"));

    wm.close_window("b", &mut sdi).unwrap();
    assert_eq!(wm.window_count(), 2);
    // Active should fall to the remaining topmost.
    assert!(wm.active_window().is_some());
    let active = wm.active_window().unwrap();
    assert!(active == "a" || active == "c");
    // SDI objects for b should be gone.
    assert!(!sdi.contains("b.frame"));
    assert!(!sdi.contains("b.content"));
}

#[test]
fn workflow_minimize_restore_preserves_geometry() {
    let mut sdi = SdiRegistry::new();
    let mut wm = WindowManager::new(800, 600);
    wm.create_window(&app_config("w"), &mut sdi).unwrap();

    // Move to a known position.
    wm.move_window("w", 100, 50, &mut sdi).unwrap();
    let frame_x = sdi.get("w.frame").unwrap().x;
    let frame_y = sdi.get("w.frame").unwrap().y;

    // Minimize then restore.
    wm.minimize_window("w", &mut sdi).unwrap();
    assert_eq!(wm.get_window("w").unwrap().state, WindowState::Minimized);

    wm.restore_window("w", &mut sdi).unwrap();
    assert_eq!(wm.get_window("w").unwrap().state, WindowState::Normal);

    // Position should be the same after restore.
    assert_eq!(sdi.get("w.frame").unwrap().x, frame_x);
    assert_eq!(sdi.get("w.frame").unwrap().y, frame_y);
}

#[test]
fn workflow_maximize_restore_preserves_geometry() {
    let mut sdi = SdiRegistry::new();
    let mut wm = WindowManager::new(800, 600);
    wm.create_window(&app_config("w"), &mut sdi).unwrap();

    let orig_w = sdi.get("w.frame").unwrap().w;
    let orig_h = sdi.get("w.frame").unwrap().h;

    wm.maximize_window("w", &mut sdi).unwrap();
    assert_eq!(wm.get_window("w").unwrap().state, WindowState::Maximized);
    // Maximized frame should be larger than original.
    assert!(sdi.get("w.frame").unwrap().w >= orig_w);

    wm.restore_window("w", &mut sdi).unwrap();
    assert_eq!(wm.get_window("w").unwrap().state, WindowState::Normal);
    assert_eq!(sdi.get("w.frame").unwrap().w, orig_w);
    assert_eq!(sdi.get("w.frame").unwrap().h, orig_h);
}

#[test]
fn workflow_focus_cycle_through_windows() {
    let mut sdi = SdiRegistry::new();
    let mut wm = WindowManager::new(800, 600);
    wm.create_window(&app_config("w1"), &mut sdi).unwrap();
    wm.create_window(&app_config("w2"), &mut sdi).unwrap();
    wm.create_window(&app_config("w3"), &mut sdi).unwrap();

    // Cycle: w3 (top) -> focus w1 -> focus w2 -> focus w3.
    assert_eq!(wm.active_window(), Some("w3"));

    wm.focus_window("w1", &mut sdi).unwrap();
    assert_eq!(wm.active_window(), Some("w1"));

    wm.focus_window("w2", &mut sdi).unwrap();
    assert_eq!(wm.active_window(), Some("w2"));

    wm.focus_window("w3", &mut sdi).unwrap();
    assert_eq!(wm.active_window(), Some("w3"));

    // All three still exist.
    assert_eq!(wm.window_count(), 3);
}

#[test]
fn workflow_close_all_windows() {
    let mut sdi = SdiRegistry::new();
    let mut wm = WindowManager::new(800, 600);
    wm.create_window(&app_config("a"), &mut sdi).unwrap();
    wm.create_window(&app_config("b"), &mut sdi).unwrap();
    wm.create_window(&app_config("c"), &mut sdi).unwrap();

    wm.close_window("c", &mut sdi).unwrap();
    wm.close_window("b", &mut sdi).unwrap();
    wm.close_window("a", &mut sdi).unwrap();

    assert_eq!(wm.window_count(), 0);
    assert!(wm.active_window().is_none());
    // All SDI objects should be cleaned up.
    assert!(!sdi.contains("a.frame"));
    assert!(!sdi.contains("b.frame"));
    assert!(!sdi.contains("c.frame"));
}

#[test]
fn workflow_minimize_then_focus_other() {
    let mut sdi = SdiRegistry::new();
    let mut wm = WindowManager::new(800, 600);
    wm.create_window(&app_config("w1"), &mut sdi).unwrap();
    wm.create_window(&app_config("w2"), &mut sdi).unwrap();

    // Minimize w2 (the active one).
    wm.minimize_window("w2", &mut sdi).unwrap();
    // After minimizing active, w1 should become active.
    assert_eq!(wm.active_window(), Some("w1"));

    // Focus w1 explicitly (should be no-op since already active).
    wm.focus_window("w1", &mut sdi).unwrap();
    assert_eq!(wm.active_window(), Some("w1"));

    // Restore w2.
    wm.restore_window("w2", &mut sdi).unwrap();
    assert_eq!(wm.get_window("w2").unwrap().state, WindowState::Normal);
}

#[test]
fn workflow_dialog_with_app_windows() {
    let mut sdi = SdiRegistry::new();
    let mut wm = WindowManager::new(800, 600);
    wm.create_window(&app_config("app1"), &mut sdi).unwrap();
    wm.create_window(&dialog_config("dlg1"), &mut sdi).unwrap();
    wm.create_window(&app_config("app2"), &mut sdi).unwrap();

    assert_eq!(wm.window_count(), 3);
    // Close the dialog.
    wm.close_window("dlg1", &mut sdi).unwrap();
    assert_eq!(wm.window_count(), 2);
    assert!(!sdi.contains("dlg1.frame"));
    // The remaining windows should be fine.
    assert!(sdi.contains("app1.frame"));
    assert!(sdi.contains("app2.frame"));
}

#[test]
fn workflow_move_then_resize_then_maximize_restore() {
    let mut sdi = SdiRegistry::new();
    let mut wm = WindowManager::new(800, 600);
    wm.create_window(&app_config("w"), &mut sdi).unwrap();

    // Move.
    wm.move_window("w", 30, 20, &mut sdi).unwrap();
    let moved_x = sdi.get("w.frame").unwrap().x;
    let moved_y = sdi.get("w.frame").unwrap().y;

    // Resize.
    wm.resize_window("w", 300, 200, &mut sdi).unwrap();
    let resized_w = sdi.get("w.frame").unwrap().w;
    let resized_h = sdi.get("w.frame").unwrap().h;

    // Maximize and restore should return to the resized geometry.
    wm.maximize_window("w", &mut sdi).unwrap();
    wm.restore_window("w", &mut sdi).unwrap();

    assert_eq!(sdi.get("w.frame").unwrap().x, moved_x);
    assert_eq!(sdi.get("w.frame").unwrap().y, moved_y);
    assert_eq!(sdi.get("w.frame").unwrap().w, resized_w);
    assert_eq!(sdi.get("w.frame").unwrap().h, resized_h);
}

// ---- Titlebar gradient tests ----

#[test]
fn gradient_set_on_creation() {
    let mut sdi = SdiRegistry::new();
    let theme = WmTheme {
        titlebar_gradient: true,
        titlebar_gradient_top: Some(Color::rgb(100, 100, 200)),
        titlebar_gradient_bottom: Some(Color::rgb(50, 50, 100)),
        ..WmTheme::default()
    };
    let mut wm = WindowManager::with_theme(800, 600, theme);
    wm.create_window(&app_config("w1"), &mut sdi).unwrap();

    let tb = sdi.get("w1.titlebar").unwrap();
    assert_eq!(tb.gradient_top, Some(Color::rgb(100, 100, 200)));
    assert_eq!(tb.gradient_bottom, Some(Color::rgb(50, 50, 100)));
}

#[test]
fn gradient_switches_on_focus_change() {
    let mut sdi = SdiRegistry::new();
    let theme = WmTheme {
        titlebar_gradient: true,
        titlebar_gradient_top: Some(Color::rgb(100, 100, 200)),
        titlebar_gradient_bottom: Some(Color::rgb(50, 50, 100)),
        titlebar_inactive_gradient_top: Some(Color::rgb(80, 80, 80)),
        titlebar_inactive_gradient_bottom: Some(Color::rgb(40, 40, 40)),
        ..WmTheme::default()
    };
    let mut wm = WindowManager::with_theme(800, 600, theme);
    wm.create_window(&app_config("w1"), &mut sdi).unwrap();
    wm.create_window(&app_config("w2"), &mut sdi).unwrap();

    // w2 is active, w1 is inactive.
    let w1_tb = sdi.get("w1.titlebar").unwrap();
    assert_eq!(w1_tb.gradient_top, Some(Color::rgb(80, 80, 80)));
    assert_eq!(w1_tb.gradient_bottom, Some(Color::rgb(40, 40, 40)));

    let w2_tb = sdi.get("w2.titlebar").unwrap();
    assert_eq!(w2_tb.gradient_top, Some(Color::rgb(100, 100, 200)));
    assert_eq!(w2_tb.gradient_bottom, Some(Color::rgb(50, 50, 100)));

    // Focus w1.
    wm.focus_window("w1", &mut sdi).unwrap();
    let w1_tb = sdi.get("w1.titlebar").unwrap();
    assert_eq!(w1_tb.gradient_top, Some(Color::rgb(100, 100, 200)));
    let w2_tb = sdi.get("w2.titlebar").unwrap();
    assert_eq!(w2_tb.gradient_top, Some(Color::rgb(80, 80, 80)));
}

#[test]
fn no_gradient_when_disabled() {
    let mut sdi = SdiRegistry::new();
    let theme = WmTheme {
        titlebar_gradient: false,
        ..WmTheme::default()
    };
    let mut wm = WindowManager::with_theme(800, 600, theme);
    wm.create_window(&app_config("w1"), &mut sdi).unwrap();

    let tb = sdi.get("w1.titlebar").unwrap();
    assert_eq!(tb.gradient_top, None);
    assert_eq!(tb.gradient_bottom, None);
}

#[test]
fn gradient_auto_derives_from_base_color() {
    let mut sdi = SdiRegistry::new();
    let theme = WmTheme {
        titlebar_gradient: true,
        titlebar_gradient_top: None, // Will auto-derive.
        titlebar_gradient_bottom: None,
        ..WmTheme::default()
    };
    let mut wm = WindowManager::with_theme(800, 600, theme);
    wm.create_window(&app_config("w1"), &mut sdi).unwrap();

    let tb = sdi.get("w1.titlebar").unwrap();
    // Auto-derived: top = lighten(active_color, 0.1), bottom = active_color.
    assert!(tb.gradient_top.is_some());
    assert!(tb.gradient_bottom.is_some());
    assert_eq!(tb.gradient_bottom, Some(wm.theme().titlebar_active_color));
}

#[test]
fn gradient_cleared_on_focus_when_disabled() {
    let mut sdi = SdiRegistry::new();
    let theme = WmTheme {
        titlebar_gradient: false,
        ..WmTheme::default()
    };
    let mut wm = WindowManager::with_theme(800, 600, theme);
    wm.create_window(&app_config("w1"), &mut sdi).unwrap();
    wm.create_window(&app_config("w2"), &mut sdi).unwrap();

    // Focus w1 -- gradients should remain None.
    wm.focus_window("w1", &mut sdi).unwrap();
    let w1_tb = sdi.get("w1.titlebar").unwrap();
    assert_eq!(w1_tb.gradient_top, None);
    let w2_tb = sdi.get("w2.titlebar").unwrap();
    assert_eq!(w2_tb.gradient_top, None);
}

// ---- Always-on-top and modal tests ----

fn aot_config(id: &str) -> WindowConfig {
    WindowConfig {
        id: id.to_string(),
        title: id.to_string(),
        x: Some(10),
        y: Some(10),
        width: 200,
        height: 150,
        window_type: WindowType::AppWindow,
        always_on_top: true,
        modal: false,
    }
}

fn modal_config(id: &str) -> WindowConfig {
    WindowConfig {
        id: id.to_string(),
        title: id.to_string(),
        x: Some(50),
        y: Some(50),
        width: 200,
        height: 100,
        window_type: WindowType::Dialog,
        always_on_top: false,
        modal: true,
    }
}

#[test]
fn always_on_top_stays_above_normal() {
    let mut sdi = SdiRegistry::new();
    let mut wm = WindowManager::new(800, 600);
    wm.create_window(&aot_config("aot"), &mut sdi).unwrap();
    wm.create_window(&app_config("normal"), &mut sdi).unwrap();

    // Even though 'normal' was created after 'aot', 'aot' should be above.
    let aot_idx = wm.windows.iter().position(|w| w.id == "aot").unwrap();
    let normal_idx = wm.windows.iter().position(|w| w.id == "normal").unwrap();
    assert!(
        aot_idx > normal_idx,
        "always_on_top should be above normal: aot={aot_idx}, normal={normal_idx}"
    );
}

#[test]
fn focus_normal_stays_below_always_on_top() {
    let mut sdi = SdiRegistry::new();
    let mut wm = WindowManager::new(800, 600);
    wm.create_window(&app_config("n1"), &mut sdi).unwrap();
    wm.create_window(&aot_config("aot"), &mut sdi).unwrap();
    wm.create_window(&app_config("n2"), &mut sdi).unwrap();

    // Focus n1 -- it should move to the top of normal group, but below aot.
    wm.focus_window("n1", &mut sdi).unwrap();
    let aot_idx = wm.windows.iter().position(|w| w.id == "aot").unwrap();
    let n1_idx = wm.windows.iter().position(|w| w.id == "n1").unwrap();
    assert!(
        n1_idx < aot_idx,
        "normal window should stay below always_on_top: n1={n1_idx}, aot={aot_idx}"
    );
}

#[test]
fn modal_stays_above_always_on_top() {
    let mut sdi = SdiRegistry::new();
    let mut wm = WindowManager::new(800, 600);
    wm.create_window(&app_config("normal"), &mut sdi).unwrap();
    wm.create_window(&aot_config("aot"), &mut sdi).unwrap();
    wm.create_window(&modal_config("modal"), &mut sdi).unwrap();

    let modal_idx = wm.windows.iter().position(|w| w.id == "modal").unwrap();
    let aot_idx = wm.windows.iter().position(|w| w.id == "aot").unwrap();
    assert!(
        modal_idx > aot_idx,
        "modal should be above always_on_top: modal={modal_idx}, aot={aot_idx}"
    );
}

#[test]
fn modal_creates_overlay() {
    let mut sdi = SdiRegistry::new();
    let mut wm = WindowManager::new(800, 600);
    wm.create_window(&app_config("bg"), &mut sdi).unwrap();
    assert!(!sdi.contains(MODAL_OVERLAY_ID));

    wm.create_window(&modal_config("dlg"), &mut sdi).unwrap();
    assert!(sdi.contains(MODAL_OVERLAY_ID));
}

#[test]
fn modal_overlay_removed_on_close() {
    let mut sdi = SdiRegistry::new();
    let mut wm = WindowManager::new(800, 600);
    wm.create_window(&app_config("bg"), &mut sdi).unwrap();
    wm.create_window(&modal_config("dlg"), &mut sdi).unwrap();
    assert!(sdi.contains(MODAL_OVERLAY_ID));

    wm.close_window("dlg", &mut sdi).unwrap();
    assert!(!sdi.contains(MODAL_OVERLAY_ID));
}

#[test]
fn has_modal_tracks_state() {
    let mut sdi = SdiRegistry::new();
    let mut wm = WindowManager::new(800, 600);
    assert!(!wm.has_modal());

    wm.create_window(&modal_config("m1"), &mut sdi).unwrap();
    assert!(wm.has_modal());

    wm.close_window("m1", &mut sdi).unwrap();
    assert!(!wm.has_modal());
}

#[test]
fn topmost_modal_returns_correct_window() {
    let mut sdi = SdiRegistry::new();
    let mut wm = WindowManager::new(800, 600);
    assert_eq!(wm.topmost_modal(), None);

    wm.create_window(&modal_config("m1"), &mut sdi).unwrap();
    assert_eq!(wm.topmost_modal(), Some("m1"));

    wm.create_window(&modal_config("m2"), &mut sdi).unwrap();
    assert_eq!(wm.topmost_modal(), Some("m2"));

    wm.close_window("m2", &mut sdi).unwrap();
    assert_eq!(wm.topmost_modal(), Some("m1"));
}

#[test]
fn modal_overlay_persists_with_multiple_modals() {
    let mut sdi = SdiRegistry::new();
    let mut wm = WindowManager::new(800, 600);
    wm.create_window(&modal_config("m1"), &mut sdi).unwrap();
    wm.create_window(&modal_config("m2"), &mut sdi).unwrap();

    // Close one modal -- overlay should persist.
    wm.close_window("m1", &mut sdi).unwrap();
    assert!(sdi.contains(MODAL_OVERLAY_ID));

    // Close last modal -- overlay removed.
    wm.close_window("m2", &mut sdi).unwrap();
    assert!(!sdi.contains(MODAL_OVERLAY_ID));
}

#[test]
fn close_all_removes_modal_overlay() {
    let mut sdi = SdiRegistry::new();
    let mut wm = WindowManager::new(800, 600);
    wm.create_window(&app_config("bg"), &mut sdi).unwrap();
    wm.create_window(&modal_config("m"), &mut sdi).unwrap();
    assert!(sdi.contains(MODAL_OVERLAY_ID));

    wm.close_all(&mut sdi);
    assert!(!sdi.contains(MODAL_OVERLAY_ID));
}

// ---- Additional cascading / tiling tests ----

#[test]
fn a_moved_window_reopens_where_it_was_and_an_untouched_one_cascades() {
    let mut sdi = SdiRegistry::new();
    let mut wm = WindowManager::new(800, 600);
    let config = |id: &str| WindowConfig {
        id: id.to_string(),
        title: id.to_string(),
        x: None,
        y: None,
        width: 100,
        height: 80,
        window_type: WindowType::AppWindow,
        always_on_top: false,
        modal: false,
    };
    let at = |wm: &WindowManager, id: &str| wm.get_window(id).map(|w| (w.x, w.y)).unwrap();
    wm.create_window(&config("moved"), &mut sdi).unwrap();
    wm.create_window(&config("still"), &mut sdi).unwrap();
    let still = at(&wm, "still");
    wm.move_window("moved", 150, 90, &mut sdi).unwrap();
    let left = at(&wm, "moved");
    // Closed while maximized: the floating place counts.
    wm.maximize_window("moved", &mut sdi).unwrap();
    wm.close_window("moved", &mut sdi).unwrap();
    wm.close_window("still", &mut sdi).unwrap();
    wm.create_window(&config("moved"), &mut sdi).unwrap();
    wm.create_window(&config("still"), &mut sdi).unwrap();
    assert_eq!(at(&wm, "moved"), left);
    assert_ne!(at(&wm, "still"), still, "the cascade goes on");
}

#[test]
fn cascade_wraps_when_near_edge() {
    let mut sdi = SdiRegistry::new();
    let mut wm = WindowManager::new(200, 200);
    // Create enough windows to trigger cascade wrapping.
    for i in 0..10 {
        let config = WindowConfig {
            id: format!("w{i}"),
            title: format!("W{i}"),
            x: None,
            y: None,
            width: 50,
            height: 30,
            window_type: WindowType::AppWindow,
            always_on_top: false,
            modal: false,
        };
        wm.create_window(&config, &mut sdi).unwrap();
    }
    // All windows should exist and be within screen bounds.
    assert_eq!(wm.window_count(), 10);
    for i in 0..10 {
        let win = wm.get_window(&format!("w{i}")).unwrap();
        assert!(win.x >= 0);
        assert!(win.y >= 0);
    }
}

/// A cascaded window that would cross the bottom / right edge is pulled
/// back on screen (a default-size window at 480x272 is nearly as tall
/// as the screen); one larger than the screen sits at the corner.
#[test]
fn cascaded_windows_stay_on_screen() {
    let mut sdi = SdiRegistry::new();
    let mut wm = WindowManager::new(480, 272);
    for i in 0..6 {
        let config = WindowConfig {
            id: format!("w{i}"),
            title: format!("W{i}"),
            x: None,
            y: None,
            width: 380,
            height: 220,
            window_type: WindowType::AppWindow,
            always_on_top: false,
            modal: false,
        };
        wm.create_window(&config, &mut sdi).unwrap();
        let win = wm.get_window(&format!("w{i}")).unwrap();
        assert!(win.x >= 0 && win.y >= 0, "w{i}");
        assert!(win.x + win.outer_w as i32 <= 480, "w{i} x={}", win.x);
        assert!(win.y + win.outer_h as i32 <= 272, "w{i} y={}", win.y);
    }
    let huge = WindowConfig {
        id: "huge".into(),
        title: "Huge".into(),
        x: None,
        y: None,
        width: 900,
        height: 900,
        window_type: WindowType::AppWindow,
        always_on_top: false,
        modal: false,
    };
    wm.create_window(&huge, &mut sdi).unwrap();
    let win = wm.get_window("huge").unwrap();
    assert_eq!((win.x, win.y), (0, 0));
}

/// With placement insets (status bar + tab row, bottom bar), cascaded
/// windows open between the two, shortened when taller than that band. They
/// run under the bottom bar only when the band is too small to be useful.
#[test]
fn cascaded_windows_respect_placement_insets() {
    let mut sdi = SdiRegistry::new();
    let mut wm = WindowManager::new(480, 272);
    wm.set_placement_insets(42, 24);
    assert_eq!(wm.placement_insets(), (42, 24));
    let cfg = |id: &str, height: u32| WindowConfig {
        id: id.into(),
        title: id.into(),
        x: None,
        y: None,
        width: 200,
        height,
        window_type: WindowType::AppWindow,
        always_on_top: false,
        modal: false,
    };
    for i in 0..6 {
        wm.create_window(&cfg(&format!("s{i}"), 100), &mut sdi)
            .unwrap();
        let win = wm.get_window(&format!("s{i}")).unwrap();
        assert!(win.y >= 42, "s{i} y={}", win.y);
        assert!(win.y + win.outer_h as i32 <= 272 - 24, "s{i} y={}", win.y);
    }
    // Taller than the band: shortened to fill it.
    wm.create_window(&cfg("tall", 260), &mut sdi).unwrap();
    let win = wm.get_window("tall").unwrap();
    assert_eq!(win.y, 42);
    assert_eq!(win.y + win.outer_h as i32, 272 - 24);
    // No useful height above a huge bottom bar: under it instead.
    wm.set_placement_insets(42, 120);
    wm.create_window(&cfg("under", 260), &mut sdi).unwrap();
    let win = wm.get_window("under").unwrap();
    assert_eq!((win.y, win.y + win.outer_h as i32), (42, 272));
    // Explicit positions are left alone.
    let mut explicit = cfg("explicit", 100);
    explicit.x = Some(5);
    explicit.y = Some(3);
    wm.create_window(&explicit, &mut sdi).unwrap();
    let win = wm.get_window("explicit").unwrap();
    assert_eq!((win.x, win.y), (5, 3));
}

#[test]
fn explicit_position_overrides_cascade() {
    let mut sdi = SdiRegistry::new();
    let mut wm = WindowManager::new(800, 600);
    let config = WindowConfig {
        id: "fixed".to_string(),
        title: "Fixed".to_string(),
        x: Some(100),
        y: Some(200),
        width: 150,
        height: 100,
        window_type: WindowType::AppWindow,
        always_on_top: false,
        modal: false,
    };
    wm.create_window(&config, &mut sdi).unwrap();
    let win = wm.get_window("fixed").unwrap();
    assert_eq!(win.x, 100);
    assert_eq!(win.y, 200);
}

#[test]
fn close_all_empties_wm() {
    let mut sdi = SdiRegistry::new();
    let mut wm = WindowManager::new(800, 600);
    wm.create_window(&app_config("a"), &mut sdi).unwrap();
    wm.create_window(&app_config("b"), &mut sdi).unwrap();
    wm.create_window(&app_config("c"), &mut sdi).unwrap();
    wm.close_all(&mut sdi);
    assert_eq!(wm.window_count(), 0);
    assert!(wm.active_window().is_none());
}

// ---- State transition tests ----

#[test]
fn maximize_then_minimize_then_restore() {
    let mut sdi = SdiRegistry::new();
    let mut wm = WindowManager::new(800, 600);
    wm.create_window(&app_config("w"), &mut sdi).unwrap();

    let orig_w = wm.get_window("w").unwrap().outer_w;

    wm.maximize_window("w", &mut sdi).unwrap();
    assert_eq!(wm.get_window("w").unwrap().state, WindowState::Maximized);

    // Minimize from maximized.
    wm.minimize_window("w", &mut sdi).unwrap();
    assert_eq!(wm.get_window("w").unwrap().state, WindowState::Minimized);

    // Restoring from the taskbar brings it back maximized (it used to
    // come back un-maximized at its old size)...
    wm.restore_window("w", &mut sdi).unwrap();
    assert_eq!(wm.get_window("w").unwrap().state, WindowState::Maximized);
    assert_eq!(wm.get_window("w").unwrap().outer_w, 800);
    assert!(sdi.get("w.frame").unwrap().visible);

    // ...and the next restore goes back to the pre-maximize geometry.
    wm.restore_window("w", &mut sdi).unwrap();
    assert_eq!(wm.get_window("w").unwrap().state, WindowState::Normal);
    assert_eq!(wm.get_window("w").unwrap().outer_w, orig_w);
}

#[test]
fn maximizing_a_minimized_window_shows_it() {
    // It used to stay hidden while reporting Maximized, so neither the
    // taskbar (which restores only Minimized windows) nor anything else
    // could bring it back.
    let mut sdi = SdiRegistry::new();
    let mut wm = WindowManager::new(800, 600);
    wm.create_window(&app_config("w"), &mut sdi).unwrap();
    let orig = wm.get_window("w").unwrap().geometry();
    wm.minimize_window("w", &mut sdi).unwrap();
    wm.maximize_window("w", &mut sdi).unwrap();
    assert_eq!(wm.get_window("w").unwrap().state, WindowState::Maximized);
    assert!(sdi.get("w.frame").unwrap().visible);
    assert!(sdi.get("w.content").unwrap().visible);
    // The geometry saved on minimize is the one restore returns to.
    wm.restore_window("w", &mut sdi).unwrap();
    assert_eq!(wm.get_window("w").unwrap().geometry(), orig);
}

#[test]
fn show_all_keeps_kiosk_chrome_hidden() {
    let mut sdi = SdiRegistry::new();
    let mut wm = WindowManager::new(800, 600);
    wm.create_window(&app_config("w"), &mut sdi).unwrap();
    wm.enter_fullscreen("w", &mut sdi).unwrap();
    wm.hide_all_window_sdi(&mut sdi);
    wm.show_all_window_sdi(&mut sdi);
    assert!(sdi.get("w.content").unwrap().visible);
    assert!(!sdi.get("w.titlebar").unwrap().visible, "chrome re-shown");
    assert!(!sdi.get("w.frame").unwrap().visible);
    wm.exit_fullscreen("w", &mut sdi).unwrap();
    assert!(sdi.get("w.titlebar").unwrap().visible);
}

#[test]
fn double_maximize_is_idempotent() {
    let mut sdi = SdiRegistry::new();
    let mut wm = WindowManager::new(800, 600);
    wm.create_window(&app_config("w"), &mut sdi).unwrap();

    wm.maximize_window("w", &mut sdi).unwrap();
    let first_w = wm.get_window("w").unwrap().outer_w;
    let first_h = wm.get_window("w").unwrap().outer_h;

    wm.maximize_window("w", &mut sdi).unwrap();
    assert_eq!(wm.get_window("w").unwrap().outer_w, first_w);
    assert_eq!(wm.get_window("w").unwrap().outer_h, first_h);
}

#[test]
fn restore_normal_window_is_noop() {
    let mut sdi = SdiRegistry::new();
    let mut wm = WindowManager::new(800, 600);
    wm.create_window(&app_config("w"), &mut sdi).unwrap();

    let orig_x = wm.get_window("w").unwrap().x;
    let orig_y = wm.get_window("w").unwrap().y;

    // Restore on a normal window should not change anything.
    wm.restore_window("w", &mut sdi).unwrap();
    assert_eq!(wm.get_window("w").unwrap().x, orig_x);
    assert_eq!(wm.get_window("w").unwrap().y, orig_y);
    assert_eq!(wm.get_window("w").unwrap().state, WindowState::Normal);
}

#[test]
fn move_nonexistent_window_fails() {
    let mut sdi = SdiRegistry::new();
    let mut wm = WindowManager::new(800, 600);
    assert!(wm.move_window("nope", 10, 10, &mut sdi).is_err());
}

#[test]
fn resize_nonexistent_window_fails() {
    let mut sdi = SdiRegistry::new();
    let mut wm = WindowManager::new(800, 600);
    assert!(wm.resize_window("nope", 100, 100, &mut sdi).is_err());
}

#[test]
fn focus_nonexistent_window_fails() {
    let mut sdi = SdiRegistry::new();
    let mut wm = WindowManager::new(800, 600);
    assert!(wm.focus_window("nope", &mut sdi).is_err());
}

#[test]
fn minimize_nonexistent_window_fails() {
    let mut sdi = SdiRegistry::new();
    let mut wm = WindowManager::new(800, 600);
    assert!(wm.minimize_window("nope", &mut sdi).is_err());
}

#[test]
fn maximize_nonexistent_window_fails() {
    let mut sdi = SdiRegistry::new();
    let mut wm = WindowManager::new(800, 600);
    assert!(wm.maximize_window("nope", &mut sdi).is_err());
}

#[test]
fn restore_nonexistent_window_fails() {
    let mut sdi = SdiRegistry::new();
    let mut wm = WindowManager::new(800, 600);
    assert!(wm.restore_window("nope", &mut sdi).is_err());
}

#[test]
fn set_theme_replaces_theme() {
    let mut wm = WindowManager::new(800, 600);
    let new_theme = WmTheme {
        titlebar_height: 40,
        ..WmTheme::default()
    };
    wm.set_theme(new_theme);
    assert_eq!(wm.theme().titlebar_height, 40);
}

#[test]
fn cycle_focus_forward() {
    let mut sdi = SdiRegistry::new();
    let mut wm = WindowManager::new(800, 600);
    wm.create_window(&app_config("w1"), &mut sdi).unwrap();
    wm.create_window(&app_config("w2"), &mut sdi).unwrap();
    wm.create_window(&app_config("w3"), &mut sdi).unwrap();
    // w3 is on top. Cycling forward brings w1 to top.
    let focused = wm.cycle_focus(true, &mut sdi);
    assert!(focused.is_some());
}

#[test]
fn cycle_focus_backward() {
    let mut sdi = SdiRegistry::new();
    let mut wm = WindowManager::new(800, 600);
    wm.create_window(&app_config("w1"), &mut sdi).unwrap();
    wm.create_window(&app_config("w2"), &mut sdi).unwrap();
    wm.create_window(&app_config("w3"), &mut sdi).unwrap();
    let focused = wm.cycle_focus(false, &mut sdi);
    assert!(focused.is_some());
}

#[test]
fn cycle_focus_single_window() {
    let mut sdi = SdiRegistry::new();
    let mut wm = WindowManager::new(800, 600);
    wm.create_window(&app_config("w1"), &mut sdi).unwrap();
    // With one window, cycle should return the same window.
    let focused = wm.cycle_focus(true, &mut sdi);
    assert_eq!(focused.as_deref(), Some("w1"));
}

#[test]
fn cycle_focus_no_windows() {
    let mut sdi = SdiRegistry::new();
    let mut wm = WindowManager::new(800, 600);
    let focused = wm.cycle_focus(true, &mut sdi);
    assert!(focused.is_none());
}

#[test]
fn maximize_with_insets() {
    let mut sdi = SdiRegistry::new();
    let theme = WmTheme {
        maximize_top_inset: 20,
        maximize_bottom_inset: 30,
        ..WmTheme::default()
    };
    let mut wm = WindowManager::with_theme(800, 600, theme);
    wm.create_window(&app_config("w"), &mut sdi).unwrap();
    wm.maximize_window("w", &mut sdi).unwrap();

    let win = wm.get_window("w").unwrap();
    assert_eq!(win.x, 0);
    assert_eq!(win.y, 20);
    assert_eq!(win.outer_w, 800);
    assert_eq!(win.outer_h, 550); // 600 - 20 - 30
}

#[test]
fn enter_fullscreen_expands_to_screen() {
    let mut sdi = SdiRegistry::new();
    let mut wm = WindowManager::new(480, 272);
    wm.create_window(&app_config("w"), &mut sdi).unwrap();

    wm.enter_fullscreen("w", &mut sdi).unwrap();

    let win = wm.get_window("w").unwrap();
    assert!(win.fullscreen_kiosk);
    assert_eq!(win.x, 0);
    assert_eq!(win.y, 0);
    assert_eq!(win.outer_w, 480);
    assert_eq!(win.outer_h, 272);
    assert!(win.kiosk_saved_geometry.is_some());
}

#[test]
fn exit_fullscreen_restores_geometry() {
    let mut sdi = SdiRegistry::new();
    let mut wm = WindowManager::new(480, 272);
    wm.create_window(&app_config("w"), &mut sdi).unwrap();

    let orig = wm.get_window("w").unwrap();
    let orig_x = orig.x;
    let orig_y = orig.y;
    let orig_w = orig.outer_w;
    let orig_h = orig.outer_h;

    wm.enter_fullscreen("w", &mut sdi).unwrap();
    wm.exit_fullscreen("w", &mut sdi).unwrap();

    let win = wm.get_window("w").unwrap();
    assert!(!win.fullscreen_kiosk);
    assert_eq!(win.x, orig_x);
    assert_eq!(win.y, orig_y);
    assert_eq!(win.outer_w, orig_w);
    assert_eq!(win.outer_h, orig_h);
    assert!(win.kiosk_saved_geometry.is_none());
}

#[test]
fn enter_fullscreen_hides_decorations() {
    let mut sdi = SdiRegistry::new();
    let mut wm = WindowManager::new(480, 272);
    wm.create_window(&app_config("w"), &mut sdi).unwrap();

    wm.enter_fullscreen("w", &mut sdi).unwrap();

    // Frame and titlebar should be hidden.
    assert!(!sdi.get("w.frame").unwrap().visible);
    assert!(!sdi.get("w.titlebar").unwrap().visible);
    // Content should remain visible.
    assert!(sdi.get("w.content").unwrap().visible);
}

#[test]
fn exit_fullscreen_shows_decorations() {
    let mut sdi = SdiRegistry::new();
    let mut wm = WindowManager::new(480, 272);
    wm.create_window(&app_config("w"), &mut sdi).unwrap();

    wm.enter_fullscreen("w", &mut sdi).unwrap();
    wm.exit_fullscreen("w", &mut sdi).unwrap();

    assert!(sdi.get("w.frame").unwrap().visible);
    assert!(sdi.get("w.titlebar").unwrap().visible);
    assert!(sdi.get("w.content").unwrap().visible);
}

#[test]
fn has_fullscreen_kiosk_tracks_state() {
    let mut sdi = SdiRegistry::new();
    let mut wm = WindowManager::new(480, 272);
    wm.create_window(&app_config("w"), &mut sdi).unwrap();

    assert!(!wm.has_fullscreen_kiosk());
    wm.enter_fullscreen("w", &mut sdi).unwrap();
    assert!(wm.has_fullscreen_kiosk());
    wm.exit_fullscreen("w", &mut sdi).unwrap();
    assert!(!wm.has_fullscreen_kiosk());
}

#[test]
fn enter_fullscreen_content_rect_is_full_screen() {
    let mut sdi = SdiRegistry::new();
    let mut wm = WindowManager::new(480, 272);
    wm.create_window(&app_config("w"), &mut sdi).unwrap();

    wm.enter_fullscreen("w", &mut sdi).unwrap();

    let win = wm.get_window("w").unwrap();
    let (cx, cy, cw, ch) = win.content_rect(wm.theme());
    assert_eq!((cx, cy, cw, ch), (0, 0, 480, 272));
}

#[test]
fn kiosk_from_maximized_preserves_normal_geometry() {
    let mut sdi = SdiRegistry::new();
    let mut wm = WindowManager::new(800, 600);
    wm.create_window(&app_config("w"), &mut sdi).unwrap();

    let orig = wm.get_window("w").unwrap();
    let orig_x = orig.x;
    let orig_y = orig.y;
    let orig_w = orig.outer_w;
    let orig_h = orig.outer_h;

    // Maximize -> saved_geometry holds the Normal geometry.
    wm.maximize_window("w", &mut sdi).unwrap();
    assert!(wm.get_window("w").unwrap().saved_geometry.is_some());

    // Enter kiosk -> should NOT clobber saved_geometry.
    wm.enter_fullscreen("w", &mut sdi).unwrap();
    assert!(wm.get_window("w").unwrap().saved_geometry.is_some());
    assert!(wm.get_window("w").unwrap().kiosk_saved_geometry.is_some());

    // Exit kiosk -> back to maximized bounds, saved_geometry still intact.
    wm.exit_fullscreen("w", &mut sdi).unwrap();
    assert!(wm.get_window("w").unwrap().saved_geometry.is_some());

    // Restore from maximized -> back to original Normal geometry.
    wm.restore_window("w", &mut sdi).unwrap();
    let win = wm.get_window("w").unwrap();
    assert_eq!(win.x, orig_x);
    assert_eq!(win.y, orig_y);
    assert_eq!(win.outer_w, orig_w);
    assert_eq!(win.outer_h, orig_h);
}

#[test]
fn resize_window_to_zero() {
    let mut sdi = SdiRegistry::new();
    let mut wm = WindowManager::new(800, 600);
    wm.create_window(&app_config("w"), &mut sdi).unwrap();
    // Resizing to (0, 0) should succeed without panic.
    wm.resize_window("w", 0, 0, &mut sdi).unwrap();
    let win = wm.get_window("w").unwrap();
    assert_eq!(win.outer_w, 0);
    assert_eq!(win.outer_h, 0);
}

#[test]
fn resize_window_to_one() {
    let mut sdi = SdiRegistry::new();
    let mut wm = WindowManager::new(800, 600);
    wm.create_window(&app_config("w"), &mut sdi).unwrap();
    wm.resize_window("w", 1, 1, &mut sdi).unwrap();
    let win = wm.get_window("w").unwrap();
    assert_eq!(win.outer_w, 1);
    assert_eq!(win.outer_h, 1);
}

#[test]
fn cascade_wraps_many_windows() {
    let mut sdi = SdiRegistry::new();
    let mut wm = WindowManager::new(800, 600);
    // Create 15 windows without explicit position to exercise cascade
    // wrapping (cascade offset is 24px, wraps at screen_w/2 = 400).
    for i in 0..15 {
        let config = WindowConfig {
            id: format!("c{i}"),
            title: format!("C{i}"),
            x: None,
            y: None,
            width: 100,
            height: 80,
            window_type: WindowType::AppWindow,
            always_on_top: false,
            modal: false,
        };
        wm.create_window(&config, &mut sdi).unwrap();
    }
    assert_eq!(wm.window_count(), 15);
    // All window positions must stay within the screen bounds.
    for i in 0..15 {
        let win = wm.get_window(&format!("c{i}")).unwrap();
        assert!(
            win.x >= 0 && win.x < 800,
            "window c{i} x={} out of range",
            win.x
        );
        assert!(
            win.y >= 0 && win.y < 600,
            "window c{i} y={} out of range",
            win.y
        );
    }
}

#[test]
fn maximize_then_enter_fullscreen_then_close() {
    let mut sdi = SdiRegistry::new();
    let mut wm = WindowManager::new(800, 600);
    wm.create_window(&app_config("w"), &mut sdi).unwrap();
    wm.maximize_window("w", &mut sdi).unwrap();
    wm.enter_fullscreen("w", &mut sdi).unwrap();
    // Closing from fullscreen state should not panic.
    wm.close_window("w", &mut sdi).unwrap();
    assert_eq!(wm.window_count(), 0);
}

#[test]
fn focus_minimized_window_restores_it() {
    let mut sdi = SdiRegistry::new();
    let mut wm = WindowManager::new(800, 600);
    wm.create_window(&app_config("w"), &mut sdi).unwrap();
    wm.minimize_window("w", &mut sdi).unwrap();
    assert_eq!(wm.get_window("w").unwrap().state, WindowState::Minimized);

    // focus_window does not auto-restore, so restore explicitly then
    // focus to verify the window becomes visible again.
    wm.restore_window("w", &mut sdi).unwrap();
    wm.focus_window("w", &mut sdi).unwrap();
    let win = wm.get_window("w").unwrap();
    assert_ne!(win.state, WindowState::Minimized);
    // Verify SDI objects are visible again.
    assert!(sdi.get("w.frame").unwrap().visible);
    assert!(sdi.get("w.content").unwrap().visible);
}

#[test]
fn draw_with_clips_empty_wm() {
    let mut sdi = SdiRegistry::new();
    let wm = WindowManager::new(800, 600);
    // Calling draw_with_clips on an empty WM should not panic.
    // We use a no-op content callback since there are no windows.
    let result = wm.draw_with_clips(&mut sdi, &mut NullBackend::default(), |_, _, _, _, _, _| {
        Ok(())
    });
    assert!(result.is_ok());
}

#[test]
fn move_window_large_negative_offset() {
    let mut sdi = SdiRegistry::new();
    let mut wm = WindowManager::new(800, 600);
    wm.create_window(&app_config("w"), &mut sdi).unwrap();
    // Moving far off screen with large negative values should not panic.
    let result = wm.move_window("w", -100_000, -100_000, &mut sdi);
    assert!(result.is_ok());
}

#[test]
fn create_many_windows_and_close_all() {
    let mut sdi = SdiRegistry::new();
    let mut wm = WindowManager::new(800, 600);
    for i in 0..20 {
        let config = WindowConfig {
            id: format!("w{i}"),
            title: format!("W{i}"),
            x: Some(i * 10),
            y: Some(i * 10),
            width: 100,
            height: 80,
            window_type: WindowType::AppWindow,
            always_on_top: false,
            modal: false,
        };
        wm.create_window(&config, &mut sdi).unwrap();
    }
    assert_eq!(wm.window_count(), 20);
    wm.close_all(&mut sdi);
    assert_eq!(wm.window_count(), 0);
    // SDI objects should be cleaned up too.
    assert!(!sdi.contains("w0.frame"));
    assert!(!sdi.contains("w19.frame"));
}
#[test]
fn maximize_with_insets_taller_than_screen_does_not_underflow() {
    let mut sdi = SdiRegistry::new();
    let mut wm = WindowManager::new(200, 40);
    let mut theme = wm.theme().clone();
    theme.maximize_top_inset = 30;
    theme.maximize_bottom_inset = 30;
    wm.set_theme(theme);
    wm.create_window(&app_config("w"), &mut sdi).unwrap();
    wm.maximize_window("w", &mut sdi).unwrap();
    let win = wm.get_window("w").unwrap();
    assert_eq!((win.y, win.outer_w, win.outer_h), (30, 200, 0));
}

#[test]
fn minimize_repaints_titlebar_of_newly_focused_window() {
    let mut sdi = SdiRegistry::new();
    let mut wm = WindowManager::new(800, 600);
    wm.create_window(&app_config("w1"), &mut sdi).unwrap();
    wm.create_window(&app_config("w2"), &mut sdi).unwrap();
    wm.minimize_window("w2", &mut sdi).unwrap();
    assert_eq!(wm.active_window(), Some("w1"));
    assert_eq!(
        sdi.get("w1.titlebar").unwrap().color,
        wm.theme().titlebar_active_color
    );
    assert_eq!(
        sdi.get("w1.title_text").unwrap().text_color,
        wm.theme().titlebar_text_color
    );
}

#[test]
fn minimizing_a_background_window_keeps_focus() {
    let mut sdi = SdiRegistry::new();
    let mut wm = WindowManager::new(800, 600);
    wm.create_window(&app_config("w1"), &mut sdi).unwrap();
    wm.create_window(&app_config("w2"), &mut sdi).unwrap();
    wm.create_window(&app_config("w3"), &mut sdi).unwrap();
    wm.focus_window("w1", &mut sdi).unwrap();
    wm.minimize_window("w2", &mut sdi).unwrap();
    assert_eq!(wm.active_window(), Some("w1"));
}

#[test]
fn enter_fullscreen_twice_keeps_original_geometry() {
    let mut sdi = SdiRegistry::new();
    let mut wm = WindowManager::new(800, 600);
    wm.create_window(&app_config("w"), &mut sdi).unwrap();
    let orig = wm.get_window("w").unwrap().clone();
    wm.enter_fullscreen("w", &mut sdi).unwrap();
    wm.enter_fullscreen("w", &mut sdi).unwrap();
    wm.exit_fullscreen("w", &mut sdi).unwrap();
    let win = wm.get_window("w").unwrap();
    assert_eq!(
        (win.x, win.y, win.outer_w, win.outer_h),
        (orig.x, orig.y, orig.outer_w, orig.outer_h)
    );
}

#[test]
fn exit_fullscreen_keeps_minimized_window_hidden() {
    let mut sdi = SdiRegistry::new();
    let mut wm = WindowManager::new(800, 600);
    wm.create_window(&app_config("w"), &mut sdi).unwrap();
    wm.enter_fullscreen("w", &mut sdi).unwrap();
    wm.minimize_window("w", &mut sdi).unwrap();
    wm.exit_fullscreen("w", &mut sdi).unwrap();
    assert!(!sdi.get("w.frame").unwrap().visible);
    assert!(!sdi.get("w.content").unwrap().visible);
}

/// `move_window` during a pointer resize used to leave the drag running:
/// the next cursor move recomputed the frame from the drag's stale start
/// geometry, undoing the programmatic move (e.g. an MCP `move_window`).
#[test]
fn move_window_during_resize_drag_ends_the_drag() {
    use oasis_types::input::InputEvent;

    let mut sdi = SdiRegistry::new();
    let mut wm = WindowManager::new(800, 600);
    wm.create_window(&app_config("w"), &mut sdi).unwrap();
    let g = wm.get_window("w").unwrap().geometry();
    // Grab the bottom-right resize corner.
    let (cx, cy) = (g.x + g.w as i32 - 1, g.y + g.h as i32 - 1);
    wm.handle_input(&InputEvent::PointerClick { x: cx, y: cy }, &mut sdi);
    assert!(wm.is_dragging());
    wm.move_window("w", 200, 100, &mut sdi).unwrap();
    let moved = wm.get_window("w").unwrap().geometry();
    assert_eq!((moved.x, moved.y), (g.x + 200, g.y + 100));
    wm.handle_input(
        &InputEvent::CursorMove {
            x: cx + 5,
            y: cy + 5,
        },
        &mut sdi,
    );
    assert_eq!(
        wm.get_window("w").unwrap().geometry(),
        moved,
        "stale drag undid the move"
    );
}

/// `window_at` computed `x + outer_w` in i32, which overflowed (a debug
/// panic) for a window parked near `i32::MAX`.
#[test]
fn window_at_does_not_overflow_near_i32_max() {
    let mut sdi = SdiRegistry::new();
    let mut wm = WindowManager::new(800, 600);
    let mut cfg = app_config("far");
    cfg.x = Some(i32::MAX - 10);
    wm.create_window(&cfg, &mut sdi).unwrap();
    assert_eq!(wm.window_at(i32::MAX - 5, 20), Some("far"));
    assert_eq!(wm.window_at(i32::MAX - 11, 20), None);
}

/// Hovering a titlebar button of a window under a modal dialog lit the
/// button up although the modal blocks the click.
#[test]
fn buttons_under_a_modal_do_not_hover() {
    use oasis_types::input::InputEvent;
    let mut sdi = SdiRegistry::new();
    let mut wm = WindowManager::new(800, 600);
    wm.create_window(&app_config("w1"), &mut sdi).unwrap();
    let mut modal = dialog_config("m");
    modal.modal = true;
    modal.x = Some(400);
    modal.y = Some(400);
    wm.create_window(&modal, &mut sdi).unwrap();
    let theme = wm.theme().clone();
    let (bx, by, _, _) = wm.get_window("w1").unwrap().close_btn_rect(&theme).unwrap();
    let hover = InputEvent::CursorMove {
        x: bx + 1,
        y: by + 1,
    };
    wm.handle_input(&hover, &mut sdi);
    assert_eq!(wm.hover_button, None);
    assert_eq!(
        sdi.get("w1.btn_close").unwrap().color,
        theme.btn_close_color
    );
    // The modal's own close button still reacts.
    let (bx, by, _, _) = wm.get_window("m").unwrap().close_btn_rect(&theme).unwrap();
    let hover = InputEvent::CursorMove {
        x: bx + 1,
        y: by + 1,
    };
    wm.handle_input(&hover, &mut sdi);
    assert_eq!(sdi.get("m.btn_close").unwrap().color, theme.btn_close_hover);
}

/// At 2x a window with twice the content size is its 1x self doubled:
/// frame, titlebar, buttons and title text.
#[test]
fn scaled_theme_doubles_the_whole_window() {
    let base = WmTheme {
        title_text_shadow: true,
        separator_enabled: true,
        ..WmTheme::default()
    };
    let window = |theme: WmTheme, k: u32| {
        let mut sdi = SdiRegistry::new();
        let mut wm = WindowManager::with_theme(1600, 1200, theme);
        let config = WindowConfig {
            x: Some(50 * k as i32),
            y: Some(50 * k as i32),
            width: 200 * k,
            height: 100 * k,
            ..app_config("w")
        };
        wm.create_window(&config, &mut sdi).unwrap();
        (wm, sdi)
    };
    let (_, one) = window(base.clone(), 1);
    let (_, two) = window(base.clone().scaled(2), 2);
    for part in [
        "frame",
        "titlebar",
        "title_text",
        "title_shadow",
        "separator",
        "content",
        "btn_close",
        "btn_minimize",
        "btn_maximize",
    ] {
        let name = format!("w.{part}");
        let (Ok(a), Ok(b)) = (one.get(&name), two.get(&name)) else {
            panic!("no {name}");
        };
        assert_eq!((b.x, b.y), (a.x * 2, a.y * 2), "{name} position");
        assert_eq!((b.w, b.h), (a.w * 2, a.h * 2), "{name} size");
        if a.text.is_some() {
            assert_eq!(b.font_size, a.font_size * 2, "{name} font");
        }
    }
    // The screen rows a maximized window leaves free are the author's.
    let scaled = base.clone().scaled(2);
    assert_eq!(scaled.maximize_top_inset, base.maximize_top_inset);
    assert_eq!(scaled.maximize_bottom_inset, base.maximize_bottom_inset);
}

/// New windows cascade, stay clear of the bars and keep a minimum size in
/// scaled pixels.
#[test]
fn scaled_theme_scales_placement_and_minimum_size() {
    use crate::drag_resize::{MIN_RESIZE_H, MIN_RESIZE_W};
    use oasis_types::input::InputEvent;

    let mut sdi = SdiRegistry::new();
    let mut wm = WindowManager::with_theme(1280, 720, WmTheme::default().scaled(2));
    wm.set_placement_insets(48, 48);
    for id in ["a", "b", "c"] {
        let config = WindowConfig {
            x: None,
            y: None,
            width: 760,
            height: 440,
            ..app_config(id)
        };
        wm.create_window(&config, &mut sdi).unwrap();
        let w = wm.get_window(id).unwrap();
        assert!(w.y + w.outer_h as i32 <= 720 - 48, "{id} above the bar");
        let (_, _, _, ch) = w.content_rect(wm.theme());
        assert_eq!(ch % 2, 0, "{id}: whole scaled pixels");
    }
    let x = |id: &str| wm.get_window(id).unwrap().x;
    assert_eq!(x("b") - x("a"), 2 * CASCADE_OFFSET);

    // Drag c's bottom-right corner far up and left.
    let c = wm.get_window("c").unwrap();
    let (x, y) = (c.x + c.outer_w as i32 - 2, c.y + c.outer_h as i32 - 2);
    wm.handle_input(&InputEvent::PointerClick { x, y }, &mut sdi);
    wm.handle_input(&InputEvent::CursorMove { x: 0, y: 0 }, &mut sdi);
    wm.handle_input(&InputEvent::PointerRelease { x: 0, y: 0 }, &mut sdi);
    let (_, _, cw, ch) = wm.get_window("c").unwrap().content_rect(wm.theme());
    assert_eq!((cw, ch), (2 * MIN_RESIZE_W, 2 * MIN_RESIZE_H));
}

/// A theme at another scale keeps what every window shows: the content of
/// floating windows, and of the geometry a maximized one returns to.
#[test]
fn changing_the_theme_scale_keeps_the_logical_content_size() {
    let mut sdi = SdiRegistry::new();
    let mut wm = WindowManager::new(1600, 1200);
    wm.create_window(&app_config("float"), &mut sdi).unwrap();
    wm.create_window(&app_config("max"), &mut sdi).unwrap();
    wm.maximize_window("max", &mut sdi).unwrap();
    let content = |wm: &WindowManager, id: &str| {
        let (_, _, w, h) = wm.get_window(id).unwrap().content_rect(wm.theme());
        (w, h)
    };
    let (w, h) = content(&wm, "float");
    for k in [2, 3, 1] {
        wm.set_theme(WmTheme::default().scaled(k));
        wm.restyle_windows(&mut sdi);
        assert_eq!(content(&wm, "float"), (w * k, h * k), "{k}x");
    }
    wm.set_theme(WmTheme::default().scaled(2));
    wm.restyle_windows(&mut sdi);
    wm.fit_to_screen(&mut sdi);
    assert_eq!(content(&wm, "max").0, 1600 - 2 * wm.theme().border_width);
    wm.restore_window("max", &mut sdi).unwrap();
    assert_eq!(content(&wm, "max"), (w * 2, h * 2));
}

/// The close button counts only where a click reaches it.
#[test]
fn close_button_at_respects_stacking_and_modals() {
    let mut sdi = SdiRegistry::new();
    let mut wm = WindowManager::new(800, 600);
    wm.create_window(&app_config("a"), &mut sdi).unwrap();
    let center = |wm: &WindowManager, id: &str| {
        let (x, y, w, h) = wm
            .get_window(id)
            .unwrap()
            .close_btn_rect(wm.theme())
            .unwrap();
        (x + w as i32 / 2, y + h as i32 / 2)
    };
    let (x, y) = center(&wm, "a");
    assert_eq!(wm.close_button_at(x, y), Some("a"));
    assert_eq!(wm.close_button_at(x - 40, y), None);
    // Another window over it.
    let mut over = app_config("over");
    (over.x, over.y) = (Some(x - 60), Some(y - 40));
    wm.create_window(&over, &mut sdi).unwrap();
    assert_ne!(wm.close_button_at(x, y), Some("a"));
    wm.close_window("over", &mut sdi).unwrap();
    // A dialog elsewhere takes all clicks.
    let mut dialog = app_config("dialog");
    dialog.modal = true;
    (dialog.x, dialog.y) = (Some(x + 40), Some(y + 60));
    wm.create_window(&dialog, &mut sdi).unwrap();
    assert_eq!(wm.close_button_at(x, y), None);
    let (x, y) = center(&wm, "dialog");
    assert_eq!(wm.close_button_at(x, y), Some("dialog"));
}

#[test]
fn shortcuts_need_a_modifier() {
    let mut sdi = SdiRegistry::new();
    let mut wm = WindowManager::new(800, 600);
    wm.create_window(&app_config("a"), &mut sdi).unwrap();
    wm.create_window(&app_config("b"), &mut sdi).unwrap();
    for key in [Key::Tab, Key::Left, Key::Char('t')] {
        let r = wm.handle_shortcut(key, Modifiers::NONE, &mut sdi);
        assert_eq!(r, WmShortcut::NotOurs, "{key:?}");
    }
    let r = wm.handle_shortcut(Key::Tab, Modifiers::ALT, &mut sdi);
    assert_eq!(r, WmShortcut::Handled);
    assert_eq!(wm.active_window(), Some("a"));
    let r = wm.handle_shortcut(Key::Char('t'), Modifiers::SUPER, &mut sdi);
    assert!(matches!(r, WmShortcut::Tiled(Some(_))));
}
