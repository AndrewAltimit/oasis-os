//! Time and memory of whole pages, phase by phase.
//!
//! For each page it prints the median and 95th percentile time to parse,
//! style, lay out, record + replay (into a backend that draws nothing) and
//! draw it (into the software framebuffer), the heap the styles and the
//! layout tree keep, the peak on the way, and a hash of the pixels at a few
//! scroll positions: two builds that print the same hash drew the same.
//!
//! ```sh
//! cargo bench -p oasis-browser --bench page_scenarios            # all, ~15 s
//! cargo bench -p oasis-browser --bench page_scenarios -- article # by name
//! ```

// Benchmark setup panics on failure, like a test.
#![allow(clippy::unwrap_used)]

use std::alloc::{GlobalAlloc, Layout, System};
use std::collections::HashMap;
use std::fmt::Write;
use std::hash::Hasher;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use oasis_backend_ue5::Ue5Backend;
use oasis_browser::SimpleTextMeasurer;
use oasis_browser::internals::{
    CascadeContext, PaintViewport, Stylesheet, Tokenizer, TreeBuilder, build_layout_tree,
    default_stylesheet, paint_page, style_tree,
};
use oasis_test_backend::NullBackend;
use oasis_types::backend::{Color, SdiCore};

/// The system allocator, counting allocations and bytes in use.
struct Counting;

static ALLOCS: AtomicU64 = AtomicU64::new(0);
static LIVE: AtomicU64 = AtomicU64::new(0);
static PEAK: AtomicU64 = AtomicU64::new(0);

fn grow(size: usize) {
    ALLOCS.fetch_add(1, Ordering::Relaxed);
    let live = LIVE.fetch_add(size as u64, Ordering::Relaxed) + size as u64;
    PEAK.fetch_max(live, Ordering::Relaxed);
}

// SAFETY: every call is forwarded unchanged to `System`.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        grow(layout.size());
        // SAFETY: the caller's contract is `System`'s.
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        LIVE.fetch_sub(layout.size() as u64, Ordering::Relaxed);
        // SAFETY: the caller's contract is `System`'s.
        unsafe { System.dealloc(ptr, layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        grow(new_size);
        LIVE.fetch_sub(layout.size() as u64, Ordering::Relaxed);
        // SAFETY: the caller's contract is `System`'s.
        unsafe { System.realloc(ptr, layout, new_size) }
    }
}

#[global_allocator]
static ALLOC: Counting = Counting;

const RUNS: usize = 40;
const W: u32 = 800;
const H: u32 = 600;

/// Paragraphs of prose with inline markup.
fn article(sections: usize) -> String {
    let mut html = String::from(
        "<style>body{font-size:14px;margin:12px}a{color:#05a}p{margin:8px 0}</style><body>",
    );
    for i in 0..sections {
        let _ = write!(
            html,
            "<h2>Section {i}</h2><p>Paragraph {i} with <b>bold</b>, <i>italic</i> and \
             <a href='#s{i}'>linked</a> words that wrap over a couple of lines of text in \
             the window, so that there are enough of them to fill a page the way an \
             encyclopedia article does.</p><ul><li>First item<li>Second item</ul>\
             <table border=1><tr><td>cell {i}<td>value</table>"
        );
    }
    html
}

/// Nested plain boxes: a colour, a border, padding, and no other feature.
fn boxes(n: usize) -> String {
    let mut html = String::from(
        "<style>.a{background:#eef;padding:3px;margin:2px}.b{border:1px solid #99a}\
         .c{background:#fff;height:9px;margin:1px}</style><body>",
    );
    for _ in 0..n {
        html.push_str(
            "<div class=a><div class=b><div class=c></div><div class=c></div></div>\
             <div class=b><div class=c></div></div></div>",
        );
    }
    html
}

/// The cards of a present-day site: flex, corners, shadows, gradients.
fn cards(n: usize) -> String {
    let mut html = String::from(
        "<style>body{background:#f4f5f7}.g{display:flex;flex-wrap:wrap;gap:10px}\
         .k{width:220px;padding:12px;border-radius:8px;background:#fff;\
         border:1px solid #ddd;box-shadow:0 2px 6px rgba(0,0,0,.2)}\
         .h{height:30px;background:linear-gradient(90deg,#36c,#6cf);border-radius:4px}\
         .t{display:inline-block;padding:2px 6px;border-radius:9px;background:#e8f0fe}\
         </style><body><div class=g>",
    );
    for i in 0..n {
        let _ = write!(
            html,
            "<div class=k><div class=h></div><h3>Card {i}</h3><p>A few words about it.</p>\
             <span class=t>one</span> <span class=t>two</span></div>"
        );
    }
    html
}

fn percentiles(samples: &mut [Duration]) -> (f64, f64) {
    samples.sort_unstable();
    let at = |q: usize| samples[(samples.len() - 1) * q / 100].as_secs_f64() * 1e6;
    (at(50), at(95))
}

fn viewport(scroll_y: f32) -> PaintViewport {
    PaintViewport {
        scroll_y,
        scroll_x: 0.0,
        x: 0,
        y: 0,
        width: W as f32,
        height: H as f32,
        visible_height: H as f32,
        focused_node: None,
        counter_styles: Vec::new(),
    }
}

fn measure(name: &str, html: &str) {
    let css = html
        .split_once("<style>")
        .and_then(|(_, rest)| rest.split_once("</style>"))
        .map_or("", |(css, _)| css);
    let links = HashMap::new();
    let mut times: [Vec<Duration>; 5] = Default::default();
    let mut hash = std::hash::DefaultHasher::new();
    let mib = |bytes: u64| bytes as f64 / (1024.0 * 1024.0);
    let mut heap = (0.0, 0.0, 0.0);
    let mut allocs = (0, 0, 0);
    for run in 0..RUNS {
        let mut lap = |phase: usize, from: Instant| times[phase].push(from.elapsed());
        PEAK.store(LIVE.load(Ordering::Relaxed), Ordering::Relaxed);
        let start = LIVE.load(Ordering::Relaxed);

        let t = Instant::now();
        let doc = TreeBuilder::build(Tokenizer::new(html).tokenize());
        lap(0, t);

        let sheets = [&default_stylesheet(), &Stylesheet::parse(css)];
        let (before, count) = (LIVE.load(Ordering::Relaxed), ALLOCS.load(Ordering::Relaxed));
        let t = Instant::now();
        let styles = style_tree(&doc, &sheets, &[], &CascadeContext::default());
        lap(1, t);
        let styled = LIVE.load(Ordering::Relaxed) - before;
        allocs.0 = ALLOCS.load(Ordering::Relaxed) - count;

        let (before, count) = (LIVE.load(Ordering::Relaxed), ALLOCS.load(Ordering::Relaxed));
        let t = Instant::now();
        let layout = build_layout_tree(
            &doc,
            &styles,
            &SimpleTextMeasurer,
            W as f32,
            H as f32,
            None,
            &HashMap::new(),
        );
        lap(2, t);
        let laid_out = LIVE.load(Ordering::Relaxed) - before;
        allocs.1 = ALLOCS.load(Ordering::Relaxed) - count;
        let peak = PEAK.load(Ordering::Relaxed) - start;
        heap = (mib(styled), mib(laid_out), mib(peak));

        let count = ALLOCS.load(Ordering::Relaxed);
        let t = Instant::now();
        paint_page(&layout, &mut NullBackend::new(W, H), viewport(0.0), &links).unwrap();
        lap(3, t);
        allocs.2 = ALLOCS.load(Ordering::Relaxed) - count;

        let mut backend = Ue5Backend::new(W, H);
        for scroll in [0.0, 333.0, 2000.0] {
            backend.clear(Color::rgb(255, 255, 255)).unwrap();
            let t = Instant::now();
            paint_page(&layout, &mut backend, viewport(scroll), &links).unwrap();
            if scroll == 0.0 {
                lap(4, t);
            }
            if run == 0 {
                hash.write(backend.buffer());
            }
        }
    }
    print!("{name:<9}");
    for (phase, samples) in ["parse", "style", "layout", "record", "draw"]
        .iter()
        .zip(&mut times)
    {
        let (p50, p95) = percentiles(samples);
        print!(" {phase} {p50:>6.0}/{p95:<6.0}");
    }
    println!(
        " styles {:.2} layout {:.2} peak {:.2} MiB  allocs {}/{}/{}  {:016x}",
        heap.0,
        heap.1,
        heap.2,
        allocs.0,
        allocs.1,
        allocs.2,
        hash.finish()
    );
}

/// Scripts of the `script_*` rows: each fills or changes a list of 2000
/// items the way a page would, once per call of `go` (`none`: a page
/// without scripts, `empty`: only the start of the engine).
#[cfg(feature = "javascript")]
const SCRIPTS: [(&str, &str); 7] = [
    ("none", ""),
    ("empty", ""),
    (
        "create",
        "function go(){list.textContent='';for(var i=0;i<2000;i++){\
         var d=document.createElement('li');d.className='row';d.textContent='Item '+i;\
         list.appendChild(d);}}",
    ),
    (
        "innerhtml",
        "function go(){var h='';for(var i=0;i<2000;i++)h+='<li class=row>Entry '+i+'</li>';\
         list.innerHTML=h;}",
    ),
    (
        "query",
        "function go(){for(var i=0;i<20;i++){document.querySelectorAll('li.row').length;\
         document.getElementById('list').children.length;}}",
    ),
    (
        "classes",
        "function go(){var r=document.querySelectorAll('.row');\
         for(var i=0;i<r.length;i++){r[i].classList.toggle('on');\
         r[i].style.color=i%2?'red':'blue';}}",
    ),
    (
        "one_text",
        "function go(){list.children[7].textContent='x'+(n++);}",
    ),
];

/// Load a page that runs each of [`SCRIPTS`], then time the script and the
/// tick that styles and lays out what it changed.
#[cfg(feature = "javascript")]
fn measure_scripts(wanted: impl Fn(&str) -> bool) {
    use oasis_browser::{BrowserConfig, BrowserWidget};
    let vfs = oasis_vfs::MemoryVfs::new();
    let rows: String = (0..2000)
        .map(|i| format!("<li class=row>Item {i}</li>"))
        .collect();
    for (name, script) in SCRIPTS {
        if !wanted(&format!("script_{name}")) {
            continue;
        }
        let idle = matches!(name, "none" | "empty");
        let list = if idle { "" } else { rows.as_str() };
        let html = if name == "none" {
            String::from("<p>A page without scripts")
        } else {
            format!(
                "<style>.on{{color:green}}#b{{position:fixed;top:0;left:0;width:800px;\
             height:300px}}</style><button id=b onclick='go()'>go</button>\
             <ul id=list>{list}</ul><script>var n=0,list=document.getElementById('list');\
             {script}</script>"
            )
        };
        let (mut loads, mut runs, mut ticks) = (Vec::new(), Vec::new(), Vec::new());
        let mut backend = NullBackend::new(W, H);
        for _ in 0..RUNS / 4 {
            let mut browser = BrowserWidget::new(BrowserConfig::default());
            browser.set_window(0, 0, W, H);
            let t = Instant::now();
            browser.load_html(&html, "vfs://sites/bench.html");
            loads.push(t.elapsed());
            browser.tick(&vfs);
            browser.paint(&mut backend).unwrap();
            if idle {
                continue;
            }
            let t = Instant::now();
            browser.handle_click(400, 250, &vfs);
            runs.push(t.elapsed());
            let t = Instant::now();
            browser.tick(&vfs);
            browser.paint(&mut backend).unwrap();
            ticks.push(t.elapsed());
        }
        let (load, _) = percentiles(&mut loads);
        print!("script_{name:<10} load {load:>7.0}");
        if !runs.is_empty() {
            let (run, _) = percentiles(&mut runs);
            let (tick, _) = percentiles(&mut ticks);
            print!(" run {run:>7.0} tick + paint {tick:>7.0}");
        }
        println!();
    }
}

fn main() {
    let filter = std::env::args().skip(1).find(|a| !a.starts_with('-'));
    println!("median/p95 us; heap kept and at its peak; allocations of style/layout/record");
    for (name, html) in [
        ("article", article(100)),
        ("boxes", boxes(500)),
        ("cards", cards(200)),
    ] {
        if filter.as_ref().is_none_or(|f| name.contains(f.as_str())) {
            measure(name, &html);
        }
    }
    #[cfg(feature = "javascript")]
    measure_scripts(|name| filter.as_ref().is_none_or(|f| name.contains(f.as_str())));
}
