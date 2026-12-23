# Browser Engine Backlog

Forward-looking gap analysis for `oasis-browser` and its parser / loader
crates (`oasis-html`, `oasis-css`, `oasis-http`, `oasis-js`). Open work
only: what ships is catalogued in [`browser-engine.md`](browser-engine.md),
and the history of each epic lives in `git log` (search the commit
subjects, e.g. `git log --oneline --grep=browser`).

Last updated: 2026-12-23

## Missing CSS features

Low-impact. Deliberately deferred until real-world corpus pressure
surfaces breakage.

- **View Transitions API** (`view-transition-*`).
- **Anchor Positioning** (CSS Anchor Positioning Module Level 1).
- **Subgrid** (`grid-template-*: subgrid` is not parsed).
- **`scroll-timeline` / `animation-timeline`**.

## Known gaps (verified against the code)

Real, reproducible holes in features that are otherwise shipped. Each is
small enough for a focused PR.

### Layout and paint

- **Text under a rotation uses the bitmap font.** No backend can draw
  rotated text, so glyphs are drawn pixel by pixel from the bitmap font
  (`paint/projected.rs`), also under a skin with a TTF font.
- **Hit testing ignores an ancestor's `perspective`** and
  `preserve-3d`: clicks use the element's own transform chain only
  (`LayoutBox::hit_test_in`). The focus ring ignores transforms.
- **Out-of-flow boxes and `overflow`.** A fixed box held by a transformed
  ancestor is clipped by the boxes in between, and so is an absolutely
  positioned one where a box in between is a stacking context without
  being its containing block (`opacity`). An escaping box below the end of
  the page does not make the page longer.
- **An absolutely positioned box in a relative inline element** is placed
  by the piece of the element on its own line, not by the first and last
  ones. A `position: relative` inline element with nothing else in it
  makes no line and is no containing block.
- **Inline boxes.** `vertical-align: top | bottom` on an inline element
  (not an inline-block or image) stays on the baseline, percentages of
  `vertical-align` are taken of the font size instead of the line height,
  and `box-decoration-break: clone` is not supported. `display:
  inline-table` is unknown.
- **An inline element over several lines** has square, borderless cut ends,
  but its gradient or image starts anew on every line.
- **Zoom** does not enlarge the natural size of canvases and inline SVG.
- **Table details.** The caption is a row inside the table's border and
  background, `caption-side` is ignored. Cells with `vertical-align:
  baseline` sit at the top. `<tfoot>` stays where it is in the source, and
  the style and colour of two equally wide collapsed borders do not decide
  between them. `<col>` widths are ignored, and `table-layout: fixed` makes
  all columns equally wide.
- **Background details.** `background-attachment: fixed` is accepted and
  scrolls; `round` and `space` repeat without adjusting;
  `background-clip: text` fills the text from the colour and gradients,
  not from a `url()`, in steps of a few pixels.
- **Gradient details.** Hints between two colours are skipped, and the
  colour space of an `in <space>` is ignored: colours mix in sRGB.
- **Corners are circles.** The vertical radii after the `/` of a
  `border-radius` are dropped, and clipped or rounded edges are not
  antialiased. The corners of a border are square under a rotation.
- **One `text-shadow`**, drawn without its blur.
- **SVG images** (`<img>`, CSS images) are drawn once, at their own size
  (small ones at twice that), and scaled from there. `<style>` in them is
  ignored.
- **Generated content** knows strings, `attr()`, `counter()` and
  `counters()`: not `url()` or the quote keywords, nor the implicit
  `list-item` counter. A name defined by `@counter-style` counts in
  decimal there.
- **`backdrop-filter` needs a surface it can read** (`read_pixels`): on
  the PSP the element is painted without it. Nor is it applied inside a
  rotation, and inside an isolated layer it sees that layer only.
- **`<body>` contains its floats** when nothing else makes it as tall,
  so its background reaches around them.
- **Layouts that need a second try are given up when nested.** Below three
  nested blocks beside floats or multi-line flex columns (`RetryGuard`),
  the first guess stays: a block may overlap a float further down, and
  column items are as wide as their container.
- **Baselines** are not aligned in grids, nor `last baseline`.
- **Oversized compositing layers are clipped.** A layer longer than
  4352 px on a side gets an offscreen target covering only the part that
  can reach the surface (`bound_layer_axis` in
  `paint/display_list/replay.rs`); a `mask-image` on such a layer is
  positioned against the clipped rect. Layers without a filter or mask
  cover only the part in view.

### Parsers

- **No quirks-mode CSS.** The parser picks the quirks mode from the
  DOCTYPE (`Document::quirks_mode`) and applies its one tree difference,
  but no quirks-mode CSS rules (table font inheritance, body height,
  unitless lengths) apply. `innerHTML` always parses as quirks mode
  (its wrapper has no DOCTYPE), so `<p><table>` there keeps the table
  inside the paragraph even in a standards-mode page.
- **Template contents are children, not a DocumentFragment.** They
  parse with the "in template" mode, and scripts get them from
  `template.content`, but CSS sees them as the element's children.
- **The DOM stores no namespaces.** The tree builder tracks them while
  parsing, but CSS (`svg|rect`) and JS (`namespaceURI`) cannot see them,
  and an SVG `<title>` is indistinguishable from the HTML one.
- **`innerHTML` uses the pre-tokenized path** (`js_dom/node_api.rs`), not
  fragment parsing: states are chosen by tag name and there is no
  context element.

### Forms and chrome

- `pattern` is not enforced; date, time and colour fields have no picker;
  file inputs open nothing.
- Nothing is downloaded or saved: a file the browser cannot show only gets a
  page that says so.
- Bookmarks and history last as long as the browser window.

### Scripts

- **A native loop is out of the watchdog's reach.** QuickJS asks whether to
  stop only while it runs bytecode, not in C loops of its library: a single
  `[].indexOf.call({length: 2 ** 53}, 1)`, a `join` of an array with a huge
  `length` or arithmetic on enormous BigInts blocks the shell far longer than
  `max_exec_ms`, up to forever. Wrapping the functions in JS does not close
  it (proxies, `Set` and iterator helpers reach the same loops); it takes a
  poll in the C code, or scripts on a thread of their own.
- External scripts (`<script src>`) are not loaded.
- No Shadow DOM, custom elements, workers, `WebSocket`, `Range`, `Blob` or
  pointer events. `confirm()` answers `false` and `prompt()` `null`, with the
  question in the status bar.
- `Intl` and `toLocaleString` format as in American English only.
- `getBoundingClientRect()` is zero until the page has been laid out.

### Network and security

- CSP `<meta>` policies come from the parsed document only: one that a
  script inserts is not enforced, and a script that ran before a meta
  forbidding `'unsafe-eval'` may keep using an `eval` it saved.
- PSP has no cookie jar (`load_from_network` on PSP carries CSP but not
  cookies) and no connection reuse (`Connection: close` per request).
- HTTP/2 connections are reused for one request after another; there is
  no multiplexing, and requests with a body always open a connection.
- A stale JS wrapper whose freed slot was reused aliases the new node (no
  generation counter; the tree itself stays well-formed).

## Follow-ups

- **PSP GU perspective.** 3D transforms are projected on the CPU
  (`paint/projected.rs`, one polygon per fill); the
  `sceGumPerspective` hardware path is not wired.
- **GPU-side layer filters.** Filter / mask / non-Normal blend layers are
  read back and composited on the CPU (`filter_chain::cpu_blend_composite`);
  correct, but a GPU path would be faster.

## Launch polish

- **Font rendering quality across skins**: kerning, hinting, subpixel
  positioning. Especially on PSP, which uses system TrueType fonts via
  `psp::font`.
- **Accessibility**: ARIA roles are parsed but not exposed to anything.

## Out of scope / non-goals

Documented so we stop relitigating them.

- **V8-level JS performance on PSP.** QuickJS-NG is two orders of
  magnitude slower than V8; that is fine for the target use cases.
- **Service workers, WebRTC, Web Audio API, IndexedDB.** Too much surface
  area for an embedded engine.
- **Full HTML5 frameset support.** The web has moved on.
- **SVG animation (SMIL).**
- **CSS Houdini.**
