# WASM Backend

`crates/oasis-backend-wasm` runs the OASIS_OS shell in a web browser. It
renders with the Canvas 2D API, maps DOM keyboard and pointer (mouse / touch / pen) events to
`InputEvent`s, plays audio through HTML `<audio>` elements, and delegates real web pages
and YouTube playback to a native `<iframe>` overlaid on the canvas. The live
demo on GitHub Pages is built from this crate on every push to `main`.

## Building

Prerequisites:

- Rust with the `wasm32-unknown-unknown` target: `rustup target add wasm32-unknown-unknown`
- [`wasm-pack`](https://rustwasm.github.io/wasm-pack/installer/)
- No C toolchain is required: the crate builds `oasis-core` with
  `default-features = false`, so the QuickJS `javascript` feature (whose C
  sources would need clang to cross-compile to wasm) is left out.

```bash
./scripts/build-wasm.sh            # debug build  (wasm-pack --dev)
./scripts/build-wasm.sh --release  # release build (smaller + faster)
```

The script runs `wasm-pack build crates/oasis-backend-wasm --target web` and
writes the JS glue + `.wasm` to `pkg/` at the repo root. `wasm-opt` is
disabled in the crate's `[package.metadata.wasm-pack]` profiles (Rust LTO does
the optimization, and it avoids wasm-opt version mismatches with bulk-memory
instructions).

To type-check without wasm-pack:

```bash
cargo check -p oasis-backend-wasm --target wasm32-unknown-unknown
```

### Tests

**In a browser:** `scripts/wasm-smoke.mjs` (Node 22+, any Chrome / Chromium,
no npm packages) serves the repo, boots every skin in headless Chrome and
clicks every desktop icon on every page of icons, checking that the app drawn
there opens. It then runs user flows with real mouse, touch and key events:
start menu and its search, terminal, right-click and long-press menus, window
keys, toasts, the media dock, paging, an interrupted drag, taps, the on-screen
keyboard field, the browser's language and time zone, and files, settings and
icon positions across a reload. The whole run takes about 25 seconds.

```bash
./scripts/build-wasm.sh --release && node scripts/wasm-smoke.mjs
node scripts/wasm-smoke.mjs --skins xp,classic --flows none   # some skins
node scripts/wasm-smoke.mjs --skins none --flows touch        # one flow
node scripts/wasm-smoke.mjs --shots /tmp/shots                # screenshots

# Exactly as CI does, in the image of docker/wasm-ci.Dockerfile
docker compose --profile ci run --rm wasm-ci \
  bash -c 'scripts/build-wasm.sh --release && node scripts/wasm-smoke.mjs'
```

A flow is a function in the script's `FLOWS` table. It finds things on the
screen through `ui_state()` (see [JavaScript API](#javascript-api)) and clicks
where that says they are. CI builds and runs this on every pull request and
before each Pages deploy, and keeps the screenshots as the `wasm-smoke`
artifact.

**On the host:** the backend's browser-independent logic is factored out and
tested with `cargo test -p oasis-backend-wasm` (part of
`cargo test --workspace`):

- **Clip state machine** (`src/clip.rs`): Canvas 2D clips only intersect, so
  each applied clip must be exactly one `save()` level. `SurfaceClip` (set /
  reset / push / pop / clear / render-target bind + unbind) is written against
  a three-method `ClipCanvas` trait and tested against a model of Canvas 2D
  `save` / `restore` / `clip` semantics, including long pseudo-random op
  sequences checked against `ClipStack`.
- **Input and key mapping** (`src/input.rs`): pointer presses and releases,
  wheel steps, letterbox point scaling; also audio MIME sniffing and the demo
  VFS contents.
- **Saved state** (`src/persist.rs`): round trips, the size cap, damaged data.
- **Site skin lists** (`tests/site_skins.rs`, see [Skin list](#skin-list)).

What the canvas looks like is not compared automatically: look at the
`--shots` pictures.

### Cargo features

| Feature | Default | Effect |
|---------|---------|--------|
| `wasm-youtube` | Yes | Adds the **YouTube** dashboard app (registered as `Video Embed`) with YouTube search (via Invidious) and playback in the iframe overlay; forwards `oasis-apps/video-embed` |

Build without it via
`wasm-pack build crates/oasis-backend-wasm --target web --no-default-features`.

## Serving

`www/` holds the page shell and imports the module from `../pkg/`, so serve the
**repo root** (not `www/`):

```bash
# Plain static server
python3 -m http.server 8080          # then open http://localhost:8080/www/

# Dev server (recommended)
node scripts/serve-wasm.mjs          # http://localhost:8080/www/
node scripts/serve-wasm.mjs --port 3000
```

`scripts/serve-wasm.mjs` serves `www/` and `pkg/` with correct MIME types
(including `application/wasm`), redirects `/` to `/www/`, and exposes a
`/cors-proxy?url=<remote>` route that fetches a remote URL (following up to
5 redirects) and re-serves it with `Access-Control-Allow-Origin: *`. The
current Rust code does not route requests through the proxy automatically; it
is there for manual testing of remote media that lacks CORS headers.

### Page files

| File | Role |
|------|------|
| `www/index.html` | Local page shell: `<canvas id="oasis">` inside `#container` (the positioned parent the iframe overlay attaches to), a skin `<select>` grouped like the landing page that reloads with `?skin=<name>` (and follows skin changes made inside the shell, through the `oasis:skin` event), a card with things to try (`data-app` links that call `launch_app`), the controls and the button that resets the saved state (over the canvas it goes away on the first press there; on a phone held upright it sits below the canvas and stays), a full-screen toggle and a boot panel. Styles and chrome script come from `site/css/{site,demo}.css` and `site/js/demo.js`, shared with the deployed `site/demo/index.html` |
| `www/index.js` | Loads `pkg/oasis_backend_wasm.js`, constructs `OasisWasm`, drives `tick()` from `requestAnimationFrame` (up to 60 Hz), letterbox-fits the canvas to `#container`; sets `window.__oasisReady` once booted. The Pages deploy copies it to `demo/index.js` |

**Canvas fit.** `index.js` sizes the canvas's CSS box to fit `#container` with
the skin's aspect ratio (the container centers it, so the rest is letterbox)
and tells the shell the density with `set_display_scale`, so the canvas buffer
has one pixel per *device* pixel and the browser never enlarges anything. The
scale fills the space, except that a whole number of device pixels per screen
pixel is preferred when it costs at most a tenth of the size (pixel art is
then perfectly even). Below 1 (a phone) the buffer stays at the skin's
resolution and the browser shrinks it smoothly. The box is a whole number of
device pixels and is nudged onto whole ones. A `ResizeObserver` on
`#container` re-fits when the demo bar wraps or the web font loads, not only
on window resize, and a `matchMedia` listener when the density changes.

**Frame loop.** `index.js` ticks at most 60 times a second: the shell's
animations advance one step per tick, so a 144 Hz screen would run them too
fast. While the page is hidden, a one-second timer calls `tick_hidden()`
instead, so the radio still moves on to its next track.

### Skin list

The skin picker in `www/index.html` and `site/demo/index.html` and the
landing-page gallery (`site/index.html`) are generated from one file,
`site/data/skins.json` (display name, gallery category, blurb; resolutions
come from `skins/<id>/skin.toml`). The pages keep the generated HTML between
`<!-- BEGIN skins:<region> -->` / `<!-- END skins:<region> -->` markers, so
they stay static files with no build step. After editing `skins.json` (or
adding a skin), run:

```bash
./scripts/gen-skin-list.sh           # rewrite the generated regions
./scripts/gen-skin-list.sh --check   # check only
```

The generator is the `site_skins` integration test of this crate, so
`cargo test --workspace` fails in CI when a page is stale, when `skins.json`
misses or invents a skin under `skins/`, or when a gallery screenshot no
longer matches its skin's resolution.

### Previewing the Pages layout

The deployed site differs from `www/`: `site/` is the root, `pkg/` sits
beside it and `www/index.js` becomes `demo/index.js`, all under the
`/oasis-os/` sub-path. To check the real demo page before a deploy:

```bash
./scripts/build-wasm.sh --release
mkdir -p /tmp/pages/oasis-os/demo
cp -r site/. screenshots pkg /tmp/pages/oasis-os/
cp www/index.js /tmp/pages/oasis-os/demo/index.js
(cd /tmp/pages && python3 -m http.server 8080)
# open http://localhost:8080/oasis-os/demo/?skin=classic
```

URL parameters read by `index.js`:

- `?skin=<name>` -- any **built-in** skin name (the browser has no filesystem,
  so directory skins are unavailable; unknown names fall back to `classic`).
  Without the parameter the skin last picked in the Settings app is used,
  or `xp`.
- `?app=<title>` -- launch an app on boot, e.g. `?app=TV+Guide`. Case does not matter, and
  the name under the icon works too (`?app=YouTube`, whose title is `Video Embed`).

### The home page's video

`site/img/demo.mp4` and its poster are recorded from this build by
`node scripts/record-site-demo.mjs` (after `build-wasm.sh --release`; needs
ffmpeg). Run it again when the shell's look has changed.

## JavaScript API

`OasisWasm` is exported through `wasm-bindgen`:

| Method | Description |
|--------|-------------|
| `new OasisWasm(canvasId, skinName?)` | Attach to a `<canvas>`; resizes its buffer to the skin's declared resolution (e.g. classic 480x272, xp 1024x768) until `set_display_scale` |
| `tick(dt)` | Poll input, update, and render one frame if anything can have changed |
| `tick_hidden()` | Stand-in for `tick` while the page is hidden: radio, music and TV Guide go on, nothing is drawn |
| `set_display_scale(scale)` | Draw with `scale` canvas pixels per screen pixel (clamped to between 1 and about 4K in all) from the next frame on. Coordinates, `ui_state()` and `read_pixels()` stay in screen pixels |
| `send_command(cmd)` | Run a terminal command; returns its text output (also echoed to the in-canvas terminal) |
| `read_pixels()` | RGBA framebuffer at the skin's resolution (`screen_width * screen_height * 4` bytes), e.g. for Playwright screenshots |
| `add_vfs_file(path, bytes)` | Write a file into the in-memory VFS |
| `screen_width()` / `screen_height()` | Current virtual resolution |
| `skin_name()` | Name of the active skin |
| `save_state()` | Save the user's files and settings now if they changed; the page calls it when it is hidden or closed |
| `reset_saved_state()` | Delete the saved files and settings and save nothing more until the next load |
| `has_unsaved_changes()` | Whether an open app (Text Editor, Paint) holds changes that are not in a file yet |
| `ui_state()` | JSON for tests, in virtual screen pixels: mode, icons, page dots, windows, start button, menu items and search, taskbar buttons, open menu, toasts, media dock, terminal prompt and last lines |
| `launch_app(title)` | Launch an app by title, case-insensitive: any registered app (with or without a dashboard tile), `"Browser"`, a VFS-discovered tile, or the name under an icon |

`index.js` also exposes the instance as `window.__oasis` and sets
`window.__oasisReady = true` for automated tests. If the boot fails it sets
`window.__oasisBootError` to the error and dispatches an `oasis:boot-error` event,
which the page chrome (`site/js/demo.js`) turns into an error card.

A Rust panic later on leaves the shell's memory half changed, and
`catch_unwind` catches nothing in WASM. `index.js` then stops the loop for good,
does not save any more (the last saved files stay as they are), sets
`window.__oasisCrash` and dispatches `oasis:crash`; the card says so and offers
to reload.

## Input mapping

`WasmInputBackend` (`src/input.rs`) listens for keyboard events on `window`
and pointer events on the canvas. Pointer coordinates are converted from CSS
pixels to virtual-screen pixels accounting for the letterboxed canvas and
device scale. What the events then do is decided by the same code as on the
desktop shell where possible: icon hit test, drag and paging
(`oasis_core::dashboard`), start menu (`StartMenuState::press`), page dots,
media tabs and media dock (`BottomBar::hit_test`), window close buttons and
shortcuts (`WindowManager`), modes (`oasis_core::mode`), window switcher and
menus (`oasis_core::window_switcher`), and which shortcut or right click means
what (`oasis_core::shell_chrome`). `src/chrome.rs` carries these out.

| DOM event | `InputEvent` |
|-----------|--------------|
| any pointer event | `CursorMove { x, y }` |
| left button, pen tip or first finger down | `PointerClick { x, y }` |
| the same up | `PointerRelease { x, y }`. The canvas captures the pointer, so this comes wherever it happens; one the page never saw is made up for on the next motion |
| right button down, or a finger held down for half a second on something with a menu | `ContextClick { x, y }`. On such a thing a finger's `PointerClick` waits until it moves or lifts |
| `pointercancel` (the browser took a touch away) | `FocusLost` |
| `wheel` | `MouseWheel { delta }`: one step per mouse notch, one per 40 px of trackpad motion. Ctrl+wheel is left to the browser (zoom) |
| window `focus` / `blur` | `FocusGained` / `FocusLost` |
| `keydown` | `Key { key, mods }`, then its gamepad-style twin (if any), then `TextInput(ch)` |
| `keyup` | the gamepad-style release twin (if any) |

The middle button and further fingers do nothing, and the canvas has no
browser context menu. `FocusLost` ends an icon or window drag where it is,
without launching anything.

### Keyboard

Keys typed at the page's own controls (skin picker, buttons, links) stay
theirs. On touch devices a tap that ends on something that takes text
(terminal, URL bar, editor) focuses an invisible text field, which raises the
on-screen keyboard; its contents are turned into typing
(`text_edit_events`).

Every `keydown` that maps to a [`Key`](../crates/oasis-types/src/input.rs)
first produces a raw `InputEvent::Key { key, mods }` (the same contract as the
SDL backend and the FFI's `OASIS_EVENT_KEY`):

- `KeyboardEvent.key` is mapped to `Key::Up/Down/Left/Right`, `Enter`,
  `Escape`, `Tab`, `Backspace`, `Delete`, `Insert`, `Home`, `End`, `PageUp`,
  `PageDown`, `Space`, and `F(1..=12)`.
- Printable keys become `Key::Char(c)`, lowercased. Digit keys use
  `KeyboardEvent.code` (`Digit1`), so Shift+1 still reports `Key::Char('1')`.
- Modifier keys alone (Shift, Control, ...) and unknown named keys produce no
  `Key` event. `mods` carries Shift / Ctrl / Alt / Meta (as `SUPER`).

The gamepad-style twin comes from `Key::legacy_press`:

| Key | Twin |
|-----|------|
| Arrows | `ButtonPress(Up/Down/Left/Right)` |
| Enter / Escape | `ButtonPress(Confirm)` / `ButtonPress(Cancel)` |
| Space | `ButtonPress(Triangle)` |
| F1 / F2 | `ButtonPress(Start)` (terminal toggle) / `ButtonPress(Select)` (on-screen keyboard) |
| F11 | `ToggleFullscreen` |
| Backspace | `Backspace` |
| Tab / Shift+Tab | `Tab` / `ShiftTab` |
| Q / E | `TriggerPress(Left)` / `TriggerPress(Right)` |

Finally, a single-character `key` typed without Ctrl/Alt/Meta also produces
`TextInput(ch)` (with its original case).

Dispatch (`src/input_dispatch.rs`) sends each `Key` event to the focused app's
`handle_key` first. If the app consumes it -- or the key merely typed text into
a text-entry target (terminal, browser URL bar / form field, or an app that
accepts text) -- a `KeyTwinFilter` drops the gamepad-style twin, so typing `q`
in the terminal does not also fire the left trigger.

Before that come window shortcuts (`WindowManager::handle_shortcut`), those of
the shell, and an open start menu, which takes arrows, Enter, Escape and
typing. The [shortcuts](window-manager.md#keyboard-window-management) are the
desktop's; of each one's keys, these get past browser and OS: Alt+\` (switch
windows), Alt+F1 (start menu), Ctrl+Alt+W (close the window), Ctrl+Alt+Space
(its menu), Page Up / Page Down (dashboard pages). AltGr is not treated as
Ctrl+Alt, so the characters it types arrive. Nor is Option on a Mac treated as
Alt while something takes text, but for the shell's own shortcuts.

There is no quitting a web page, so the start menu has the Terminal where the
desktop's has Exit.

`preventDefault()` is called for keys with a gamepad twin, for
Delete/Home/End/PageUp/PageDown (page scrolling), and for Ctrl/Cmd+letter
shortcuts **except Ctrl+R**, so page reload keeps working. F5 and other
browser keys are left alone.

### Clipboard

Ctrl/Cmd+V, Ctrl+Shift+V and Shift+Insert are left to the browser, which
answers with a `paste` event: its text goes to `/var/clipboard` and the shell
then gets the paste key. That needs no permission. What an app or command puts
on `/var/clipboard` goes to `navigator.clipboard.writeText`
(`src/clipboard.rs`), which browsers offer only on secure pages (`https:` or
`localhost`) and may refuse; the text can then still be pasted within the
shell, until the page loses the focus.

## Windows and apps

The WASM host runs the same `oasis-apps` bundle and window manager as the
desktop shell, with the same close semantics:

- The titlebar close button and Cancel (Esc) on a non-app window **ask the
  app first** (`AppRunner::request_close`): the Text Editor with unsaved
  changes answers with its save prompt and the window stays open and focused.
- In an app window, Cancel goes to the app (backs out of dialogs, leaves
  viewers, raises the unsaved-changes prompt); the window closes when the app
  answers `Exit`. In the browser, Cancel first ends typing in the URL bar or a
  form field.
- Closing the Internet Radio or Music Player window stops its audio.
- Requests an app queued in the frame it closed (or was replaced by a
  File Manager hand-off) are still carried out, ahead of the open apps'
  (`src/app_requests.rs`); TV tunes from a closed guide are dropped.
  `/var/audio/request` and `/var/wm/request` are line queues: the host
  appends to them instead of overwriting earlier lines.
- The `wm` and `open` terminal commands work as on the desktop: the host
  applies every queued `WmRequest` (`close [--force]`, `focus`, `minimize`,
  `maximize`, `open <app>[\t<file>]`) each frame and publishes the window
  list to `/var/wm/status`.

### Skin images

Skin image assets render as on the desktop (`src/skin_assets.rs`): the
`style = "image"` wallpaper is composited from the skin's PNG
(`wallpaper::generate_with_assets`), layout `texture =` objects get their
textures, and `[[background_layers]] kind = "image"` decals (the PSIX HiFi
wordmark) become drifting / pulsing SDI objects. All three are rebuilt on a
skin swap, which also hides the outgoing skin's dashboard icons, taskbar and
start button. Not yet ported: themed software cursors, top-tab pill textures
and WM nine-patch chrome.

### Music

The Music Player and the `music` terminal command talk to the host through
`/var/audio/request` (`play_file <path>`, `play`, `pause`, `resume`, `stop`,
`next`, `prev`, `vol`, `repeat`, `shuffle`, `queue`, `seek`). The WASM host serves them with
the same `oasis_audio::MusicController` as the desktop shell (`src/media.rs`),
publishing `/var/audio/position` (progress bar) and `/var/audio/status`
(`music status`). Starting a track stops the radio, and tuning the radio
stops the track. The demo VFS ships one sample track,
`/home/user/music/ambient_dawn.mp3` (shared with the desktop's demo VFS).
Uploaded files (`add_vfs_file`) under `/home/user/music` play too.

## Saved files and settings

The VFS is in memory, but what the user makes of it survives a reload
(`src/persist.rs`): under the `localStorage` key `oasis-os.state` the host
keeps, as versioned JSON,

- the difference between `/home/user` and the files the demo ships there:
  added and changed files (base64), new directories, deleted samples;
- `/system/settings.toml`: the Settings app's preferences and the positions of
  dragged icons, with the keys the desktop shell uses
  (`oasis_core::settings`).

It looks for changes every two seconds and when the page is hidden or closed.
At most 2 MB of file data is saved; when there is more, the largest files are
left out and a toast names one. A browser that refuses to store (private
windows, a full quota) gets one toast and a working shell; unreadable data or
another format version is ignored, with a copy kept under
`oasis-os.state.unreadable`. Files elsewhere, permissions and open windows are
not saved. Tabs open at the same time each have their own files until they are
loaded again; one saves only what changed in it, so they keep each other's
files, and the last one to change the same file (or a setting) wins. The page
asks before it unloads while an app holds unsaved changes. "Reset the demo" on the controls card (or on the boot-error card)
deletes it all.

Of the Settings app's requests (`src/settings_ipc.rs`) the browser version
carries out skin, theme preview, volume, language, font scale, reduced motion
and high contrast; resolution and saving a custom skin answer with a toast.

## Language and time

Until the user picks a language in the Settings app, the shell uses the first
of `navigator.languages` it has and can draw, else English
(`Locale::preferred`). That default is not saved, so it follows the browser.
Clock, `date` and TV Guide show the browser's time zone.

## Iframe overlay

The built-in browser engine cannot make synchronous network requests from a
browser tab, so in the WASM build the Browser app runs in *iframe HTTP mode*
(`BrowserConfig.features.iframe_http_mode`, home page
`https://www.google.com/webhp?igu=1`):

- VFS pages (`vfs://`, local HTML) are rendered by the OASIS engine on the
  canvas as usual.
- `http(s)://` pages are loaded into a single `<iframe>` (`src/iframe.rs`)
  positioned over the browser window's content area (below the URL bar, above
  the status bar). OASIS still paints the window chrome.
- The iframe's CSS rect is recomputed every frame from the window's content
  rect, the canvas letterbox offset and scale, so dragging and resizing the
  window keeps it glued in place. When windows are
  [scaled](window-manager.md#scaled-windows), the URL and status bars are
  too and the iframe fits between them; the page itself is not zoomed.

Limits and behavior:

- **Many sites refuse to be framed** (`X-Frame-Options` / CSP
  `frame-ancestors`); they show the browser's own "refused to connect" page.
  Google's `igu=1` home page is used because it allows framing.
- The iframe is sandboxed: `allow-scripts allow-same-origin allow-forms
  allow-popups`.
- It sits at a fixed `z-index` above the canvas, so it cannot be composited
  beneath other OASIS windows. It is only shown while its window is the
  topmost (active) window; otherwise it is *soft-hidden* (`display: none`
  with the document kept alive, so scroll position, form state, and playback
  survive). Closing the window or navigating to a VFS page fully hides it and
  resets `src` to `about:blank`.
- Only one iframe exists, shared between the Browser and Video Embed windows.
- While the pointer is over the iframe the canvas receives no mouse events,
  so the OASIS software cursor is hidden and the native cursor takes over.
- Page content inside the iframe is invisible to `read_pixels()` and to the
  OASIS input pipeline.

## YouTube (`wasm-youtube`)

The Video Embed app (`oasis-apps/src/video_embed.rs`, feature `video-embed`) talks to the
backend over the VFS: it writes `search:<query>`, `play:<video id>`, or `stop`
to `/tmp/video_embed_request`, and the backend publishes a JSON result blob to
`/tmp/video_embed_results`.

- **Search** (`src/youtube.rs`) queries a short list of public
  [Invidious](https://invidious.io/) instances in order (6 s timeout each)
  via `fetch`; the first 2xx response wins. Up to 18 hits are returned, and
  each 320x180 `mqdefault` thumbnail is drawn onto an offscreen `<canvas>`
  registered as a texture for the thumbnail grid. Textures from the previous
  search are freed when a new one starts. Public Invidious instances come and
  go; if all of them fail the app shows an error.
- **Playback** switches the iframe to YouTube mode (adds
  `allow-presentation allow-popups-to-escape-sandbox` and
  `allow="autoplay; encrypted-media"`) and loads the embed URL inside the
  Video Embed window's content area, tracking drag/resize like the browser.
  Minimizing the window soft-hides the player; closing it or `stop` hides it.

## Other subsystems

- **Rendering** (`src/renderer.rs`, `shapes.rs`, `gradients.rs`,
  `textures.rs`, `batch.rs`): Canvas 2D implementation of all `SdiBackend`
  traits, see [Rendering](#rendering).
- **Audio** (`src/audio.rs`): in-memory tracks (`load_track`, music) are
  wrapped in a typed `Blob` and played by an `<audio>` element, so the
  browser decodes MP3 / Ogg / WAV / FLAC natively and reports real position
  and duration (Web Audio's `decodeAudioData` is async, which the
  synchronous `AudioBackend` API cannot wait for). Streaming (Internet Radio)
  uses an `<audio>` element pointed at the URL, or Media Source Extensions
  where needed. A circuit breaker stops radio auto-advance after repeated
  failures. Playback starts from the frame loop, so browsers allow it only
  after the user has interacted with the page (any click or key press).
- **TV Guide video** (`src/video.rs`): plays direct MP4 URLs in a hidden
  `<video>` element and copies frames to an offscreen canvas texture each
  tick. Requires browser H.264 support (Chrome/Chromium have it built in; the
  Firefox snap on Linux may need system ffmpeg).
- **Networking** (`src/network.rs`): browsers have no raw TCP, so the
  `NetworkBackend` returns errors; remote terminal / FTP / MCP are unavailable.
  HTTP goes through `fetch` (catalogs, search) or the iframe.
- **VFS**: an in-memory `MemoryVfs` seeded with demo content
  (`src/vfs_content.rs`), which also installs the apps the desktop shell
  shows; see [Saved files and settings](#saved-files-and-settings).
- **JavaScript in pages**: the `javascript` feature is off, so the OASIS
  browser engine does not execute `<script>` on VFS pages (framed pages run
  their scripts natively in the iframe).

## Rendering

- **Density.** Callers work in virtual screen pixels; `DeviceScale`
  (`src/device.rs`) converts them to canvas pixels. It rounds the *edges* of a
  rectangle, not its size, so rectangles that touch on screen still touch at
  a fractional scale. The canvas transform stays the identity. Render targets
  get the density of the surface they will be drawn on.
- **Text.** `src/glyphs.rs` rasterizes the bitmap font at the canvas density
  with one stroke width for the whole glyph, where plain enlargement by 1.3
  makes some strokes one pixel wide and others two. Glyphs live in one atlas
  canvas and a run of text crosses to JS as one call.
- **Images** are drawn unsmoothed at whole-number scales and smoothed in
  between. A large texture (the wallpaper) keeps a copy at its drawn size.
- **Shader wallpapers** (`src/shader_bridge.rs`) run on the GPU: the GLSL
  sources of `oasis-shader` on a small WebGL2 canvas, drawn like an image, 30
  times a second. Without hardware WebGL2, or if the context is lost, the CPU
  renderer takes over at a third of the resolution.
- **Idle frames** (`src/frame.rs`). `tick` draws only if the scene graph
  changed, something is animating, a visible window wants a frame, or there
  was input in the last quarter second, and at least once a second. A JS
  entry point that changes what is on screen must call `frame.touch()`.

`scripts/wasm-smoke.mjs` checks the density, the alignment and the idle rule
in a real browser.

## Deployment

The `deploy-pages` job in `.github/workflows/main-ci.yml` runs
`./scripts/build-wasm.sh --release` in the `wasm-ci` image on pushes to
`main`, after the `ci` job has built and smoke-tested it there, and publishes `pkg/`
together with the `site/` directory (the demo page lives under `site/demo/`,
with `www/index.js` copied next to it; see
[Previewing the Pages layout](#previewing-the-pages-layout) to reproduce it
locally).
