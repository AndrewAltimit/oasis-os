# JavaScript

Page scripts need `feature = "javascript"` (on in the desktop shell and on
PSP, off in the WASM build and the FFI library). The engine is QuickJS-NG,
wrapped by the sibling crate `oasis-js`. The APIs a page sees, the limits on
running time and memory, `fetch()` and storage are described in
[`docs/oasis-js.md`](../../../docs/oasis-js.md), the PSP cross-compile in
[`docs/javascript-engine.md`](../../../docs/javascript-engine.md). This page
covers how `src/js_dom/` plugs them into the widget.

## Two layers

`rquickjs` closures cannot easily return rich `Object<'js>` values, so:

1. **Rust functions** named `__oasis_*` take and return node ids, numbers,
   strings and bools.
2. **JavaScript shims** (`bootstrap.js`, `canvas.js`, `compat_shims.js`),
   evaluated when the engine starts, build `document`, `Element`, `history`
   and the rest on top of them.

## Life of an engine

1. A page gets an engine only if it has something to run: an inline script,
   an inline event handler, or an element that a shim of `compat_shims.js`
   wires (`js_dom::has_handlers`). Plain HTML pages skip its start, its heap
   and the second copy of the document.
2. Inline scripts run in document order once the page is parsed, then the
   lifecycle events fire. Inline scripts marked `defer` or `async` run
   later, from `BrowserWidget::tick`. External `<script src>` files are never
   loaded.
3. Event handlers and timers run until the next navigation, which drops the
   engine. `localStorage` and `sessionStorage` belong to the widget and stay.

## Shared state

Callbacks reach browser state through `Rc<RefCell<…>>` handles cloned into
the engine (`js_dom/mod.rs`): `SharedDoc`, `SharedStyles` (for
`getComputedStyle`), `SharedLocalStorage` (both storage areas), `SharedCsp`,
`SharedDirty` (the DOM changed) and `SharedNavActions` (`location` and
`history` calls). `tick` carries out the queued navigation and marks the
layout dirty when the DOM changed.

## Tests

`js_dom/tests.rs` holds the binding tests; `browser_tests.rs` and
`e2e_tests/js.rs` drive scripts through whole pages. `oasis-js` tests the
runtime.
