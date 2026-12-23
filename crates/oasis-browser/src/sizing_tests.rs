//! End-to-end tests of box sizing and placement: flex and grid
//! stretching, content-based minimums, named grid lines, floats and
//! `clear`. Each lays out a page in a 480 px wide window and checks the
//! border boxes of elements by their `id`.

use super::*;
use crate::layout::box_model::{BoxType, LayoutBox, Rect};

mod flow;

/// A loaded page (`body` without margins).
struct Page(BrowserWidget);

fn page(html: &str) -> Page {
    let mut config = BrowserConfig::default();
    config.features.home_url = "vfs://none".to_string();
    let mut b = BrowserWidget::new(config);
    b.set_window(0, 0, 480, 272);
    b.load_html(
        &format!("<!doctype html><body style='margin:0'>{html}"),
        "vfs://sizing",
    );
    Page(b)
}

impl Page {
    fn node(&self, id: &str) -> usize {
        let doc = self.0.document.as_ref().expect("document");
        doc.nodes
            .iter()
            .position(
                |n| matches!(&n.kind, crate::html::dom::NodeKind::Element(e) if e.id() == Some(id)),
            )
            .unwrap_or_else(|| panic!("no #{id}"))
    }

    fn boxed(&self, id: &str) -> &LayoutBox {
        fn find(b: &LayoutBox, node: usize) -> Option<&LayoutBox> {
            if b.node == Some(node) {
                return Some(b);
            }
            b.children.iter().find_map(|c| find(c, node))
        }
        let node = self.node(id);
        find(self.0.layout_root.as_ref().expect("laid out"), node)
            .unwrap_or_else(|| panic!("no box for #{id}"))
    }

    fn border(&self, id: &str) -> Rect {
        self.boxed(id).dimensions.border_box()
    }

    /// `[x, y, width, height]` of the border box, rounded.
    fn rect(&self, id: &str) -> [i32; 4] {
        let r = self.border(id);
        [r.x, r.y, r.width, r.height].map(|v| v.round() as i32)
    }

    /// Text line fragments under `#id`: rectangle and text.
    fn text(&self, id: &str) -> Vec<(Rect, String)> {
        fn walk(b: &LayoutBox, out: &mut Vec<(Rect, String)>) {
            if let Some(t) = &b.text
                && !t.trim().is_empty()
            {
                out.push((b.dimensions.content, t.clone()));
            }
            b.children.iter().for_each(|c| walk(c, out));
        }
        let mut out = Vec::new();
        walk(self.boxed(id), &mut out);
        assert!(!out.is_empty(), "#{id} has no text");
        out
    }
}

fn overlap(a: &Rect, b: &Rect) -> bool {
    a.x + 0.1 < b.x + b.width
        && b.x + 0.1 < a.x + a.width
        && a.y + 0.1 < b.y + b.height
        && b.y + 0.1 < a.y + a.height
}

const WORDS: &str = "one two three four five six seven eight nine ten eleven twelve thirteen \
                     fourteen fifteen sixteen seventeen eighteen nineteen twenty";

// -------------------------------------------------------------------
// Flex
// -------------------------------------------------------------------

#[test]
fn flex_row_stretches_auto_heights_only() {
    let p = page(
        "<div style='display:flex'>\
         <div id=tall style='width:20px;height:80px'></div>\
         <div id=auto style='width:20px;padding:5px;margin:3px'></div>\
         <div id=fixed style='width:20px;height:10px'></div>\
         <div id=start style='width:20px;align-self:flex-start'></div>\
         <div id=max style='width:20px;max-height:30px'></div>\
         <div id=bottom style='width:20px;margin-top:auto'><p style='height:9px;margin:0'></div>\
         <div id=middle style='width:20px;margin:auto 0;height:20px'></div></div>",
    );
    assert_eq!(p.rect("auto"), [23, 3, 30, 74], "margin box fills the line");
    assert_eq!(p.rect("fixed")[3], 10);
    assert_eq!(p.rect("start")[3], 0);
    assert_eq!(p.rect("max")[3], 30);
    assert_eq!((p.rect("bottom")[1], p.rect("bottom")[3]), (71, 9));
    assert_eq!(p.rect("middle")[1], 30);
}

#[test]
fn flex_align_items_disables_stretch() {
    let p = page(
        "<div style='display:flex;align-items:center;height:100px'>\
         <div id=a style='width:20px'><p style='height:20px;margin:0'></div>\
         <div id=b style='width:20px;align-self:stretch'></div></div>",
    );
    assert_eq!(p.rect("a"), [0, 40, 20, 20]);
    assert_eq!(p.rect("b"), [20, 0, 20, 100]);
}

/// The stretched height is definite for the item's own content: a card's
/// footer reaches the bottom of the tallest card.
#[test]
fn stretched_flex_item_lays_its_content_out_at_the_new_height() {
    let p = page(
        "<div style='display:flex'><div style='width:50px;height:120px'></div>\
         <div id=card style='width:50px;display:flex;flex-direction:column'>\
         <div style='height:10px'></div>\
         <div id=foot style='height:10px;margin-top:auto'></div></div></div>",
    );
    assert_eq!(p.rect("card")[3], 120);
    assert_eq!(p.rect("foot")[1], 110);
}

#[test]
fn flex_column_stretches_auto_widths_only() {
    let p = page(
        "<div style='display:flex;flex-direction:column;width:300px'>\
         <div id=auto style='margin:0 10px;height:5px'></div>\
         <div id=max style='max-width:100px;height:5px'></div>\
         <div id=start style='align-self:flex-start'><p style='width:40px;height:5px;margin:0'>\
         </div>\
         <div id=centre style='margin:0 auto;width:60px;height:5px'></div>\
         <div id=end style='align-self:flex-end;width:50%;height:5px'></div></div>",
    );
    assert_eq!(p.rect("auto"), [10, 0, 280, 5]);
    assert_eq!(p.rect("max")[2], 100);
    assert_eq!(p.rect("start")[2], 40);
    assert_eq!(p.rect("centre")[0], 120);
    assert_eq!(p.rect("end"), [150, 20, 150, 5]);
}

/// `min-height` gives a column free space to share: a sticky footer.
#[test]
fn flex_column_grows_into_min_height() {
    let p = page(
        "<div id=c style='display:flex;flex-direction:column;min-height:200px'>\
         <div id=main style='flex:1'>text</div><div id=foot style='height:20px'></div></div>",
    );
    assert_eq!(p.rect("c")[3], 200);
    assert_eq!(p.rect("main")[3], 180);
    assert_eq!(p.rect("foot")[1], 180);
}

#[test]
fn flex_items_do_not_shrink_below_their_content() {
    let item = |style: &str| {
        let p = page(&format!(
            "<div style='display:flex;width:200px'>\
             <div id=a style='{style}'><div style='width:150px;height:5px'></div></div>\
             <div id=b style='width:200px;height:5px'></div></div>"
        ));
        [p.rect("a")[2], p.rect("b")[2]]
    };
    assert_eq!(item(""), [150, 50]);
    // Shrinks in proportion to the base sizes once the minimum is off.
    assert_eq!(item("min-width:0"), [86, 114]);
    assert_eq!(item("overflow:hidden"), [86, 114]);
    assert_eq!(item("min-width:120px"), [120, 80]);
    // A smaller specified width is the automatic minimum.
    assert_eq!(item("width:100px"), [100, 100]);
}

/// Equal `flex: 1` columns until one's content needs more.
#[test]
fn flex_one_respects_min_content() {
    let p = page(
        "<div style='display:flex;width:300px'>\
         <div id=a style='flex:1'><div style='width:200px'>x</div></div>\
         <div id=b style='flex:1'>y</div><div id=c style='flex:1'>z</div></div>",
    );
    assert_eq!(
        [p.rect("a")[2], p.rect("b")[2], p.rect("c")[2]],
        [200, 50, 50]
    );
}

#[test]
fn flex_grow_factors_below_one_leave_space() {
    let p = page(
        "<div style='display:flex;width:400px'>\
         <div id=a style='flex:0.25 0 0'></div><div id=b style='flex:0.25 0 0'></div></div>",
    );
    assert_eq!([p.rect("a")[2], p.rect("b")[2]], [100, 100]);
}

#[test]
fn wrapped_flex_lines_share_the_container_height() {
    let p = page(
        "<div style='display:flex;flex-wrap:wrap;width:100px;height:100px'>\
         <div id=a style='width:80px'></div><div id=b style='width:80px;height:20px'></div></div>",
    );
    // Lines of 0 and 20 px get 40 px each.
    assert_eq!(p.rect("a"), [0, 0, 80, 40]);
    assert_eq!(p.rect("b"), [0, 40, 80, 20]);
}

/// Percentages that add up to the container only before rounding.
#[test]
fn thirds_fit_one_flex_line() {
    let p = page(
        "<div style='display:flex;flex-wrap:wrap'>\
         <div style='width:33.3333333%'>a</div><div style='width:33.3333333%'>b</div>\
         <div id=c style='width:33.3333334%'>c</div></div>",
    );
    assert_eq!(p.rect("c")[1], 0);
}

// -------------------------------------------------------------------
// Grid
// -------------------------------------------------------------------

/// x and width of `#a`, `#b`, `#c` in a 300 px grid with `cols`. Their
/// min-content widths are 60, 40 and 0; `#a`'s max-content is 120.
fn grid_columns(cols: &str) -> Vec<(i32, i32)> {
    let p = page(&format!(
        "<div style='display:grid;width:300px;grid-template-columns:{cols}'>\
         <div id=a><div style='float:left;width:60px;height:5px'></div>\
         <div style='float:left;width:60px;height:5px'></div></div>\
         <div id=b><div style='width:40px;height:5px'></div></div><div id=c></div></div>"
    ));
    ["a", "b", "c"]
        .iter()
        .map(|id| (p.rect(id)[0], p.rect(id)[2]))
        .collect()
}

#[test]
fn grid_tracks_use_min_and_max_content() {
    assert_eq!(
        grid_columns("min-content max-content 1fr"),
        [(0, 60), (60, 40), (100, 200)]
    );
    assert_eq!(
        grid_columns("max-content 1fr 10px"),
        [(0, 120), (120, 170), (290, 10)]
    );
    assert_eq!(
        grid_columns("fit-content(90px) 1fr 0"),
        [(0, 90), (90, 210), (300, 0)]
    );
    assert_eq!(
        grid_columns("minmax(min-content, 30px) 100px 100px"),
        [(0, 60), (60, 100), (160, 100)]
    );
    // `auto` tracks: max-content, then the leftover shared equally.
    assert_eq!(
        grid_columns("auto auto auto"),
        [(0, 167), (167, 87), (253, 47)]
    );
    // ... and squeezed towards min-content when there is no room.
    assert_eq!(
        grid_columns("auto 200px 10px"),
        [(0, 90), (90, 200), (290, 10)]
    );
}

#[test]
fn fr_tracks_do_not_shrink_below_content() {
    let cols = |tracks: &str, style: &str| {
        let p = page(&format!(
            "<div style='display:grid;width:200px;grid-template-columns:{tracks}'>\
             <div id=a style='{style}'><div style='width:150px;height:5px'></div></div>\
             <div id=b></div></div>"
        ));
        [p.rect("b")[0], p.rect("b")[2]]
    };
    assert_eq!(cols("1fr 1fr", ""), [150, 50]);
    assert_eq!(cols("minmax(0,1fr) minmax(0,1fr)", ""), [100, 100]);
    assert_eq!(cols("1fr 1fr", "min-width:0"), [100, 100]);
    assert_eq!(cols("1fr 1fr", "overflow:hidden"), [100, 100]);
}

#[test]
fn spanning_item_widens_the_tracks_it_covers() {
    let p = page(
        "<div style='display:grid;grid-template-columns:max-content max-content 1fr;width:400px'>\
         <div style='grid-column:span 2'><div style='width:160px;height:5px'></div></div>\
         <div></div><div id=a><div style='width:20px;height:5px'></div></div><div id=b></div>\
         <div id=c></div></div>",
    );
    assert_eq!(p.rect("c")[0], 160);
    assert_eq!(p.rect("a")[2] + p.rect("b")[2], 160);
}

#[test]
fn grid_items_align_on_both_axes() {
    let p = page(
        "<div style='display:grid;grid-template-columns:repeat(5,60px);grid-template-rows:80px'>\
         <div id=stretch style='margin:5px'></div>\
         <div id=center style='place-self:center;align-self:center;justify-self:center;\
         width:20px;height:20px'></div>\
         <div id=end style='align-self:end;justify-self:end;width:20px;height:20px'></div>\
         <div id=auto style='margin:auto 0 0 auto;width:20px;height:20px'></div>\
         <div id=pct style='height:50%'></div></div>",
    );
    assert_eq!(p.rect("stretch"), [5, 5, 50, 70]);
    assert_eq!(p.rect("center"), [80, 30, 20, 20]);
    assert_eq!(p.rect("end"), [160, 60, 20, 20]);
    assert_eq!(p.rect("auto"), [220, 60, 20, 20]);
    assert_eq!(p.rect("pct"), [240, 0, 60, 40]);
}

#[test]
fn grid_container_alignment_applies_to_every_item() {
    let p = page(
        "<div style='display:grid;grid-template-columns:100px 100px;grid-template-rows:50px;\
         align-items:end;justify-items:center'>\
         <div id=a style='width:10px;height:10px'></div>\
         <div id=b style='align-self:stretch;justify-self:stretch'></div></div>",
    );
    assert_eq!(p.rect("a"), [45, 40, 10, 10]);
    assert_eq!(p.rect("b"), [100, 0, 100, 50]);
}

/// A `:hover` rule that only changes a grid item's alignment must still
/// relayout.
#[test]
fn grid_alignment_changes_geometry() {
    use crate::css::values::{ComputedStyle, JustifySelf};
    let a = ComputedStyle::default();
    let mut b = a.clone();
    assert!(crate::widget::input::styles_geometry_equal(&a, &b));
    b.justify_self = JustifySelf::End;
    assert!(!crate::widget::input::styles_geometry_equal(&a, &b));
}

/// `place-items: center` in a tall container: the one row stretches to
/// `min-height` and the item sits in the middle.
#[test]
fn place_items_centers_in_min_height() {
    let p = page(
        "<div style='display:grid;place-items:center;min-height:200px;width:300px'>\
         <div id=a style='width:100px;height:40px'></div></div>",
    );
    assert_eq!(p.rect("a"), [100, 80, 100, 40]);
}

#[test]
fn place_content_moves_the_tracks() {
    let p = page(
        "<div style='display:grid;place-content:center;height:200px;width:300px;\
         grid-template-columns:100px'><div id=a style='height:40px'></div></div>",
    );
    assert_eq!(p.rect("a"), [100, 80, 100, 40]);
}

#[test]
fn stretched_grid_item_lays_its_content_out_at_the_new_height() {
    let p = page(
        "<div style='display:grid;grid-template-columns:50px 50px'>\
         <div style='height:120px'></div>\
         <div style='display:flex;flex-direction:column'><div style='height:10px'></div>\
         <div id=foot style='height:10px;margin-top:auto'></div></div></div>",
    );
    assert_eq!(p.rect("foot")[1], 110);
}

/// x and width of `#a` placed by `grid-column: place` in a 300 px grid.
fn placed(cols: &str, place: &str) -> (i32, i32) {
    let p = page(&format!(
        "<div style='display:grid;width:300px;grid-auto-columns:7px;\
         grid-template-columns:{cols}'>\
         <div id=a style='grid-column:{place};height:5px'></div></div>"
    ));
    (p.rect("a")[0], p.rect("a")[2])
}

#[test]
fn grid_places_items_on_named_lines() {
    let page_grid = "[full-start] 20px [main-start] 1fr [main-end] 30px [full-end]";
    assert_eq!(placed(page_grid, "main"), (20, 250));
    assert_eq!(placed(page_grid, "full"), (0, 300));
    assert_eq!(placed(page_grid, "main-start / full-end"), (20, 280));
    assert_eq!(placed(page_grid, "full-start / main-start"), (0, 20));
    // Several names on one line.
    assert_eq!(placed("40px [a b] 50px [c]", "b / c"), (40, 50));
}

#[test]
fn grid_named_lines_in_repeat() {
    let cols = "repeat(4, [col] 50px [end])";
    assert_eq!(placed(cols, "col 2 / col 4"), (50, 100));
    assert_eq!(placed(cols, "col -1 / span 1"), (150, 50));
    assert_eq!(placed(cols, "col 2 / span end 2"), (50, 100));
    assert_eq!(placed(cols, "2 / span end"), (50, 50));
    assert_eq!(placed(cols, "span col 2 / 4"), (50, 100));
    // auto-fill: 20 + 5 * 50 + 30 = 300.
    let cols = "[first] 20px repeat(auto-fill, [col] 50px) [last] 30px";
    assert_eq!(placed(cols, "first"), (0, 20));
    assert_eq!(placed(cols, "col 5"), (220, 50));
    assert_eq!(placed(cols, "last"), (270, 30));
    assert_eq!(placed(cols, "col 1 / last"), (20, 250));
}

/// A name no line has refers to the implicit grid (CSS Grid §8.3).
#[test]
fn grid_unknown_line_name_is_an_implicit_line() {
    assert_eq!(placed("50px 50px", "nowhere"), (107, 7));
}

#[test]
fn grid_area_edges_are_named_lines() {
    let p = page(
        "<div style='display:grid;width:300px;grid-template-columns:50px 1fr 60px;\
         grid-template-areas:\"nav main side\"'>\
         <div id=a style='grid-column:main-start / side-end;height:5px'></div>\
         <div id=b style='grid-area:side;height:5px'></div></div>",
    );
    // (`b` has the first row, so `a`, overlapping it, gets the next.)
    assert_eq!(p.rect("a"), [50, 5, 250, 5]);
    assert_eq!(p.rect("b"), [240, 0, 60, 5]);
}

// -------------------------------------------------------------------
// Floats
// -------------------------------------------------------------------

/// The wiki infobox: paragraphs after a float (also nested ones) wrap
/// their lines around it, in the full width again below it.
#[test]
fn text_of_later_blocks_wraps_around_a_float() {
    let p = page(&format!(
        "<div id=f style='float:right;width:200px;height:60px;margin-left:10px'></div>\
         <p id=a style='margin:0'>{WORDS}</p>\
         <div style='padding:0 5px'><p id=b style='margin:0'>{WORDS} {WORDS}</p></div>"
    ));
    let float = p.boxed("f").dimensions.margin_box();
    for id in ["a", "b"] {
        for (r, text) in p.text(id) {
            assert!(
                !overlap(&float, &r),
                "#{id} {text:?} at {r:?} is under the float"
            );
        }
    }
    assert_eq!(p.rect("a")[2], 480, "the block itself extends under it");
    let widest = |lines: Vec<(Rect, String)>| {
        lines
            .iter()
            .map(|(r, _)| r.x + r.width)
            .fold(0.0f32, f32::max)
    };
    assert!(widest(p.text("a")) <= 270.0);
    assert!(widest(p.text("b")) > 280.0, "full width below the float");
}

/// A word that does not fit beside the float moves below it.
#[test]
fn line_drops_below_a_float_it_does_not_fit_beside() {
    let p = page(
        "<div style='width:200px'><div style='float:left;width:190px;height:30px'></div>\
         <p id=a style='margin:0'>unbreakable</p></div>",
    );
    let (r, _) = &p.text("a")[0];
    assert_eq!((r.x, r.y >= 30.0), (0.0, true), "{r:?}");
}

#[test]
fn clear_moves_a_block_below_the_floats() {
    let p = page(
        "<div style='float:left;width:50px;height:40px'></div>\
         <div style='float:right;width:50px;height:70px'></div>\
         <div id=l style='clear:left;height:5px'></div>\
         <div style='float:left;clear:right;width:9px;height:9px' id=f></div>\
         <div id=b style='clear:both;height:5px;margin-top:50px'></div>",
    );
    assert_eq!(p.rect("l")[1], 40);
    assert_eq!(p.rect("f")[1], 70);
    // Its margin already ends below the floats (y = 79): no clearance.
    assert_eq!(p.rect("b")[1], 95);
}

#[test]
fn only_formatting_contexts_contain_their_floats() {
    let p = page(
        "<style>.fix::after{content:'';display:table;clear:both}</style>\
         <div id=plain><div style='float:left;width:9px;height:40px'></div></div>\
         <div style='clear:both'></div>\
         <div id=fix class=fix><div style='float:left;width:9px;height:40px'></div></div>\
         <div id=hidden style='overflow:hidden'>\
         <div style='float:left;width:9px;height:40px'></div></div>",
    );
    assert_eq!(p.rect("plain")[3], 0);
    assert_eq!(p.rect("fix"), [0, 40, 480, 40]);
    assert_eq!(p.rect("hidden"), [0, 80, 480, 40]);
}

#[test]
fn formatting_contexts_sit_beside_floats_or_below() {
    let p = page(
        "<div style='float:left;width:300px;height:50px'></div>\
         <div id=auto style='overflow:hidden;height:10px'></div>\
         <div id=wide style='overflow:hidden;width:200px;height:10px'></div>",
    );
    assert_eq!(p.rect("auto"), [300, 0, 180, 10]);
    assert_eq!(p.rect("wide"), [0, 50, 200, 10]);
    let p = page(
        "<div style='float:left;width:300px;height:50px'></div>\
         <table id=t><tr><td>cell</td></tr></table>",
    );
    assert!(p.rect("t")[0] >= 300, "{:?}", p.rect("t"));
}

/// Regression: a text node copied its parent's whole style, so text in a
/// floated (or positioned) box floated (or moved) a second time.
#[test]
fn text_in_a_float_or_positioned_box_is_placed_once() {
    let p = page(
        "<div id=f style='float:left;padding:10px'>text</div>\
         <div id=r style='clear:both;position:relative;top:7px'>text</div>",
    );
    let (r, _) = &p.text("f")[0];
    // (Half of the leading is above the text, CSS 2.1 §10.8.1.)
    let half_leading = r.y - 10.0;
    assert!(half_leading < 5.0);
    assert_eq!(r.x, 10.0);
    assert_eq!(p.text("r")[0].0.y, p.rect("r")[1] as f32 + half_leading);
}

/// In-flow blocks extend under a float, which is drawn over them and
/// takes the clicks.
#[test]
fn float_is_hit_before_the_block_under_it() {
    let p = page(
        "<div id=f style='float:left;width:50px;height:20px'></div>\
         <div id=b style='height:20px'></div>",
    );
    let root = p.0.layout_root.as_ref().expect("laid out");
    assert_eq!(root.hit_test(10.0, 10.0), Some(p.node("f")));
    assert_eq!(root.hit_test(100.0, 10.0), Some(p.node("b")));
}

/// What `border-radius`, a rounded scroll container and `clip-path` cut
/// off is not hit, and the innermost element around a text is.
#[test]
fn hits_follow_the_shape_of_a_box() {
    let p = page(
        "<style>div{width:40px;height:40px} p{margin:0;height:40px}</style>\
         <div id=r style='border-radius:50%'></div>\
         <div id=o style='border-radius:20px;overflow:hidden'><p id=p></p></div>\
         <div id=c style='clip-path:polygon(0 0,100% 0,0 100%)'><p id=q></p></div>\
         <b id=b><i id=i>text</i></b><p id=l><b id=k style='padding:0 9px'>text</b></p>",
    );
    let root = p.0.layout_root.as_ref().expect("laid out");
    let doc = p.0.document.as_ref().expect("document");
    let at = |x, y| {
        let id = |n: usize| match &doc.nodes[n].kind {
            crate::html::dom::NodeKind::Element(e) => e.id().map(str::to_string),
            _ => None,
        };
        let hit = root.hit_test(x, y)?;
        std::iter::successors(Some(hit), |&n| doc.nodes[n].parent).find_map(id)
    };
    assert_eq!([at(2.0, 2.0), at(38.0, 38.0)], [None, None]);
    assert_eq!(at(20.0, 2.0).as_deref(), Some("r"));
    assert_eq!([at(2.0, 42.0), at(38.0, 78.0)], [None, None]);
    assert_eq!(at(20.0, 60.0).as_deref(), Some("p"));
    assert_eq!(at(35.0, 115.0), None);
    assert_eq!(at(5.0, 85.0).as_deref(), Some("q"));
    let text = p.text("b")[0].0;
    assert_eq!(at(text.x + 2.0, text.y + 2.0).as_deref(), Some("i"));
    let padded = p.text("l")[0].0;
    assert_eq!(at(padded.x - 4.0, padded.y + 5.0).as_deref(), Some("k"));
}

// -------------------------------------------------------------------
// Block widths, form controls, tables
// -------------------------------------------------------------------

#[test]
fn auto_margins_center_a_max_width_box() {
    let p = page(
        "<div id=d style='max-width:200px;margin:0 auto'>x</div>\
         <hr id=hr style='max-width:100px;margin:0 auto;border:0'>",
    );
    assert_eq!((p.rect("d")[0], p.rect("d")[2]), (140, 200));
    assert_eq!((p.rect("hr")[0], p.rect("hr")[2]), (190, 100));
}

#[test]
fn width_keywords_size_to_content() {
    let p = page(&format!(
        "<div id=min style='width:min-content'><i style='display:inline-block;width:30px'></i> \
         <i style='display:inline-block;width:50px'></i></div>\
         <div id=max style='width:max-content'>{WORDS}</div>\
         <div id=fit style='width:fit-content'>{WORDS}</div>"
    ));
    assert_eq!(p.rect("min")[2], 50);
    assert!(p.rect("max")[2] > 480);
    assert_eq!(p.text("max").iter().map(|t| t.0.y as i32).max(), {
        Some(p.text("max")[0].0.y as i32)
    });
    assert_eq!(p.rect("fit")[2], 480);
}

/// Shrink-to-fit boxes are exactly as wide as their text, which must
/// still fit on one line.
#[test]
fn shrink_to_fit_text_does_not_wrap() {
    let p = page(
        "<div id=a style='float:left;clear:left;font-size:13px'>Some words here</div>\
         <div id=b style='float:left;clear:left;font-size:17px'>Some <b>bold</b> words, too</div>",
    );
    for id in ["a", "b"] {
        let lines = p.text(id);
        assert!(
            lines.iter().all(|(r, _)| r.y == lines[0].0.y),
            "#{id} wrapped: {lines:?}"
        );
    }
}

/// The Google buttons: labels are measured at the size they are painted
/// at, and the buttons' margins keep them apart.
#[test]
fn button_labels_fit_their_buttons() {
    for size in [10, 16, 24] {
        let p = page(&format!(
            "<input type=submit id=a value='Google Search' \
             style='font-size:{size}px;margin:0 4px'>\
             <input type=submit id=b value='Lucky' style='font-size:{size}px;margin:0 4px'>"
        ));
        let label = oasis_types::backend::bitmap_measure_text("Google Search", size as u16);
        let (a, b) = (p.border("a"), p.border("b"));
        assert!(a.width >= label as f32, "{size}px: {a:?} vs {label}");
        assert!(a.height >= size as f32);
        assert!(b.x >= a.x + a.width + 8.0, "{size}px: {a:?} {b:?}");
    }
}

/// Columns are sized from their text and never cut a word.
#[test]
fn table_columns_hold_their_words() {
    let p = page(
        "<table style='width:240px'><tr><td id=a>supercalifragilistic</td>\
         <td id=b>a b c d e f g h i j k l m n o p q r s t u v w</td></tr></table>",
    );
    for id in ["a", "b"] {
        let cell = p.border(id);
        for (r, t) in p.text(id) {
            assert!(
                r.x + r.width <= cell.x + cell.width + 0.5,
                "#{id} {t:?} {r:?} leaves {cell:?}"
            );
        }
    }
    assert_eq!(p.text("a").len(), 1);
    assert!(matches!(p.boxed("a").box_type, BoxType::TableCell));
}

#[test]
fn absolute_children_take_no_space() {
    let p = page(
        "<div id=block><p style='position:absolute;height:50px;margin:0'></p></div>\
         <div style='display:flex'><div style='position:absolute;width:50px;height:9px'></div>\
         <div id=flex>x</div></div>\
         <div style='display:grid;grid-template-columns:40px 40px'>\
         <div style='position:absolute;height:9px'></div><div id=grid>x</div></div>",
    );
    assert_eq!(p.rect("block")[3], 0);
    assert_eq!(p.rect("flex")[0], 0);
    assert_eq!(p.rect("grid")[0], 0);
}

// -------------------------------------------------------------------
// line-clamp
// -------------------------------------------------------------------

/// The lines of text under `#id`, words joined, top to bottom.
fn lines(p: &Page, id: &str) -> Vec<String> {
    let mut words = p.text(id);
    words.sort_by(|(a, _), (b, _)| (a.y, a.x).partial_cmp(&(b.y, b.x)).expect("finite"));
    let mut out: Vec<(f32, String)> = Vec::new();
    for (r, t) in words {
        match out.last_mut() {
            Some((y, line)) if (*y - r.y).abs() < 1.0 => line.push_str(&t),
            _ => out.push((r.y, t)),
        }
    }
    out.into_iter()
        .map(|(_, l)| l.split_whitespace().collect::<Vec<_>>().join(" "))
        .collect()
}

const CLAMP2: &str = "display:-webkit-box;-webkit-box-orient:vertical;-webkit-line-clamp:2;\
                      overflow:hidden";

#[test]
fn line_clamp_keeps_the_lines_and_ends_in_an_ellipsis() {
    let p = page(&format!(
        "<div id=free style='width:200px'>{WORDS}</div>\
         <div id=clamped style='width:200px;{CLAMP2}'>{WORDS}</div>\
         <div id=standard style='width:200px;line-clamp:2'>{WORDS}</div>\
         <div id=short style='width:200px;{CLAMP2}'>one</div>"
    ));
    let free = lines(&p, "free");
    assert!(free.len() > 3, "{free:?}");
    let line_h = p.rect("short")[3];
    for id in ["clamped", "standard"] {
        let clamped = lines(&p, id);
        assert_eq!(clamped.len(), 2, "#{id} {clamped:?}");
        assert_eq!(clamped[0], free[0], "#{id}");
        let kept = clamped[1].strip_suffix('\u{2026}').expect("ellipsis");
        assert!(!kept.is_empty() && free[1].starts_with(kept), "{clamped:?}");
        assert_eq!(p.rect(id)[3], 2 * line_h, "#{id} is two lines tall");
        for (r, t) in p.text(id) {
            assert!(r.x + r.width <= 200.5, "{t:?} {r:?} overflows");
        }
    }
    assert_eq!(lines(&p, "short"), ["one"], "nothing hidden, no ellipsis");
}

/// `-webkit-line-clamp` does nothing without `display: -webkit-box`.
#[test]
fn prefixed_line_clamp_needs_the_webkit_box() {
    let p = page(&format!(
        "<div id=a style='width:200px;-webkit-line-clamp:2'>{WORDS}</div>\
         <div id=b style='width:200px;{CLAMP2};display:block'>{WORDS}</div>"
    ));
    for id in ["a", "b"] {
        let all = lines(&p, id);
        assert!(all.len() > 3, "#{id} {all:?}");
        assert!(all.iter().all(|l| !l.contains('\u{2026}')), "#{id} {all:?}");
    }
}

/// Lines are counted across child blocks, and a clamp that falls at the
/// end of a paragraph still shows that more follows.
#[test]
fn line_clamp_counts_across_blocks() {
    let p = page(
        "<div id=c style='width:200px;line-clamp:2'><p style='margin:0'>first</p>\
         <p style='margin:0'>second</p><p id=hidden style='margin:0'>third</p></div>\
         <div id=next>next</div>",
    );
    let c = p.rect("c");
    assert_eq!(p.rect("next")[1], c[1] + c[3]);
    let all = lines(&p, "c");
    assert_eq!(all[..2], ["first", "second\u{2026}"], "{all:?}");
    assert_eq!(c[3], 2 * p.rect("next")[3]);
}

// -------------------------------------------------------------------
// Blocks inside inline content
// -------------------------------------------------------------------

/// CSS 2.1 9.2.1.1: the block takes its own lines, the inline content
/// before and after it lays out above and below.
#[test]
fn block_in_inline_splits_the_inline() {
    let p = page(
        "<div id=all>AA <b>before <div id=block style='height:20px'>inside</div> after</b> \
         tail</div>",
    );
    let block = p.rect("block");
    assert_eq!((block[0], block[2], block[3]), (0, 480, 20), "full width");
    let y = |word: &str| {
        let all = p.text("all");
        let (r, _) = all.iter().find(|(_, t)| t.trim() == word).expect(word);
        r.y
    };
    assert_eq!(y("AA"), y("before"));
    assert!(y("before") < block[1] as f32);
    assert!(y("after") >= (block[1] + 20) as f32);
    assert_eq!(y("after"), y("tail"));
}

#[test]
fn table_in_inline_keeps_its_cells() {
    let p = page("<u><i><table><tr><td id=a>one<td id=b>two<tr><td id=c>three</table></i></u>");
    let (a, b, c) = (p.border("a"), p.border("b"), p.border("c"));
    assert_eq!(a.y, b.y);
    assert!(b.x >= a.x + a.width);
    assert!(c.y >= a.y + a.height);
}

/// A block split out of a flex child's inline content stays in the item.
#[test]
fn block_in_an_inline_flex_child_stays_in_its_item() {
    let p = page(
        "<div style='display:flex'><span>top<div id=in>block</div></span>\
         <span id=second>second</span></div>",
    );
    assert_eq!(p.rect("in")[0], 0);
    assert!(p.rect("in")[1] > 0, "below the text before it");
    assert_eq!(p.rect("second")[1], 0, "next item is beside, not below");
}

/// A block inside a link is still part of the link.
#[test]
fn block_in_a_link_is_clickable() {
    let p = page("<a id=link href='vfs://next'>x<div id=card style='height:30px'>card</div></a>");
    let link = p.node("link");
    let card = p.text("card")[0].0;
    let root = p.0.layout_root.as_ref().expect("laid out");
    let hit = root.hit_test(card.x + 2.0, card.y + 2.0).expect("hit");
    let doc = p.0.document.as_ref().expect("document");
    let mut node = Some(hit);
    while let Some(n) = node
        && n != link
    {
        node = doc.get(n).parent;
    }
    assert_eq!(node, Some(link));
}

// -------------------------------------------------------------------
// Floats inside a line, block-level replaced boxes
// -------------------------------------------------------------------

#[test]
fn float_in_a_line_sits_beside_the_text_before_it() {
    let p = page(
        "<div id=box style='width:300px'>Title \
         <span id=edit style='float:right;width:40px;height:10px'></span>more</div>",
    );
    assert_eq!(p.rect("edit"), [260, 0, 40, 10]);
    assert!(
        p.text("box")
            .iter()
            .all(|(r, _)| r.y == p.text("box")[0].0.y)
    );
}

/// A left float moves the text that was already on its line.
#[test]
fn left_float_in_a_line_pushes_the_text_right() {
    let p = page(
        "<div id=box style='width:300px'>Title \
         <span id=f style='float:left;width:40px;height:10px'></span>more</div>",
    );
    assert_eq!(p.rect("f")[..2], [0, 0]);
    assert!(p.text("box").iter().all(|(r, _)| r.x >= 40.0));
}

#[test]
fn float_that_does_not_fit_starts_below_the_line() {
    let p = page(
        "<div id=box style='width:100px'>Title \
         <span id=f style='float:right;width:95px;height:10px'></span></div>",
    );
    let (title, f) = (p.text("box")[0].0, p.rect("f"));
    assert_eq!(f[0], 5);
    assert!(
        f[1] as f32 >= title.y + title.height - 0.5,
        "{f:?} {title:?}"
    );
}

#[test]
fn block_images_center_with_auto_margins() {
    let p = page(
        "<img id=c width=100 height=20 style='display:block;margin:0 auto'>\
         <img id=l width=100 height=20 style='display:block;margin-left:auto'>\
         <img id=pct height=20 style='display:block;width:50%;margin:5px auto'>\
         <input id=i style='display:block;width:200px;margin:auto'>",
    );
    assert_eq!(p.rect("c"), [190, 0, 100, 20]);
    assert_eq!(p.rect("l"), [380, 20, 100, 20]);
    assert_eq!(p.rect("pct"), [120, 45, 240, 20]);
    // (With its border.)
    assert_eq!(p.rect("i")[0], 139);
}

#[test]
fn block_image_sits_beside_a_float() {
    let p = page(
        "<div style='float:left;width:60px;height:50px'></div>\
         <img id=i width=100 height=20 style='display:block'>",
    );
    assert_eq!(p.rect("i"), [60, 0, 100, 20]);
}

/// `box-sizing: border-box` sizes a block image or control edge to edge.
#[test]
fn block_replaced_border_box_width() {
    let p = page(
        "<div style='width:300px'><input id=i style='display:block;box-sizing:border-box;\
         width:100%;padding:8px'><img id=m height=20 style='display:block;\
         box-sizing:border-box;width:100px;padding:8px;border:2px solid'></div>",
    );
    assert_eq!(p.rect("i")[2], 300);
    assert_eq!(p.rect("m")[2], 100);
}

/// Lines are not split over columns, but they wrap and take space.
#[test]
fn text_directly_in_a_multicol_box_wraps() {
    let p = page(&format!(
        "<div id=cols style='width:200px;columns:2'>{WORDS}</div>\
         <div id=plain style='width:200px'>{WORDS}</div>"
    ));
    assert_eq!(p.rect("cols")[2..], p.rect("plain")[2..]);
    assert_eq!(lines(&p, "cols"), lines(&p, "plain"));
}
