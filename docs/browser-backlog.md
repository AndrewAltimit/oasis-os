# Browser Engine Backlog

Forward-looking gap analysis for `oasis-browser` and its parser / loader
crates (`oasis-html`, `oasis-css`, `oasis-http`, `oasis-js`). Open work
only: what ships is catalogued in [`browser-engine.md`](browser-engine.md),
and the history of each epic lives in `git log` (search the commit
subjects, e.g. `git log --oneline --grep=browser`).

Last updated: 2026-12-22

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
  (`paint/projected.rs`), also under a skin with a TTF font. SVG and
  canvas under a transform ignore a translucent `opacity` layer.
- **Hit testing ignores an ancestor's `perspective`** and
  `preserve-3d`: clicks use the element's own transform chain only
  (`LayoutBox::hit_test_in`). The focus ring ignores transforms.
- **`clip-path` clips to the bounding box** of its shape.
- **Absolutely positioned boxes do not escape `overflow`.** One whose
  containing block is outside a static `overflow: hidden` / `auto`
  ancestor is still clipped by it and scrolls with it (only boxes fixed
  to the page escape). A fixed box held by a transformed ancestor is
  clipped by the boxes in between too.
- **The static position of an absolutely positioned inline element**
  ignores `text-align`.
- **One background layer.** Of a `background` with several layers the
  first `url()` is painted, else the first gradient, else the first
  layer, over the colour; `conic-gradient()` is not painted.
  `background-attachment: fixed` is accepted and scrolls;
  `background-clip: text` paints the border box; `round` and `space`
  repeat without adjusting. `data:` images do not load. An image under a
  rounded border keeps its square corners.
- **Gradient details.** Radial gradients ignore a size and `at
  <position>`, and `repeating-radial-gradient()` is not painted. Linear
  ones take `to top left` for `to top`. A stop position is a percentage
  or in px (other units count as none), and hints between two colours are
  skipped.
- **Generated content** knows strings, `attr()`, `counter()` and
  `counters()`: not `url()` or the quote keywords, nor the implicit
  `list-item` counter. A name defined by `@counter-style` counts in
  decimal there.
- **`backdrop-filter` is not sampled.** It only isolates the element into
  a compositing layer; the backdrop is never read or filtered.
- **Formatting contexts beside floats look at one line only.** The band
  a table or `overflow: hidden` box gets is measured at its top edge
  (`slot_beside_floats`), so a box taller than the float it starts beside
  can overlap a wider float further down.
- **Some block margins are lost.** A first child's top margin that
  collapses through its parent does not move the parent, and text
  directly after a paragraph ignores the paragraph's bottom margin
  (`layout_block_children`).
- **Multi-line flex columns do not size their lines.** Items are laid out
  as wide as the container, whatever the other columns need.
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
  parse with the "in template" mode, but there is no `template.content`:
  JS and CSS see them as the element's children.
- **The DOM stores no namespaces.** The tree builder tracks them while
  parsing, but CSS (`svg|rect`) and JS (`namespaceURI`) cannot see them,
  and an SVG `<title>` is indistinguishable from the HTML one.
- **`innerHTML` uses the pre-tokenized path** (`js_dom/node_api.rs`), not
  fragment parsing: states are chosen by tag name and there is no
  context element.
- **Named character references** come from a ~300-entry table (HTML 4
  plus common HTML5 names), not the full 2 231-name HTML list.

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
