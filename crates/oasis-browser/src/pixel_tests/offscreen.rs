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
         .op{opacity:.5}.sc{height:50px;overflow:auto}</style><body>\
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
             <div class=sc><div style='height:200px;background:#fc8'>scrolls</div></div>\
             </section>"
        ));
    }
    html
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
            .step_by(37)
            .flat_map(|x| (30..H as i32).map(move |y| (x, y)))
        {
            assert_eq!(s.browser.node_at(x, y), whole.browser.node_at(x, y));
        }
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
