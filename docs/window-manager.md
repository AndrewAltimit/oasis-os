# Window Manager

`oasis-wm` turns the flat SDI scene graph into overlapping, movable,
resizable windows. Skins opt in with `window_manager = true` in
`features.toml` (most skins do, including `classic`, so apps open as
windows over the dashboard; `paper`, `retro-cga`, `vaporwave`,
`highcontrast` and `corrupted` do not). The desktop (SDL), WASM and PSP
hosts all drive the same `WindowManager`; the PSP backend uses a
PSP-tuned `WmTheme` (`psp_wm_theme()`).

This guide is the practical API summary. The design rationale lives in
[design.md §4.5](design.md#45-window-manager) (4.5.1 - 4.5.6).

## Model

- **SDI stays flat.** A window with id `editor_01` owns SDI objects named
  `editor_01.frame`, `editor_01.titlebar`, `editor_01.title_text`,
  `editor_01.btn_close` / `btn_minimize` / `btn_maximize` and
  `editor_01.content`. Moving, focusing or hiding a window updates every
  object with that prefix; the WM never adds hierarchy to SDI.
- **The host draws content.** The WM owns chrome and geometry. Window
  content (an app runner, the browser widget, the terminal) is painted
  by the host inside a clip rect the WM sets up
  (`draw_with_clips*`).
- **Behavior is uniform, appearance is skin data.** Colors, titlebar
  height, radii, glyphs, button side and title alignment come from
  `WmTheme`, built from the skin with `Skin::wm_theme()`
  (`[wm_theme]` overrides, see [skin-authoring.md](skin-authoring.md)).

## Types

All re-exported from `oasis_wm` (and from `oasis_core::wm`).

| Type | Purpose |
|------|---------|
| `WindowManager` | Owns the window list, drag/resize state, snapping, tiling and animations |
| `WindowConfig` | Creation parameters: `id`, `title`, optional `x`/`y` (cascade when `None`), content `width`/`height`, `window_type`, `always_on_top`, `modal` |
| `WindowType` | `AppWindow`, `Dialog` (modal, centered), `Panel` (docked), `FloatingWidget` (always on top, no min/max), `Fullscreen` (no chrome) |
| `WindowState` | `Normal`, `Minimized`, `Maximized` |
| `Window`, `WindowId`, `Geometry` | A managed window (`geometry()` / `set_geometry()` read and write its outer rect), its id (`Rc<str>`), and an `x, y, w, h` rect |
| `TitleLayout` | Result of `Window::title_layout`: button group placement, title position, truncated title |
| `WmTheme` | Visual parameters (titlebar colors / gradients, button glyphs and colors, `button_side`, `title_align`, radii, shadows, `maximize_top_inset` / `maximize_bottom_inset`) |
| `WmEvent` | What `handle_input` did: `WindowFocused`, `WindowMoved`, `WindowResized`, `WindowClosed`, `WindowMinimized`, `WindowMaximized`, `WindowRestored`, `ContentClick(id, x, y)` (content-local), `DesktopClick(x, y)`, `None` |
| `HitRegion`, `ButtonKind`, `ResizeEdge` | Hit-test results (`hit_test` module) |
| `SnapManager`, `SnapZone`, `SnapPreview`, `KeyboardSnapDirection` | Edge snapping (`snap` module) |
| `TilingManager`, `TilingLayout`, `TilingConfig` | Tiling layouts: `MasterStack`, `Grid`, `Columns`, `Rows`, `Monocle` (`tiling` module) |
| `AnimationManager`, `AnimationKind`, `AnimationDurations` | Window open/close/minimize/restore animations (`animation` module) |
| `DesktopManager` | Virtual desktops: switch, assign/move windows, sticky windows (`desktops` module) |

## `WindowManager` API

Construction and configuration:

```rust,ignore
let mut wm = WindowManager::with_theme(screen_w, screen_h, skin.theme.build_wm_theme());
wm.set_screen_size(w, h);          // after a resolution change, then:
wm.fit_to_screen(&mut sdi);        // refit maximized/snapped/tiled/kiosk windows,
                                   // pull off-screen ones back into the work area,
                                   // below the top placement inset
wm.set_theme(theme);               // after a skin switch
// Rows the shell chrome keeps (oasis_core::apps::chrome_insets: status bar
// + tab row, bottom bar): cascaded windows open between them.
wm.set_placement_insets(top, bottom);
wm.set_snap_enabled(true);         // drag-to-edge snapping (on by default)
wm.set_motion_enabled(!skin.features.reduced_motion); // animations (off by default)
```

A window's title is English: hosts look windows up by it. What is drawn
(titlebar, taskbar, switcher) is `oasis_i18n::translate_window_title` of it, so
an app name, also in "Example - Browser", is in the current language. After a
language change call `wm.retranslate_titles(sdi)`.

Lifecycle (all take `&mut SdiRegistry`):

| Method | Effect |
|--------|--------|
| `create_window(&WindowConfig, sdi) -> Result<WindowId>` | Create chrome objects, cascade position (pulled back so the frame stays on screen, between the top and bottom placement insets; a window taller than that space is shortened to fit it), focus the window. A window the user moved or resized before closing it reopens where it was (per `id`, for the life of the `WindowManager`), unless the config gives a position |
| `close_window(id, sdi)` / `close_all(sdi)` | Remove the window; with motion on, its chrome animates out before the SDI objects are destroyed |
| `minimize_window` / `maximize_window` / `restore_window` | State changes; maximize fills the work area. Focus passes to the topmost *visible* window when the active one is minimized or closed. A window minimized while maximized is restored maximized (`Window::minimized_from_maximized`); the next restore returns it to its pre-maximize geometry. Maximizing a minimized window shows it again |
| `enter_fullscreen` / `exit_fullscreen` | Kiosk fullscreen for an app window |
| `focus_window(id, sdi)` | Bring to front and mark active (does not restore a minimized window; hosts call `restore_window` first) |
| `cycle_focus(forward, sdi) -> Option<WindowId>` | Focus the next window, skipping minimized ones. Alt+Tab goes through `oasis_core::window_switcher` instead (below) |
| `move_window` / `resize_window` | Programmatic geometry changes |
| `hide_all_window_sdi` / `show_all_window_sdi` | Hide or show every window's objects (e.g. when switching to the fullscreen terminal); `show_all` keeps a kiosk window's chrome hidden |

Every programmatic state or geometry change (close, minimize, maximize,
restore, fullscreen, snap / unsnap, `resize_window`, `cycle_tiling`,
`fit_to_screen`) ends an in-progress pointer drag of the affected
window: a drag recomputes the geometry from where it started on every
cursor move, so it would otherwise undo the change.

Input:

- `handle_input(&InputEvent, sdi) -> WmEvent` consumes `PointerClick`,
  `CursorMove` and `PointerRelease`. Clicks hit-test topmost-first:
  titlebar buttons, titlebar (drag; a second click within 500 ms and
  6 px toggles maximize), resize handles, content (`ContentClick` with
  content-local coordinates), then desktop. Clicking an unfocused window
  focuses it first. Modal windows block input to windows below.
- Resize handles are `resize_handle_size`-wide bands inside the frame
  edges (corners win over edges; titlebar buttons and the titlebar win
  over handles). On a frame narrower than two bands the nearer edge
  wins, so the right edge of a tiny window stays grabbable. A resize
  never shrinks a window below `80 x 60` content pixels, or below its
  current size if it is already smaller; dragged edges stop at the
  screen edge. A titlebar drag keeps at least 20 px of the frame (or
  the whole frame, if narrower) and the titlebar's top on screen.
- A maximized window has no resize handles (the convention on Windows,
  macOS and GNOME: its size is the work area's). Its frame border hits
  the content instead, clamped to the nearest content pixel, so a
  pointer pushed against the screen edge reaches the app; dragging the
  titlebar still un-maximizes it (back to its floating size, also when
  it was snapped before it was maximized).
- Titlebar buttons show hover colors only when clickable: under a modal
  dialog, only the modal's own buttons react.
- Geometry maths (hit testing, `window_at`, drag / resize deltas, edge
  magnetism, button and title layout, animation interpolation) runs in
  `i64` / `f64` and saturates, so windows and pointers anywhere in the
  `i32` range (multi-monitor-style offsets) cannot overflow.
- Keyboard shortcuts are handled by the host, not by
  `handle_input` (see below).

Queries: `window_count`, `windows`, `get_window`, `active_window`,
`window_at(x, y)`, `topmost_visible`, `has_modal`, `topmost_modal`,
`has_fullscreen_kiosk`, `is_dragging`, `theme`.

Rendering:

- `draw_with_clips(sdi, backend, |id, x, y, w, h, backend| ...)` draws
  the base SDI scene, then each visible window's chrome and, inside a
  clip rect, calls the closure to paint that window's content.
- `draw_with_clips_overlay(sdi, backend, overlay, content)` adds a hook
  between the base pass and the windows (for vector-icon dashboards).
- `draw_with_clips_noalloc` is the allocation-free variant for
  constrained platforms.

## Snapping

While a titlebar drag is inside a screen-edge zone (16 px edges, 64 px
corners) the WM publishes `snap_preview() -> Option<SnapPreview>`; the
desktop host draws it as a translucent rectangle tinted with the titlebar
color. Releasing snaps the window:

| Zone | Result |
|------|--------|
| Left / right edge | Left / right half of the work area |
| Corners | Quarter of the work area |
| Top edge | Maximize |

The work area is the screen minus `maximize_top_inset` /
`maximize_bottom_inset` (status bar, taskbar). Snapped windows remember
their pre-snap geometry: dragging one away (or `unsnap_window`) restores
it, and a manual resize clears the snap. `snap_window(id, zone, sdi)`
and `snap_zone_geometry(zone)` expose the same logic programmatically.

## Keyboard window management

`keyboard_snap_window(id, KeyboardSnapDirection, sdi)` and
`cycle_tiling(sdi) -> Option<TilingLayout>` implement the shortcuts; the
hosts (`WindowManager::handle_shortcut` and `oasis_core::shell_chrome`) map keys to them before routing keys to
the focused app:

| Shortcut | Action |
|----------|--------|
| Alt+Tab / Alt+Shift+Tab, or Alt+\` with and without Shift; the L / R trigger events when there is one virtual desktop | Switch windows, with the list on screen (disabled while a modal is open) |
| Alt+F4, Super+W or Ctrl+Alt+W | Close the active window; the app may ask first. Alt+F4 with no window quits |
| Super+Space or Ctrl+Alt+Space | Menu of the active window |
| Alt+F1 or Ctrl+Escape | Open / close the start menu (typing searches the apps) |
| Super+Left/Right or Ctrl+Alt+Left/Right | Snap the active window to that half; the opposite direction unsnaps |
| Super+Up or Ctrl+Alt+Up | Maximize |
| Super+Down or Ctrl+Alt+Down | Restore a maximized/snapped window, otherwise minimize |
| Super+T or Ctrl+Alt+T | Cycle tiling: master/stack, grid, columns, rows, monocle, then back to floating (pre-tiling geometry restored) |

Without gaps the tiling layouts cover the work area exactly, at any
size: the last tile of a row or column absorbs the rounding remainder,
and a partial last grid row spreads its windows across the full width
(three windows give two on top, one full-width below). Snap halves and
quarters split odd sizes the same way (`w / 2` and `w - w / 2`).

Every combo needs Ctrl, Alt or Super, so plain Tab, arrows and letters
still reach text-entry windows. Ctrl+Alt+Arrow exists because desktop
OSes often swallow Super+Arrow.

## Window switcher and menus

These live in `oasis-core`, so every host can use them:

- `window_switcher::WindowSwitcher` is Alt+Tab. `step(forward, wm, sdi, at)`
  focuses the next window in the order they were last used, minimized ones
  last and dimmed, and keeps the list to draw in `list()`. A minimized window
  is restored while it is highlighted and minimized again when stepped past.
  The list goes away after about 50 frames without a step (`tick`) or on any
  other input (`finish`); the next step then starts from the new order, so
  single steps alternate between two windows. (There is no key-release event
  to end it on.)
- `window_switcher::window_list` is the list behind the taskbar's "+N"
  button, and `window_menu` the menu of one window (restore, minimize,
  maximize, snap, close; only what applies). `apply_window_action` carries an
  action out, except `Close`, which it leaves to the host so the app is asked.
- `popup::PopupList` draws all of these and takes hover, click, wheel and
  d-pad input. The hosts also use it for the menu of dashboard icons.

`shell_chrome` holds what both hosts decide alike: which key is which shortcut
(`shell_shortcut`), what a right click opens (`context_menu`) and what a
click on a taskbar button does.

A right click (`InputEvent::ContextClick`), or a long press in the browser, on
a titlebar or taskbar button opens the window menu. With every window minimized the
dashboard is back, its taskbar still there; Escape then warns before quitting.
On a media page (R trigger, or E) Escape first goes back to the icons.
A right click elsewhere closes the start menu, as a left click does; one on the
open menu does nothing. Closing the host's own window (or Exit in its start menu)
brings an app with unsaved changes to the front
with its prompt; closing it again within a few seconds quits regardless.

The taskbar gives every window a button while they fit at their minimum
width. The rest are behind "+N"; the active window always has a button.

## Animations

With `set_motion_enabled(true)`, call `tick_animations(sdi)` once per
frame (or `tick_animations_by(delta_ms, sdi)` for deterministic stepping):

| Kind | Motion | Default duration |
|------|--------|------------------|
| Open | Grow from 90% + fade in | 200 ms |
| Close | Shrink + fade out; SDI objects destroyed when done | 150 ms |
| Minimize | Shrink toward the bottom edge, then hide | 250 ms |
| Restore from minimized | Grow back from the bottom edge | 200 ms |

Animations are visual only: logical geometry and state change
immediately, and any logical geometry change (maximize, snap, resize)
finishes a running animation. A new animation that interrupts another
(minimize while opening, restore while minimizing, close while opening)
starts from the geometry the window is drawn at, not from its logical
geometry, so nothing jumps. `is_animating()` tells idle-frame elision
to keep drawing (see [writing-apps.md](writing-apps.md#frames-and-idle-elision)).
Motion is off by default so tests, the screenshot tool and other
headless hosts stay instant; the desktop app enables it unless the skin
sets `reduced_motion`.

## Scaled windows

A 480x272 skin on a 1280x720 desktop draws its bars, labels and menus at 2x
(`ActiveTheme::ui_scale`, see
[skin-authoring.md](skin-authoring.md#geometry-overrides)). Windows follow, in two parts:

- **Chrome:** hosts build the theme with `Skin::wm_theme(&active_theme)`,
  which is `build_wm_theme().scaled(ui_scale)`. `WmTheme::scaled` multiplies
  the pixel sizes (titlebar, buttons, borders, radii, title text), and the WM
  applies `WmTheme::scale` to its own distances: cascade step, minimum size,
  separator. `maximize_top_inset` / `maximize_bottom_inset` stay as authored.
- **Content:** `oasis_core::apps::content_scale` lays content out in *logical*
  pixels (content size / scale) and draws it through
  `oasis_types::backend::ScaledBackend`, which forwards every draw call with
  its coordinates, sizes and font size multiplied. Pointer positions are
  divided by the scale. `AppRunner::draw_windowed` / `handle_click` do this
  for apps, hosts do it for the browser.

`default_window_size` is 380x220 logical pixels at every scale, so an app
opens showing what it shows at 480x272. When a skin or resolution change
brings another scale, `set_theme` resizes open windows to keep their logical
content size; call `restyle_windows` and `fit_to_screen` after it. At scale 1
(PSP, native-size skins, FFI) no wrapper is involved.

Why this design:

- *Scaling theme tokens for app content too* would leave apps half scaled:
  many hard-code 8 px text and 10-12 px rows, and every new app would have to
  remember the factor.
- *Rendering each window at 1x into a target and enlarging it* blurs or
  blocks text, throws away the detail of photos, video frames and web images,
  and copies whole windows every frame.
- *Forwarding scaled draw calls* needs one wrapper and no app changes. Text is
  rasterized at its final size (the bitmap font is exact at whole multiples,
  skin TTFs use their real outlines), textures are sampled once into their
  final rectangle, and there is no offscreen surface.

The factor is always a whole number, for the bitmap font. The user's font
scale is independent: it changes the logical font sizes before scaling.

## Decorations

- `button_side = "left"` gives the macOS order (close, minimize, maximize
  from the corner inward); `"right"` gives minimize, maximize, close.
- `Window::title_layout` reserves the button group on its side (mirrored
  on the other side for `title_align = "center"`), centers titles on
  their measured glyph width, and truncates titles that do not fit with
  `...`. It is recomputed on resize.
- Glyphs, hover colors, gradients, separators, text shadow and content
  stroke are all `WmTheme` fields driven by `[wm_theme]`.

## Tests

Unit tests live next to each module (the larger suites in sibling
`tests.rs` files: `manager/tests.rs`, `drag_resize/tests.rs`,
`tiling/tests.rs`, `window/tests.rs`).
`crates/oasis-wm/tests/wm_integration.rs` drives full create / drag /
snap / close sequences against an `SdiRegistry`, and
`crates/oasis-wm/tests/wm_e2e.rs` drives the WM through pointer input
only, including a seeded random-session fuzz that checks the min-size,
on-screen and focus invariants.

## Source layout

| Module | Contents |
|--------|----------|
| `manager/` | `WindowManager` struct, `WmEvent`, `move_window` / `resize_window`; `input.rs` (event dispatch), `query.rs` (read accessors) |
| `window/` | `Window`, `WindowConfig`, `WindowType` (`border` / `titlebar_height`), `WindowState`, `Geometry`, `button_rect(ButtonKind)`, title layout; `id.rs` (`WindowId`), `theme.rs` (`WmTheme`) |
| `lifecycle.rs` | create / close / minimize / maximize / restore / fullscreen |
| `drag_resize/` | Pointer drag + resize state machine, resize geometry (`resize_on_screen`), `clamp_position`, edge magnetism |
| `hit_test.rs` | Topmost-first hit testing, resize-handle bands |
| `focus.rs`, `stacking.rs` | Focus, Alt+Tab cycling, z-order groups (normal < always-on-top < modal) |
| `window_ops.rs`, `snap.rs`, `tiling/` | Snapping, keyboard snapping, tiling layouts |
| `motion.rs`, `animation.rs` | Window animations on top of `AnimationManager` |
| `sdi_objects.rs`, `render.rs` | Chrome SDI objects, layout, visibility; clipped drawing |
| `desktops.rs` | `DesktopManager` (virtual desktops; listings sorted by id) |
