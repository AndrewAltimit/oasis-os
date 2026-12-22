//! Pages rendered to pixels with the software backend: what a cached
//! display list shows after scrolling, sticky boxes, CSS transforms.

use oasis_backend_ue5::Ue5Backend;
use oasis_types::backend::{Color, SdiCore};
use oasis_types::input::InputEvent;
use oasis_vfs::MemoryVfs;

use super::*;
use crate::layout::box_model::Rect;

const W: u32 = 300;
const H: u32 = 260;

struct Screen {
    browser: BrowserWidget,
    backend: Ue5Backend,
    vfs: MemoryVfs,
}

fn screen(html: &str) -> Screen {
    let mut config = BrowserConfig::default();
    config.features.home_url = "vfs://none".to_string();
    let mut browser = BrowserWidget::new(config);
    browser.set_window(0, 0, W, H);
    browser.load_html(html, "vfs://pixels");
    let mut s = Screen {
        browser,
        backend: Ue5Backend::new(W, H),
        vfs: MemoryVfs::new(),
    };
    s.paint();
    s
}

impl Screen {
    fn paint(&mut self) {
        self.backend.clear(Color::rgb(255, 0, 255)).expect("clear");
        self.browser.paint(&mut self.backend).expect("paint");
    }

    fn scroll_to(&mut self, y: i32) {
        self.browser.scroll.scroll_to(y);
        self.paint();
    }

    /// The pixel at `(x, y)` of the content viewport.
    fn at(&self, x: u32, y: u32) -> [u8; 3] {
        let y = y + self.browser.config.url_bar_height;
        let i = ((y * W + x) * 4) as usize;
        let p = &self.backend.buffer()[i..i + 3];
        [p[0], p[1], p[2]]
    }

    /// Border box of `#id` in the page.
    fn border(&self, id: &str) -> Rect {
        let doc = self.browser.document.as_ref().expect("document");
        let root = self.browser.layout_root.as_ref().expect("laid out");
        doc.get_element_by_id(id)
            .and_then(|node| BrowserWidget::find_node_rect(root, node))
            .unwrap_or_else(|| panic!("no box for #{id}"))
    }

    fn hover(&mut self, x: i32, y: i32) {
        let y = y + self.browser.config.url_bar_height as i32;
        let hover = InputEvent::CursorMove { x, y };
        self.browser.handle_input(&hover, &self.vfs);
        self.paint();
    }

    fn click(&mut self, x: i32, y: i32) {
        let y = y + self.browser.config.url_bar_height as i32;
        let click = InputEvent::PointerClick { x, y };
        self.browser.handle_input(&click, &self.vfs);
    }
}

const STICKY_PAGE: &str = "<style>body{margin:0} .h{position:sticky;top:0;height:20px;\
    background:#00f;color:#fff} .f{height:100px;background:#0f0}</style>\
    <div><div class=h>one <a href=a>link</a></div><div class=f>text</div></div>\
    <div><div class=h style='top:10px;background:#f00'>two</div><div class=f></div></div>\
    <div id=s style='height:60px;overflow:auto;background:#ff0'>\
    <div class=h>in</div><div class=f></div><div class=h style='background:#0ff'></div>\
    <div class=f></div></div>\
    <table id=t style='border-spacing:0;width:200px'>\
    <tr><th id=th style='position:sticky;top:0;background:#888;height:20px'>head</th></tr>\
    <tr><td class=f>1</td></tr><tr><td class=f>2</td></tr></table>\
    <div><div class=f></div><div class=h style='top:auto;bottom:0;background:#f0f'>foot</div>\
    </div><p>some</p><p>text</p><div style='height:900px'>end</div>";

const BLUE: [u8; 3] = [0, 0, 255];
const RED: [u8; 3] = [255, 0, 0];
const GREEN: [u8; 3] = [0, 255, 0];
const CYAN: [u8; 3] = [0, 255, 255];
const GRAY: [u8; 3] = [0x88; 3];

#[test]
fn sticky_header_stops_at_the_end_of_its_containing_block() {
    let mut s = screen(STICKY_PAGE);
    assert_eq!((s.at(200, 5), s.at(200, 30)), (BLUE, GREEN));
    s.scroll_to(50);
    assert_eq!((s.at(200, 5), s.at(200, 25)), (BLUE, GREEN), "pinned");
    // Its block ends 10 px down: the header leaves with it.
    s.scroll_to(110);
    assert_eq!((s.at(200, 5), s.at(200, 9)), (BLUE, BLUE));
    assert_eq!((s.at(200, 11), s.at(200, 35)), (RED, GREEN));
    // The next header keeps its own distance from the top.
    s.scroll_to(150);
    assert_eq!(
        (s.at(200, 9), s.at(200, 11), s.at(200, 31)),
        (GREEN, RED, GREEN)
    );
}

#[test]
fn sticky_bottom_shows_before_its_place_is_reached() {
    // The footer's block starts at 520, its place is at 620.
    let mut s = screen(STICKY_PAGE);
    let content_h = s.browser.config.content_height(H);
    s.scroll_to(620 - content_h as i32);
    let magenta = [255, 0, 255];
    assert_eq!(s.at(200, content_h - 5), magenta);
    assert_eq!(s.at(200, content_h - 25), GREEN);
    // Its block has not been reached yet: it does not leave it.
    s.scroll_to(530 - content_h as i32);
    assert_ne!(s.at(200, content_h - 15), magenta);
}

/// A header cell sticks inside the table, over the rows below it.
#[test]
fn sticky_header_cell_covers_the_rows() {
    let mut s = screen(STICKY_PAGE);
    let (table, cell) = (s.border("t"), s.border("th"));
    s.scroll_to(430);
    assert!(table.y < 400.0 && cell.height > 20.0);
    assert_eq!((s.at(150, 5), s.at(150, 30)), (GRAY, GREEN));
    let end = (table.y + table.height) as i32;
    s.scroll_to(end - 8);
    assert_eq!((s.at(150, 5), s.at(150, 15)), (GRAY, GREEN));
}

/// Inside a scroll container a box sticks to that container's edges and
/// does not follow the page.
#[test]
fn sticky_in_a_nested_scroll_container() {
    // The container spans 240..300, its second header is 120 px down.
    let mut s = screen(STICKY_PAGE);
    s.scroll_to(200);
    assert_eq!((s.at(200, 45), s.at(200, 65)), (BLUE, GREEN));
    let node = s
        .browser
        .document
        .as_ref()
        .and_then(|d| d.get_element_by_id("s"));
    let node = node.expect("#s");
    let mut scrolled = |to: f32| {
        s.browser.nested_scroll_offsets.insert(node, (0.0, to));
        s.browser.layout_dirty = true;
        s.paint();
        (s.at(200, 45), s.at(200, 55), s.at(200, 65))
    };
    assert_eq!(scrolled(50.0), (BLUE, BLUE, GREEN));
    assert_eq!(
        scrolled(110.0),
        (BLUE, CYAN, CYAN),
        "the next one covers it"
    );
    assert_eq!(scrolled(160.0), (CYAN, CYAN, GREEN));
    // Scrolled off the page, the container takes its headers with it.
    s.scroll_to(260);
    assert_eq!(s.at(200, 5), GREEN);
}

/// A cached display list, replayed after scrolling, shows exactly what a
/// newly recorded one does: sticky shifts, and content above as well as
/// below the recorded viewport.
#[test]
fn scrolled_replay_matches_a_fresh_recording() {
    let fixture = |name: &str| {
        let path = format!("{}/tests/fixtures/{name}", env!("CARGO_MANIFEST_DIR"));
        std::fs::read_to_string(path).expect("fixture")
    };
    for (name, html) in [
        ("sticky", STICKY_PAGE.to_string()),
        ("article", fixture("wikipedia_article.html")),
    ] {
        for from in [0, 90, 230, 420, 640] {
            for delta in [-200, -120, -30, 40, 110, 200] {
                let to = from + delta;
                if to < 0 {
                    continue;
                }
                let mut cached = screen(&html);
                cached.browser.scroll.scroll_to(from);
                cached.browser.full_repaint_needed = true;
                cached.paint();
                cached.scroll_to(to);
                let mut fresh = screen(&html);
                fresh.browser.scroll.scroll_to(to);
                fresh.browser.full_repaint_needed = true;
                fresh.paint();
                let differ = cached
                    .backend
                    .buffer()
                    .chunks(4)
                    .zip(fresh.backend.buffer().chunks(4))
                    .position(|(a, b)| a != b);
                assert!(
                    differ.is_none(),
                    "{name} scrolled {from} -> {to}: first difference at {:?}",
                    differ.map(|i| (i as u32 % W, i as u32 / W)),
                );
                let links = |s: &Screen| -> Vec<(i32, i32)> {
                    let visible = |r: &Rect| r.y + r.height > 28.0 && r.y < H as f32;
                    let rects = s.browser.link_map.iter().map(|l| l.rect);
                    rects
                        .filter(visible)
                        .map(|r| (r.x as i32, r.y as i32))
                        .collect()
                };
                assert_eq!(links(&cached), links(&fresh), "{name} {from} -> {to}");
            }
        }
    }
}

/// Clicks find sticky boxes where they stick and scrolled content where
/// it is scrolled to.
#[test]
fn clicks_follow_sticky_boxes_and_nested_scrolling() {
    let mut s = screen(
        "<style>body{margin:0}</style>\
         <div style='position:sticky;top:0;height:30px'><input id=q style='margin:6px'></div>\
         <div id=s style='height:50px;overflow:auto'><div style='height:100px'></div>\
         <input id=r><div style='height:100px'></div></div>\
         <div style='height:2000px'></div>",
    );
    s.scroll_to(40);
    s.click(20, 8);
    let id_of = |s: &Screen, id: &str| {
        let doc = s.browser.document.as_ref().expect("document");
        doc.get_element_by_id(id)
    };
    assert!(s.browser.focused_node.is_some());
    assert_eq!(s.browser.focused_node, id_of(&s, "q"));
    // The focus ring (2 px around the input) is there too.
    s.paint();
    let left = s.border("q").x as u32 - 1;
    assert_eq!(s.at(left, 12), [0, 120, 212]);
    s.scroll_to(0);
    let scroller = id_of(&s, "s").expect("#s");
    s.browser
        .nested_scroll_offsets
        .insert(scroller, (0.0, 90.0));
    s.click(20, 48);
    assert_eq!(s.browser.focused_node, id_of(&s, "r"));
}
/// Hovering a link used to redraw the page without anything around it,
/// and in the old colours.
#[test]
fn hover_repaints_the_page_in_the_new_colours() {
    let mut s = screen(
        "<style>body{margin:0} p{height:40px;margin:0} a{display:block;height:40px} \
         p{background:#0f0} a{background:#00f} a:hover{background:#f00}\
         .t{outline:0 solid;border:4px solid #0f0} .t:hover{border-color:#0ff}</style>\
         <p>x</p><a href=1>y</a><p>z</p><a class=t href=2>w</a>",
    );
    let shown = |s: &Screen| [10, 50, 100, 122].map(|y| s.at(200, y));
    assert_eq!(shown(&s), [GREEN, BLUE, GREEN, GREEN]);
    s.hover(200, 50);
    assert_eq!(shown(&s), [GREEN, RED, GREEN, GREEN]);
    std::thread::sleep(std::time::Duration::from_millis(60));
    s.hover(200, 130);
    assert_eq!(shown(&s), [GREEN, BLUE, GREEN, CYAN]);
}
