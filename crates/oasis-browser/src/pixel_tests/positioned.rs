//! Fixed boxes, the containing blocks of absolute ones, and stacking.

use super::*;

const YELLOW: [u8; 3] = [255, 255, 0];
const WHITE: [u8; 3] = [255; 3];

pub(super) const FIXED_PAGE: &str = "<style>body{margin:0} .f{position:fixed}</style>\
    <div style='width:150px;overflow:hidden'>\
    <div class=f id=bar style='top:0;left:0;right:0;height:20px;background:#00f'>\
    <a href=home><img width=20 height=16></a></div>\
    <div class=f id=foot style='bottom:0;left:0;width:50%;height:10px;background:#f00'></div>\
    <div style='height:700px;background:#0f0'></div></div>\
    <div id=s style='height:60px;overflow:auto;background:#ff0'>\
    <div class=f id=in style='right:10px;top:40px;width:20px;height:20px;background:#0ff'></div>\
    <div style='height:200px'></div></div>\
    <div style='transform:translate(0,5px);background:#888;height:60px'>\
    <div class=f id=held style='left:10px;top:10px;width:20px;height:20px;background:#00f'></div>\
    </div><div style='height:900px'></div>";

impl Screen {
    /// `id` of the element at a point of the content viewport.
    fn id_at(&self, x: i32, y: i32) -> &str {
        let y = y + self.browser.config.url_bar_height as i32;
        let doc = self.browser.document.as_ref().expect("document");
        let node = self.browser.node_at(x, y);
        let id = node.and_then(|n| match &doc.get(n).kind {
            crate::html::dom::NodeKind::Element(e) => e.get_attribute("id"),
            _ => None,
        });
        id.unwrap_or("")
    }
}

/// Fixed boxes hold their place in the window, out of the clips and
/// scrolling of the boxes around them; for painting, clicks and links.
#[test]
fn fixed_boxes_stay_in_the_viewport() {
    let mut s = screen(FIXED_PAGE);
    let bottom = s.browser.config.content_height(H) as i32 - 5;
    let node = |s: &Screen, id: &str| {
        let doc = s.browser.document.as_ref().expect("document");
        doc.get_element_by_id(id).expect("element")
    };
    let bar = Rect::new(0.0, 0.0, W as f32, 20.0);
    assert_eq!(s.border("bar"), bar, "sized by the viewport");
    for scroll in [0, 60, 400, 690, 900] {
        s.scroll_to(scroll);
        for nested in [0.0, 50.0] {
            let scroller = node(&s, "s");
            s.browser
                .nested_scroll_offsets
                .insert(scroller, (0.0, nested));
            s.browser.full_repaint_needed = true;
            s.paint();
            for (x, y, id, color) in [
                (250, 10, "bar", BLUE),
                (140, bottom, "foot", RED),
                (280, 50, "in", CYAN),
            ] {
                assert_eq!(s.at(x as u32, y as u32), color, "#{id} at {scroll}");
                assert_eq!(s.id_at(x, y), id, "at {scroll}");
            }
            assert_ne!(s.at(160, bottom as u32), RED);
            let bar_height = s.browser.config.url_bar_height as i32;
            let link = s
                .browser
                .link_at(5, 5 + bar_height)
                .map(|l| l.1.to_string());
            assert_eq!(link.as_deref(), Some("home"));
            let region = s.browser.link_map[0].rect;
            assert_eq!((region.y as i32, region.height as i32), (bar_height, 16));
        }
    }
}

/// A transformed ancestor is the containing block instead.
#[test]
fn fixed_boxes_in_a_transformed_box_scroll_with_it() {
    let mut s = screen(FIXED_PAGE);
    for scroll in [600, 700] {
        s.scroll_to(scroll);
        let top = 760 + 5 + 10 - scroll;
        assert_eq!(s.at(15, top as u32 + 2), BLUE);
        assert_eq!(s.at(15, top as u32 - 2), GRAY);
        assert_eq!((s.id_at(15, top + 2), s.id_at(15, top + 22)), ("held", ""));
    }
}

/// A scale starting on hover makes the box a containing block, and the
/// fixed box in it move.
#[test]
fn a_transform_on_hover_moves_fixed_boxes() {
    let mut s = screen(
        "<style>body{margin:0} a{display:block;margin-top:50px;height:40px;background:#0f0}\
         a:hover{transform:scale(1)} i{position:fixed;top:0;left:0;width:20px;height:20px;\
         background:#00f}</style><a href=x><i></i></a>",
    );
    assert_eq!((s.at(5, 5), s.at(5, 55)), (BLUE, GREEN));
    s.hover(100, 70);
    assert_eq!((s.at(5, 5), s.at(5, 55)), (WHITE, BLUE));
}

/// `auto` sizes stretch between two insets, percentages are of the
/// containing block and not of the parent, `auto` margins centre.
#[test]
fn absolute_boxes_are_sized_by_their_containing_block() {
    let s = screen(
        "<style>body{margin:0} b{position:absolute}</style>\
         <div style='position:relative;width:200px;height:100px;padding:10px'>\
         <div style='width:50px'><b id=all style='inset:10px 20px 30px 40px;padding:5px'></b>\
         <b id=pct style='width:50%;height:25%;right:0'></b>\
         <b id=mid style='inset:0;margin:auto;width:40px;height:20px'></b>\
         <b id=fit style='left:10px'>some more words</b></div></div>",
    );
    assert_eq!(s.border("all"), Rect::new(40.0, 10.0, 160.0, 80.0));
    assert_eq!(s.border("pct"), Rect::new(110.0, 10.0, 110.0, 30.0));
    assert_eq!(s.border("mid"), Rect::new(90.0, 50.0, 40.0, 20.0));
    assert!(s.border("fit").width > 80.0, "one line");
}

/// An absolutely positioned inline element is one box, which starts where
/// it would have been in the line, at the top of it (CSS 2.1 §10.6.4),
/// and takes no room there.
#[test]
fn absolute_inline_elements_are_blocks() {
    let s = screen(
        "<style>body{margin:0}</style><p id=p style='margin:0'>text \
         <span id=a style='position:absolute;background:red'>two words</span>\
         <b id=b>after</b>",
    );
    let (a, b) = (s.border("a"), s.border("b"));
    assert!(a.x > 10.0 && a.width > 40.0, "{a:?}");
    assert_eq!((a.x, a.y), (b.x, s.border("p").y));
}

/// Generated boxes that are blocks show their text.
#[test]
fn positioned_generated_content_shows() {
    let s = screen(
        "<style>body{margin:0;color:#fff} a::before{content:'IIIIII';position:absolute;top:50px;\
         left:20px;color:#f00} b::after{content:'IIIIII';display:block;color:#00f}</style>\
         <a>x</a><b>y</b>",
    );
    let shows = |color, ys: std::ops::Range<u32>| {
        ys.into_iter().any(|y| (0..60).any(|x| s.at(x, y) == color))
    };
    assert!(shows(RED, 50..62));
    assert!(shows(BLUE, 0..30));
}

/// `z-index` sorts boxes in their stacking context, whatever is around
/// them there; what is topmost gets the click.
#[test]
fn z_index_counts_in_the_stacking_context() {
    let page = |context: &str| {
        format!(
            "<style>body{{margin:0}} div{{position:relative;height:40px}}</style>\
             <section style='{context}'><article>\
             <div id=five style='z-index:5;background:#f00;width:80px'></div></article></section>\
             <div id=one style='z-index:1;margin-top:-20px;background:#00f'></div>"
        )
    };
    let s = screen(&page(""));
    assert_eq!((s.at(10, 30), s.id_at(10, 30)), (RED, "five"));
    assert_eq!((s.at(100, 30), s.id_at(100, 30)), (BLUE, "one"));
    // Unless something in between is a stacking context.
    for context in [
        "opacity:.99",
        "transform:translate(0,0)",
        "isolation:isolate",
    ] {
        let s = screen(&page(context));
        assert_eq!((s.at(10, 30), s.id_at(10, 30)), (BLUE, "one"), "{context}");
    }
}

/// A negative `z-index` goes below the content of the context, and above
/// its background.
#[test]
fn negative_z_index_is_below_the_content() {
    let page = |context: &str| {
        format!(
            "<style>body{{margin:0}} b{{position:absolute;left:0;top:0;width:60px;height:60px;\
             background:#f00;z-index:-1}}</style><div style='{context};height:80px'>\
             <p style='margin:0;height:30px;background:#0f0'><i style='position:relative'>\
             <b id=neg></b></i></p></div>"
        )
    };
    let s = screen(&page("background:#ff0;position:relative;z-index:0"));
    assert_eq!(
        (s.at(50, 20), s.at(50, 50), s.at(50, 70)),
        (GREEN, RED, YELLOW)
    );
    assert_eq!((s.id_at(50, 20), s.id_at(50, 50)), ("", "neg"));
    let s = screen(&page("background:#ff0"));
    assert_eq!(
        (s.at(50, 20), s.at(50, 50)),
        (GREEN, YELLOW),
        "below that too"
    );
}

/// Positioned boxes painted by an outer stacking context keep the clips
/// and the scrolling of the boxes around them.
#[test]
fn deferred_boxes_are_clipped_and_scrolled() {
    let mut s = screen(
        "<style>body{margin:0} i{display:block;position:relative;height:30px;background:#f00}\
         </style><div id=s style='overflow:auto;height:50px;width:100px;background:#0f0'>\
         <i id=a></i><div style='height:30px'></div><i id=b style='background:#00f;width:200px'>\
         </i></div><p>",
    );
    assert_eq!(
        (s.at(50, 10), s.at(50, 40), s.at(50, 65)),
        (RED, GREEN, WHITE)
    );
    let doc = s.browser.document.as_ref().expect("document");
    let scroller = doc.get_element_by_id("s").expect("#s");
    s.browser
        .nested_scroll_offsets
        .insert(scroller, (0.0, 40.0));
    s.browser.full_repaint_needed = true;
    s.paint();
    assert_eq!((s.at(50, 10), s.at(50, 30)), (GREEN, BLUE));
    assert_eq!((s.at(150, 30), s.at(50, 52)), (WHITE, WHITE));
    assert_eq!((s.id_at(50, 30), s.id_at(150, 30)), ("b", ""));
}

/// `z-index` works on flex and grid items that are not positioned.
#[test]
fn z_index_works_on_flex_items() {
    let s = screen(
        "<style>body{margin:0} b{height:30px;width:60px}</style><div style='display:flex'>\
         <b id=up style='z-index:1;background:#f00'></b>\
         <b style='margin-left:-30px;background:#00f'></b></div>",
    );
    assert_eq!((s.at(45, 10), s.id_at(45, 10)), (RED, "up"));
    assert_eq!(s.at(75, 10), BLUE);
}

/// CSS 2.1 §11.1.1: a box clips and scrolls what it is the containing
/// block of, or that is in a box of which it is. A dropdown in a bar with
/// `overflow: hidden` was cut off.
#[test]
fn absolute_boxes_escape_overflow_inside_their_containing_block() {
    for overflow in ["hidden", "auto"] {
        let mut s = screen(&format!(
            "<style>body{{margin:0}} b{{position:absolute;width:40px;height:40px}}</style>\
             <div style='position:relative'>\
             <div id=o style='overflow:{overflow};height:20px;background:#00f'>\
             <b id=out style='left:10px;top:10px;background:#f00'></b>\
             <div style='position:relative;height:60px'>\
             <b style='left:100px;top:10px;background:#0f0'></b></div></div></div>"
        ));
        assert_eq!((s.at(20, 15), s.at(20, 45)), (RED, RED));
        assert_eq!((s.at(110, 15), s.at(110, 45)), (GREEN, WHITE));
        let id_of = |s: &Screen, id: &str| {
            let doc = s.browser.document.as_ref().expect("document");
            doc.get_element_by_id(id).expect("element")
        };
        let hit = |s: &Screen, x: f32, y: f32| {
            let view = crate::layout::sticky::ScrollView {
                scroll: (0.0, 0.0),
                size: (W as f32, H as f32),
                nested: &s.browser.nested_scroll_offsets,
            };
            let root = s.browser.layout_root.as_ref().expect("laid out");
            root.hit_test_in(x, y, &view)
        };
        let out = id_of(&s, "out");
        assert_eq!(hit(&s, 20.0, 45.0), Some(out));
        assert_ne!(hit(&s, 110.0, 45.0), Some(out));
        // Scrolling the box only moves what it holds.
        let scroller = id_of(&s, "o");
        let offsets = &mut s.browser.nested_scroll_offsets;
        offsets.insert(scroller, (0.0, 15.0));
        s.browser.full_repaint_needed = true;
        s.paint();
        assert_eq!((s.at(20, 12), s.at(20, 45)), (RED, RED));
        assert_eq!((s.at(110, 2), s.at(20, 5)), (GREEN, BLUE));
        assert_eq!(hit(&s, 20.0, 45.0), Some(out));
    }
}

/// `overflow` clips at the padding edge (CSS Overflow 3 §3).
#[test]
fn overflow_shows_in_the_padding() {
    let s = screen(
        "<style>body{margin:0}</style><div style='overflow:hidden;position:relative;\
         padding:20px;border:5px solid #00f;height:20px'>\
         <b style='position:absolute;top:0;left:0;width:900px;height:10px;background:#f00'></b>",
    );
    assert_eq!((s.at(10, 10), s.at(10, 20)), (RED, WHITE));
    assert_eq!(s.at(2, 10), BLUE);
}

/// Rows and row groups draw their backgrounds, and 1 px collapsed borders
/// are there: a border was split between two cells, half a pixel each.
#[test]
fn table_rows_and_collapsed_borders_show() {
    let s = screen(
        "<style>body{margin:0} table{border-collapse:collapse} td{padding:0;width:40px;\
         height:20px;border:1px solid #00f} tr.o{background:#0f0} tbody{background:#f00}</style>\
         <table><tr class=o><td><td><tr><td><td></table>",
    );
    assert_eq!((s.at(20, 10), s.at(20, 31)), (GREEN, RED));
    let line = [0, 1, 40, 41, 42, 81, 82].map(|x| s.at(x, 10) == BLUE);
    assert_eq!(line, [true, false, false, true, false, false, true]);
    assert_eq!([0, 21, 42].map(|y| s.at(20, y)), [BLUE; 3]);
}
