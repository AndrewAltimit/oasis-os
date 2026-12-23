# Paint & compositor

There is one renderer. `record/` walks the `LayoutBox` tree and emits
a flat `DisplayList` of draw items; the list is compacted, optimized and
replayed against the `SdiBackend`. There is no GPU-side scene graph, no
tile cache and no threaded compositor: every frame is a list replay into
a backend-owned framebuffer, with offscreen render targets for the
effects that need them.

The same path serves everything that paints:

- `BrowserWidget::paint` (`widget/paint.rs`) records when layout,
  focus or a large scroll invalidates the cached list, and otherwise
  replays the cached list with a scroll delta.
- `paint::paint` (exported as `internals::paint_page`) records and
  replays once. The visual-regression goldens, the corpus test, the
  paint benchmark, the triage example and `paint/tests.rs` all use it,
  so they guard the shipped renderer.

## Files

```text
src/paint/
├── mod.rs              PaintViewport, LinkRegion, build_display_list(), paint()
├── record/             layout tree → DisplayItems
│   ├── mod.rs          box walk: paint order, transforms, clips, layers, sticky
│   ├── decorations.rs  backgrounds, gradients, borders, outlines, box shadows
│   ├── text.rs         text runs, decoration lines, list markers
│   ├── replaced.rs     images, SVG, canvas, video, iframes, <hr>
│   └── controls.rs     form controls (inputs, checkbox, radio, textarea, select, button)
├── display_list/
│   ├── mod.rs          DisplayItem enum + DisplayList container
│   ├── optimize.rs     compact() / optimize(): zero-size removal, strip merging, occlusion
│   ├── replay.rs       replay(): clip/opacity/layer/sticky/transform stacks, batching
│   └── mask.rs         mask-* rasterizers applied when a compositing layer pops
├── filter_chain.rs     per-pixel filter chain + CPU blend for compositing layers
├── filters.rs          per-color filter approximation (replay fallback without readback)
├── stacking.rs         stacking-context / compositing-layer / positioned predicates
├── transforms.rs       element matrix, transform-origin, perspective-origin
├── projected.rs        Projection + the SdiBackend adapter that draws through it
├── region.rs           rounded boxes and clip-path shapes as lists of rects
├── shadow.rs           box-shadow as rings of one opacity
├── background.rs       background-image tiling, gradient-stop sampling
├── markers.rs          ordered list-marker formatting (incl. @counter-style)
├── replaced.rs         object-fit geometry
└── tests.rs            record + replay tests against MockBackend
```

`build_display_list(layout, viewport, links, &mut list, nested_scroll)`
records into `list` and runs `compact()` + `optimize()`;
`DisplayList::replay(backend, dx, dy, base_clip)` plays it back.

## Display items

```rust
pub enum DisplayItem {
    FillRect { x, y, w, h, color },
    FillRoundedRect { x, y, w, h, radius, color },
    DrawText { text, x, y, font_size, color, bold, italic, width, web_font_id },
    Blit { texture, x, y, w, h, texture_size },
    BlitSub { texture, src_*, dst_* },                        // atlas sprites
    Gradient { x, y, w, h, style },
    BorderEdge { x, y, w, h, color, style, horizontal },
    Shadow { x, y, w, h, shadow, parts },                     // cut once per shape
    FillRegion { rects: Rc<[ClipBox]>, color },               // a shape in one color
    PaintedText { text, cells },                              // background-clip: text
    Backdrop { x, y, w, h, filters, opacity },                // what is under the box
    Svg { element: Rc<SvgElement>, x, y, width, height },
    Canvas { state: Rc<RefCell<CanvasState>>, x, y, w, h },
    PushClip { x, y, w, h }, PushClipRegion { rects }, PopClip,
    PushLayer { opacity }, PopLayer,                          // opacity fast path
    PushCompositingLayer { bounds, opacity, blend, filters, mask },
    PopCompositingLayer,
    PushSticky { index }, PopSticky,                          // into the list's sticky boxes
    PushTransform { projection }, PopTransform,
}
```

## Record pass

`record_box` follows CSS 2.1 appendix E for each box: box shadow,
background, borders, outline, then its content — negative z-index
stacking contexts, normal-flow children, positioned `z-index: auto`
children, then non-negative stacking contexts sorted by z-index. Inline
boxes record their text runs (with shadows and `text-decoration` in its
`solid` / `double` / `dashed` / `dotted` / `wavy` style); list items
record their marker right-aligned against the content edge; replaced
boxes record images (object-fit), form controls, `<hr>`, and SVG /
canvas items.

The first item is the background of the canvas
(`record_canvas_background`): the one of `<html>`, else of `<body>`, which
then paints none itself. It covers the viewport and the buffer zone around
it. `<html>` has no box in the tree; `LayoutBox::html` on the root box
holds its style and size.

Per box the recorder also:

- culls boxes outside the (scroll-buffered) viewport unless their
  descendants may overflow into it. Layout notes the rows a box and all
  in it can show on (`Layering::rows`, `LayoutBox::measure_rows`; none for
  sticky, fixed and transformed content), with shadows, outlines and blurs,
  so a subtree above or below is passed over without a walk. Hit testing uses the same rows;
- opens a `PushSticky` group for `position: sticky`, and a
  `PushTransform` group for any transform but a plain translation;
- pushes a clip for `overflow: hidden | scroll | auto` and for
  `clip-path` (which clips the box's own decorations and layer too): a
  rectangle, or the region of a rounded box or a shape; and applies the
  box's nested scroll offset to its descendants;
- opens an opacity layer, or a compositing layer for
  `mix-blend-mode`, `isolation`, box-level `filter`, `mask-*` and
  `will-change`, as large as all that is painted in it
  (`LayoutBox::painted_extent`).

The walk recurses to the depth of the document (256), on a main thread with
1 MB of stack on Windows. `record_box` therefore leaves everything that
needs much stack to functions that are not inlined.

`visibility: hidden` skips the box's own painting but not its
children. SVG and canvas are ordinary items, so they stack under later
overlays (dropdowns, modals, sticky headers), clip, scroll inside
nested scroll containers and honour visibility. A canvas item shares
its `CanvasState` with the JS bindings, so a cached list replays the
canvas's current commands.

## Transforms

A plain translation, rounded to whole pixels, moves the offset items are
recorded at.
Any other transform opens a `PushTransform { projection }` group: the
element and its descendants are recorded where they would be without it,
and `Projection` (a 3x3 matrix, the 4x4 one with the depth dropped) maps
that plane to the screen. Nested groups compose. Culling and link regions
use the projected bounds; edge-on and zero-scale elements are skipped.

The backend traits have no rotated text or textured quads, and the SDL
backend cannot read a layer back to warp it. Replay therefore draws the
items of a group through `Projected`, an `SdiBackend` that turns each
call into ones every backend has: fills and borders become polygons
(lines when thinner than two pixels), images up to 8192 small `blit_sub`
pieces (1024 on PSP), and text the pixels of the bitmap font's glyphs.
Upright transforms (a scale without a flip) keep the backend's own
rectangles, text and blits.

`perspective:` applies to the element's children: each is recorded with
`T(vp) * Persp(d) * T(-vp) * T(origin) * local * T(-origin)`, the
vanishing point being the perspective-origin in the ancestor's border
box. What passes behind the camera is cut off. A
`transform-style: preserve-3d` box puts only its own decorations in a
group, and each child gets a group with the composed 4x4 matrix; the
children are painted back to front by projected Z, except those with an
explicit `z-index` (CSS Transforms 2 §6.1). Boxes that clip or need a
layer flatten instead. `backface-visibility: hidden` skips a subtree
whose matrix faces away. `LayoutBox::hit_test_in` inverts the same
element matrices, without ancestor perspective.

## Compaction and optimization

After recording, `compact()` drops zero-size items and merges
horizontally adjacent same-color `FillRect`s; `optimize()` merges
vertical strips and drops opaque `FillRect`s fully covered by a later
opaque fill at the same clip / sticky / layer depth (never inside a
translucent layer). Neither pass merges across a compositing-layer
boundary, and SVG / canvas items break adjacency, so nothing is merged
or culled across them.

## Replay

Items with no row inside the clip (the buffer zone, mostly) are skipped,
except under a transform or a compositing layer. The rectangles of a box
shadow are kept in the list's `ShadowCache`, one entry for each size,
radius, offset, blur and spread; its colour is not part of the shape.

Replay walks the items in order and keeps:

- a clip stack, intersecting each `PushClip` with its parent (or the
  base clip, the widget's content viewport) and restoring the parent on
  `PopClip`. Inside a region an item that fits one of its rectangles is
  drawn as usual, any other once for each rectangle it reaches into, up to
  a budget past which the box around the shape is the clip;
- an opacity stack, multiplied into item colors;
- a layer stack: a `PushCompositingLayer` binds an offscreen render
  target when the backend supports one, and the pop composites it back
  with its blend mode and opacity, running the filter chain and mask on
  CPU readback first where `supports_render_target_readback()`. Without
  render targets (PSP) or readback a compositing layer degrades to plain
  opacity, and its box-level `filter` to the per-color approximation
  (`filters.rs`) applied to every item color inside the layer. Recorded
  colors are never pre-filtered, so a filter is applied exactly once.
  The target covers the part in view and as much around it as a blur
  reaches; past `MAX_FILTER_SURFACES` in a frame a filter is applied to
  the colors, too;
- a sticky stack that recomputes each sticky group's offset for the
  replay scroll position, so scrolling can replay a cached list.

Consecutive `FillRect`s are submitted through
`SdiBatch::submit_rect_batch` and consecutive same-style `DrawText`s
through `submit_text_batch`. SVG and canvas items call
`svg::paint_svg` / `canvas::paint_canvas`; under a translucent opacity
layer they draw into a render target composited at the layer opacity
when the backend supports render targets (inside transforms too), and
opaque otherwise. A `Backdrop` reads the bound surface back, filters it and
draws it over itself; without `read_pixels` it does nothing.

Clips are intersected in screen space and translated into the bound
offscreen layer when applied, so a clip inside a translucent / filtered
box lines up with the window clip.

## Widget caching

`BrowserWidget::paint` records with the viewport extended by
`scroll.buffer_zone`, so small scrolls replay the cached list with a
translation and shift the link map instead of re-recording. It
re-records when layout changed, the list is stale or empty, a full
repaint was requested, or the scroll delta leaves the buffer zone.
A change that affects no geometry (a hover colour) copies the paint-only
properties into the layout tree and records again without a layout.

## Known limitations

- Text under a rotation, skew or perspective is drawn with the bitmap
  font, whatever font the skin uses.
- A clip inside a rotated group is exact for the innermost transform and
  a bounding box for the ones around it; masks and layer bounds are
  bounding boxes.
- Regions are whole pixels: rounded clips and `clip-path` are not
  antialiased, and their rows are three pixels tall under a rotation.
- `backdrop-filter` is skipped inside a rotation, and inside a compositing
  layer it sees only that layer.
- Without render-target readback, box-level `filter` is a per-color
  approximation: `blur()` / `drop-shadow()` have no effect and images
  inside the layer are not filtered.

## Tests and benches

- `src/paint/tests.rs` — record + replay against `MockBackend`
  (stacking order, transforms, 3D, SVG / canvas order and scrolling,
  decoration styles).
- `src/pixel_tests.rs` — pages through `BrowserWidget` into the software
  backend, checked by pixel (sticky, hover, transforms, filters).
- `src/paint/projected.rs` — projections, images and fills through them.
- `src/paint/display_list/*` — optimizer and replay unit tests.
- `tests/visual_regression.rs` — draw-call goldens for the corpus at
  800x600 and 480x272 (`UPDATE_GOLDENS=1` to re-bless).
- `tests/browser_corpus.rs` — corpus smoke tests through the same path.
- `benches/paint.rs` — record + replay on synthetic pages into a null
  backend.
