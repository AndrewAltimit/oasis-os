use std::cell::RefCell;
use std::rc::Rc;

use rquickjs::function::Rest;
use rquickjs::{Ctx, Function, Object, Result as JsResult, Value};

use crate::timers::TimerQueue;

/// Severity level of a console message.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConsoleLevel {
    Log,
    Info,
    Warn,
    Error,
}

/// A single console output entry produced by JavaScript code.
#[derive(Debug, Clone)]
pub struct ConsoleEntry {
    pub level: ConsoleLevel,
    pub message: String,
}

/// Most console entries kept; older ones are dropped first.
pub const MAX_CONSOLE_ENTRIES: usize = 1_000;

/// Longest console message kept, in bytes; longer ones are truncated.
pub const MAX_CONSOLE_MESSAGE_BYTES: usize = 4_096;

/// Bounded console log.
///
/// The buffer lives on the Rust side, outside the QuickJS heap limit, so
/// without a bound a script logging megabyte strings in a loop could
/// exhaust host memory within one watchdog slice.
#[derive(Debug, Default)]
pub(crate) struct ConsoleLog {
    entries: std::collections::VecDeque<ConsoleEntry>,
}

impl ConsoleLog {
    /// Append an entry, truncating its message and evicting the oldest
    /// entry when full.
    pub(crate) fn push(&mut self, mut entry: ConsoleEntry) {
        if entry.message.len() > MAX_CONSOLE_MESSAGE_BYTES {
            let cut = entry.message.floor_char_boundary(MAX_CONSOLE_MESSAGE_BYTES);
            entry.message.truncate(cut);
            entry.message.push('\u{2026}');
        }
        if self.entries.len() >= MAX_CONSOLE_ENTRIES {
            self.entries.pop_front();
        }
        self.entries.push_back(entry);
    }

    /// Copy of the current entries, oldest first.
    pub(crate) fn to_vec(&self) -> Vec<ConsoleEntry> {
        self.entries.iter().cloned().collect()
    }

    /// Remove and return every entry, oldest first.
    pub(crate) fn take(&mut self) -> Vec<ConsoleEntry> {
        std::mem::take(&mut self.entries).into()
    }
}

/// Shared buffer for console output, accessible from JS closures and Rust.
pub(crate) type ConsoleBuffer = Rc<RefCell<ConsoleLog>>;

/// Format a single JS value as a human-readable string.
fn fmt_value(val: &Value<'_>) -> String {
    if val.is_undefined() {
        "undefined".into()
    } else if val.is_null() {
        "null".into()
    } else if let Some(b) = val.as_bool() {
        b.to_string()
    } else if let Some(i) = val.as_int() {
        i.to_string()
    } else if let Some(f) = val.as_float() {
        if f.fract() == 0.0 && f.abs() < i64::MAX as f64 {
            format!("{}", f as i64)
        } else {
            format!("{f}")
        }
    } else if let Some(s) = val.as_string() {
        s.to_string().unwrap_or_default()
    } else {
        "[object]".into()
    }
}

/// Format variadic JS args as a space-separated string.
fn fmt_args(args: &Rest<Value<'_>>) -> String {
    args.0
        .iter()
        .map(|v| fmt_value(v))
        .collect::<Vec<_>>()
        .join(" ")
}

/// Shared timer queue reference for closures.
pub(crate) type SharedTimerQueue = Rc<RefCell<TimerQueue>>;

/// Name of the pre-compiled JS timer dispatcher (`(id, repeat) => void`)
/// that [`crate::JsEngine::tick_timers`] calls for each fired timer.
pub(crate) const FIRE_TIMER_FN: &str = "__oasis_fire_timer";

/// Attach the callback global name to a freshly registered timer, or —
/// when the registration was refused (`id == 0`, live-timer cap) — emit
/// a one-off console warning. Returns `id` unchanged.
fn finish_timer_registration(q: &mut TimerQueue, buf: &ConsoleBuffer, id: i32) -> i32 {
    if id == 0 {
        if q.note_cap_hit() {
            buf.borrow_mut().push(ConsoleEntry {
                level: ConsoleLevel::Warn,
                message: format!(
                    "timer limit reached ({} live timers); \
                     setTimeout/setInterval returning 0",
                    crate::timers::MAX_LIVE_TIMERS
                ),
            });
        }
        return 0;
    }
    // Timer was just pushed; it's always last — O(1).
    if let Some(t) = q.timers_mut().last_mut() {
        t.set_callback_global(format!("__oasis_timer_cb_{id}"));
    }
    id
}

/// Install `console`, `alert`, `setTimeout`, `setInterval`,
/// `clearTimeout`, and `clearInterval` into the given JS context.
pub(crate) fn install(
    ctx: &Ctx<'_>,
    buf: ConsoleBuffer,
    timer_queue: SharedTimerQueue,
) -> JsResult<()> {
    let globals = ctx.globals();

    // -- console object ------------------------------------------------
    let console = Object::new(ctx.clone())?;

    let b = Rc::clone(&buf);
    console.set(
        "log",
        Function::new(ctx.clone(), move |args: Rest<Value<'_>>| {
            b.borrow_mut().push(ConsoleEntry {
                level: ConsoleLevel::Log,
                message: fmt_args(&args),
            });
        })?,
    )?;

    let b = Rc::clone(&buf);
    console.set(
        "info",
        Function::new(ctx.clone(), move |args: Rest<Value<'_>>| {
            b.borrow_mut().push(ConsoleEntry {
                level: ConsoleLevel::Info,
                message: fmt_args(&args),
            });
        })?,
    )?;

    let b = Rc::clone(&buf);
    console.set(
        "warn",
        Function::new(ctx.clone(), move |args: Rest<Value<'_>>| {
            b.borrow_mut().push(ConsoleEntry {
                level: ConsoleLevel::Warn,
                message: fmt_args(&args),
            });
        })?,
    )?;

    let b = Rc::clone(&buf);
    console.set(
        "error",
        Function::new(ctx.clone(), move |args: Rest<Value<'_>>| {
            b.borrow_mut().push(ConsoleEntry {
                level: ConsoleLevel::Error,
                message: fmt_args(&args),
            });
        })?,
    )?;

    globals.set("console", console)?;

    // Objects are shown as their content, and errors with their stack.
    ctx.eval::<(), _>(
        br#"(function() {
var MAX = 4096, depth = 0;
function show(v) {
    if (typeof v === 'function') return 'function ' + v.name;
    if (typeof v === 'symbol' || typeof v === 'bigint') return String(v);
    if (v === null || typeof v !== 'object') return v;
    try {
        if (v instanceof Error) return v + (v.stack ? '\n' + v.stack : '');
        if (v.nodeType === 1) return v.cloneNode(false).outerHTML;
        // (A long list says no more than its start.)
        if (Array.isArray(v) && v.length > 100) {
            return JSON.stringify(v.slice(0, 100)).slice(0, -1) + ',... ' + v.length + ' items]';
        }
        var text = JSON.stringify(v);
        return text === undefined ? String(v) : text.slice(0, MAX);
    } catch (e) {
        return Object.prototype.toString.call(v);
    }
}
var counts = Object.create(null), times = Object.create(null);
['log', 'info', 'warn', 'error'].forEach(function(name) {
    var write = console[name];
    console[name] = function() {
        var args = Array.prototype.map.call(arguments, show);
        if (depth) args.unshift('  '.repeat(depth - 1) + ' ');
        write.apply(undefined, args);
    };
});
console.debug = console.trace = console.dir = console.table = console.log;
console.assert = function(ok) {
    if (ok) return;
    console.error.apply(undefined,
        ['Assertion failed:'].concat(Array.prototype.slice.call(arguments, 1)));
};
console.group = console.groupCollapsed = function() {
    if (arguments.length) console.log.apply(undefined, arguments);
    depth = Math.min(depth + 1, 20);
};
console.groupEnd = function() { depth = Math.max(depth - 1, 0); };
console.count = function(label) {
    label = String(label === undefined ? 'default' : label);
    counts[label] = (counts[label] || 0) + 1;
    console.log(label + ': ' + counts[label]);
};
console.time = function(label) { times[String(label)] = Date.now(); };
console.timeEnd = console.timeLog = function(label) {
    var from = times[String(label)];
    if (from !== undefined) console.log((label || 'default') + ': ' + (Date.now() - from) + ' ms');
};
console.clear = function() {};
})();"#,
    )?;

    // -- alert() -------------------------------------------------------
    let b = Rc::clone(&buf);
    globals.set(
        "alert",
        Function::new(ctx.clone(), move |args: Rest<Value<'_>>| {
            b.borrow_mut().push(ConsoleEntry {
                level: ConsoleLevel::Log,
                message: fmt_args(&args),
            });
        })?,
    )?;

    // -- Timer internals (Rust side) ------------------------------------
    // Expose low-level helpers that only accept typed primitives
    // (no Value<'_> + Ctx<'_> mixing). The JS wrappers below store
    // the callback on globalThis themselves.

    let tq = Rc::clone(&timer_queue);
    let b = Rc::clone(&buf);
    globals.set(
        "__oasis_add_timeout",
        Function::new(ctx.clone(), move |delay: f64| -> i32 {
            let mut q = tq.borrow_mut();
            let id = q.add_timeout(String::new(), delay);
            finish_timer_registration(&mut q, &b, id)
        })?,
    )?;

    let tq = Rc::clone(&timer_queue);
    let b = Rc::clone(&buf);
    globals.set(
        "__oasis_add_interval",
        Function::new(ctx.clone(), move |delay: f64| -> i32 {
            let mut q = tq.borrow_mut();
            let id = q.add_interval(String::new(), delay);
            finish_timer_registration(&mut q, &b, id)
        })?,
    )?;

    let tq = Rc::clone(&timer_queue);
    globals.set(
        "__oasis_clear_timer",
        Function::new(ctx.clone(), move |id: i32| {
            tq.borrow_mut().clear(id);
        })?,
    )?;

    // -- JS wrappers for setTimeout / setInterval / clear* ------------
    // Callback storage happens on the JS side so we avoid the
    // rquickjs lifetime issue of mixing Ctx<'a> with Value<'b>.
    ctx.eval::<(), _>(
        br#"(function() {
// Store the callback of timer `id`. Source text that does not compile
// (syntax error, or refused by the page's CSP) is reported, not thrown,
// and the timer dropped.
// `args` is what the page gave `setTimeout`: what follows the delay is
// passed to the callback.
function __set_timer_cb(id, cb, args) {
    // ID 0: live-timer cap reached, registration refused.
    if (id === 0) return 0;
    if (typeof cb === 'string') {
        try {
            cb = new Function(cb);
        } catch (e) {
            __oasis_clear_timer(id);
            console.error('Uncaught ' + e);
            return id;
        }
    }
    if (typeof cb === 'function' && args.length > 2) {
        var fn = cb, rest = Array.prototype.slice.call(args, 2);
        cb = function() { fn.apply(undefined, rest); };
    }
    if (typeof cb === 'function') globalThis['__oasis_timer_cb_' + id] = cb;
    return id;
}
globalThis.setTimeout = function(cb, delay) {
    return __set_timer_cb(__oasis_add_timeout(Number(delay) || 0), cb, arguments);
};
globalThis.setInterval = function(cb, delay) {
    return __set_timer_cb(__oasis_add_interval(Number(delay) || 0), cb, arguments);
};
// Pre-compiled dispatcher the host calls (with typed args) when a timer
// fires, so firing never re-parses JS source. Non-writable so page
// scripts can't hijack it.
Object.defineProperty(globalThis, '__oasis_fire_timer', {
    value: function(id, repeat) {
        var gn = '__oasis_timer_cb_' + id;
        var f = globalThis[gn];
        // One-shot: delete before calling so it is cleaned up even if
        // the callback throws.
        if (!repeat) delete globalThis[gn];
        if (typeof f === 'function') f();
    },
    writable: false,
    configurable: false,
    enumerable: false
});
globalThis.clearTimeout = function(id) {
    __oasis_clear_timer(id);
    delete globalThis['__oasis_timer_cb_' + id];
};
globalThis.clearInterval = function(id) {
    __oasis_clear_timer(id);
    delete globalThis['__oasis_timer_cb_' + id];
};
})();"#,
    )?;

    Ok(())
}

#[cfg(test)]
mod tests {
    use crate::JsEngine;

    fn output(script: &str) -> Vec<String> {
        let engine = JsEngine::new(8 << 20).unwrap();
        engine.eval(script).unwrap();
        engine.tick_timers(1.0e6);
        let out = engine.console_output();
        out.into_iter().map(|e| e.message).collect()
    }

    #[test]
    fn timers_pass_their_arguments() {
        let got = output(
            "setTimeout((a, b) => console.log(a, b), '10', 'x', 2);
             setTimeout(function() { console.log(arguments.length) });",
        );
        assert_eq!(got, ["0", "x 2"]);
    }

    #[test]
    fn objects_are_shown_by_content() {
        let got = output(
            "var loop = {}; loop.me = loop;
             console.log({a: [1, null]}, 'x', undefined); console.log(loop);
             console.group('g'); console.debug(1n); console.groupEnd();
             console.assert(true); console.assert(false, 'why'); console.count(); console.count();
             console.table([1, 2]); console.log(Array(1000).fill(0));
             console.error(new TypeError('bad'));",
        );
        assert_eq!(
            got[..8],
            [
                r#"{"a":[1,null]} x undefined"#,
                "[object Object]",
                "g",
                "  1",
                "Assertion failed: why",
                "default: 1",
                "default: 2",
                "[1,2]",
            ]
        );
        assert!(got[8].ends_with(",... 1000 items]"), "{}", got[8]);
        assert!(got[9].starts_with("TypeError: bad\n"), "{}", got[9]);
    }
}
