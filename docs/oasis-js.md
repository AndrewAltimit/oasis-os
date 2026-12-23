# JavaScript Engine — Desktop API

This is the contributor reference for `oasis-js` and the DOM bindings exposed by
`oasis-browser`. For the PSP cross-compile story (pspdev toolchain, FPU mode,
hand-rolled libc shim, kernel-mode quirks) see
[`docs/javascript-engine.md`](javascript-engine.md).

## Crate at a glance

`oasis-js` wraps QuickJS-NG via the `rquickjs` bindings. The same crate runs on
the desktop shell (when `oasis-app`'s `javascript` feature is on, the default)
and on PSP — there is no per-target backend split. The WASM backend and the UE5
FFI library don't link it. The crate
provides a single-threaded, non-reentrant JS context plus a small set of
host-side primitives (console, timers, fetch, storage) that the browser layer
extends with DOM bindings.

- Cargo features: none by default (rquickjs is always linked; the former
  `rquickjs-engine` feature could not be turned off and was removed).
  `psp-bindgen` regenerates QuickJS C bindings at build time and is enabled
  only by the PSP backend; desktop never sets it.
- All public types live at the crate root and are re-exported from
  `crates/oasis-js/src/lib.rs`.

## Engine lifecycle

```rust
use oasis_js::JsEngine;

let mut engine = JsEngine::new(8 * 1024 * 1024)?; // 8 MiB heap limit (enforced)
engine.set_max_exec_ms(500); // default 5 s is far too long for a frame loop

let value = engine.eval("1 + 2")?;       // returns JsValue::Int(3)
let _ = engine.tick_timers(16.0);        // advance pending setTimeout/setInterval

for entry in engine.take_console_output() {
    eprintln!("[js {:?}] {}", entry.level, entry.message);
}
```

Key entry points (paths are `crates/oasis-js/src/engine.rs`):

| Method | Purpose |
| --- | --- |
| `JsEngine::new(max_memory_bytes)` | Allocate the QuickJS runtime, install console / storage / fetch / timer globals. `max_memory_bytes` is a hard heap limit (`0` = unlimited): QuickJS-NG checks it in `js_malloc_rt` before calling the allocator, so it holds under the workspace's `rquickjs/rust-alloc` feature too (rquickjs' own docs call it a no-op there; test `memory_limit_is_enforced`). An allocation past it throws `InternalError: out of memory` in the script. |
| `set_max_exec_ms(ms)` | Execution budget per guarded entry (eval, timer tick, microtask drain, guarded event dispatch). Default `DEFAULT_MAX_EXEC_MS` = 5 s; `oasis-browser` sets it from `BrowserConfig::js_max_exec_ms` (2 s desktop, 500 ms PSP). See [Watchdog](#watchdog). |
| `eval(script)` | Evaluate a single script. Returns `Result<JsValue, JsError>`. Drains the promise microtask queue (bounded) afterwards. |
| `eval_all(&[scripts])` | Evaluate each script in document order and collect a `Vec<Result<JsValue, JsError>>` with one entry per input. A failed script does not halt the loop — subsequent scripts still run, and the returned vector preserves index alignment with the input slice. |
| `disable_string_compilation()` | CSP without `'unsafe-eval'`: `eval`, `Function` and the async / generator function constructors throw `EvalError`; string timers are reported and dropped. Host `eval` calls keep working. Irreversible. |
| `tick_timers(dt_ms)` | Advance the timer queue by `dt_ms` and fire due callbacks until the tick's `max_exec_ms` budget is spent; timers still due then are deferred to the next tick. Drains microtasks after each callback. Returns the number of callbacks that ran. Call once per host frame. |
| `deferred_timer_count()` | Timers that came due but were deferred by the per-tick budget. |
| `drain_microtasks()` | Run pending promise jobs, bounded by the deadline and `MAX_MICROTASKS_PER_DRAIN`. Returns the number of jobs run. |
| `console_output()` / `take_console_output()` | Snapshot or drain the buffered console (bounded; see [Console buffer](#console-buffer)). |
| `local_storage()` | Borrow the in-memory `localStorage` area (`LocalStorage`, 5 MiB quota) for snapshot or restore. |
| `install_fetch_handler(Box::new(handler))` | Install an HTTP transport. Replaces any previous handler. See [Fetch](#fetch). |
| `with_context_guarded(\|ctx\| ...)` | Raw `Ctx` access with the watchdog armed. Use whenever the closure calls into page JS (event dispatch). |
| `with_context(\|ctx\| ...)` | Unguarded escape hatch for raw `rquickjs::Ctx<'_>` access. Used by `oasis-browser` to register DOM globals; do **not** call page JS through it. |

There is no explicit shutdown; dropping the `JsEngine` runs the QuickJS
finalizers and releases the runtime.

## Value bridge

`JsValue` (`types.rs`) is the engine-agnostic surface that crosses the FFI
boundary. It collapses to one of `Undefined | Null | Bool | Int | Float |
String`. Objects and arrays appear as `JsValue::String("[object]")`. Code that
needs structured data should use `with_context` to operate on `rquickjs::Value`
directly.

`JsError` (`types.rs`) carries a message and an optional stack. Display
formats as `"<message>\n<stack>"` when a stack is present; non-object throws
(e.g. `throw "boom"`) coerce to a string message.

## Console buffer

`JsEngine` installs a JS `console` global with `log` / `info` / `warn` /
`error`, and `debug`, `trace`, `dir`, `table`, `assert`, `group`, `count` and
`time` on top of them. Objects are shown as JSON, elements as their tag and
errors with their stack. Each call appends a `ConsoleEntry { level, message }` to an internal
ring (`ConsoleLog` in `console.rs`). Eval errors and unhandled exceptions are
also pushed at `ConsoleLevel::Error`. The ring lives on the Rust side, outside
the QuickJS heap limit, so it is bounded on its own: it keeps the newest
`MAX_CONSOLE_ENTRIES` (1000) entries and cuts each message to
`MAX_CONSOLE_MESSAGE_BYTES` (4 KiB, marked with a trailing `…`). The host owns
drain semantics: call
`take_console_output()` per frame and forward to whatever surface is
appropriate (terminal pane, browser devtools, log file).

## Timers

`TimerQueue` (`timers.rs`) backs `setTimeout`, `setInterval`, `clearTimeout`,
`clearInterval`. Timers are advanced and fired only inside `tick_timers(dt_ms)`
— the engine never spawns its own thread. Microtasks are drained between
callbacks, so a timer that resolves a promise will run the `.then` continuation
before the next timer fires.

Callbacks are stored once, as functions on `globalThis.__oasis_timer_cb_<id>`,
and fired through a pre-compiled, non-writable `__oasis_fire_timer(id, repeat)`
dispatcher (`TimerQueue::tick_fired` reports `FiredTimer { id, repeat }`), so a
firing never re-parses JS source. The legacy `TimerQueue::tick`, which returns
eval strings, is kept for API compatibility.

What a page passes after the delay goes to the callback. Timers due in the
same tick fire in the order they came due.

Limits (see also [Watchdog](#watchdog)):

- Delays that are NaN, infinite or negative are treated as `0`; delays above
  `i32::MAX` ms are clamped.
- `setInterval` periods are clamped to at least `MIN_INTERVAL_MS` (4 ms), an
  approximation of the HTML spec's nested-timer clamp. An interval fires at
  most once per `tick_timers` call and is rescheduled one period after "now",
  so a long frame never causes a catch-up burst.
- At most `MAX_LIVE_TIMERS` (1000) timers may be pending. Further
  `setTimeout` / `setInterval` calls return `0`, register nothing, and a single
  warning is logged to the console until a registration succeeds again.
- A NaN / negative `dt_ms` passed to `tick_timers` is ignored (the timer clock
  does not move backwards or become NaN).

`requestAnimationFrame` is not part of `oasis-js`. In a page, `oasis-browser`
provides it on top of a 16 ms timer
([below](#page-lifecycle-and-animation-frames)); elsewhere use
`setInterval(fn, 16)`.

## Watchdog

QuickJS runs on the host's thread, so any JS that doesn't return freezes the
whole OS. Every entry point that runs page JS is bounded:

| Entry point | Bound |
| --- | --- |
| `eval` / `eval_all` | Interrupt handler armed with a deadline of `max_exec_ms` (default 5 s, `set_max_exec_ms`). The trailing microtask drain shares the same deadline. |
| `tick_timers` | One budget of `max_exec_ms` per tick: callbacks are started only while the tick is younger than that, and the timers still due when it runs out are deferred (not dropped) to the next tick; a deferred timer that is cleared in the meantime does not run. Each callback still gets its own `max_exec_ms` interrupt and a bounded microtask drain, so a runaway callback is interrupted and logged, and one that merely starts late is not aborted. |
| `drain_microtasks` | Fresh `max_exec_ms` deadline **and** a cap of `MAX_MICROTASKS_PER_DRAIN` (10 000) jobs. |
| `with_context_guarded` | Deadline armed for the duration of the closure. `oasis-browser` routes all DOM event dispatch (click, mouse, key, input) through it. |
| `with_context` | **Unbounded.** Only for installing globals / reading state. |

When the deadline passes, QuickJS raises an uncatchable `InternalError:
interrupted`: the current script, callback or handler unwinds (JS `try/catch`
cannot swallow it), the error is logged to the console buffer at
`ConsoleLevel::Error`, and the interrupt handler is cleared so the engine stays
usable for the next event or frame. DOM mutations the handler made before
being interrupted are kept.

The microtask cap exists because a self-perpetuating promise chain
(`function f(){ Promise.resolve().then(f) }`) is made of many tiny jobs; the
time-based interrupt only fires *inside* a job, so without the cap the chain
could spin for the whole budget. When a drain is cut off (cap or deadline) a
console warning is logged and the remaining jobs stay queued for the next
drain — a runaway chain therefore costs at most one bounded slice per drain
instead of freezing the host.

Timer work is budgeted per tick: a page with many slow timers costs at most
about `2 * max_exec_ms` per frame (the budget plus one callback that started
just before it ran out), then catches up over the following frames. Other
entry points (each inline script at load, each event dispatch) are bounded per
entry.

**Loops in the C library** are covered by a patch. QuickJS as published looks
at the deadline only between bytecode steps, so one `[].join.call({length:
2 ** 53})`, a `JSON.stringify` of an array that contains itself many times over
or the digits of an enormous BigInt froze the host for as long as it took. The
workspace builds `rquickjs-sys` from `vendor/rquickjs-sys`, where those loops
ask too and count their work, so that many expensive calls in a row are noticed
as well; see [`javascript-engine.md`](javascript-engine.md#the-patched-quickjs).
A script can overrun its deadline by the largest single step that has no loop to
ask in, such as copying one long string: milliseconds, not seconds.

**Recursion** ends with a `RangeError` before the host's stack does: scripts may
use 1 MiB of it, 640 KiB on Windows (whose main thread has 1 MiB in all) and
160 KiB on the PSP.

Memory is bounded by the `JsEngine::new` heap limit: the browser uses
`BrowserConfig::js_memory_limit_bytes` (64 MiB desktop, 8 MiB PSP). A script
that exceeds it gets `InternalError: out of memory`; the engine stays usable
once the garbage is released.

## Fetch

`FetchHandler` (`fetch.rs`) is a synchronous trait:

```rust
pub trait FetchHandler {
    fn fetch(&self, request: FetchRequest) -> Result<FetchResponse, String>;
}
```

`FetchRequest` carries the URL exactly as passed to `fetch()` (possibly
relative — resolving it is the handler's job), the method (standard methods
upper-cased), lower-cased headers and an optional body. `FetchResponse` has
`status`, `headers`, `body`, plus `status_text` and `url` (both may be left
empty: JS then sees the standard reason phrase and the request URL). Build it
with `..FetchResponse::default()`. Returning `Err` rejects the promise with a
`TypeError` ("Failed to fetch: …"), matching a network error on the web.

With no handler installed every `fetch()` rejects with `no fetch handler
installed`. Hosts install one of two ways:

- `JsEngine::install_fetch_handler(Box::new(h))` — engine-wide.
- `oasis_js::fetch::bind_fetch_handler(&ctx, Box::new(h))` — from inside
  `with_context`, rebinding the native hook for that context. `oasis-browser`
  uses this to bind a per-page, origin-aware handler (see below).

`MockFetchHandler` is provided for tests.

### JS surface

`JsEngine::new` installs standard-shaped `fetch(input, init)`, `Response` and
`Headers`:

- `fetch()` returns a **real `Promise`**; `.then()` continuations run as
  microtasks on the next drain (`eval` drains automatically), so
  `fetch(u).then(r => r.json()).then(d => …)` receives the parsed data.
- `input` may be a string, a `URL`-like object (stringified) or a
  `Request`-like object with `url` / `method` / `headers` / `body`.
  `init.headers` may be a plain object, an array of pairs or a `Headers`.
  `GET` / `HEAD` with a body rejects with `TypeError`.
- `Response`: `status`, `ok`, `statusText`, `url`, `redirected`, `type`,
  `bodyUsed`, `headers` (`get` / `has` / `set` / `append` / `delete` /
  `forEach` / iteration, case-insensitive), `text()`, `json()`,
  `arrayBuffer()` (UTF-8 bytes of the body), `clone()`. A body can be
  consumed once; a second read rejects with `TypeError`.

### Synchronous transport

There is **no asynchronous response queue.** The `Promise` executor calls the
native `__oasis_fetch`, which calls `FetchHandler::fetch` and waits for it.
The promise then settles and its callbacks run on the next microtask drain.
`eval` / `tick_timers` therefore never poll: the handler must produce the
response by the time it returns, or fail.

> **Hazard:** `FetchHandler::fetch` is invoked on the JS eval thread.
> Blocking I/O inside it stalls the **entire** JS engine and, in the
> browser, the UI thread. Handlers must bound their I/O with timeouts. The
> watchdog deadline keeps running while the handler blocks, so a request
> that outlives `max_exec_ms` gets the calling script interrupted as soon as
> control returns to JS.

## Storage

`LocalStorage` (`storage.rs`) is one Web Storage area: a sorted
`BTreeMap<String, String>` with a byte quota
(`DEFAULT_STORAGE_QUOTA_BYTES` = 5 MiB, counted as the UTF-8 length of every
key plus value). `try_set_item` enforces the quota and returns
`Err(QuotaExceeded)`; `set_item` is the trusted host-side write and skips the
check. `get_item` returns `Some("")` for a stored empty string. JS
`localStorage.setItem` throws a `DOMException` named `QuotaExceededError`
(code 22) when the quota would be exceeded — `JsEngine::new` installs a
minimal `DOMException` (`DOM_EXCEPTION_SHIM`) because QuickJS-NG has none.

`OriginStorage` holds one `LocalStorage` per origin (`area` / `area_mut`),
each with its own quota. The engine-level `local_storage()` handle is a
single area (the engine has no notion of origin) and does not define
`sessionStorage`. Persistence is the host's job: snapshot the areas on
shutdown and rehydrate on startup.

`oasis-browser` exposes both `localStorage` and `sessionStorage`, each backed
by an `OriginStorage` inside the widget-lifetime `WebStorage`
(`crates/oasis-browser/src/js_dom/storage.rs`: `kind: 0` = local, `kind: 1` =
session). A page only ever sees the area of its own origin
(`scheme://host[:port]`, host lower-cased, default port elided), so two sites
never see each other's keys. Pages with an opaque origin (empty / `about:`
URL) get a private store that lasts only for that page. Both maps live for the
widget (tab) lifetime, so `sessionStorage` survives same-tab navigation;
nothing is written to disk.

## Threading and re-entrancy

The engine is **single-threaded and non-reentrant**:

- `JsEngine` holds `Rc<RefCell<...>>` for its shared buffers (`engine.rs`).
  It is `!Send` and `!Sync`.
- `eval` and `tick_timers` take `&self` because the shared state hides behind
  `RefCell`. Calling either re-entrantly from inside a native callback is a
  panic.
- All JS callbacks (timer fires, fetch resolutions, event handlers) execute
  synchronously on the host's call stack inside `eval`, `tick_timers` or
  `with_context_guarded`.

If you need to drive multiple JS contexts, hold one per host thread; the
QuickJS runtime cannot migrate between threads.

## DOM bindings (oasis-browser)

DOM globals are installed by `oasis-browser` via `JsEngine::with_context` —
they are not part of `oasis-js` itself. The implementation lives in
the `crates/oasis-browser/src/js_dom/` module. The shape is "thin Rust
functions exposed as `__oasis_*` globals + JS shims that present the standard
API on top":

| File | Contents |
| --- | --- |
| `mod.rs` | Shared handle types, `install_document_global_*` entry points, inline `on*` handler registration. |
| `bindings.rs` | Attribute / text / tree-mutation / innerHTML / selector / inline-style / navigation / `getComputedStyle` bindings. |
| `node_api.rs` | Node types, text-inclusive child lists, raw parent / sibling links, detached-safe insertion (fragments, cycle checks, the `MAX_DOM_DEPTH` cap), `cloneNode`, fragment parsing, `matches`, `getElementsBy*`, and the freed-slot log that evicts stale wrappers. |
| `fetch.rs` | `BrowserFetchHandler`: origin-aware `FetchHandler` behind `oasis-js`'s `fetch()` (URL resolution, TLS, CSP `connect-src`, private-network and same-origin policy). |
| `storage.rs` | Per-origin, quota'd `localStorage` / `sessionStorage`; page-scoped `document.cookie`. |
| `serialize.rs` | `innerHTML` / `outerHTML` serialization + depth-capped fragment deep-copy. |
| `page.rs` | What the page's window asks of the host: control state, focus, boxes, URLs, history, compiling `on*` attributes, requests to the widget (`JsNavAction`). |
| `canvas.rs` | `__oasis_canvas_*` (feature `canvas`). |
| `compat_shims.rs` | Site-compat helpers (reddit `togglecomment` & co.). |
| `bootstrap.js` / `window.js` / `canvas.js` / `compat_shims.js` | The JS halves, embedded with `include_str!`. |

### Node wrappers and identity

Each DOM node id maps to exactly **one** JS wrapper object, cached in
`bootstrap.js`, so identity comparisons work (`a.parentNode === b`,
`list.children[0] === el`) and expando properties stick (`el._state = …`).
`new Element(nid)` returns the cached wrapper too. Wrappers follow the
standard hierarchy: `Node` → `CharacterData` → `Text` / `Comment`, plus
`Element` (aliased as `HTMLElement`), `DocumentFragment` and `Document`
(`HTMLDocument`); `instanceof` checks behave as in browsers.

Node removal (`remove()`, `removeChild`, `replaceChild`, moving a node with
`appendChild`/`insertBefore`) **detaches** the subtree without freeing it, so
script can re-insert it later. Subtrees replaced by an `innerHTML`,
`outerHTML` or `textContent` write are freed; their ids are logged
(`__oasis_take_freed`) and the JS side drops the matching wrappers and
listeners so a reused arena slot never resolves to a stale object. Removed
nodes stay allocated until the page unloads.

### Document

| API | Notes |
| --- | --- |
| `getElementById(id)` | Connected elements only (detached nodes and clones are skipped). |
| `getElementsByTagName(tag)` / `getElementsByClassName(names)` / `getElementsByName(name)` | Static lists (`item()` supported), `'*'` matches all tags. |
| `querySelector(sel)` / `querySelectorAll(sel)` | Searched from the document root, so `head` content (e.g. `title`) is reachable. |
| `createElement(tag)` / `createElementNS(ns, name)` | Detached element; tag lower-cased. |
| `createTextNode(text)` / `createComment(text)` / `createDocumentFragment()` | Appending a fragment moves its children. |
| `createEvent(kind)` | Legacy; pair with `initEvent` / `initCustomEvent`. |
| `documentElement`, `head`, `body`, `activeElement` | Getters. |
| `title` | Getter and setter. |
| `readyState` | `loading` while parser-inserted scripts run, then `interactive` → `complete`. |
| `URL`, `documentURI`, `location`, `defaultView`, `characterSet`, `compatMode`, `visibilityState`, `hidden` | Getters. |
| `cookie` | Getter and setter; raw string (storage.rs). Page-scoped jar, fresh per page load (never shared across origins, not sent on requests). |
| Node / ParentNode API | `childNodes`, `children`, `firstElementChild`, `append`, `prepend`, `replaceChildren`, `contains`, events, … as on elements. |

### Node (all node kinds)

- `nodeType` (plus the `Node.ELEMENT_NODE` … constants), `nodeName`,
  `nodeValue`, `textContent` (get/set; setting `''` empties the node),
  `isConnected`, `ownerDocument`.
- Navigation including text and comment nodes: `parentNode`, `parentElement`,
  `childNodes`, `firstChild`, `lastChild`, `nextSibling`, `previousSibling`,
  `getRootNode()`, `hasChildNodes()`, `contains(other)`, `isSameNode()`.
- Mutation: `appendChild`, `insertBefore` (a `null` or foreign reference
  appends), `removeChild` / `replaceChild` (throw `NotFoundError` when the
  node is not a child), `cloneNode(deep)`. Inserting an ancestor into its own
  descendant throws `HierarchyRequestError`.
- Depth cap: an insertion that would put any node deeper than
  `MAX_DOM_DEPTH` (257 levels below its tree root, the deepest the HTML
  parser produces) also throws `HierarchyRequestError`, because the render
  passes recurse per level and an unbounded chain would overflow the UI
  thread's stack. Detached trees are measured from their own root and checked
  again when attached. `innerHTML` / `insertAdjacentHTML` flatten markup that
  would nest past the cap, like the parser does; into an element already at
  the cap they write the markup's text only.
- `Text` / `Comment` add `data`, `length`, `wholeText` (Text) and the
  ChildNode methods below.

### Element

- Element navigation: `children`, `firstElementChild`, `lastElementChild`,
  `childElementCount`, `nextElementSibling`, `previousElementSibling`.
- ChildNode / ParentNode: `remove()`, `before()`, `after()`,
  `replaceWith()`, `append()`, `prepend()`, `replaceChildren()` (strings
  become text nodes).
- Content: `innerHTML` (get/set), `outerHTML` (get/set), `innerText`
  (alias of `textContent`), `insertAdjacentHTML`, `insertAdjacentElement`,
  `insertAdjacentText` (`beforebegin` / `afterbegin` / `beforeend` /
  `afterend`, case-insensitive; others throw `SyntaxError`).
- Identity: `tagName`, `nodeName`, `localName`, `id`, `className`.
- Attributes: `getAttribute`, `setAttribute`, `removeAttribute`,
  `hasAttribute`, `hasAttributes`, `toggleAttribute(name, force)`,
  `getAttributeNames`, `attributes` (static `{name, value}` list),
  `dataset` (proxy over `data-*`, camelCase ↔ kebab-case, supports
  `in` / `delete` / `Object.keys`).
- Selectors: `querySelector`, `querySelectorAll`, `getElementsByTagName`,
  `getElementsByClassName`, `matches` (+ `webkitMatchesSelector` /
  `msMatchesSelector`), `closest`. Invalid selectors throw `SyntaxError`
  from `matches`/`closest`; `querySelector*` return no match.
- `classList` (a cached `DOMTokenList`): `add` / `remove` (multiple tokens),
  `toggle(token, force)`, `contains`, `replace`, `item`, `length`, `value`,
  `forEach`, iteration. Tokens with whitespace throw
  `InvalidCharacterError`. Only real token changes write the attribute (and
  so trigger a relayout).
- `style.<property>` proxy with camelCase ↔ kebab-case conversion,
  `cssText`, `getPropertyValue` / `setProperty`.
- Form controls: `value`, `checked`, `selected`, `selectedIndex`, `options`,
  `selectedOptions`, `valueAsNumber`, `stepUp()` / `stepDown()`,
  `selectionStart` / `selectionEnd`, `select()`, `setSelectionRange()` are what
  the user sees and edits; the attributes stay the defaults (`defaultValue`,
  `defaultChecked`). `validity`, `checkValidity()`, `reportValidity()`,
  `setCustomValidity()`. `form.elements`, controls as properties of the form,
  `submit()`, `requestSubmit()`, `reset()`. Text that scripts enter counts
  against the page's byte budget.
- Reflected attributes: `type`, `htmlFor`, `name`, `href`, `src`, `title`,
  `alt`, `placeholder`, `rel`, `target`, `lang`, `action`, `method`,
  `tabIndex`, and the boolean `disabled`, `hidden`, `required`, `readOnly`,
  `multiple`. `href` and the like are absolute; links also have `pathname`,
  `search`, `hash`, ...
- Boxes: `getBoundingClientRect()`, `offsetWidth`, `clientHeight`,
  `scrollTop`, `scrollIntoView()`, ... from the last layout (zero before the
  first).
- Tables: `rows`, `tBodies`, `cells`, `insertRow()`, `insertCell()`,
  `deleteRow()`, `rowIndex`, `cellIndex`. `<template>` has `content`,
  `<dialog>` `showModal()` / `close()`.
- `click()` dispatches a bubbling, cancelable `MouseEvent` and does what a
  click does; `focus()` and `blur()` move the focus.

### Events

- `addEventListener(type, fn, opts)` on every node and on `window`; options
  accept a bare capture boolean or `{capture, once, passive, signal}`
  (`signal` needs an `AbortSignal`-like object with `addEventListener`).
  Listener objects with `handleEvent` work. `on<type>` handler properties
  (`el.onclick = fn`, `window.onload = fn`) run after listeners at the target
  and bubble phases; returning `false` calls `preventDefault()`.
- `dispatchEvent(evt)` runs capture → target → bubble (bubble only when
  `evt.bubbles`), with the path continuing from `document` to `window` for
  connected nodes, and returns `!evt.defaultPrevented`. Plain `{type}`
  objects and type strings are accepted for legacy callers.
- `Event`, `CustomEvent` (`detail`), `UIEvent`, `MouseEvent`,
  `KeyboardEvent`, `FocusEvent`, `InputEvent`, `SubmitEvent`, ... constructors with init dicts;
  `stopPropagation`, `stopImmediatePropagation`, `preventDefault` (only on
  `cancelable` events), `composedPath`, `eventPhase`, `currentTarget`,
  `target`.
- `EventTarget` can be constructed and extended.
- Sent by the browser: `click`, `dblclick`, mouse events with `mouseover` /
  `mouseenter` and their opposites, `keydown`, `input`,
  `change`, `focus` / `blur` (and `focusin` / `focusout`), `submit`, `reset`,
  `invalid`, `toggle`, `scroll`, `resize`, `hashchange`, `popstate`. A page
  can prevent the browser's own action of `keydown`, `click`, `submit`, ...
- `on*` attributes, also those scripts set, are compiled only if the page's
  CSP allows it.
- A listener that throws is reported through `console.error` and does not
  stop the remaining listeners. Watchdog interrupts are uncatchable and
  still abort the dispatch.
- Host input (`__oasis_dispatch_with_bubbling` and the
  `__oasis_dispatch_*_fast` helpers the input layer calls without re-parsing
  JS) fires trusted, bubbling, cancelable `MouseEvent` / `KeyboardEvent` /
  `Event` objects and reports `defaultPrevented` back to Rust.

### Page lifecycle and animation frames

After parser-inserted scripts, the site-compat shims and inline `on*`
handlers are installed, the host calls `js_dom::fire_document_lifecycle`,
which fires, in order: `readystatechange` (`interactive`),
`DOMContentLoaded` on `document` (bubbling to `window`),
`readystatechange` (`complete`), then `load` on `window`. `<body onload>`
registers a `window` load listener. `requestAnimationFrame(cb)` schedules
`cb(performance.now())` on a 16 ms timer; `cancelAnimationFrame(id)`
clears it. `performance.now()` is provided when the engine lacks one.

### Window, location, history

`location.href` getter/setter, `location.assign(url)`, `location.replace(url)`,
`location.reload()`, `location.hash = ..`, `history.back()`, `forward()`,
`go(n)`, `length`, `state`, `pushState()` / `replaceState()`. A state can only
have a URL of the page's own origin (`SecurityError` otherwise). Navigation
actions are queued (at most 16 at a time) and consumed by the host browser
layer rather than acted on synchronously.

`URL`, `URLSearchParams`, `FormData`, `AbortController`, `XMLHttpRequest` (over
`fetch()`), `matchMedia` with `change` events, `MutationObserver`,
`structuredClone`, `queueMicrotask`, `atob` / `btoa`, `TextEncoder` /
`TextDecoder` (UTF-8), `requestIdleCallback`, `getSelection()`, `CSS.escape`.
`IntersectionObserver` and `ResizeObserver` report each element once. `Intl`
(numbers, dates, lists, plurals) and `toLocaleString` know American English
only. `alert`, `confirm` and `prompt` cannot wait for an answer: the text is
shown in the status bar, `confirm` is `false` and `prompt` `null`.

### Storage and fetch

`localStorage` and `sessionStorage` mirror the standard `getItem` /
`setItem` / `removeItem` / `clear` / `key` / `length` API on **separate**,
per-origin, 5 MiB-quota areas — see the Storage section above.

`fetch()` is the `oasis-js` implementation (real promises, full `Response`)
with `BrowserFetchHandler` (`js_dom/fetch.rs`) bound behind it for each page.
The handler:

- resolves relative URLs against the document URL and drops the fragment;
  also serves `data:` URLs;
- sends `https:` through the widget's TLS provider (the same one the page
  loader uses; without one, HTTPS fetches reject) and reports the real status
  and response headers (`Set-Cookie` is never exposed);
- enforces CSP `connect-src` when the page has an active policy;
- drops forbidden request headers (`Host`, `Cookie`, `Origin`, `Referer`,
  `Content-Length`, `Proxy-*`, `Sec-*`, …) and rejects `CONNECT` / `TRACE`;
- for pages with an `http(s)` origin, applies the security policy:
  - **Private network access** — a page may not reach an address class more
    private than its own (public < private < loopback). Private covers
    RFC 1918, link-local (`169.254/16`, `fe80::/10`), CGNAT, `fc00::/7` and
    multicast; loopback covers `127/8`, `0/8`, `::1`, `::` and `localhost` /
    `*.localhost`. IP literals (including `inet_aton` spellings like
    `127.1` or `2130706433` and IPv4-mapped IPv6) are rejected up front;
    DNS names are checked on the exact address dialled and on every
    redirect hop, so a public name rebound to `127.0.0.1` is refused too.
    A target name counts as its most private address, the page's own host
    as its least private one, so a page whose name also resolves to a
    loopback or LAN address is still a public page.
    A public page therefore cannot drive the local MCP server
    (`127.0.0.1:7345`) or LAN devices.
  - **Same-origin** requests may use any method, headers and body; an
    `Origin` header is added to non-`GET`/`HEAD` requests.
  - **Cross-origin** requests must be *simple* (`GET`/`HEAD`, no body, only
    `Accept` / `Accept-Language` / `Content-Language`); they carry `Origin`
    and the response is exposed only when `Access-Control-Allow-Origin` is
    `*` or the page origin. There is no preflight, so non-simple
    cross-origin requests reject. A non-simple request is not allowed to be
    redirected to another origin.

Pages without a web origin (`vfs://` pages, HTML loaded from a string) keep
the permissive behaviour: absolute `http(s)` URLs, no network-class or CORS
checks. Requests are synchronous on the UI thread, bounded by the HTTP
client's timeouts (10 s connect, 15 s read); they carry no cookies. On PSP the
per-connection address check is not available (hosts are resolved inside
`TlsProvider::connect_tcp`), so only IP-literal targets and redirect hops are
checked there.

### Canvas 2D

`canvas.getContext('2d')` exposes `fillRect`, `strokeRect`, `clearRect`,
`beginPath`, `arc`, `moveTo`, `lineTo`, `bezierCurveTo`, `quadraticCurveTo`,
`closePath`, `fill`, `stroke`, `fillText`, `save`, `restore`, plus the
`fillStyle`, `strokeStyle`, `font`, `lineWidth` setters
(`js_dom/canvas.rs` + `js_dom/canvas.js`). `strokeText` draws nothing and
`measureText` assumes 6 pixels per character.

### Known gaps vs. browser baseline

These are intentional — file an issue or extend `js_dom/` if you need them:

- `getComputedStyle()` reads the styles of the last cascade.
- Shadow DOM, custom elements, `Range`, `Blob`, workers, `WebSocket`.
- External scripts (`<script src>`) are not loaded.
- Removed nodes stay allocated until the page unloads (no GC hook).

## Adding a host capability

The pattern for new bindings is the one `oasis-browser` already follows.

1. Add a Rust function in `js_dom/bindings.rs` (or the matching file) named
   `__oasis_<verb>` that takes only primitives (`i32`, `String`, `f64`,
   `Vec<i32>`) and returns a primitive or small struct convertible via rquickjs.
2. Mark the DOM dirty via `mark_dirty(&dirty)` if the call mutates the tree
   (`js_dom/mod.rs`). If it frees arena slots, go through
   `node_api::free_children_logged` (or push the ids onto the `FreedLog`) and
   call `__sync_freed()` from the JS wrapper so cached wrappers are evicted;
   prefer `detach_node` over `remove_child` for nodes script may still hold.
3. Clone shared `Rc` handles for any move-into-closure capture.
4. Register the function during `with_context`:

   ```rust
   engine.with_context(|ctx| {
       let globals = ctx.globals();
       globals.set("__oasis_my_verb", Function::new(ctx.clone(), my_verb)?)?;
       Ok(())
   })?;
   ```

5. Wrap the raw global in JS to present the public API surface (e.g. add a
   method on `Element.prototype`).

For new fetch transports implement `FetchHandler` and call
`install_fetch_handler` (or `bind_fetch_handler` from inside `with_context`).
For new storage backends, swap the `LocalStorage` / `OriginStorage` contents
behind the shared `Rc<RefCell<>>`.

## Testing

Use `MockFetchHandler` for deterministic fetch responses. Timer-driven code
should advance with `tick_timers(dt)` instead of relying on wall-clock time.
The console buffer is the easiest assertion target — run a script that ends in
`console.log("ok")` and check `take_console_output()`.
