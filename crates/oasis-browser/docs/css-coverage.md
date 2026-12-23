# CSS Coverage

State of CSS property support in `oasis-browser`. Update this file whenever
properties are added or removed in `crates/oasis-css/src/values/apply/mod.rs`.


The cascade pipeline lives in `crates/oasis-css/src/`:

- `parser/` — tokenizer + selector / declaration parser, `PropertyId` enum (fast-path interning for the ~75 hottest properties).
- `cascade/` — selector matching, specificity and layer sorting, `var()` substitution.
- `shorthand/` — `background`, `border`, `box`, `flex`, `font`, `gradient`, `list` shorthand expanders.
- `values/types.rs` — all CSS value enums and structs (`Display`, `BorderStyle`, `BlendMode`, …).
- `values/computed.rs` — `ComputedStyle` (final per-element state) + `Default` + `inherit()`.
- `values/apply/mod.rs` — `apply_declaration`, the match that resolves a parsed `CssValue` into the right `ComputedStyle` field.
- `values/resolve.rs` — `as_keyword`, `resolve_length`, `resolve_dimension`, `resolve_color_with_scheme`, `resolve_font_size`, etc.

## Supported properties

### Box model
`display` · `visibility` · `box-sizing` · `width` · `height` · `min-width` · `min-height` · `max-width` · `max-height` · `aspect-ratio` · `margin` (+ four sides) · `padding` (+ four sides) · `border` (width / color / style, + four sides) · `border-radius` (+ four corners) · `outline` (width / color / style / offset) · `inset` (shorthand for top/right/bottom/left)

### Positioning & overflow
`position` · `top` · `right` · `bottom` · `left` · `z-index` · `float` · `clear` · `overflow` / `overflow-x` / `overflow-y` · `clip-path` · `resize`

### Text
`color` · `font-size` · `font-weight` · `font-style` · `font-family` · `font-variant` · `font-stretch` · `font-kerning` · `font-feature-settings` · `line-height` · `letter-spacing` · `word-spacing` · `text-align` · `text-align-last` · `text-justify` · `text-indent` · `text-transform` · `text-decoration` (+ `-line` / `-color` / `-style` / `-thickness`) · `text-underline-offset` · `text-underline-position` · `text-shadow` · `text-overflow` · `text-rendering` · `white-space` · `word-break` · `overflow-wrap` (`word-wrap`) · `hyphens` · `tab-size` · `direction` · `vertical-align` · `line-clamp` (`-webkit-line-clamp`)

### Backgrounds & images
`background-color` · `background-image` (url + linear/radial gradients) · `background-size` · `background-position` · `background-repeat` · `background-clip` · `background-origin` · `background-blend-mode` · `object-fit` · `object-position` · `image-rendering`

### Flexbox
`flex` · `flex-direction` · `flex-wrap` · `flex-grow` · `flex-shrink` · `flex-basis` · `justify-content` · `align-items` · `align-self` · `align-content` · `place-items` · `place-content` · `order` · `gap` · `row-gap` · `column-gap`

### Grid
`grid-template-columns` · `grid-template-rows` · `grid-template-areas` · `grid-auto-rows` · `grid-auto-columns` · `grid-auto-flow` · `grid-area` · `grid-column` (+ `-start` / `-end`) · `grid-row` (+ `-start` / `-end`) · `grid-gap` / `grid-row-gap` / `grid-column-gap` · `justify-self` · `justify-items`

### Tables & lists
`border-collapse` · `border-spacing` · `table-layout` · `list-style-type` · `list-style-position`

### Multi-column
`columns` · `column-count` · `column-width`

### Visual effects
`opacity` · `box-shadow` · `filter` (blur / brightness / contrast / grayscale / invert / opacity / saturate / sepia / hue-rotate) · `backdrop-filter` · `mix-blend-mode` · `isolation` · `content-visibility` · `mask` (`-image` / `-mode` / `-position` / `-size` / `-repeat` / `-clip` / `-origin` / `-composite`)

### Transforms (2D + 3D)
`transform` (translate / scale / rotate / skew / matrix / translate3d / translateZ / scale3d / scaleZ / rotateX / rotateY / rotateZ / rotate3d / matrix3d / perspective) · `transform-origin` · `transform-style` · `perspective` · `perspective-origin` · `backface-visibility`

### Animation & transitions
`transition` · `animation` (+ `-name` / `-duration` / `-timing-function` / `-delay` / `-iteration-count` / `-direction` / `-fill-mode` / `-play-state`) · `will-change`

### Scrolling
`scroll-behavior` · `scroll-snap-type` · `scroll-snap-align` · `scroll-snap-stop` · `overscroll-behavior` (+ `-x` / `-y`)

### Interaction
`cursor` · `pointer-events` · `user-select` · `touch-action` · `caret-color` · `accent-color` · `appearance`

### Generated content & counters
`content` (+ `::before` / `::after`) · `counter-reset` · `counter-increment`

### Logical properties
`margin-` / `padding-` / `inset-` / `border-` `block` and `inline` (+ `-start` / `-end`) · `block-size` · `inline-size`

### Miscellaneous
`color-scheme` · `container` · `container-name` · `container-type` · CSS custom properties (`--*`) with `var()` resolution

## Known gaps

Not supported (declarations are ignored):

- `contain`, `contain-intrinsic-size`
- `text-emphasis` and its longhands
- the `font-variant-*` longhands (only `font-variant: small-caps` works)
- `scroll-padding`, `scroll-margin`
- the two-value form of `scroll-snap-align`
- percentages in `text-decoration-thickness`
- `lab()` and `lch()` colours

Gaps in layout and paint are in
[`docs/browser-backlog.md`](../../../docs/browser-backlog.md).

## Storage vs. rendering

Some properties (`scroll-snap-*`, `content-visibility`, …) are parsed and
stored on `ComputedStyle`, so `getComputedStyle()` returns them, but nothing
acts on them yet. To check one, search for its field name in `src/layout/` and
`src/paint/`.

Transforms, including `perspective`, `preserve-3d` and
`backface-visibility`, `mix-blend-mode`, `filter` and `clip-path` (as a
bounding box) are painted: see [`paint.md`](paint.md).

## How to add a property

1. **`PropertyId` enum** — `crates/oasis-css/src/parser/types.rs` (only for hot properties; everything else falls through to `Other`).
2. **Value type** — add an enum/struct in `crates/oasis-css/src/values/types.rs` if the property has a constrained set of values.
3. **`ComputedStyle` field** — `crates/oasis-css/src/values/computed.rs`. Add the field, set its CSS initial value in `Default`, and (if inheritable) carry it through `inherit()`.
4. **Parse arm** — `crates/oasis-css/src/values/apply/mod.rs::apply_declaration`. Use the helpers in `values/resolve.rs` and `values/apply/parsers.rs`.
5. **`@supports`** — add the name to the list in `crates/oasis-css/src/parser/supports.rs`.
6. **Test** — at least one positive parse test in `values/apply/tests.rs`.
7. **Update this file** — add the property to the relevant section above.
