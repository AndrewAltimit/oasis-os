# Browser Engine (`oasis-browser`)

This document inventories what the embedded browser engine actually
supports. It's the long-form version of the one-line entry in
`CLAUDE.md`. If you're adding a feature, extending a pass, or trying to
figure out "does the engine already do X?", this is the index to read.

Forward-looking gaps live in [`browser-backlog.md`](browser-backlog.md).
Contributor guide: [`design.md`](design.md) §Browser. ADRs on the
arena DOM and backend traits: [`adr/001-arena-based-dom.md`](adr/001-arena-based-dom.md),
[`adr/003-backend-trait-design.md`](adr/003-backend-trait-design.md).

## Crates

The engine is split so the parsers and the loader build and test
without layout, paint or QuickJS:

| Crate | Contents | Depends on |
| --- | --- | --- |
| `oasis-html` | tokenizer, tree builder, arena DOM, `Hook<F>` embedder hooks | `log` |
| `oasis-css` | CSS tokenizer, parser, cascade, computed values, animations / transitions | `oasis-html`, `oasis-types` |
| `oasis-http` | `Url`, HTTP/1.1 + HTTP/2, Gemini framing, cookies, cache, CSP, IO thread, VFS loader | `oasis-net`, `oasis-vfs`, `oasis-types` |
| `oasis-js` | QuickJS-NG engine (`JsEngine`), console, timers, `fetch` plumbing, Web Storage | `rquickjs` |
| `oasis-browser` | layout, paint, `BrowserWidget`, forms, JS DOM bindings, `.gmi` parser + HTML translation, images, fonts, SVG, canvas | all of the above (`oasis-js` behind `javascript`) |

Inside `oasis-browser` the larger subsystems are directories:
`layout/` (block, inline, flex, grid, table, multicol, positioning),
`paint/record/` (the display-list recorder: box walk in `mod.rs`,
`decorations`, `text`, `replaced`, form `controls`),
`paint/display_list/` (items, optimizer, replay), `svg/` (`parse`,
`path`, `paint`), `widget/pipeline/` (`navigation`, `document`,
`stylesheets`, `scripts`, `gemini_page`), `widget/input/` (`click`,
`focus`, `forms`, `history`, `hover`, `js_events`, `scroll`) and
`js_dom/`.

`oasis-browser` re-exports `oasis_http` as `loader` and keeps
`internals::*` for benches, fuzzers and the PSP hook setters, so
embedders compile unchanged. Features forward: `javascript` →
`oasis-css/scripting`, `web-fonts` → `oasis-css/web-fonts`,
`parallel-style` → `oasis-css/parallel-style`, `psp` → `oasis-http/psp`.
`oasis-core`'s `http` / `browse` terminal commands use `oasis-http`
directly.

## Network stack

- **HTTP/1.1 + HTTP/2** — ALPN-negotiated `h2` over rustls. Full HPACK
  (RFC 7541) with static + dynamic table, integer codec, string
  literals, and a canonical-code Huffman decoder (verified against RFC
  Appendix C); header values that are not UTF-8 decode lossily.
  Sync frame layer (RFC 9113) handles HEADERS/CONTINUATION reassembly,
  DATA flow control via `WINDOW_UPDATE` (crediting padding too),
  PING/PONG, graceful GOAWAY, and `PUSH_PROMISE` refusal; request bodies
  (up to the 64 KiB default send window) go out as 16 KiB DATA frames.
  One request at a time per connection, each on a new stream
  (`http2::H2Session`); no multiplexing. DoS caps: frames over the
  advertised 1 MiB `MAX_FRAME_SIZE` are refused (GOAWAY
  `FRAME_SIZE_ERROR`) before their payload is allocated, a HEADERS +
  CONTINUATION block over 64 KiB gets GOAWAY `ENHANCE_YOUR_CALM`, as do
  more than 1024 frames without response progress (PING / SETTINGS /
  empty-DATA floods), and HPACK output is capped at the advertised
  64 KiB `MAX_HEADER_LIST_SIZE` (GOAWAY `COMPRESSION_ERROR`).
- **HTTP/1.1 framing** (`oasis-http/src/http1.rs`) is shared by the desktop and
  PSP clients: header lines are parsed (not substring-sniffed) to pick
  `Content-Length` / chunked framing, and the chunked terminator is
  found by walking the chunk sizes. Interim `1xx` heads (`103 Early
  Hints`) are skipped (they count against the 16 KiB header cap), and
  `204` / `304` responses and `HEAD` answers end with their head even
  when they carry a `Content-Length`. The desktop client gives one
  response at most 60 s (each read 15 s), sets a write timeout, and
  tries every resolved address in turn.
- **Connection reuse** (`oasis-http/src/pool.rs`, desktop) — one
  process-wide pool of idle HTTP/1.1, HTTPS and HTTP/2 connections, keyed
  by scheme, host, port and TLS settings (`TlsProvider::settings_id`; a
  provider without one is never pooled). At most 2 per key and 8 in all,
  closed after 30 s idle or with the browser. A connection goes back only after a cleanly
  delimited response that allows it (no `Connection: close`, no
  conflicting lengths, no bytes past the end, no GOAWAY) and is checked
  before reuse: closed, or holding unsolicited data, means discarded.
  Only bodyless GET / HEAD / OPTIONS / TRACE requests use the pool; one
  that got no response byte is sent again once, on a new connection.
  `cargo test --release -p oasis-http --test connection_reuse --
  --ignored --nocapture` measures the saving on loopback.
- **URLs** — network-scheme URLs are normalized at parse time: host
  lower-cased, `user:pw@` split into `Url::userinfo` (never sent),
  default port elided, `\` treated as `/`. Relative and absolute-path
  references are resolved with RFC 3986 dot-segment removal (`..` never
  climbs above `/`, directory references keep their trailing `/`).
  `Url::origin()` is the one origin used by CSP `'self'`, `fetch()` CORS
  and Web Storage. `data:` URLs (`loader::parse_data_uri`) percent-decode
  to raw bytes (`+` stays `+`); scheme, media type and `;base64` are
  case-insensitive.
- **Body caps** — response bodies are capped at 8 MB on desktop (2 MB on
  PSP), and gzip / deflate / brotli bodies are decoded through the same
  limit on HTTP/1.1 and HTTP/2, so a decompression bomb errors out.
- **Cookies** (`oasis-http/src/cookies.rs`, desktop only) — session-scoped
  RFC 6265 jar: host-only cookies, `Domain=` validated (no IP parents, a
  "PSL-lite" public-suffix guard), `Max-Age` / `Expires` expiry and
  deletion, `Secure` (sent over and accepted from `https:` only),
  `__Secure-` / `__Host-` prefixes, control-character and 4 KiB size
  checks, 50-per-domain / 180-per-site / 3000-total caps; plain http can neither
  overwrite nor delete a `Secure` cookie. `SameSite` is enforced
  (`cookies::SameSiteContext`, from `ResourceRequest::initiator`):
  cross-site subresources neither get nor set `Strict` / `Lax` cookies,
  and cross-site top-level navigations get `Lax` ones only with GET /
  HEAD. A missing `SameSite` means `Lax`; `SameSite=None` needs
  `Secure`. A site is a scheme plus a PSL-lite registrable domain. Links,
  forms and scripts navigate on behalf of their page, the URL bar,
  bookmarks and home on behalf of the user (all cookies); the history
  entry remembers which, for reload and back / forward. Cookies are computed and stored **per redirect
  hop**, so a cross-site redirect never carries the first site's
  cookies and a hop's `Set-Cookie` lands under the host that sent it.
  `document.cookie` is a separate per-page map (4 KiB per pair, 50
  pairs, `max-age=0` / past-`expires` deletion) that never reaches the
  network.
- **Redirect header policy** — cache validators go on the first hop
  only; `Cookie` / `Authorization` are dropped once a redirect crosses an
  origin, and stay dropped if a later one leads back; `Referer` follows `strict-origin-when-cross-origin`
  per hop (origin only cross-origin, nothing on an `https:` → `http:`
  downgrade); 301 / 302 / 303 rewrite POST to GET (body headers go with
  the body) while 307 / 308 keep method and body. A network response
  may only redirect to `http:` / `https:` (Gemini: `gemini:`).
- **Request hygiene** — `Url::request_target` percent-encodes controls,
  space and non-ASCII in the path and query (h1 request line, h2
  `:path`, PSP), and `validate_request` rejects non-token methods /
  header names and CR / LF / NUL in header values or the host before
  connecting.
- **CSP** (`oasis-http/src/csp.rs`) — every `Content-Security-Policy` header is
  enforced, plus `<meta http-equiv>` policies in `<head>` for what
  follows them (`widget/pipeline/page_csp.rs`); all must pass.
  Report-only policies are ignored.
  `script-src(-elem)` gates inline `<script>` (matching `nonce`,
  `'sha256-…'` / `'sha384-…'` / `'sha512-…'` hash, or `'unsafe-inline'` when the list has no nonce /
  hash / `'strict-dynamic'`); `script-src-attr` gates inline event
  handlers one by one (`'unsafe-inline'`, or `'unsafe-hashes'` plus the
  hash of that handler's text); `style-src(-elem)` gates inline
  `<style>` (nonce / hash / `'unsafe-inline'`) and `<link
  rel=stylesheet>` / `@import` URLs; `style-src-attr` gates
  each `style=""` from markup, `innerHTML` or `setAttribute` (CSSOM
  writes are exempt); without `'unsafe-eval'`, `eval`, `new Function` and
  string timers fail; `connect-src` gates script `fetch()`
  (every redirect hop, and `data:` URLs). The policy is stored with the
  cached page and restored on back / forward re-renders and `304`s.
  Scripts and handlers inside `<template>` never run.
  `img-src` is parsed but not enforced, and external `<script src>` is
  never loaded. Scheme (`https:`, `data:`), host (`*.` wildcard, port,
  path), `'self'` and `*` sources follow CSP3 matching. PSP carries the
  CSP header too, but has no cookie jar.
- **`vfs://` isolation** — pages with a network origin cannot load
  `vfs://` images, stylesheets, `@import`s or fonts
  (`loader::subresource_allowed`); their `http(s)` subresources may still
  come from the offline `/sites/<host>/` cache.
- **Redirects** — page loads follow up to `BrowserConfig::max_redirects`
  (default 5) redirects; script `fetch()` keeps the default.
- **Background I/O thread** — network loads never block the UI thread.
  Dropping the widget mid-load returns immediately: queued requests are
  abandoned and a request still in flight finishes on the detached
  worker, which then exits.

## HTML parser

- WHATWG tokenizer + tree builder (§13.2): every insertion mode except
  the frameset ones, including in caption / column group / select /
  select in table / head noscript and "in template" with its stack of
  template insertion modes (`<template><tr><td>` builds a row; template
  contents are the `<template>`'s children, not a DocumentFragment).
  The active formatting list has markers (cells, captions, templates,
  `applet` / `object` / `marquee`), reconstruction and the adoption
  agency follow the spec (namespace-aware special category, the common
  ancestor foster-parented out of tables), and foster parenting runs
  the in-body rules at the "appropriate place for inserting a node".
  `textarea`, `xmp`, `iframe`, `noembed` and (scripting on) `noscript`
  in body fill through the `Text` mode.
- Quirks mode: the DOCTYPE's public / system identifiers select
  no-quirks, limited-quirks or quirks mode (`Document::quirks_mode`;
  no DOCTYPE is quirks). The tree builder applies the one parsing
  difference (in quirks mode `<table>` does not close an open `<p>`);
  CSS has no quirks-mode rules.
- Foreign content: the builder tracks each element's namespace (the DOM
  does not store it). SVG `foreignObject` / `desc` / `title`, MathML
  `annotation-xml encoding="text/html"` and the MathML text elements
  are integration points whose content parses as HTML; SVG tag and
  attribute names get their camelCase back; HTML breakout pops to the
  nearest HTML element or integration point.
- `TreeBuilder::parse_with(html, ParseOptions { scripting })` lets the
  tree builder drive the tokenizer, as the spec does: raw-text / RCDATA
  / script-data / PLAINTEXT states only for HTML elements, CDATA
  sections only in foreign content, and `<noscript>` raw text only with
  scripting on. `load_html` passes the `javascript` feature, so builds
  without JS render `<noscript>` content. The pre-tokenized
  `TreeBuilder::build(Tokenizer::new(..).tokenize())` path remains
  (`innerHTML`, benches) and picks states by tag name. Script data
  implements the escaped / double-escaped states
  (`<!-- document.write("<script>…</script>") -->` stays one script).
- Input preprocessing: CR LF / CR become LF and NUL becomes U+FFFD.
  Character references: numeric ones map C1 controls through
  Windows-1252 (`&#150;` is `–`), `&#;` stays literal. Named references
  come from the full HTML list (`entities.rs`). Without a `;` only the
  legacy Latin-1 names match, as the longest prefix (`&copy2024` is
  `©2024`, `&notit;` is `¬it;`, `&mdash` stays
  literal), and in attributes not even those when an alphanumeric or
  `=` follows (`?a=1&copy=2`).
- Hostile-input bounds: at most 256 attributes per tag (duplicates
  dropped, first wins), 100 000 nodes (700 on PSP), open elements and DOM depth both
  capped at `MAX_NESTING_DEPTH` (256; `MAX_DOM_DEPTH` = 257 including
  children appended at the cap), and a 200 000-attribute budget for the
  formatting-element clones the adoption agency and reconstruction make.
  End tags without a dedicated rule follow the spec walk, so a stray
  `</div>` or `</span>` cannot close an enclosing table cell.
- Vendored-subset `html5lib-tests` harness for conformance
  (`tests/fixtures/html5lib/*.dat`, each case run through both entry
  points; DOCTYPE lines skipped, template `content` dumped as html5lib
  does, `#script-off` honoured).
- Speed: the data state emits one character token per text run (not
  per character), and the tree builder avoids per-tag allocations;
  `cargo bench -p oasis-html` has tokenizer, tree-builder (`build_only`
  excludes the token clone), full-parse and pull-parser
  (`html_pull_parse`, plain and table-heavy) benches.

## CSS cascade & selectors

- Linked stylesheets (`<link rel=stylesheet>`, network or `vfs://`)
  follow their `@import` rules (nested, resolved against the sheet URL,
  cascading before the importing sheet; print-only imports skipped; at
  most 16 imported URLs per page). `@import` in inline `<style>` is not
  followed.

- Tokenizer follows CSS Syntax for escapes (`\f101` in strings,
  `.md\:flex` in selectors), non-ASCII identifiers and unquoted
  `url(images/a.png)` / `url(data:…;base64,…)`.
- Viewport-aware `@media` / `@supports` queries — window dimensions
  threaded into `Stylesheet::parse_with_viewport` so desktop
  breakpoints no longer collapse to the 480x272 default. `em` / `rem`
  breakpoints use the 16 px initial font size. At-rules nest inside
  each other (`@media { @supports { … } }`).
- `var()` custom properties, `calc()`. `var()` is substituted at
  computed-value time anywhere in a value (`calc(var(--gap) * 2)`,
  `rgb(var(--r), 0, 0)`, gradients, shorthands) and re-parsed; names
  are case-sensitive, cycles and missing references without fallback
  are invalid at computed-value time (`unset` semantics). Expansion is
  bounded: 64 KiB per value and 1 MiB per element's custom-property
  map.
- Hostile-stylesheet bounds: rule bodies and at-rule blocks nest at
  most 32 deep, `calc()` parentheses 32 deep, a flattened nested rule
  carries at most 1024 selectors of at most 64 compounds, `repeat()`
  grids at most 1000 tracks, and 50 000 rules per sheet.
- `html { font-size: 62.5% }` resolution — the html element only uses
  the CSS "medium" 16 px baseline; `rem` units track html's computed
  font-size via a thread-local cell.
- Absolute-size font keywords (`x-small`..`xx-large`) anchored to the
  CSS 2.1 §15.7 16 px default, so `font-size: x-small` matches real
  browsers (~10 px) instead of collapsing against the 8 px PSP-tuned
  `ROOT_FONT_SIZE`.
- CSS length units: `px`, `em`, `rem`, `pt`, `ex`, `ch` (the latter
  two resolve to `0.5em`).
- CSS Nesting (`&` selector with parse-time desugaring); declarations
  directly inside a nested `@media` apply to the parent selector.
- Right-to-left selector matching with backtracking, so `A > B C`
  matches through an outer `B` when the nearest `B` doesn't fit
  (Servo-style failure kinds keep it linear in practice). Each
  selector-vs-element match has a 16k-step traversal budget, shared
  with `:has()` subtree scans and charged for sibling-list scans, plus
  a 128k-node allowance for the sibling scans of structural
  pseudo-classes (`:nth-child()`, `:last-of-type`, ...); running out
  counts as no match for the whole selector, `:not()` included.
- `:has()` relational pseudo-class with `>`/`+`/`~` leading
  combinators, scope-bounded inner combinators.
- Selectors Level 4 `:is()` / `:where()` / `:not()` with complex
  selector lists (`:where(.prose > p)`, `:not(.a .b)`; `:is()` /
  `:where()` forgiving, an invalid `:not()` entry matches nothing),
  specificity of the most specific argument, and `&` inside them in
  nested rules (`.a { :where(& > p) {} }`).
- Cascade origins: the built-in UA sheet is its own origin below
  presentational hints (`cellpadding`, `align`, ...) and every author
  rule, layered or not; `!important` reverses the order (important UA
  beats important inline beats important author).
- `@layer` cascade layers — statement / named-block / anonymous-block
  forms, cross-stylesheet name merging, factored into the cascade
  sort with `!important` inversion. Nested layers are qualified
  (`@layer a { @layer b }` is `a.b`) and ordered as a tree (CSS Cascade
  5): sublayers sort before their parent's own rules, and a sublayer
  declared late stays inside its parent's slot (`@layer a, b;
  @layer a.c` orders `a.c < a < b`), across stylesheets too.
- CSS-wide keywords: `inherit` takes the parent's value for
  non-inherited properties too (`background-color`, `width`, `border`,
  `display`, ...), and on shorthands (`border`, `background`, `font`,
  `outline`, `list-style`, `border-radius`, `flex`) reaches every
  longhand; `all: unset | initial | inherit` resets every modelled
  property but `direction`. `revert` rolls back to the UA value and
  `revert-layer` to the previous cascade layer (`unset` when there is
  none). On custom properties `initial` is the guaranteed-invalid value
  (so `var(--x, fallback)` falls back), `inherit` / `unset` take the
  parent's value. The `flex` shorthand implements every form of Flexbox 1
  §7.1.1 (`auto`, `none`, `initial`, `<grow> <shrink>? || <basis>`).
- Attribute selectors: all six operators, the `i` / `s` case flags, and
  HTML's case-insensitive attribute values (`[type=checkbox]` matches
  `type="CHECKBOX"`); empty `^=` / `$=` / `*=` / `~=` values and
  malformed selectors match nothing.
- Colours: `#rgb[a]` / `#rrggbb[aa]`, all 148 CSS named colours,
  `rgb/rgba`, `hsl/hsla`, `oklch/oklab`, `color(srgb | srgb-linear |
  display-p3)`, `color-mix(in srgb | oklch | oklab | hsl |
  srgb-linear)`, `light-dark()` with `color-scheme` tracking. One parser
  serves stylesheets, `bgcolor`, SVG presentation attributes and canvas
  `fillStyle` / `strokeStyle` (`oasis_css::parse_color`).
- CSS logical properties: inline-axis logicals (margin / padding /
  border / inset `-inline-start|end`) are resolved against `direction`
  at cascade time, block-axis ones map to top / bottom, and
  `block-size` / `inline-size` map to height / width. `text-align:
  start | end` likewise follow `direction`.

## Layout

- **Intrinsic sizes** (`layout/intrinsic.rs`): min-content and
  max-content widths are computed from the box tree without a layout and
  cached per box for one layout pass. Floats, inline-blocks,
  `width: min-content | max-content | fit-content` and absolutely
  positioned boxes without a width shrink to fit
  (`min(max-content, max(min-content, available))`).
- **Margins** collapse as CSS 2.1 §8.3.1 says: between siblings, through
  empty blocks, and through a parent whose first or last child they
  belong to, which they move along (`MarginStrut`, `collapse_top` in
  `layout/block/mod.rs`). Clearance, borders, padding and formatting
  contexts keep them apart.
- **Lines** (`layout/inline.rs`, CSS 2.1 §10.8): text is centred in its
  `line-height`, and what is on a line shares a baseline: text of several
  sizes, images, controls, and inline-blocks by that of their last line.
  The values of `vertical-align` apply; `<sub>` and
  `<sup>` use them. An inline element with a background, border, padding,
  margin, outline or `position: relative` has a box on each of its lines
  (`has_inline_box`), open at the side where it goes on in another line. A
  line does not break where one word goes on in another element
  (`<b>so</b>,`). `inline-flex` and `inline-grid` boxes sit on the line
  like inline-blocks. White space alone makes no line (§9.4.2), and
  collapses across elements (`collapse_spaces`).
- **Form controls** have the padding and border the page gives them, in
  place of their own when larger, wherever they are; the `width` of a
  button or select includes them (`frame_control`).
- **Floats** (`layout/float.rs`): one `FloatContext` per block formatting
  context, shared by all blocks in it. Lines of any later paragraph are
  shortened beside a float, or moved below it when their first word does
  not fit; a sibling that starts its own formatting context (table, flex,
  grid, multi-column, `overflow: hidden`) narrows to the space beside the
  floats along its whole height, or drops below them. `clear` applies to
  blocks, floats and
  `<br>`; only a formatting context root (or a `clear`ing `::after`)
  contains its floats, `display: flow-root` among them. A float never starts above an earlier one (CSS 2.1
  §9.5.1 rule 5). Floats paint over, and are hit before, the in-flow
  blocks that extend under them; one that reaches below its parent does
  so for the whole stacking context (`Layering::hangs`). A float in the middle of a line of text
  sits beside that line when it fits next to what is already on it, and
  below it otherwise.
- **Blocks in inline content** (CSS 2.1 §9.2.1.1): a `<div>` or `<table>`
  inside a `<span>` splits it into the text before, the block, and the
  text after.
- **`line-clamp` / `-webkit-line-clamp`** keep that many lines, counted
  across child blocks, and end the last one in an ellipsis. (Clamped
  boxes nested more than two deep are cut off without one where that
  takes a second layout.)
- **Flexbox** (`layout/flex.rs`): direction, wrap, `order`, grow /
  shrink, `flex-basis` (or `width` / `height`), `gap`, `justify-content`,
  `align-items` / `align-self` (with `stretch`, and `baseline` in rows),
  `align-content`, `min-` / `max-` sizes and auto margins
  on both axes. Free space is shared by the §9.7 loop, and items are not
  shrunk below their min-content size unless they set `min-width: 0` or
  clip their overflow (§4.5). Columns are as tall as their items unless
  the container has a height or `min-height` to fill. Inline children (a
  bare text run, `<a>` / `<span>`) are wrapped into anonymous items that
  carry their flex properties; whitespace-only runs are dropped. The
  lines of a multi-line column are as wide as their widest item.
- **CSS Grid** (`layout/grid.rs`). Paren-aware track lists
  (`repeat(3, minmax(0, 1fr))`, `repeat(2, 1fr 2fr)`, `%` / `em` /
  `min-content` / `max-content` / `fit-content()` tracks),
  `repeat(auto-fill | auto-fit, ...)` resolved from the container width
  (auto-fit collapses empty tracks), line placement with `span`, negative
  lines and `a / b` syntax, `[name]`d lines (also inside `repeat()`, with
  `<name> <n>` and `span <name>`), named areas and the lines at their
  edges, and row/column auto-flow including `dense`. Tracks size between
  the items' min-content and max-content contributions, `fr` tracks
  included (`minmax(0, 1fr)` opts out). `justify-` / `align-` `items` /
  `self` / `content` apply on their axis; items with an `auto` size
  stretch, images keep theirs. Subgrid is not supported. See
  `crates/oasis-browser/docs/layout.md`.
- **Layout cost.** A flex or grid item may need its content height
  before its final size is known. `flex::layout_item` skips a layout
  repeated for the same sizes within a pass, and only containers are laid
  out again for a new height, so nesting stays linear in depth
  (`nested_flex_layout_count_is_linear_in_depth`). Sizes reach an item
  through `LayoutBox::sizing`, never its style, so a relayout sees the
  author's.
- **Relayout.** `layout::block::relayout_tree` lays a built tree out
  again in place (after images decode, keeping canvas state and
  textures) with exactly the geometry of a fresh build: inline layout
  keeps the content it was built from (`LayoutBox::inline_source`)
  instead of re-reading its own line fragments, and a differential test
  (`src/relayout_tests.rs`) checks every corpus fixture after a
  same-width relayout, a detour through another width and an image-size
  change; `tests/pipeline_fuzz.rs` checks the first two on random pages. There is no partial (dirty-subtree) relayout.
- **Inter-element whitespace.** A text node containing only whitespace
  between two inline siblings (`<a>x</a>\n<a>y</a>`) emits a single
  `space_width` fragment into the line flow, per CSS 2.1 §16.6.
- **Multi-column** (`column-count` / `column-width` / `column-gap`):
  children are distributed across balanced columns; a box that resolves
  to a single column is laid out as a normal block.
- **Table layout**: `colspan` / `rowspan` follow HTML's integer parsing
  and limits (1000 / 65534; `rowspan="0"` spans to the end of the row
  group), and a span is clamped to the rows of its group. A table has at most 1000
  columns in total (cells past that are dropped). Occupancy is tracked per
  column, so huge spans cost nothing. Explicit pixel widths on `<td>`/`<th>`
  (pinned — not rescaled when the table has slack) and percent
  widths (`<td width="25%">`) via a pre-pass in `distribute_widths`
  that reserves each percent column's share before auto columns
  fight over the remainder. Columns are sized from their cells'
  min-content and max-content widths and never get narrower than the
  former: the table overflows instead. A cell's content is laid out as a block flow (children
  stack, margins collapse, floats apply; its inline runs are wrapped in
  anonymous blocks that take no padding of their own). Whitespace-only
  text directly inside a table, row group or row is not rendered, even
  when the table sits in inline content. Without a width a table is as
  wide as its columns, or wide enough that its percentage columns fit what
  is in them. As in other browsers tables have no lines unless the page
  asks for them, 2px between the cells and 1px inside. `display: table`, `table-row`, `table-cell`,
  `table-row-group` (and header / footer) and `table-caption` work on any
  element, and missing parts are made up (CSS 2.1 §17.2.1): cells without
  a table get one, other content in a table becomes a cell. Rows and row
  groups keep their boxes, backgrounds and `height`; cells centre their
  content unless `vertical-align` says otherwise; a table with a `height`
  shares it among its rows. With `border-collapse: collapse` the widest of
  the borders of the cells, rows, groups and the table that meet is drawn,
  by the cell right of or below it (`resolve_cell_edges`).
- **Presentational HTML attributes → CSS:** `bgcolor`, `align`,
  `valign`, `nowrap`, `cellspacing`, `cellpadding` (table-level,
  propagated to descendant cells via an ancestor walk),
  `width`/`height` on `td`/`th`/`img`/`input`, `border` on
  `<table>` (`outset`, with 1px `inset` cells), `align` on `<table>`
  (floats it, or centres it), `size` on `<input>` (→ width), `<br clear="left|
  right|all">` (→ CSS `clear`). `<center>` centres both inline
  content (via `text-align`) and block children (via
  `margin-left/right: auto`).
- **`text-wrap`** — `balance` binary-searches narrowest equal-line-
  count width, `pretty` avoids orphans, `stable` parsed.
- **`aspect-ratio`** for non-replaced blocks and replaced elements —
  width-driven height; CSS ratio overrides intrinsic.
- Nested scroll containers (`overflow: auto/scroll` with per-element
  scroll offsets). `overflow` clips at the padding edge.
- **`position: sticky`** (`layout/sticky.rs`) honours all four insets
  (lengths and percentages) against the nearest scroll container, stops
  at its containing block, and works nested and on table cells. Clicks,
  links and the focus ring follow it; `PushSticky` / `PopSticky` display
  items let a cached list replay at another scroll position.
- **`position: absolute` / `fixed`** boxes are laid out for their
  containing block once it is known (`layout/positioning.rs`,
  `layout_absolute`): percentages, `auto` sizes that stretch between two
  insets (`inset: 0`), shrink-to-fit, and `auto` margins that centre.
  Inline elements become blocks. An `overflow` between a box and its
  containing block neither clips nor scrolls it (a dropdown in a clipped
  bar), and a relatively positioned inline element is a containing block.
  The static position follows `text-align`. The containing block of a
  fixed box is
  the viewport, or the nearest ancestor with a transform, perspective or
  filter. Fixed boxes keep their place in the window when the page or a
  scroll container around them scrolls, and escape its clip
  (`PushUnclipped`), for painting, clicks and links alike.
- **Links** are regions of everything on their lines: text, images,
  inline SVG, inline-blocks and blocks, also when the `<a>` is inside
  another inline element (`LayoutBox::link`). Clicks and hovering ask the
  hit test what is topmost, so a box over a link covers it. What
  `border-radius` and `clip-path` cut off is not hit. Keyboard
  selection and Tab stop once per link.
- Soft hyphen (U+00AD) line breaking with visible hyphens.
- Bidi text direction detection (Hebrew / Arabic / Syriac).
- **Hostile-input bounds.** Layout runs in `f32`; once it finishes,
  every box's geometry saturates at ±2^25 px (`MAX_LAYOUT_PX`, Chrome's
  `LayoutUnit` range) so paint's integer arithmetic cannot overflow on
  `width: 1e30px`. Allocations sized by CSS values are bounded by the
  content instead (line boxes per fragment, column buckets per child,
  offscreen layers to the reachable surface; see
  `paint/display_list/replay.rs`). Work driven by CSS / markup values is
  capped too: grid auto-placement runs under a cell-inspection budget,
  background / mask tiles per box (4096, larger tiles past that),
  repeating-gradient repetitions (one per pixel), `blur()` sigma (100 px,
  running-sum passes), SVG `<pattern>` nesting (2), path points (65 536,
  coordinates clamped to ±1e7), backdrop pixels read in a replay (four surfaces), draws clipped to a
  shape, the rings of a shadow and stroke stepping (clipped to ±16 384 px). Image decoders reject
  oversized headers before allocating (BMP, GIF frames, WebP via
  `image::Limits`). `tests/pipeline_fuzz.rs` drives the
  whole parse → style → layout → paint pipeline with generated hostile
  markup and CSS (raise `PROPTEST_CASES` for a longer run).

## Backgrounds

The `background` shorthand sets every longhand: colour, image, position
(1 to 4 values), `/ size`, repeat, origin and clip
(`oasis-css/src/shorthand/background.rs`), for up to 32 comma-separated
layers, the first on top. The longhands take the same lists, repeated to
the number of images. Gradients are sized, placed and repeated like images
(at most 512 tiles of one).

`linear-gradient()`, `radial-gradient()`, `conic-gradient()` and their
`repeating-` forms are painted. Stops take any colour function and up to
two positions in % or a length (angles in a conic one); stops without one
share the space between their neighbours, two at the same place make a hard
edge, and the first and last colours go on to the edges. `to top left` runs
along the magic corners, radial gradients take a shape, a size and `at
<position>`, and `transparent` fades the colour beside it. Backgrounds
record gradients as strips of two-colour blends
(`paint/record/gradient.rs`), masks as pixels, from the same stops
(`Sampler` in `paint/background.rs`).

The background is painted under the border by default.
`background-clip: text` fills the glyphs with the colour and gradients of
the box, a small cell at a time.

## Rounded corners, clip shapes, shadows

A backend can clip to one rectangle, so a shape is a list of them
(`paint/region.rs`): bands of whole pixel rows. Rounded `overflow`, images,
SVG and canvas under a `border-radius`, layered backgrounds and `clip-path`
(`inset()` with `round`, `circle()`, `ellipse()`, `polygon()`) push such a
region; what lies inside one of its rectangles is drawn as usual, what
reaches over the edge once for each rectangle it touches. Solid borders
follow their rounded corners, with the sides meeting on the diagonals.

`box-shadow` (outer and `inset`, up to 16) is drawn as at most twelve rings
that follow a Gaussian (`paint/shadow.rs`), never under the box itself.

`backdrop-filter` reads back what is painted under the box, runs the filter
chain on it and draws it in the box's shape before the box is painted.

## Page background

The background of `<html>`, or of `<body>` when that has none, covers the
whole canvas (CSS Backgrounds 3 §2.11.2): around the body's margins, below
a short page, and at every scroll position. An image or gradient is placed
by the box of `<html>` (viewport wide, as tall as the page or its own
`height`) and repeats from there.

## 2D + 3D transforms

- Full 2D CSS transforms plus 3D transform functions (`rotateX/Y/Z`,
  `translate3d`, `scale3d`, `rotate3d`, `matrix3d`, `perspective()`)
  evaluated through a 4x4 `Matrix3d`.
- A transform applies to everything in the element: background, borders,
  outline, shadow, text, images, SVG, canvas, clips and descendants.
  Plain translations shift the recorded items; anything else is recorded
  upright and replayed through an adapter backend
  (`paint/projected.rs`) that draws fills as polygons, images in small
  pieces and text from the bitmap font's pixels, since no backend draws
  rotated images or text. Percentages in `translate()` are the element's
  own size. Clicks and link regions use the same matrix.
- `perspective:` applies to the element's children, with its
  `perspective-origin` as the vanishing point; what passes behind the
  camera is cut off.
- `transform-style: preserve-3d` passes the parent's 4x4 matrix to the
  children, which are painted back to front by projected Z, except those
  with an explicit `z-index`. Elements that clip or need a layer flatten.
- `transform-origin` (X/Y/Z) and `perspective-origin` parsed into
  structured types, resolved via shared helpers.
- `backface-visibility: hidden` culls back-facing subtrees via
  surface-normal Z.

## Animations & transitions

- Hover-triggered CSS transitions — 27 numeric properties
  auto-interpolate on state change.
- `::before` / `::after` pseudo-elements, with `content` lists of
  strings, `attr()`, `counter()` and `counters()`. `counter-reset`,
  `-increment` and `-set` are walked once per cascade, over the whole
  document (`oasis-css/src/content.rs`), and only when some generated
  content shows a counter.
- `text-overflow: ellipsis`.
- Stacking contexts, CSS 2.1 appendix E paint order: a positioned box
  (or flex / grid item) with a `z-index` is sorted in its nearest
  stacking context, whatever boxes are around it there. The recorder
  collects such boxes with the state they were met in and paints them
  after the content of the context; hit testing uses the same order.

## Canvas, SVG, compositor

- **Canvas 2D path API** — `beginPath`, `bezierCurveTo`,
  `quadraticCurveTo`, `fill`, `stroke`, `save`, `restore`. Commands are
  recorded and replayed every paint, so the list is bounded: a
  `clearRect` covering the canvas drops everything before it (the usual
  clear-and-redraw animation loop stays constant-size), and commands
  (16 384), path points (65 536 per path, 2^20 in total) and `save()`
  depth (1024) are capped. A full list drops further commands and sets
  `CanvasState::overflowed` until the next full clear, so what is on
  screen stays put.
- **SVG** (`svg/`) — `<rect>`, `<circle>`, `<ellipse>`, `<line>`,
  `<polygon>`, `<polyline>`, `<path>` (all commands, Bezier flattening)
  with fill-rule / linecap / linejoin and subpaths; `<g>` transform composition and
  presentation-attribute inheritance; `<defs>` linear / radial gradients
  and patterns via `url(#id)`; `<text>` / `<tspan>` with `text-anchor`.
  Colours use the CSS parser; `currentColor` is the element's CSS
  `color`.
- **One renderer: display list record + replay** (`paint/`). The
  recorder walks the layout tree in CSS 2.1 paint order and emits
  display items — including `Svg` / `Canvas` items, so inline SVG and
  `<canvas>` stack under later overlays, clip, scroll inside nested
  scroll containers and honour `visibility`. The widget caches the
  list and replays it with a scroll delta; tests,
  the visual-regression goldens and the paint bench run the same
  record + replay path (`internals::paint_page`). See
  [`crates/oasis-browser/docs/paint.md`](../crates/oasis-browser/docs/paint.md).
- **Light compositor** — batched rect + text submission via
  `SdiBatch::submit_rect_batch` / `submit_text_batch`,
  vertical/horizontal strip merging, occluded rect elimination,
  clip intersection, and
  render-target layers for `mix-blend-mode`, `isolation`, box-level
  `filter` and `mask-*` (CPU filter / mask / blend passes need
  render-target readback; PSP falls back to plain opacity).
- **Images** — PNG / JPEG / GIF / BMP / SVG (+ WebP with `webp`), from
  the network, the VFS or `data:` URLs (up to 8 MiB, 512 KiB on the PSP),
  in `<img>`, `srcset` and CSS. SVG images are drawn by `svg/raster.rs`
  with nine samples to a pixel (fewer in large ones). Images
  larger than `BrowserConfig::max_image_dimension` / `max_image_pixels`
  (desktop 4096 px / 2 Mpx, PSP 1024 px / 1 Mpx) are downscaled —
  JPEGs by DCT scaling during decode — and keep their natural layout
  size.

## Forms

- **State.** What the user or a script enters (text, checked boxes, chosen
  options) is kept on the element (`ElementData::entered`); the attributes
  stay the defaults a reset returns to. The page's scripts see the same
  state. `forms/controls.rs` is what a control is and holds,
  `forms/edit.rs` text being edited, `forms/validation.rs` the constraints,
  `widget/input/{control,forms}.rs` what keys and clicks do.
- **Text** (`<input>`, `<textarea>`, also the URL and find bars, through one
  `TextEdit`): caret, selection with Shift, word steps with Ctrl, Home / End,
  Up / Down by wrapped line, Delete, Ctrl+A; a click puts the caret, a
  double click selects a word. Long text scrolls with the caret. Placeholder,
  `maxlength`, `readonly`, password masking. A number field steps with Up and
  Down.
- **Other controls:** checkbox, radio (arrows move in the group), range (drag
  or arrows), `<select>` as a list that opens (arrows, Enter, Escape, wheel;
  disabled options are passed over) or, with `multiple` / `size`, a list box,
  `<details>`. Date and time fields take typed text; there is no picker. A
  file input opens nothing.
- **Focus.** Tab and Shift+Tab visit links, controls and `tabindex` elements
  in order, a radio group as one stop, and skip what is disabled (also by a
  `<fieldset>`), hidden or `tabindex=-1`. `autofocus` works. The focus ring
  is the page's `:focus` / `outline` or a default one.
- **Validation** (`required`, `min` / `max` / `step`, `minlength`, `type=email`
  / `url`, `setCustomValidity`) before a submission, unless `novalidate`: the
  first wrong control gets the focus and a message under it. `pattern` is not
  enforced.
- **Submission.** GET (replaces the query of the action), POST as
  `application/x-www-form-urlencoded`; Enter in a one-line field presses the
  form's first submit button. `formaction` and `formmethod` of the button
  apply. `submit` and `reset` events can be cancelled.

## Web fonts (`@font-face`)

- Full CSS parsing of `font-family` / `src` / `font-weight` ranges /
  `font-style` / `font-display` / `unicode-range` descriptors.
- `FontFamily` as ordered name stack with generic fallbacks.
- `fontdue` TTF/OTF rasterizer behind the `web-fonts` feature.
- `FontRegistry` with CSS font matching and lazy font loading on first
  tick. Layout measures each text run in the face it is painted in:
  once faces have loaded, the widget's layout measurer is a
  `FontAwareTextMeasurer`, which answers `measure_text_font` for a run's
  `web_font_id` from the registry and falls back to the bitmap font.
- Glyph texture cache (4096 textures, keyed by font, glyph, size and
  colour): when full, the least recently drawn eighth is evicted, so an
  animated text colour no longer flushes every cached glyph at once.

## JavaScript DOM bindings

Handled by the `javascript` feature. Engine details are in
[`javascript-engine.md`](javascript-engine.md). The bindings exposed
to page scripts include:

- The DOM, events, forms, URLs, history, observers and `fetch()` that small
  applications use; the catalogue is in
  [`oasis-js.md`](oasis-js.md#dom-bindings-oasis-browser).
- `textContent`, attributes, `innerHTML`, `classList`, `style`
  property. `innerHTML` / `outerHTML` serialize the text of raw-text
  elements (`<style>`, `<script>`, ...) verbatim and drop tag /
  attribute names a script created that markup cannot represent.
- `fetch()` (Promise-based, same-origin / private-network policy — see
  [`oasis-js.md`](oasis-js.md#storage-and-fetch)), `setTimeout` /
  `setInterval`.
- `localStorage` (persistent across navigations) / `sessionStorage`,
  partitioned per origin with a 5 MiB quota.
- `document.cookie` getter/setter, `history.pushState` /
  `replaceState` (same origin only) with `popstate` and `hashchange`,
  `window.location` with assign/replace/reload.
- Event dispatch with three-phase capture/target/bubble via
  `__oasis_dispatch_with_bubbling`: click, keydown, keyup, mousedown,
  mouseup, mousemove. `addEventListener` options `{once, capture,
  passive}`, detail properties `clientX`/`clientY`/`key`/`code`,
  `stopPropagation`/`preventDefault`.
- **DOM mutation → layout reinvalidation.** Every mutating binding
  (`setAttribute`, `removeAttribute`, `settext`, `appendChild`,
  `removeChild`, `insertBefore`, `innerHTML`, `classList.add/remove/
  toggle`, `style.*` setters, `settitle`) flips a shared
  `Rc<Cell<bool>>` dirty flag. After every JS click / key dispatch
  the widget clones the JS-shared document back into its authoritative
  slot, re-runs `css::cascade::style_tree` against cached sheets,
  rebuilds the link map, and marks layout + repaint dirty. Without
  this, a handler that flipped a class would update the DOM but paint
  the pre-mutation layout until the next navigation.
  `classList.add` of a token the element already has (and similar
  no-ops) skip the flag so redundant reassignments don't force a
  re-cascade.
- **Robustness limits.** Script insertions that would nest a node
  deeper than the parser's own limit (`MAX_DOM_DEPTH`, 257 levels)
  throw `HierarchyRequestError`, and `innerHTML` flattens past it, so
  a script-built chain can't overflow the UI stack in the recursive
  render passes; text / comment nodes never take children. Scripts may
  grow the document to `MAX_SCRIPT_DOM_NODES` (200k) live nodes, past
  which node-creating calls throw `QuotaExceededError` (the arena sits
  outside the JS heap cap). Ids of freed nodes are rejected, so a
  wrapper kept across `innerHTML = ''` can't corrupt the tree. Each
  inline script, event dispatch and per-frame
  timer tick runs under `BrowserConfig::js_max_exec_ms` (2 s desktop,
  500 ms PSP; timers still due when a tick's budget runs out wait for
  the next frame), and the QuickJS heap is capped at
  `BrowserConfig::js_memory_limit_bytes` (64 MiB desktop, 8 MiB PSP).
  The console buffer, which lives outside that heap, keeps the last
  1000 messages of at most 4 KiB each.
  See [`oasis-js.md` §Watchdog](oasis-js.md#watchdog).
- **preventDefault-aware link follow-up.** The inline-handler wrapper
  calls `event.preventDefault()` when the body returns `false` (the
  HTML spec), and `__oasis_dispatch_with_bubbling` returns the event's
  `_defaultPrevented`. The Rust click handler skips link navigation
  and `<summary>` toggle when the JS handler preventDefault'd, so
  `onclick="return togglecomment(this)"` collapses the comment
  instead of following the `href="#"`.
- **Site-compat JS shims.** `install_site_compat_shims` defines
  `togglecomment` / `hidecomment` / `unhidecomment` / `morechildren` /
  `togglevote` globals when the page's own script bundle doesn't
  provide them (guarded by `typeof ... === 'undefined'`). The toggler
  shims walk to the nearest `.comment` ancestor and flip a
  `collapsed` class; `togglevote` switches `.up` ↔ `.upmod` (or
  `.down` ↔ `.downmod`) on vote arrows. Lets old.reddit threads stay
  interactive when `reddit.js` fails to load (or simply isn't
  available, as in the engine's offline fixtures).

## Browser chrome (UI around the page)

- **URL bar.** A click or Ctrl+L / F6 selects the address. An address may
  leave out its scheme (`example.com/x`, `localhost:8000`); anything else is
  searched for with `BrowserFeatures::search_url` (`%s` stands for the
  words; empty: no search), except paths (`/x`, `notes.html`), which are
  relative to the page, and those of the host computer (`C:\x`, `~/x`), which
  are neither opened nor sent anywhere. The star bookmarks the page. While a
  page loads the bar shows its address only if the user asked for it; where a
  link or script goes is in the status bar until the page has arrived.
- Back / Forward buttons, and "B" and "H" for `vfs://bookmarks` and
  `vfs://history` (served from `nav.rs`; titles and URLs HTML-escaped).
  Reload is a key (below) or `browse reload`.
- **History.** Going back or forward returns to where the page was scrolled.
  The same address again, or a reload, is not another entry. Entries a script
  pushed belong to the document that is shown and only tell it `popstate`.
- **Loading.** The old page stays, and can be used, until the new one has
  arrived; the status bar says what is loading and Escape stops it. A failed
  load shows an error page with a "Try again" link. The browser does not save
  files: of one it cannot show it says so. `text/*` and JSON are shown as
  text. `mailto:` and other foreign links only give a message.
- **Status bar:** messages, what is loading, the link under the pointer or
  with the focus, the zoom and how far the page is scrolled.
- **Find in the page:** Ctrl+F, then Enter / F3 for the next match and
  Shift+Enter / Shift+F3 for the previous one. Text is found across elements.
- **Zoom:** Ctrl+Plus, Ctrl+Minus, Ctrl+0. Every length of the page grows
  (`ComputedStyle::zoom`), and media queries see the smaller viewport, as in
  other browsers. The place in the page is kept.
- Keyboard (`BrowserWidget::handle_key`, delivered by the shell before
  the key's gamepad twin; the table is in its rustdoc): F5 / Ctrl+R reload,
  Alt+Left / Alt+Right back / forward, Ctrl+D bookmarks the page, Ctrl+B and
  Ctrl+H show bookmarks and history, Page Up / Page Down and Home / End
  scroll while nothing is being typed. Escape closes an open list, stops
  loading or leaves the field, then goes back; with nothing left to do, the
  shell closes the browser window.
- Clipboard: Ctrl+C / Ctrl+X / Ctrl+V copy, cut and paste in the URL bar,
  the find bar and form fields (`BrowserWidget::copy` / `paste`; passwords
  are never copied). With nothing selected, all of the text is copied. The
  host connects them to the system clipboard.
- The shell titles the window `<page title> - Browser` (following
  `document.title`) and re-themes the chrome of an open browser on a
  skin swap (`apply_chrome_theme`).
- Reader mode, link navigation.

## Related docs

- [`browser-backlog.md`](browser-backlog.md) — remaining work and
  known gaps.
- [`compositor-overhaul-plan.md`](archive/compositor-overhaul-plan.md) —
  compositor deep dive.
- [`javascript-engine.md`](javascript-engine.md) — JS engine and PSP
  cross-compile specifics.
- [`psp-architecture.md`](psp-architecture.md) — PSP-specific
  constraints on the browser (GU buffer, TLS, video).
- [`adr/001-arena-based-dom.md`](adr/001-arena-based-dom.md) — why
  the DOM uses arena allocation.
