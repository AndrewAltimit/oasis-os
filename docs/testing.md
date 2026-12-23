# Testing

OASIS_OS has six layers of automated tests:

| Layer | Where | What it catches |
|-------|-------|-----------------|
| Unit tests | `#[cfg(test)] mod tests` in every crate | Logic of one module in isolation |
| Integration suites | `crates/*/tests/` | A crate's public API end to end |
| **App end-to-end** | `crates/oasis-app-*/tests/e2e.rs` | One app driven through the `App` trait the way the shell hosts it (`AppHarness`) |
| **Shell end-to-end** | `crates/oasis-app/tests/e2e_*.rs` | Full user flows through the real desktop shell |
| **Backend parity** | `crates/oasis-backend-sdl/tests/backend_parity.rs`, `crates/oasis-app/tests/sdl_parity.rs` | SDL rendering differently from the software rasterizer the harness uses |
| **Browser smoke test** | `scripts/wasm-smoke.mjs` | The WASM build not booting, and mouse / touch / keyboard flows in a real headless browser (see [wasm-backend.md](wasm-backend.md#tests)) |

Unit tests alone miss *wiring* bugs: a Settings slider that updates app
state but never reaches the audio path, a key the host swallows before the
focused app sees it. The shell e2e harness exists for those.

```bash
# Everything in the desktop crate (unit + e2e):
cargo test -p oasis-app
# Local Windows / no ffmpeg dev libs:
cargo test -p oasis-app --no-default-features --features javascript,video-decode
# One scenario:
cargo test -p oasis-app --test e2e_shell -- start_menu
```

CI runs the suite with [cargo-nextest](https://nexte.st/)
(`cargo nextest run --workspace --profile ci`, then
`cargo test --workspace --doc` for doc-tests, which nextest doesn't run).
nextest runs every test in its own process and overlaps test binaries, so
the slow e2e suites run in parallel instead of back to back. Its config,
`.config/nextest.toml`, kills any single test still running after 5
minutes. Because each test gets its own process, tests must not depend on
process-global state set up by another test.

## Test backends

Code that draws through `&mut dyn SdiBackend` is tested against the
doubles in `oasis-test-backend` (it depends only on `oasis-types`, so any
crate can take it as a dev-dependency). Pick the narrowest one:

| Backend | Use it when |
|---------|-------------|
| `NullBackend` | You need *a* backend but assert elsewhere (window-manager geometry, decoder state) or bench caller-side cost. Every draw is a no-op; `measure_text` uses the bitmap font (override with `set_measure_text_fn` / `with_measure_text_fn`); `viewport_size` is configurable (`NullBackend::new(w, h)`, `Default` = 480x272) |
| `RecordingBackend` | You assert on what was drawn. It logs every primitive as a `DrawCommand` (the extension-trait defaults decompose first, so a rounded rect is several `FillRect`s), keeps real clip/translate stacks and render-target state (bind starts fresh, unbind restores; ADR-003), and has query helpers. The clip stack logs as `PushClip` / `PopClip`, the absolute `set_clip_rect` / `reset_clip_rect` as `SetClip` / `ResetClip`. Query helpers: `fill_rect_count`, `fill_colors`, `draw_text_count`, `texts`, `text_positions`, `text_colors`, `has_text` |
| `MockSdiCore` | You assert on raw `SdiCore` calls as `(method, params)` strings |
| `ClipAuditBackend` | Code draws into a host-provided region (an app in a window) and must never put visible pixels outside it |
| `conformance` | Not a backend: the shared pixel scenarios real backends run (see [Backend parity](#backend-parity)) |

All four doubles follow the backends' texture contract: they track the ids
`load_texture` handed out, and `destroy_texture` of any other id (or a
second destroy) fails with `BackendError::TextureNotFound`. A test that
destroys a made-up `TextureId` must load it first.

Write a custom recorder only when the doubles cannot express the check
(e.g. `oasis-vector` logs the high-level shape calls themselves, the TV
e2e `FrameSink` hashes uploaded textures). Implement `SdiCore` and let
`oasis_types::impl_sdi_defaults!` write the eight extension impls:

```rust,ignore
struct MyRecorder { /* ... */ }
impl SdiCore for MyRecorder { /* the 12 required methods */ }
// All eight extension traits with their defaults ...
oasis_types::impl_sdi_defaults!(MyRecorder);
// ... or all but the ones you override yourself.
oasis_types::impl_sdi_defaults!(MyRecorder; except SdiShapes, SdiVector);
```

## The app e2e harness (`AppHarness`)

`oasis_app_core::testing` (feature `testing`, enabled from an app crate's
dev-dependencies) hosts one `App` the way the desktop shell does, without
the shell:

- keyboard input goes `handle_key` -> gamepad twin -> `TextInput`
  (honouring `accepts_text`); `key`, `key_mods`, `ctrl`, `type_text`,
  `press(Button)`;
- clicks and wheel notches are content-local and preceded by
  `App::layout`; `click_text` / `click_text_last` /
  `click_text_containing` click the drawn label;
- `frame` / `frames` pump `tick`, `apply_vfs_ops` and the close request;
  queued VFS IPC requests are collected (`requests`, `take_request`);
- `draw` renders into a `ClipAuditBackend` and fails the test if anything
  visible escapes the window's content rectangle; `screen_text` returns
  the drawn text, and `draw_all_sizes_and_themes` sweeps `SIZES` x `THEMES`;
- `fuzz_app(make, vfs, seed, events)` is the generic property test:
  seeded random events at random sizes and themes, asserting no panic and
  no clip escape;
- `click_at(&mut app, lx, ly, cw, ch, &vfs)` is the one-call version for
  in-module unit tests: `layout(cw, ch, default theme)` then
  `handle_click(lx, ly, &vfs)`, the host's click sequence
  (`handle_click` itself takes no size).

```rust,ignore
let mut h = AppHarness::new(Box::new(CalculatorApp::new("/apps/calc")));
h.click_text("7");
h.type_text("+3");
h.key(Key::Enter);
assert!(h.screen_text().contains("10"));
```

Every app crate except the TV Guide has a `tests/e2e.rs` built on it (the
TV Guide's `tests/interaction.rs` drives its `App` API directly). Flows that cross the
app boundary (window manager, taskbar, audio, host key handling) belong
in the shell harness below.

## The shell e2e harness

`oasis-app` is a library plus thin binaries. The whole desktop shell lives
in `oasis_app::Shell` (`crates/oasis-app/src/shell.rs`): the boot sequence,
the per-frame `step` (input dispatch, app ticks, TV / radio / music
controllers, window manager, SDI scene update) and `render`. `main.rs` runs
it in an SDL3 window; `oasis_app::harness::Harness` runs the **same code**
headlessly:

- **Rendering** goes to `HeadlessBackend` (`src/headless.rs`): the UE5
  software RGBA framebuffer (`oasis-backend-ue5`, the rasterizer the FFI
  embeds). It forwards every SDI method, defaults included, so the harness
  takes the same paths as a UE5 host (render targets and the vector-layer
  bake cache included), and turns on `Ue5Backend`'s text log, which records
  every string drawn in a frame.
- **Audio** goes to `RecordingAudio` (`src/harness.rs`), which keeps every
  PCM sample, byte and track operation the shell sends.
- **Time** is virtual: each frame advances exactly 1/60 s, and the
  platform clock is frozen at `2025-06-15 12:00:00` (the screenshot CI's
  `OASIS_FIXED_TIME`). The frozen clock also fixes the Games app's board
  seed (it seeds from the clock), so any screenshot or e2e flow outside
  the harness must pin `OASIS_FIXED_TIME` to get reproducible boards.
- **Network** is off: `AppState::offline` stops TV catalog fetches, video
  downloads and radio streams. A TV tune starts an *injected* decode
  session instead of a download, so scenarios can feed decoded frames and
  audio into the real player (`Harness::inject_video_audio` /
  `inject_video_frame`).
- **Persistence** is off: no settings file is read or written, no host
  sample media is loaded, no environment variable is consulted. A
  scenario that tests persistence sets `HarnessOptions::prefs_path` to a
  file in a temp directory: it is read at boot like the binary's settings
  file (saved skin, resolution, volume, font scale, reduced motion,
  locale) and written as preferences change; `shutdown()` flushes it and
  a second `Harness` on the same path is the "re-boot". Never point it at
  the real user settings file.

Frames are presented exactly when the shell's idle-frame elision says so,
as in the binary. Each input helper runs at least one frame, so state is
observable right after the call.

### A scenario

```rust
use oasis_app::Mode;
use oasis_app::harness::Harness;

#[test]
fn calculator_opens_and_closes() {
    let mut h = Harness::new("classic"); // any skin name or skin directory
    h.settle();                          // boot entrance transition done
    assert!(h.click_app_icon("Calculator"));
    h.settle();
    assert_eq!(h.mode(), Mode::Desktop);
    h.render_now();
    assert!(h.text_drawn_contains("Calculator")); // window title painted
    assert!(h.close_window("Calculator"));        // titlebar close button
    h.settle();
    assert_eq!(h.mode(), Mode::Dashboard);
}
```

### API

Construction

| Call | Does |
|------|------|
| `Harness::new(skin)` | Boot with defaults (panics if the skin fails to load) |
| `Harness::with_options(HarnessOptions)` | `skin`, `resolution`, `shader_wallpaper` (off by default: slow in debug), `fixed_time`, `prefs_path` (persist preferences to a real file, see above), `plugins` (extra plugin factories registered at boot, e.g. one that registers a dashboard app) |
| `Harness::with_observer(opts, &mut obs)` | Also report boot progress (BIOS lines, splash waits) to a `BootObserver` |

Frames and time

| Call | Does |
|------|------|
| `step(&[InputEvent])` | One frame with raw events; renders if the shell wants a redraw |
| `run_frames(n)` / `advance(Duration)` | Idle frames |
| `settle()` | Run until no transition / window animation and the SDI scene is unchanged for 3 frames (max 5 s) |
| `render_now()` | Present a frame even if it would be elided (before pixel assertions) |
| `frames()`, `rendered_frames()`, `last_outcome()`, `quit_requested()` | Loop bookkeeping |

Input (mirrors what the SDL backend emits)

| Call | Does |
|------|------|
| `click(x, y)` | Cursor move + press this frame, release next frame |
| `move_to(x, y)`, `drag(from, to, steps)`, `scroll(delta)` | Pointer |
| `key(Key)`, `key_with(Key, Modifiers)` | `InputEvent::Key` + its gamepad twin (`Key::legacy_press`), then the release |
| `type_text(str)` | Per char: key event + twin + `TextInput` |
| `button(Button)`, `trigger(Trigger)` | Gamepad press + release (PSP-style input) |
| `send(&[InputEvent])` | Anything else (e.g. `ToggleFullscreen`, `Quit`) |

Shell-level actions

| Call | Does |
|------|------|
| `dashboard_apps()`, `app_icon_rect(title)`, `click_app_icon(title)` | Dashboard icons on the current page |
| `open_app(title)` | Launch like `OASIS_APP` auto-launch (no clicking): a dashboard tile, or any registered app title |
| `open_app_with_file(title, path)` | Open a file in an app like an "open with" hand-off (File Manager -> Photo Viewer); an open window of that app is reused |
| `windows()`, `find_window(title)` | `WindowInfo { id, title, frame, content, close_button, minimized, fullscreen }`; `find_window` falls back to the window id (the browser's title follows the page) |
| `window_chrome(title)`, `active_window()` | Titlebar / close / maximize / minimize rects (`rect_center` gives a click point); focused window id |
| `close_window(title)` | Click the titlebar close button |
| `app_runner(title)` | The open app's `AppRunner` (e.g. `.tv_guide_state()`, from `oasis_apps::TvGuideRunnerExt`, to inject fixtures) |
| `terminal(cmd)` | Open the terminal (Start), type `cmd`, press Enter |
| `click_sdi_text(text)`, `find_sdi_text(text)`, `sdi_rect(name)` | Hit things by their SDI label / object name |
| `vfs()`, `vfs_mut()` | The shell VFS (e.g. post a Settings IPC request) |
| `inject_video_audio(pcm, ch, rate)`, `inject_video_frame(rgba, w, h, pts)` | Feed the injected TV decode session (`_video` builds) |

Observation

| Call | Does |
|------|------|
| `mode()`, `state()`, `state_mut()`, `shell` | Full `AppState`, SDI registry, backend |
| `screenshot()`, `pixel(x, y)`, `size()`, `distinct_colors()` | Framebuffer (RGBA8) |
| `frame_text()`, `frame_text_calls()`, `text_drawn_contains(s)` | Strings painted in the last presented frame, including window content drawn outside the scene graph |
| `sdi_texts()`, `sdi_text_contains(s)` | Text of visible SDI objects |
| `audio()`, `audio_fed()` | `AudioLog`: PCM chunks (with track / channels / rate), bytes, SFX samples, tracks opened / unloaded, volume |
| `finish_audio_track()` | Make the fake output stop reporting the playing track (end of track, e.g. to test playlist auto-advance) |
| `resource_counts()` | `ResourceCounts`: live backend textures and render targets, SDI objects, windows, runners, open audio tracks (leak checks) |
| `save_png(path)` | Dump the framebuffer when debugging a failure |
| `shutdown()` | Shut down like the binary on exit (flushes the settings file) |

### Guidelines

- **Drive the UI like a user.** Prefer `click_app_icon`, `key`, `click`
  on something located from the rendered frame over poking state. Inject
  state only for what the harness cannot produce offline (catalogs,
  decoded media).
- **Assert on the output, not only on state.** The TV volume scenario
  checks the guide's `volume` *and* the samples that reached
  `RecordingAudio`; the splash test checks pixels.
- **Keep scenarios hermetic.** No network, no files outside a temp dir,
  no environment variables (tests run in parallel threads). The one
  exception is loopback: `tests/e2e_remote.rs` starts the remote terminal,
  FTP and MCP servers from the shell terminal and drives them with real
  `127.0.0.1` clients, stepping the harness between non-blocking reads;
  `tests/e2e_browser.rs` serves pages from an in-process `127.0.0.1`
  HTTP server and drives the browser window like a user (dashboard
  icon, chrome buttons, clicks on painted page text, wheel, keys,
  typing, forms, JS, resize, skin swap, error pages, closing mid-load,
  idle frames) plus the `browse` / `notify` / `screenshot` / `theme`
  terminal commands. Network waits step the harness with a short real
  sleep under a wall-clock deadline.
- **Per-skin loops** (`builtin_names()`) catch skin-specific layout and
  feature-flag breakage cheaply: a boot is ~0.1 s, a settled frame a few ms
  (debug build).
- **Multi-app user journeys** (Settings, File Manager / Text Editor /
  Photo Viewer, Music, Radio, terminal to apps, locale, several windows)
  live in `tests/e2e_user_flows.rs`. Its helpers find things by the text
  painted in the last frame (`click_text_in`, `window_shows`,
  `click_taskbar`).
- The UI locale is process-global: a scenario that switches it must not
  run at the same time as scenarios asserting English text in the same
  test binary (`e2e_user_flows.rs` serializes them with an `RwLock`).
- **Suites**: `e2e_shell.rs` (boot, launch, skins), `e2e_input.rs`
  (keyboard focus, text vs. gamepad twins, WM shortcuts, Escape per app,
  start menu, OSK, pointer, taskbar, window drag/resize/snap, resolution
  changes), `e2e_soak.rs` (leak baselines over open/close, skin and
  resolution cycles; seeded random-input fuzz, a short one over every skin; idle-frame counts),
  `e2e_chrome.rs` (start menu search, full taskbars, window switcher,
  context menus, dashboard pages, minimized windows, toasts),
  `e2e_media.rs`, `e2e_apps.rs` (the app registry: `open <app> [file]`,
  plugin apps, the Network app's live state), `e2e_plugins.rs` (plugin
  lifecycle through the shell: scene objects, per-frame `update`,
  `shutdown`, the `plugin` command), `e2e_remote.rs` and
  `e2e_browser.rs` (loopback servers, above). Heavy soak/fuzz variants
  are `#[ignore]`d:
  `cargo test -p oasis-app --release --test e2e_soak -- --ignored`.
- **Leak checks** compare `resource_counts()` after a warm-up round with
  later rounds: first launches build SDI objects that are only hidden
  on close.
- Regression tests for bugs the harness found go in
  `tests/e2e_regressions.rs` with a comment describing the old behavior.

### Limits

- Rendering is the software rasterizer, not SDL/GPU. Backend-specific
  bugs (e.g. SDL texture pitch handling) are covered by the backend
  parity suites below; the harness catches everything above the
  `SdiBackend` boundary.
- The animated boot splash is not played during `Harness` boots (the
  `BootObserver` hook receives its progress instead); render splash frames
  directly with `BootSplash::render_at`.
- The ffmpeg decode path and real network streaming are out of scope;
  `oasis-video` and `tv_controller` have their own tests for those.

## Backend parity

The SDL3 backend, the UE5 software framebuffer (`oasis-rasterize`, what
the harness and the FFI render with) and the WASM canvas backend must put
the same pixels on screen for the same `SdiBackend` calls. Shapes, glyphs
and line metrics come from shared definitions: `oasis-rasterize::glyph_mask`,
`oasis_types::bitmap_font::{bitmap_line_height, bitmap_ascent}`, and the span
generators in `oasis_types::rasterize` (`midpoint_row_extents`,
`rounded_rect_rows`, `thick_line_rows`, `stroke_circle_rows`,
`stroke_rounded_rect_rows`, `polygon_rows`; re-exported by
`oasis-rasterize`). The `SdiShapes` / `SdiVector` / `SdiText` trait
defaults use the same generators and metrics, so PSP and every test mock
cover the same pixels as SDL and UE5. The parity suites check the backends
actually agree.

```bash
# ~60 primitive scenarios, SDL vs software, plus SDL-only texture
# streaming (update_texture at odd widths, the shader wallpaper bridge):
cargo test -p oasis-backend-sdl --test backend_parity
# The real boot splash and settled dashboards through Shell<SdlBackend>
# vs the harness backend:
cargo test -p oasis-app --test sdl_parity
```

- **Scenarios** live in `oasis_test_backend::conformance::SCENARIOS`:
  a draw function over `&mut dyn SdiBackend`, optional absolute checks
  (exact rect bounds, clip containment, unsheared odd-width textures, the
  mathematically expected blend of a translucent layer) and a
  cross-backend `Tolerance`. Any tolerance above exact must carry a note
  saying why; today they are alpha-blend rounding (SDL truncates, the
  rasterizer rounds: 1-3 levels) and SDL's linear filtering of *scaled*
  textures (the rasterizer samples nearest). Add a scenario whenever a
  backend grows a new primitive or a rendering bug is fixed.
- **Misuse and equivalence checks** (`conformance::render_target_misuse`,
  `conformance::texture_misuse`, `conformance::batch_matches_singles`)
  return a list of violations instead of
  a frame: calls every backend must reject the same way (binding a bound
  target, destroying an unknown texture, ...) and batches that must draw
  exactly what their items drawn one by one do.
- **Headless SDL**: `SdlBackend::new_headless` forces the `offscreen`
  video driver and the `software` renderer through in-process SDL hints,
  so the suites need no display and run in the CI container. SDL may only
  be initialized from one thread at a time, so each suite serializes its
  SDL tests behind a lock.
- **Hardware renderers**: the software renderer packs texture rows
  tightly, so it can never exercise a padded texture pitch (the D3D11
  "diagonal stripes" bug). Run the same suites against a GPU renderer
  locally with `OASIS_PARITY_RENDER_DRIVER=direct3d11` (or `opengl`,
  `vulkan`, `metal`).
- **Failure dumps**: mismatching frames are written as PNGs (`-sdl`,
  `-ue5`/`-soft`, `-diff`) under `target/tmp/backend-parity/` and
  `target/tmp/sdl-parity/`; `OASIS_PARITY_DUMP=1` dumps every shell frame.
- **Not covered**: skin TrueType fonts (`SdiText::set_font`) are
  rendered by SDL only; the UE5 backend keeps the bitmap font. The WASM
  backend's canvas calls cannot run natively; only its shared pure-Rust
  pieces (glyph masks, metrics) are exercised.

## Frame-cost scenarios

`crates/oasis-app/benches/shell_scenarios.rs` runs the harness shell through
whole scenarios (boot, idle dashboards, shader wallpapers, dragging a window,
streaming terminal output, scrolling a long page) and prints median / p95 step
and render times, drawn frames, allocations per frame and a hash of every drawn
framebuffer. Two builds that print the same hashes drew the same pixels, so it
measures an optimization and checks that it changed nothing visible:

```bash
cargo bench -p oasis-app --bench shell_scenarios            # all, ~20 s
cargo bench -p oasis-app --bench shell_scenarios -- drag    # by name
```

Times are the software framebuffer's (UE5, harness), not SDL's GPU path. On a
busy machine keep a copy of the old bench binary (`target/release/deps/`) and
alternate it with the new one.

`crates/oasis-browser/benches/page_scenarios.rs` does the same for whole pages:
time to parse, style, lay out, record and draw, heap kept by the styles and the
layout tree, allocations, a pixel hash, and (with `--features javascript`) the
cost of starting the script engine and of scripts that change a long list.

## Coverage, hangs and suite health

**Coverage.** CI's advisory job runs
[cargo-llvm-cov](https://github.com/taiki-e/cargo-llvm-cov) in the CI
container. Locally (the first line installs it into the shared cargo
volume):

```bash
docker compose --profile ci run --rm rust-ci bash -c "
  rustup component add llvm-tools-preview
  command -v cargo-llvm-cov || cargo install cargo-llvm-cov --locked
  cargo llvm-cov --workspace --no-fail-fast \
    --ignore-filename-regex '(tests?\.rs|benches?\.rs|main\.rs|/tests/|/benches/)' \
    --summary-only"
```

Swap `--summary-only` for `--lcov --output-path lcov.info` to list
uncovered lines, or `cargo llvm-cov report ...` to re-read the last run
without rebuilding. The low spots are mostly the WASM backend (its canvas
calls cannot run natively), code that reaches the real network
(`oasis-app/src/net_fetch.rs`), the USB host and the screenshot binary.

**Hang guards.** A test whose failure mode is "never returns" (a scanner
that stops advancing, a runaway loop) runs its work on a worker thread and
waits with `recv_timeout`, so it fails instead of holding the suite until
nextest's 5-minute kill (see
`every_highlighter_terminates_and_tiles_tricky_lines` in
`oasis-app-text-editor`). Wall-clock asserts guard against hangs only and
keep a wide margin: debug builds under a loaded CI runner are slow.

**Hostile-input sweeps.** Parsers of user data get two kinds of
robustness tests: a deterministic sweep (every truncation and single-byte
corruption of a valid input, or every token on every property, as in
`oasis-app-core`'s audio tag tests and `oasis-css`'s `values::apply::tests::fuzz`)
and, where the crate already depends on `proptest`, a structured property
test that draws from real names and hostile values instead of random
bytes (random strings almost never reach the interesting arms).

**Suite health.** `cargo nextest run --workspace --profile ci` runs about
10,400 tests in under two minutes on a 32-core host. Check flakiness by
archiving once and replaying (`cargo nextest archive ...` then
`cargo nextest run --archive-file ...` a few times). Sockets bind
`127.0.0.1:0`; network waits poll under a deadline. The slowest tests are
the every-skin e2e loops (`key_flows_on_every_skin`,
`open_close_every_app_returns_to_baseline`, 20-40 s each in a debug
build) and `range_download_survives_a_long_throttle`, which must outlast
the downloader's real 9 s stall limit.
