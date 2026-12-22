//! Per-frame CPU cost of the desktop shell in whole-user scenarios, on the
//! headless harness (the real shell over the software framebuffer).
//!
//! Unlike `shell_frame` (criterion, one operation repeated), every
//! scenario here *moves*: input arrives, output streams, the wallpaper
//! animates. For each one it prints the median and 95th percentile time of
//! the main-loop step and of the render, how many frames were drawn, heap
//! allocations per frame, and a hash of every drawn framebuffer: two builds
//! that print the same hash drew the same pixels.
//!
//! ```sh
//! cargo bench -p oasis-app --bench shell_scenarios            # all, ~20 s
//! cargo bench -p oasis-app --bench shell_scenarios -- shader  # by name
//! ```

// Benchmark setup panics on failure, like a test.
#![allow(clippy::unwrap_used)]

use std::alloc::{GlobalAlloc, Layout, System};
use std::hash::Hasher;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use oasis_app::harness::{FRAME, Harness, HarnessOptions};
use oasis_core::input::{Button, InputEvent};
use oasis_core::vfs::Vfs;

/// The system allocator, counting allocations.
struct Counting;

static ALLOCS: AtomicU64 = AtomicU64::new(0);

// SAFETY: every call is forwarded unchanged to `System`.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        ALLOCS.fetch_add(1, Ordering::Relaxed);
        // SAFETY: the caller's contract is `System`'s.
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: the caller's contract is `System`'s.
        unsafe { System.dealloc(ptr, layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        ALLOCS.fetch_add(1, Ordering::Relaxed);
        // SAFETY: the caller's contract is `System`'s.
        unsafe { System.realloc(ptr, layout, new_size) }
    }
}

#[global_allocator]
static ALLOC: Counting = Counting;

/// Frames measured per scenario.
const FRAMES: u64 = 400;
/// Boots measured per skin.
const BOOTS: usize = 15;
/// Scrollback lines in the terminal scenarios.
const SCROLLBACK: usize = 2000;

fn boot(skin: &str, shader: bool) -> Harness {
    let mut opts = HarnessOptions::new(skin);
    opts.shader_wallpaper = shader;
    let mut h = Harness::with_options(opts).unwrap();
    h.settle();
    h
}

/// `(median, 95th percentile)` in microseconds.
fn percentiles(samples: &mut [Duration]) -> (f64, f64) {
    if samples.is_empty() {
        return (0.0, 0.0);
    }
    samples.sort_unstable();
    let at = |q: usize| samples[(samples.len() - 1) * q / 100].as_secs_f64() * 1e6;
    (at(50), at(95))
}

/// Run [`FRAMES`] frames of `h`, feeding each one `input(h, frame)`, and
/// print one result line.
fn measure(
    name: &str,
    h: &mut Harness,
    mut input: impl FnMut(&mut Harness, u64) -> Vec<InputEvent>,
) {
    let mut now = h.now();
    let (mut steps, mut renders) = (Vec::new(), Vec::new());
    let mut allocs = 0;
    let mut hash = std::hash::DefaultHasher::new();
    for frame in 0..FRAMES {
        let events = input(h, frame);
        now += FRAME;
        let before = ALLOCS.load(Ordering::Relaxed);
        let t0 = Instant::now();
        let outcome = h.shell.step(&events, now);
        let t1 = Instant::now();
        if outcome.redraw {
            h.shell.render(now).unwrap();
            renders.push(t1.elapsed());
        }
        allocs += ALLOCS.load(Ordering::Relaxed) - before;
        steps.push(t1 - t0);
        if outcome.redraw {
            hash.write(h.shell.backend.pixels());
        }
    }
    let drawn = renders.len();
    let total: Duration = steps.iter().chain(&renders).sum();
    let mean = total.as_secs_f64() * 1e6 / FRAMES as f64;
    let (s50, s95) = percentiles(&mut steps);
    let (r50, r95) = percentiles(&mut renders);
    println!(
        "{name:<28} step {s50:>7.1}/{s95:>7.1}  render {r50:>7.1}/{r95:>7.1}  \
         mean {mean:>7.1} us  drawn {drawn:>3}/{FRAMES}  allocs {:>6}  {:016x}",
        allocs / FRAMES,
        hash.finish(),
    );
}

fn bench_boot(name: &str, skin: &str) {
    let mut times: Vec<Duration> = (0..BOOTS)
        .map(|_| {
            let t = Instant::now();
            let mut h = Harness::with_options(HarnessOptions::new(skin)).unwrap();
            h.step(&[]);
            h.render_now();
            t.elapsed()
        })
        .collect();
    let (p50, p95) = percentiles(&mut times);
    println!("{name:<28} {:.2}/{:.2} ms", p50 / 1000.0, p95 / 1000.0);
}

fn fill_scrollback(h: &mut Harness) {
    let term = &mut h.state_mut().terminal;
    while term.output_lines.len() < SCROLLBACK {
        term.print(log_line(term.output_lines.len() as u64));
    }
}

fn log_line(i: u64) -> String {
    format!(
        "\x1b[32m[{i:06}]\x1b[0m worker {}: fetched object {i} ok",
        i % 7
    )
}

/// Print two lines per frame, as a chatty command does.
fn stream_output(h: &mut Harness, frame: u64) {
    let term = &mut h.state_mut().terminal;
    for i in 0..2 {
        term.print(log_line(frame * 2 + i));
    }
    oasis_core::terminal_sdi::trim_scrollback(&mut term.output_lines);
    term.dirty = true;
}

fn long_page() -> String {
    let mut html = String::from("<html><head><title>Long</title></head><body>");
    for i in 0..300 {
        html.push_str(&format!(
            "<h2>Section {i}</h2><p>Paragraph {i} with <b>bold</b>, <i>italic</i> and \
             <a href='#s{i}'>linked</a> words that wrap over a couple of lines of text in \
             the window.</p><ul><li>First item</li><li>Second item</li></ul>\
             <table border=1><tr><td>cell {i}</td><td>value</td></tr></table>"
        ));
    }
    html + "</body></html>"
}

/// Pointer path of the window drag: a circle around `(x, y)`.
fn orbit((x, y): (i32, i32), frame: u64) -> InputEvent {
    let a = frame as f32 * 0.05;
    InputEvent::CursorMove {
        x: x + (a.sin() * 120.0) as i32,
        y: y + ((1.0 - a.cos()) * 60.0) as i32,
    }
}

fn main() {
    let filter = std::env::args().skip(1).find(|a| !a.starts_with('-'));
    let wanted = |name: &str| filter.as_ref().is_none_or(|f| name.contains(f.as_str()));

    println!("median/p95 us per frame; allocs per frame; hash of all drawn frames");
    for skin in ["classic", "xp"] {
        let name = format!("boot_{skin}");
        if wanted(&name) {
            bench_boot(&name, skin);
        }
    }
    for skin in ["classic", "xp", "altimit", "macos"] {
        let name = format!("idle_{skin}");
        if wanted(&name) {
            measure(&name, &mut boot(skin, false), |_, _| Vec::new());
        }
    }
    for skin in ["balatro", "solarized", "paper", "vaporwave", "retro-cga"] {
        let name = format!("shader_{skin}");
        if wanted(&name) {
            measure(&name, &mut boot(skin, true), |_, _| Vec::new());
        }
    }
    for skin in ["classic", "xp", "macos"] {
        let name = format!("drag_{skin}");
        if !wanted(&name) {
            continue;
        }
        let mut h = boot(skin, false);
        for app in ["File Manager", "Settings", "Calculator", "Terminal"] {
            assert!(h.open_app(app), "open {app}");
        }
        h.settle();
        let (x, y, w, th) = h.window_chrome("Terminal").unwrap().titlebar.unwrap();
        let grab = (x + w as i32 / 3, y + th as i32 / 2);
        h.step(&[
            InputEvent::CursorMove {
                x: grab.0,
                y: grab.1,
            },
            InputEvent::PointerClick {
                x: grab.0,
                y: grab.1,
            },
        ]);
        measure(&name, &mut h, |_, f| vec![orbit(grab, f)]);
    }
    if wanted("terminal_fullscreen") {
        let mut h = boot("classic", false);
        h.button(Button::Start);
        fill_scrollback(&mut h);
        measure("terminal_fullscreen", &mut h, |h, f| {
            stream_output(h, f);
            Vec::new()
        });
    }
    if wanted("terminal_window") {
        let mut h = boot("xp", false);
        assert!(h.open_app("Terminal"));
        fill_scrollback(&mut h);
        h.settle();
        measure("terminal_window", &mut h, |h, f| {
            stream_output(h, f);
            Vec::new()
        });
    }
    if wanted("browser_scroll") {
        let mut h = boot("xp", false);
        let vfs = h.vfs_mut();
        vfs.mkdir("/sites/long").unwrap();
        vfs.write("/sites/long/index.html", long_page().as_bytes())
            .unwrap();
        assert!(h.open_app("Browser"));
        let shell = &mut h.shell;
        let browser = shell.state.content.browser.as_mut().unwrap();
        browser.navigate_vfs("vfs://sites/long/index.html", &shell.vfs);
        h.settle();
        let (x, y, w, th) = h.find_window("browser").unwrap().content;
        h.move_to(x + w as i32 / 2, y + th as i32 / 2);
        measure("browser_scroll", &mut h, |_, f| {
            vec![InputEvent::MouseWheel {
                delta: if f < FRAMES / 2 { 1 } else { -1 },
            }]
        });
    }
}
