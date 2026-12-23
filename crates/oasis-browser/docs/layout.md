# Layout

The layout engine turns a styled DOM (`Document` + per-node
`ComputedStyle`) into a `LayoutBox` tree with absolute positions and
sizes. It is a single, recursive top-down walk. Where a container
needs an item's intrinsic widths (a flex item, an intrinsic grid track, a
float or table cell) it asks `intrinsic::content_widths`, which computes
the min-content and max-content width from the box tree without laying
the item out and caches them per box for the current layout pass.

## Files

```text
src/layout/
├── mod.rs            module list
├── box_model.rs      LayoutBox, BoxType, Dimensions, Rect, EdgeSizes
├── block/            block / inline-block / list-item layout
│   ├── mod.rs
│   ├── tree_builder.rs  entry points: build_layout_tree, relayout_tree
│   └── tests.rs
├── float.rs          float context, one per block formatting context
├── positioning.rs    relative / absolute / fixed offsets
├── sticky.rs         where a sticky box shows at a scroll position
├── inline.rs         inline run building, line boxes
├── intrinsic.rs      min- / max-content widths without layout, per-pass cache
├── text.rs           word breaking, soft hyphen, bidi run detection
├── text_cache.rs     CachingMeasurer + SharedTextCache
├── flex.rs           CSS flexbox: main / cross axis, grow / shrink, gap
├── grid.rs           CSS grid: auto-repeat, placement, auto-flow, track sizing
├── table.rs          table-wrapper / table-row / table-cell, auto width
├── multicol.rs       multi-column balancing (partial)
└── replaced.rs       intrinsic-size resolution for <img>, <video>, etc.
```

## `LayoutBox`

```rust
pub struct LayoutBox {
    pub box_type: BoxType,
    pub style: Rc<ComputedStyle>,
    pub dimensions: Dimensions,         // border / padding / margin / content rect
    pub children: Vec<LayoutBox>,
    pub dom_node: Option<NodeId>,       // back-reference for hit testing
    pub sizing: SizingState,            // flex / grid forced sizes, intrinsic-width cache
    pub inline_source: Option<Box<Vec<LayoutBox>>>, // inline content an IFC was built from
    // ... line boxes, float info, scroll offset, etc.
}

pub enum BoxType {
    Block,
    Inline,
    InlineBlock,
    Flex,
    Grid,
    TableWrapper,
    TableRowGroup,
    TableRow,
    TableCell,
    ListItem { marker: ListMarker },
    Replaced(ReplacedContent),
    Anonymous,
}
```

`Dimensions` contains the standard CSS box rectangles: `content`,
`padding`, `border`, `margin`, plus their resolved edge sizes. The
painter operates exclusively on these rectangles — it never inspects
`ComputedStyle` directly during paint replay.

## Build pass

`build_layout_tree(document, viewport)` walks the DOM and constructs
the `LayoutBox` tree by dispatching on each element's `display`:

- `block` / `list-item` → block layout
- `inline` / `inline-block` → inline run inside the parent block
- `flex` / `inline-flex` → flex container
- `grid` / `inline-grid` → grid container
- `table` / `table-row` / `table-cell` → table layout
- `flow-root` → block container with a formatting context of its own
- `none` → skipped entirely (no `LayoutBox` is created)

Anonymous boxes are inserted as needed: inline children of a
`display: flex` / `grid` container become anonymous `Block` items (one
per inline element, carrying its flex / grid properties; one per text
run; whitespace-only runs dropped); the parts a table misses are made up
(`fix_table`, `wrap_table_parts`).

## Block layout

Block layout in `block/mod.rs` follows CSS 2.1:

- Width is resolved against the containing block.
- Height is resolved by stacking children, honoring margin collapsing.
- Floats are tracked in a `FloatContext` (`float.rs`), one per block
  formatting context and shared by every block in it: all their lines
  are shortened beside the floats, and siblings that start their own
  formatting context are placed beside or below them.
- `position: relative` shifts the painted box without affecting
  siblings; `position: absolute` and `position: fixed` are laid out
  against the nearest positioned ancestor (or the viewport).
- `position: sticky` leaves the box where normal flow puts it.
  `sticky.rs` computes the shift for a scroll position from the nearest
  scroll container and the containing block; the recorder, replay
  (`PushSticky` / `PopSticky` display items) and hit testing share it.
- `line-clamp` drops the lines past the limit, counted across child
  blocks, and marks the last one for an ellipsis.

## Inline layout

`inline.rs` collects consecutive inline-level boxes into line boxes,
breaking on:

- Hard line breaks (`<br>`).
- Word boundaries when the next word would overflow the line.
- Emergency breaks inside long words when `overflow-wrap: break-word`
  or `word-break: break-all` is set.
- Soft hyphens (U+00AD) — the line break renders a visible `-` glyph.

What is on a line reaches some way above and below its baseline
(`Extent`), and the line is as tall as the largest of both (CSS 2.1
§10.8.1). An inline element that draws or takes up space leaves `Open` and
`Close` fragments among those of its text; `lines_to_children` turns them
into a box on every line in between.

A block inside inline content splits it (CSS 2.1 §9.2.1.1): the tree
builder puts the inline content before and after the block into anonymous
blocks around it. A float met in the middle of a line is placed beside
that line when it fits next to the text already on it, and below it
otherwise.

The line breaker is bidi-aware to the level needed for Hebrew / Arabic
/ Syriac runs (it detects the predominant direction and reverses run
order at line break time). It is **not** a full UAX #9 implementation.

## Text measurement

Width is the dominant cost in inline layout. Two layers of caching keep
it cheap:

1. **`CachingMeasurer`** (`text_cache.rs`) wraps the backend's
   `TextMeasurer` and memoises `(text_hash, font_size) → width` in a
   `HashMap`.
2. **`SharedTextCache`** persists the inner `HashMap` between layout
   passes so successive scrolls / resizes / hover toggles do not
   re-measure unchanged runs. The cache is cleared only on a zoom
   change (which invalidates every measurement).

The cache is keyed by a 64-bit hash of the text plus a `u16` font size,
which makes lookups effectively free for steady-state pages.

## Flex, grid, table

- **Flex** (`flex.rs`) implements the CSS Flexible Box Module Level 1:
  `flex-direction`, `flex-wrap`, `justify-content`, `align-items`,
  `align-self`, `align-content`, `flex-grow`, `flex-shrink`,
  `flex-basis`, `gap`, `order`, `min-` / `max-` sizes and the
  automatic minimum size. A definite basis (in the item's `box-sizing`)
  is the base size; items without one start from their max-content width
  and shrink no further than their min-content width. Main sizes come
  from `resolve_flex_line` (§9.7). `layout_item` lays an item out at the
  size passed in `LayoutBox::sizing` (never written into the style) and
  skips a repeat for the same size; stretching a plain block only changes
  its height, a nested container is laid out once more. Positioning
  translates the laid-out subtree, so nesting is linear in depth
  (`benches/layout_engine.rs` `layout_nested_flex`).
  It does not implement `align-tracks` / `justify-tracks`.
- **Grid** (`grid.rs`) supports `grid-template-{columns,rows,areas}`,
  `grid-auto-{columns,rows}`, `grid-auto-flow: [row | column] || dense`,
  `gap`, and explicit / implicit grids. Track lists are parsed by
  `oasis-css/src/values/grid.rs` with a paren-aware tokenizer: nested
  `repeat(3, minmax(0, 1fr))`, multi-track `repeat(2, 1fr 2fr)`, and
  `px` / `%` / `em` / `rem` / `fr` / `auto` / `min-content` /
  `max-content` / `fit-content()` / `minmax()` tracks.
  `repeat(auto-fill | auto-fit, ...)` is resolved at layout time from
  the container size (the largest repetition count whose tracks and
  gutters fit, minimum 1); `auto-fit` then collapses empty repeated
  tracks. Placement accepts line numbers (negative lines count from the
  end of the explicit grid), `span n`, the `a / b` slash syntax on
  `grid-row` / `grid-column` / `grid-area`, and area names (`grid-area:
  main`, or `main-start` / `main-end` lines), and `[name]`d lines of the
  track list, in `repeat()` too (`main`, `col 2`, `span col 2`). Track
  sizing follows the shape of §11 (base sizes, maximize, flexible tracks with minimum
  freezing, auto-track stretch); `fr` rows resolve against a definite
  container `height` or `min-height`. Intrinsic tracks size from the
  items' min- and max-content contributions. Items are aligned in their
  areas by `justify-*` / `align-*` and stretched by default. Subgrid is
  **not** implemented.
- **Table** (`table.rs`) implements the HTML table model with auto-sizing
  columns. The rows and row groups of the tree stay boxes of the table;
  their cells are taken out for layout and put back at their places. For
  `border-collapse: collapse`, `resolve_cell_edges` gives every shared
  border to one of the two cells (`LayoutBox::collapsed_borders`), which
  paint reads instead of the style.

## Relayout

`relayout_tree` lays an existing tree out again in place (the widget
does after images decode, so canvas state and textures survive). It is a
full layout and must give exactly the geometry of a fresh
`build_layout_tree`; layout therefore keeps nothing between passes that
it does not recompute: inline layout replaces `children` with line
fragments but lays out from `inline_source`, and flex / grid sizes go
through `sizing`, not the style. `src/relayout_tests.rs` checks every
corpus fixture (same-width relayout, a detour through another width,
image sizes changing). There is no partial dirty-subtree relayout; the
one that existed skipped repositioning clean subtrees, floats and
`clear`.

## Tests

- `src/layout/block/tests.rs` — margin collapsing, float context,
  positioning.
- `src/layout/text_cache.rs` — caching invariants.
- `tests/browser_integration.rs` — full pipeline regression tests for
  block, table, list, and gradient pages.
- `src/sizing_tests.rs` — flex / grid sizing and alignment, named
  lines, floats and `clear`, by element id.
- `src/sizing_tests/flow.rs` — margins, lines, inline boxes, tables and
  blocks beside floats, against the numbers the CSS rules give.
- `src/pixel_tests.rs` — rendered pages at several scroll positions:
  sticky boxes, hover, transforms, clicks, cached vs fresh recording.
- `src/relayout_tests.rs` — relayout vs fresh layout over the corpus.
- `tests/pipeline_fuzz.rs` — random pages: no panic, finite geometry,
  relayout matches the first layout.
- `benches/layout_engine.rs` — layout build throughput, nested flex.
