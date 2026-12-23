//! Pages rendered to pixels with the software backend: what a cached
//! display list shows after scrolling, sticky boxes, CSS transforms.

use oasis_backend_ue5::Ue5Backend;
use oasis_types::backend::{Color, SdiCore};
use oasis_types::input::InputEvent;
use oasis_vfs::MemoryVfs;

use super::*;
use crate::html::dom::NodeId;
use crate::layout::box_model::Rect;
use crate::paint::display_list::DisplayItem;

mod generated;
mod links;
mod offscreen;
mod painting;
mod positioned;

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
        (
            "transforms",
            format!("{TRANSFORM_PAGE}<p style='height:2000px'>"),
        ),
        ("fixed", positioned::FIXED_PAGE.to_string()),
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
                        .map(|r| (r.x.round() as i32, r.y.round() as i32))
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
    assert_eq!(s.at(left, 12), [0, 102, 204]);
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

/// The repaint after a hover takes the styles into the existing layout
/// boxes. That must look like laying the page out again: a word used to
/// take the colour of the outermost inline element around it, and the
/// text of a floated link its background and opacity once more.
#[test]
fn hover_repaint_matches_a_fresh_layout() {
    let pages = [
        // Words of an inner element, generated content.
        "<style>a:hover{outline:1px solid #123} .r{color:#c00} a::before{content:'>';\
         color:#00c}</style><a href=x>LINK</a><p><a href=y>foo <b class=r>BAR</b></a></p>\
         <p><span>q <i class=r>w</i></span></p>",
        // An item of a flex container is a box around the link.
        "<style>nav{display:flex} nav a{background:#ddd;padding:4px} a:hover{background:#0a0}\
         </style><nav><a href=x>LINK</a><a href=y>two</a></nav>",
        "<style>a{float:left;background:rgba(9,9,9,.5);opacity:.5} a:hover{color:red}</style>\
         <a href=x>LINK</a><a href=y>LINK</a>",
        "<style>a{display:inline-block;background:rgba(9,9,9,.5)} a:hover{background:red}\
         </style><a href=x>LINK</a>",
        // What the boxes do not take over on their own.
        "<style>a{display:block} a:hover{background:linear-gradient(red,blue)}</style>\
         <a href=x>LINK</a>",
        "<style>a::before{content:'>';color:#00c} a:hover::before{color:#c00}</style>\
         <a href=x>LINK</a>",
        "<style>a:hover{text-shadow:1px 1px 0 red}</style><a href=x>LINK</a>",
        "<style>a:hover b{color:red}</style><a href=x>LINK <b>kid</b></a>",
        "<style>a:hover{color:red}</style><a href=x>LINK \
         <svg width=20 height=20 fill=currentColor><rect width=20 height=20 /></svg></a>",
    ];
    for page in pages {
        let mut s = screen(&format!("<style>body{{margin:0}}</style>{page}"));
        let before = s.backend.buffer().to_vec();
        let link = s.browser.link_map[0].rect;
        s.hover(link.x as i32 + 3, (link.y + link.height / 2.0) as i32 - 28);
        let repainted = s.backend.buffer().to_vec();
        assert!(before != repainted, "nothing hovered: {page}");
        s.browser.layout_dirty = true;
        s.paint();
        assert!(repainted == s.backend.buffer(), "{page}");
    }
}

const TRANSFORM_PAGE: &str = "<style>body{margin:0;font-size:16px} div{position:absolute}\
    .r{left:100px;top:40px;width:72px;height:32px;border:4px solid #f00;background:#0f0;\
    outline:2px solid #00f;transform:rotate(90deg)}\
    .t{left:20px;top:150px;width:100px;height:32px}\
    .u{left:140px;top:150px;transform:rotate(180deg)}\
    .c{left:200px;top:20px;width:40px;height:40px;overflow:hidden;transform:rotate(45deg)}\
    .c div{left:-40px;width:200px;height:200px;background:#0ff}\
    .o{left:20px;top:20px;width:60px;height:10px;transform-origin:0 0;transform:rotate(90deg)}\
    .m{left:50%;top:186px;width:40px;height:10px;background:#00f;transform:translate(-50%,0)}\
    </style><div class=r></div><div class=t>Fig. 1</div><div class='t u'>Fig. 1</div>\
    <div class=c><div></div></div><div class=o><a id=l href=x style='display:block'>go</a></div>\
    <div class=m></div>";

/// Borders, outlines, clips and text used to stay upright, and before
/// that no `transform` of a stylesheet had any effect at all.
#[test]
fn everything_in_a_transformed_box_is_transformed() {
    let s = screen(TRANSFORM_PAGE);
    const WHITE: [u8; 3] = [255; 3];
    // The 80x40 box around (140, 60) stands on end: x 120..160, y 20..100.
    for (y, color) in [
        (17, WHITE),
        (19, BLUE),
        (22, RED),
        (30, GREEN),
        (98, RED),
        (101, BLUE),
    ] {
        assert_eq!(s.at(140, y), color, "y = {y}");
    }
    for (x, color) in [
        (117, WHITE),
        (118, BLUE),
        (122, RED),
        (130, GREEN),
        (158, RED),
    ] {
        assert_eq!(s.at(x, 60), color, "x = {x}");
    }
    // Text upside down is the same pixels in reverse.
    let ink = |x: u32, y: u32| s.at(x, y) != WHITE;
    let mut dark = 0;
    for y in 0..32 {
        for x in 0..100 {
            let up = ink(20 + x, 150 + y);
            assert_eq!(up, ink(239 - x, 181 - y), "at {x}, {y}");
            dark += u32::from(up);
        }
    }
    assert!(dark > 200, "only {dark} pixels of text");
    // A clip turned by 45 degrees shows a diamond.
    assert_eq!(s.at(220, 40), CYAN);
    assert_eq!((s.at(220, 14), s.at(220, 66)), (CYAN, CYAN));
    assert_eq!((s.at(202, 22), s.at(238, 58)), (WHITE, WHITE));
    // Percentages of a translation are the element's own size.
    let blue = |x| s.at(x, 190) == BLUE;
    assert_eq!([129, 130, 169, 170].map(blue), [false, true, true, false]);
}

#[test]
fn transformed_boxes_are_hit_where_they_show() {
    let s = screen(TRANSFORM_PAGE);
    let node = s
        .browser
        .document
        .as_ref()
        .and_then(|d| d.get_element_by_id("l"));
    let bar = s.browser.config.url_bar_height as f32;
    // Turned around its top left corner: x 0..20, y 20..80.
    let at = |x: i32, y: i32| s.browser.node_at(x, y + bar as i32);
    let link = node.expect("link");
    let is_link = |n: Option<NodeId>| {
        let doc = s.browser.document.as_ref().expect("document");
        n.is_some_and(|n| n == link || doc.nodes[n].parent == Some(link))
    };
    assert!(is_link(at(15, 30)), "{:?}", at(15, 30));
    assert!(!is_link(at(50, 25)));
    let region = &s.browser.link_map[0].rect;
    assert!(
        region.x < 20.5 && region.x + region.width < 21.0,
        "{region:?}"
    );
    assert!((region.y - bar - 20.0).abs() < 1.0, "{region:?}");
}

/// Text carries a copy of its element's style, but only the element draws
/// its outline and applies its opacity.
#[test]
fn text_does_not_repeat_the_effects_of_its_box() {
    let s = screen(
        "<style>body{margin:0}</style><p style='margin:0;opacity:.5;outline:1px solid red;\
         background:#00f;color:#000'>two words</p>",
    );
    let items = s.browser.display_list.items();
    let count = |f: fn(&DisplayItem) -> bool| items.iter().filter(|i| f(i)).count();
    assert_eq!(count(|i| matches!(i, DisplayItem::BorderEdge { .. })), 4);
    assert_eq!(count(|i| matches!(i, DisplayItem::PushLayer { .. })), 1);
    assert_eq!(count(|i| matches!(i, DisplayItem::FillRect { .. })), 1);
}

/// `filter` values reach the per-pixel filters now that stylesheets keep
/// their arguments.
#[test]
fn filters_of_a_stylesheet_are_applied() {
    let mut s = screen(
        "<style>body{margin:0} p{margin:0;height:40px;background:#f00}</style>\
         <p style='filter:invert(1)'></p>\
         <p style='clip-path:inset(0 100px 0 0)'></p>",
    );
    s.paint();
    assert_eq!(s.at(100, 20), CYAN);
    assert_eq!((s.at(100, 60), s.at(250, 60)), (RED, [255; 3]));
}

/// A blur fades out past the edges of the box, to transparent and not to
/// black, and stops at no edge of the view.
#[test]
fn blur_spreads_past_the_box() {
    let s = screen(
        "<style>body{margin:0} p{margin:0;height:40px;background:#f00}</style>\
         <p style='margin:-100px 100px 0;height:200px;filter:blur(8px)'></p>",
    );
    let (inside, edge, near, far) = (s.at(150, 0), s.at(100, 50), s.at(92, 50), s.at(70, 50));
    assert_eq!((inside, far), (RED, [255; 3]));
    let red = |c: [u8; 3]| c[0] >= 253 && c[1].abs_diff(c[2]) <= 2;
    assert!(red(edge) && red(near), "{edge:?} {near:?}");
    assert!((100..160).contains(&edge[1]), "{edge:?}");
    assert!(near[1] > edge[1] && near[1] < 250, "{near:?}");
}

/// The background of `<html>`, or else of `<body>`, covers the canvas:
/// around the body's margins and below a short page.
#[test]
fn page_background_covers_the_canvas() {
    const WHITE: [u8; 3] = [255; 3];
    let ends = |s: &Screen| [s.at(1, 1), s.at(20, 12), s.at(W - 1, 200)];
    let page = |css: &str| screen(&format!("<html><style>{css}</style><body><p>hi</p>"));
    assert_eq!(ends(&page("body{background-color:#00f}")), [BLUE; 3]);
    assert_eq!(ends(&page("html{background:#0f0}")), [GREEN; 3]);
    // The body keeps its own when `<html>` has one.
    let both = page("html{background:#0f0} body{background:#00f;margin:8px;height:50px}");
    assert_eq!(ends(&both), [GREEN, BLUE, GREEN]);
    assert_eq!(ends(&page("p{color:#000}")), [WHITE; 3]);
    // A translucent one is painted once, whatever the body's own opacity.
    let s = page("body{background:rgba(0,0,255,.5);opacity:.5;height:100px}");
    assert_eq!(ends(&s)[1], ends(&s)[0]);
    assert!(s.at(1, 1)[0].abs_diff(127) < 3, "{:?}", s.at(1, 1));
}

#[test]
fn page_background_holds_while_scrolling() {
    let html = "<style>body{background:#00f;margin:8px}</style><div style='height:1500px'>";
    let mut s = screen(html);
    for y in [40, 130, 700, 640, 1300, 0] {
        s.scroll_to(y);
        assert_eq!(
            [s.at(1, 1), s.at(1, 200), s.at(100, 100)],
            [BLUE; 3],
            "at {y}"
        );
    }
}

/// A gradient spans the page and repeats below it, unless told not to.
#[test]
fn page_gradient_is_sized_by_the_html_element() {
    let page = |rest: &str| {
        screen(&format!(
            "<style>body{{margin:0;height:80px;background-image:linear-gradient(#f00,#00f);\
             {rest}}}</style>"
        ))
    };
    let s = page("");
    assert_eq!(s.at(5, 0), s.at(5, 80));
    assert!(s.at(5, 2)[0] > 200 && s.at(5, 77)[2] > 200);
    let s = page("background-repeat:no-repeat;background-color:#0f0");
    assert!(s.at(5, 77)[2] > 200);
    assert_eq!(s.at(5, 81), GREEN);
    // One gradient over the window when `<html>` fills it.
    let s = screen(
        "<style>html{height:100%} body{margin:0;background:linear-gradient(#f00,#00f)}</style>x",
    );
    assert!(s.at(5, 1)[0] > 240 && s.at(5, 100)[0] < 200);
}

/// An inline box over several lines is one box, cut in pieces: only its
/// ends are round.
#[test]
fn pieces_of_an_inline_box_are_square_where_it_is_cut() {
    let s = screen(
        "<style>body{margin:0;line-height:30px;width:100px}\
         span{background:#ff0000;border-radius:9px;padding:2px 0}</style>\
         <span id=a>aaaaaaaaaa bbbbbbbbbb</span>",
    );
    let root = s.browser.layout_root.as_ref().unwrap();
    let mut pieces = Vec::new();
    let mut stack = vec![root];
    while let Some(b) = stack.pop() {
        if b.style.background_color.r == 255 && b.style.background_color.g == 0 && b.text.is_none()
        {
            pieces.push(b.dimensions.border_box());
        }
        stack.extend(&b.children);
    }
    pieces.sort_by(|a, b| a.y.total_cmp(&b.y));
    assert_eq!(pieces.len(), 2);
    let corners = |r: &Rect| {
        let y = r.y.ceil() as u32;
        [r.x as u32, (r.x + r.width) as u32 - 1].map(|x| s.at(x, y) == [255, 0, 0])
    };
    assert_eq!(
        corners(&pieces[0]),
        [false, true],
        "the end of the line is cut"
    );
    assert_eq!(
        corners(&pieces[1]),
        [true, false],
        "and goes on in the next"
    );
}

/// Collapsed borders of a cell, not those of its style, tell what they
/// cover of its background.
#[test]
fn a_dashed_collapsed_border_shows_the_background_of_the_cell() {
    let s = screen(
        "<style>body{margin:0}table{border-collapse:collapse;border:6px dashed #0000ff}\
         td{border:2px solid #0000ff;background:#ffff00;width:80px;height:40px}</style>\
         <table><tr><td id=c>x</table>",
    );
    let r = s.border("c");
    let y = r.y as u32 + 1;
    let seen: Vec<_> = (0..r.width as u32)
        .map(|x| s.at(r.x as u32 + x, y))
        .collect();
    assert!(
        seen.contains(&[0, 0, 255]) && seen.contains(&[255, 255, 0]),
        "{seen:?}"
    );
}

/// On the PSP the bar at the bottom is 10 px high.
#[test]
fn the_status_text_fits_a_small_bar() {
    let mut s = screen("<p>x</p>");
    s.browser.config.status_bar_height = 10;
    s.browser.set_window(0, 0, W, 100);
    let mut backend = oasis_test_backend::RecordingBackend::new(W, H);
    s.browser.paint(&mut backend).expect("paint");
    let ready = backend.commands().iter().find_map(|c| match c {
        oasis_test_backend::DrawCommand::DrawText {
            text, y, font_size, ..
        } if text == "Ready" => Some((*y, i32::from(*font_size))),
        _ => None,
    });
    let (y, size) = ready.expect("status text");
    assert!(y >= 90 && y + size <= 100, "{y} + {size}");
}
