//! What recording and replay leave out because it is not in view.

use super::*;
use crate::layout::box_model::LayoutBox;

/// A long page with everything that can put a box, or what is in it, on
/// other rows than those it was laid out on.
fn page() -> String {
    let mut html = String::from(
        "<style>.t{transform:translateY(-300px)}.r{position:relative;top:-250px}\
         .s{position:sticky;top:4px;background:#0a0}.f{position:fixed;top:90px;right:0}\
         .o{height:10px;overflow:visible}.c{height:40px;overflow:hidden}\
         .a{position:absolute;top:500px;left:150px;background:#a0a}\
         .sh{box-shadow:0 3px 9px 2px #000;border-radius:6px;width:60px}\
         .p{perspective:90px}.d{transform-style:preserve-3d}.z{transform:translateZ(20px)}\
         .op{opacity:.5}.sc{height:50px;overflow:auto}\
         section{position:relative}.e{position:absolute;top:-400px;right:9px;background:#0af}</style><body>\
         <div class=f style='background:#f00'>fixed</div><div class=a>absolute</div>",
    );
    for i in 0..14 {
        html.push_str(&format!(
            "<section><h3 class=s>Section {i}</h3><p>Some <a href='#{i}'>linked</a> text</p>\
             <div class=o><p>over</p><p>flowing</p><p style='background:#cc0'>out</p></div>\
             <div class=t style='background:#0cc'>moved {i}</div>\
             <div><div class=r style='background:#ccc'>relative {i}</div></div>\
             <div class=c><p>clipped</p><p class=t>away</p></div>\
             <div class=sh>shadow</div><ul><li>one<li class=op>two</ul>\
             <div class=p><div class=d><div class=z style='background:#88f'>deep</div></div></div>\
             <div class=sc><div style='height:200px;background:#fc8'>scrolls\
             <div class=e>escapes</div></div></div>\
             </section>"
        ));
    }
    html
}

fn by_class(doc: &crate::html::dom::Document, class: &str) -> Vec<crate::html::dom::NodeId> {
    let has = |id: &usize| match &doc.nodes[*id].kind {
        crate::html::dom::NodeKind::Element(e) => e.get_attribute("class") == Some(class),
        _ => false,
    };
    (0..doc.nodes.len()).filter(has).collect()
}

fn forget_rows(b: &mut LayoutBox) {
    b.layering.rows = None;
    b.children.iter_mut().for_each(forget_rows);
}

#[test]
fn passing_over_boxes_out_of_view_changes_nothing() {
    let html = page();
    let mut s = screen(&html);
    let mut whole = screen(&html);
    // What scrolls takes only some of what is in it along.
    for s in [&mut s, &mut whole] {
        let doc = s.browser.document.as_ref().expect("loaded");
        let containers = by_class(doc, "sc");
        assert_eq!(containers.len(), 14);
        for id in containers {
            s.browser.nested_scroll_offsets.insert(id, (0.0, 90.0));
        }
        s.browser.full_repaint_needed = true;
    }
    forget_rows(whole.browser.layout_root.as_mut().expect("laid out"));
    let end = s.browser.scroll.max_scroll();
    assert!(end > 1500, "{end}");
    // Down in steps that record again, then up in small ones that do not.
    let down = (0..=end).step_by(173);
    let up = (0..=end).rev().step_by(61);
    for y in down.chain(up) {
        s.scroll_to(y);
        whole.scroll_to(y);
        assert!(s.backend.buffer() == whole.backend.buffer(), "at {y}");
        let links = |s: &Screen| {
            let of = |l: &crate::paint::LinkRegion| (l.href.clone(), l.rect);
            s.browser.link_map.iter().map(of).collect::<Vec<_>>()
        };
        assert_eq!(links(&s), links(&whole), "at {y}");
        for (x, y) in (0..W as i32)
            .step_by(97)
            .flat_map(|x| (30..H as i32).step_by(9).map(move |y| (x, y)))
        {
            assert_eq!(s.browser.node_at(x, y), whole.browser.node_at(x, y));
        }
    }
}

/// The dots of a side 33 million pixels long were drawn one by one: 16
/// million fills a frame. Those in view are where they were.
#[test]
fn only_the_dots_in_view_are_drawn() {
    let dots = |height: &str| {
        let mut s = screen(&format!(
            "<style>body{{margin:0}}</style><p style='margin:0;width:20px;height:{height};\
             border-left:2px dotted red'></p>"
        ));
        s.scroll_to(3);
        s
    };
    let (long, short) = (dots("1e9px"), dots("2000px"));
    let column = |s: &Screen| (0..H - 60).map(|y| s.at(1, y)).collect::<Vec<_>>();
    assert_eq!(column(&long), column(&short));
    assert_eq!(
        [0, 1, 2, 3, 4].map(|y| long.at(1, y)[1]),
        [255, 0, 0, 255, 255]
    );
}

/// Shadows, and what hangs out of a layer, show although the box itself is
/// above the view.
#[test]
fn what_sticks_out_of_a_box_above_the_view_shows() {
    let mut s = screen(
        "<style>body{margin:0} div{height:20px}</style>\
         <div style='width:200px;box-shadow:0 40px #00f;margin-bottom:-20px'></div>\
         <div style='width:200px;height:0;will-change:transform;mix-blend-mode:multiply'>\
         <div style='margin-left:250px;height:60px;width:20px;background:#0f0'></div></div>\
         <div style='height:3000px'></div>",
    );
    assert_eq!(s.at(260, 55), [0, 255, 0]);
    s.browser.scroll.scroll_to(45);
    s.browser.full_repaint_needed = true;
    s.paint();
    assert_eq!((s.at(100, 5), s.at(260, 5)), ([0, 0, 255], [0, 255, 0]));
}

/// A layer around a box that is fixed to the page reaches as far as the
/// list is scrolled.
#[test]
fn layer_around_a_fixed_box_keeps_it_when_scrolled() {
    let mut s = screen(
        "<style>body{margin:0}</style><div style='height:30px;mix-blend-mode:multiply'>\
         <i style='position:fixed;top:0;left:0;width:20px;height:100%;background:#00f'></i>\
         </div><div style='height:3000px'></div>",
    );
    let bottom = H - 60;
    assert_eq!(s.at(5, bottom), [0, 0, 255]);
    for y in [60, 120, 30] {
        s.scroll_to(y);
        assert_eq!(
            (s.at(5, 2), s.at(5, bottom)),
            ([0, 0, 255], [0, 0, 255]),
            "{y}"
        );
    }
}

/// `inset` and `outset` borders are lit from the top left, and a `double`
/// one too thin for two lines is one line of its width.
#[test]
fn borders_are_lit_from_the_top_left() {
    let s = screen(
        "<style>body{margin:0} p{margin:0;height:20px;width:40px}</style>\
         <p style='border:4px inset #0f0'></p><p style='border:4px outset #0f0'></p>\
         <p style='border:1px double #f00'></p>",
    );
    let light = [0, 255, 0];
    let (top, bottom) = (s.at(20, 1), s.at(20, 26));
    assert_eq!((s.at(1, 14), s.at(46, 14)), (top, bottom));
    assert!(bottom == light && top[1] < 200, "{top:?} {bottom:?}");
    assert_eq!((s.at(20, 29), s.at(20, 54)), (light, top));
    assert_eq!((s.at(20, 56), s.at(20, 57)), ([255, 0, 0], [255; 3]));
}

/// Sizes and offsets past what a pixel position holds overflowed.
#[test]
fn hostile_lengths_do_not_overflow() {
    for style in [
        "box-shadow:1e30px 1e30px 1px 1e30px red;outline:1e30px solid red",
        "outline:1px dashed red;outline-offset:1e30px;height:1e30px",
        "transform:translate(1e30px,-1e30px);border:1e30px dotted red",
        "text-shadow:1e30px -1e30px 1px red;margin:1e30px;filter:blur(1e30px)",
        "background:linear-gradient(red -1e30px,blue 1e30px);border-radius:1e30px",
        "font-size:1e30px;letter-spacing:1e30px;clip-path:circle(1e30px at 1e30px 0)",
    ] {
        let mut s = screen(&format!(
            "<div style='{style}'>text<p style='{style}'>x</div>"
        ));
        s.scroll_to(40);
    }
}

/// Blurs one in another made each layer as much larger as all of them
/// reach, and there is a limit to what a frame may filter.
#[test]
fn stacks_of_filters_are_limited() {
    let filtered = |n: usize| {
        let page = "<div style='height:300px;filter:blur(3px)'>".repeat(n);
        let mut s = screen(&page);
        let mut backend = oasis_test_backend::RecordingBackend::new(W, H);
        s.browser.paint(&mut backend).unwrap();
        let layers = backend.commands().iter().filter_map(|c| match c {
            oasis_test_backend::DrawCommand::CreateRenderTarget { w, h, .. } => Some(w * h),
            _ => None,
        });
        layers.max().unwrap()
    };
    assert!(filtered(200) <= (W + 600) * (H + 600));
    let inverted = "<div style='filter:invert(1);height:300px'>".repeat(41);
    let s = screen(&(inverted + "<p style='background:#f00;height:50px'>"));
    assert_eq!(s.at(100, 40), CYAN, "in other colours without a layer, too");
}

/// A float that reaches below its parent is over the backgrounds of the
/// blocks after that, painted and hit, but not over positioned ones. (The
/// link of `<div><a style="float:left">` was hidden, and dead.)
#[test]
fn hanging_floats_are_over_later_blocks() {
    let s = screen(
        "<style>body{margin:0} p{margin:0;height:30px;background:#0ff}\
         a{float:left;width:50px;height:20px;background:#ff0}</style>\
         <div><a href='#x'></a></div><p>text</p>\
         <div><a href='#y'></a></div><p style='position:relative'>text</p>\
         <div><a href='#z'></a></div>text",
    );
    let link = |y: i32| s.browser.link_at(45, y + 28).map(|(_, href)| href);
    assert_eq!((s.at(45, 18), link(18)), ([255, 255, 0], Some("#x")));
    assert_eq!((s.at(45, 48), link(48)), (CYAN, None));
    assert_eq!((s.at(45, 78), link(78)), ([255, 255, 0], Some("#z")));
}

/// Events have the element around a text as their target, also an inline
/// one inside another.
#[test]
fn the_node_at_a_text_is_its_element() {
    let s = screen("<style>body{margin:0}</style><p><b>bold <i id=x>italic</i></b></p>");
    let root = s.browser.layout_root.as_ref().unwrap();
    fn text<'b>(b: &'b LayoutBox, t: &str) -> Option<&'b LayoutBox> {
        let own = b.text.as_ref().is_some_and(|own| own.contains(t));
        own.then_some(b)
            .or_else(|| b.children.iter().find_map(|c| text(c, t)))
    }
    let at = text(root, "italic").unwrap().dimensions.content;
    let hit = s.browser.node_at(at.x as i32 + 2, at.y as i32 + 30);
    let doc = s.browser.document.as_ref().unwrap();
    assert_eq!(hit, doc.get_element_by_id("x"));
}

/// Recording went to 4 KB of stack for each level of the document: one as
/// deep as they get took the 1 MB a main thread has on Windows, and the
/// shell with it. (Unoptimized, a level takes several times as much.)
#[test]
fn deep_pages_leave_stack_to_spare() {
    let kb = if cfg!(debug_assertions) {
        8 * 1024
    } else {
        850
    };
    for tag in [
        "<div>",
        "<table><td>",
        "<div style='opacity:.9;position:relative'>",
    ] {
        let page = tag.repeat(300) + "x";
        let shown = std::thread::Builder::new()
            .stack_size(kb * 1024)
            .spawn(move || screen(&page).at(1, 1));
        shown.unwrap().join().unwrap();
    }
}

#[test]
fn boxes_out_of_view_are_passed_over() {
    let html = "<p>one line</p>".repeat(3000);
    let s = screen(&html);
    let root = s.browser.layout_root.as_ref().expect("laid out");
    let rows = |b: &LayoutBox| b.layering.rows.expect("known rows");
    assert!(root.children.iter().all(|c| rows(c).1 - rows(c).0 < 60.0));
    assert!(rows(root).1 > 3000.0);
    assert!(s.browser.display_list.len() < 100);
}

#[test]
fn a_restyle_that_moves_a_box_brings_it_into_view() {
    let mut s = screen(
        "<style>#far{height:20px;width:80px;background:#00f}\
         a:hover #far{transform:translateY(-3000px)}</style>\
         <a href='#x' style='display:block'>hover<div style='height:3000px'></div>\
         <div id=far></div></a>",
    );
    let blue = |s: &Screen| (0..H - 60).any(|y| s.at(40, y) == [0, 0, 255]);
    assert!(!blue(&s));
    s.hover(20, 10);
    assert!(blue(&s));
}
