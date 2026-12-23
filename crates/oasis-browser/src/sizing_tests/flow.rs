//! Normal flow: margins, lines and inline boxes, tables, blocks beside
//! floats. The expected places follow from the rule each test names. Text
//! is 10 px with 20 px lines unless it says otherwise: its glyph cells are
//! as tall as the font, 0.85 of that above the baseline, and centred in
//! the line height (CSS 2.1 §10.8.1). So the baseline is 13.5 px down.

use super::*;
use crate::layout::box_model::ListMarker;

fn text_page(html: &str) -> Page {
    page(&format!(
        "<style>body{{font:10px/20px sans-serif}} p{{margin:0}}</style>{html}"
    ))
}

impl Page {
    /// The boxes of an inline element, one per line.
    fn pieces(&self, id: &str) -> Vec<&LayoutBox> {
        fn walk<'a>(b: &'a LayoutBox, node: usize, out: &mut Vec<&'a LayoutBox>) {
            if b.node == Some(node) && b.text.is_none() {
                out.push(b);
            }
            b.children.iter().for_each(|c| walk(c, node, out));
        }
        let mut out = Vec::new();
        let root = self.0.layout_root.as_ref().expect("laid out");
        walk(root, self.node(id), &mut out);
        out
    }

    /// Top of the first text in `#id`.
    fn text_top(&self, id: &str) -> f32 {
        self.text(id)[0].0.y
    }
}

// -- Margins (CSS 2.1 §8.3.1) ---------------------------------------

#[test]
fn margins_of_first_and_last_children_are_their_parents() {
    let inner = "<div id=b style='margin:20px 0;height:10px'></div>";
    let around = |style: &str| {
        text_page(&format!(
            "<div style='height:10px'></div><div id=a style='{style}'>{inner}</div>\
             <div id=c style='height:5px'></div>"
        ))
    };
    let p = around("");
    assert_eq!(p.rect("a"), [0, 30, 480, 10]);
    assert_eq!(p.rect("b"), [0, 30, 480, 10]);
    assert_eq!(p.rect("c")[1], 60);
    // Not through a border or out of a new formatting context.
    let p = around("border:1px solid");
    assert_eq!(p.rect("a"), [0, 10, 480, 52]);
    let p = around("overflow:hidden");
    assert_eq!(p.rect("a"), [0, 10, 480, 50]);
    assert_eq!((p.rect("b")[1], p.rect("c")[1]), (30, 60));
}

#[test]
fn margins_collapse_through_empty_blocks_and_with_negative_ones() {
    let p = text_page(
        "<div style='height:10px;margin-bottom:10px'></div>\
         <div style='margin:30px 0 15px'><div style='margin:5px 0'></div></div>\
         <div id=a style='height:10px;margin:20px 0'></div>\
         <div id=b style='height:10px;margin-top:-5px'></div>",
    );
    assert_eq!(p.rect("a")[1], 10 + 30);
    assert_eq!(p.rect("b")[1], 50 + 20 - 5);
}

/// Text beside blocks is in an anonymous block, which has no margins to
/// make up for those around it.
#[test]
fn text_keeps_the_margins_of_the_blocks_around_it() {
    let p = text_page(
        "<div id=w>before<p id=p style='margin:10px 0;height:20px'></p>\
         <span id=s style='background:red'>after</span></div>",
    );
    assert_eq!(p.rect("p")[1], 30);
    assert_eq!(p.text_top("w"), 5.0);
    assert_eq!(p.text("w")[1].0.y, 60.0 + 5.0);
    assert_eq!(p.rect("w")[3], 80);
}

// -- Lines (CSS 2.1 §10.8) ------------------------------------------

#[test]
fn text_is_in_the_middle_of_its_line_height() {
    let p = text_page("<div id=a style='line-height:40px'>text</div>");
    assert_eq!(p.rect("a")[3], 40);
    assert_eq!(p.text_top("a"), 15.0);
}

#[test]
fn inline_level_boxes_are_aligned_to_the_baseline() {
    let image = |align: &str| {
        text_page(&format!(
            "<div id=l>x<img id=i width=40 height=40 style='vertical-align:{align}'></div>"
        ))
    };
    // On the baseline: 6.5 px of the line are below it.
    let p = image("baseline");
    let line = p.border("l");
    assert_eq!((line.height, p.border("i").y), (46.5, 0.0));
    assert_eq!(p.text_top("l"), 40.0 - 8.5);
    // Its middle half an x-height (a quarter of an em) above.
    let p = image("middle");
    assert_eq!((p.border("l").height, p.border("i").y), (40.0, 0.0));
    assert_eq!(p.text_top("l"), 22.5 - 8.5);
    let p = image("bottom");
    assert_eq!(p.border("l").height, 40.0);
    assert_eq!(p.text_top("l"), 40.0 - 20.0 + 5.0);

    // An inline-block has the baseline of its last line, unless it clips.
    let block = |style: &str| {
        text_page(&format!(
            "<div id=l>x<span style='display:inline-block;{style}'>one<br>two</span></div>"
        ))
    };
    assert_eq!(block("").text_top("l"), 25.0);
    assert_eq!(block("overflow:hidden").text_top("l"), 40.0 - 8.5);
}

/// Floating and absolute positioning make blocks of table parts (CSS 2.1
/// §9.7), which are not in the table then.
#[test]
fn table_parts_out_of_flow_are_blocks() {
    let p = text_page(
        "<div style='position:relative;height:50px'>\
         <i id=a style='display:table-cell;position:absolute;left:30px;top:5px;width:40px'>a</i>\
         <i id=f style='display:table-cell;float:right;width:20px'>f</i></div>\
         <table id=t style='border-spacing:0'><tr id=r style='position:absolute;top:7px;left:9px'>\
         <td>x</td></tr></table>",
    );
    assert_eq!(p.rect("a"), [30, 5, 40, 20]);
    assert_eq!(p.rect("f"), [460, 0, 20, 20]);
    assert_eq!(p.rect("t")[3], 0);
    assert_eq!(p.rect("r")[..2], [9, 7]);
}

/// White space collapses across inline elements (CSS Text 3 §4.1.1).
#[test]
fn spaces_collapse_across_elements() {
    let p = text_page("<div id=l>a <b> b </b> <i>c</i></div><div id=m>a b c</div>");
    let end = |id| p.text(id).last().map(|t| t.0.x + t.0.width);
    assert_eq!(end("l"), end("m"));
}

/// White space between inline boxes is a space, whatever else their parent
/// holds and whatever tags they have (CSS Text 3 §4.1.1).
#[test]
fn spaces_between_inline_boxes_stay() {
    let p = text_page(
        "<div id=l><div style='display:inline-block'>a</div> <b>b</b> <i>c</i><div>d</div></div>\
         <div><div id=m style='display:inline-block'>a b c</div></div>",
    );
    let c = p.0.layout_root.as_ref().map(|_| p.text("l"));
    let end = c.and_then(|t| {
        t.iter()
            .filter(|t| t.1 == "c")
            .map(|t| t.0.x + t.0.width)
            .next()
    });
    assert_eq!(end, Some(p.border("m").width));
}

/// The padding and border of a page's rules are around a control's text,
/// once, wherever the control is; a button's `width` includes them (HTML
/// §15.5.2).
#[test]
fn controls_have_their_padding() {
    let button = "font-size:10px;padding:10px;border:1px solid red";
    for (outside, float) in [
        ("", ""),
        ("display:flex", ""),
        ("", "float:left"),
        ("", "display:block"),
        ("", "position:absolute"),
        ("display:grid;justify-items:start;align-items:start", ""),
    ] {
        let p = page(&format!(
            "<div style='width:200px;{outside};align-items:flex-start'>\
             <button id=a style='{button};width:100px;{float}'>x</button></div>"
        ));
        let r = p.border("a");
        assert_eq!((r.width, r.height), (100.0, 32.0), "{outside} {float}");
    }
}

/// `inline-flex` boxes are on a line and shrink to fit; as flex items they
/// are blocks (CSS Display 3 §2.7).
#[test]
fn inline_flex_boxes_are_on_the_line() {
    let boxed = "display:inline-flex;padding:4px;gap:6px";
    let p = text_page(&format!(
        "<div id=l>x<a id=a style='{boxed}'><i style='width:10px'></i>\
         <i style='width:20px'></i></a><a id=b style='{boxed}'>text</a></div>\
         <div style='display:flex;flex-direction:column'><a id=c style='{boxed}'>x</a></div>"
    ));
    let (x, a, b) = (p.text("l")[0].0, p.border("a"), p.border("b"));
    assert_eq!((a.x, a.width), (x.x + x.width, 44.0));
    assert_eq!(b.x, a.x + a.width);
    // On one baseline.
    assert_eq!(p.text_top("b"), x.y);
    assert_eq!(p.rect("c")[2], 480);
}

#[test]
fn superscripts_are_raised() {
    let p = text_page("<div id=l>x<sup id=s>2</sup><sub>3</sub></div>");
    let tops: Vec<f32> = p.text("l").iter().map(|(r, _)| r.y).collect();
    let baseline = tops[0] + 8.5;
    let ascent = 8.3 * 0.85;
    assert!((tops[1] - (baseline - 10.0 / 3.0 - ascent)).abs() < 0.01);
    assert!((tops[2] - (baseline + 10.0 / 5.0 - ascent)).abs() < 0.01);
}

/// Horizontal margins, borders and padding take up space on the line,
/// vertical ones none (CSS 2.1 §10.6.1).
#[test]
fn inline_elements_have_boxes() {
    let p = text_page(
        "<div id=l>aa<span id=s style='padding:3px 10px;border:2px solid;margin:9px 5px'>bb\
         </span>cc</div>",
    );
    let text = p.text("l");
    let (a, b, c) = (text[0].0, text[1].0, text[2].0);
    let s = p.border("s");
    assert_eq!(p.border("l").height, 20.0);
    assert_eq!(s.x, a.x + a.width + 5.0);
    assert_eq!(b.x, s.x + 12.0);
    assert_eq!(s.width, b.width + 24.0);
    assert_eq!(c.x, s.x + s.width + 5.0);
    // Around the text and beyond it, over the line above and below.
    assert!(s.y < 0.0 && s.y + s.height > 20.0, "{s:?}");
}

/// `box-decoration-break: slice` (CSS Fragmentation 3 §5.4).
#[test]
fn an_inline_box_on_two_lines_is_open_where_it_breaks() {
    let p = text_page(
        "<div id=l style='width:60px'><span id=s style='border:2px solid;padding:0 5px'>\
         several words here</span></div>",
    );
    let pieces = p.pieces("s");
    assert!(pieces.len() > 1);
    let sides = |b: &LayoutBox| (b.dimensions.border.left, b.dimensions.border.right);
    assert_eq!(sides(pieces[0]), (2.0, 0.0));
    assert_eq!(sides(pieces[pieces.len() - 1]), (0.0, 2.0));
    let ys: Vec<f32> = pieces.iter().map(|b| b.dimensions.content.y).collect();
    assert!(ys.windows(2).all(|w| w[1] - w[0] == 20.0), "{ys:?}");
}

/// A line cannot break where no space or other opportunity is (CSS Text 3
/// §5.1), whatever elements start or end there.
#[test]
fn words_do_not_break_at_element_boundaries() {
    let p = text_page("<div id=l style='width:1px'>aa <b>so</b>, (<i>it</i>) <u>x</u> y</div>");
    let mut lines: Vec<(f32, String)> = Vec::new();
    for (r, t) in p.text("l") {
        match lines.last_mut() {
            Some((y, line)) if *y == r.y => line.push_str(t.trim()),
            _ => lines.push((r.y, t.trim().to_string())),
        }
    }
    let lines: Vec<&str> = lines.iter().map(|(_, t)| t.as_str()).collect();
    assert_eq!(lines, ["aa", "so,", "(it)", "x", "y"]);
    // Shrink-to-fit agrees about what fits on a line.
    let p = text_page(
        "<div id=f style='float:left'>aa <b style='padding:0 10px'>so</b>, x</div>\
         <div id=m style='width:min-content;clear:left'>aa <b style='padding:0 10px'>so</b>,</div>",
    );
    assert_eq!(p.rect("f")[3], 20);
    assert_eq!(p.rect("m")[3], 40);
}

/// An inherited `line-height` in px stays that (CSS 2.1 §10.8.1), and
/// `list-style` of a list reaches its items (CSS Lists 3 §3).
#[test]
fn line_heights_and_list_styles_are_inherited() {
    let p = text_page(
        "<div style='line-height:30px'><p id=p style='font-size:14px'>x</p></div>\
         <ul style='list-style:none'><li id=i>a<ul id=u><li>b</ul></ul>",
    );
    assert_eq!(p.rect("p")[3], 30);
    let BoxType::ListItem { marker } = &p.boxed("i").box_type else {
        panic!("not a list item");
    };
    assert!(matches!(marker, ListMarker::None));
    // HTML §15.3.7: lists in lists have no vertical margins.
    assert_eq!(p.rect("i")[3], 40);
}

// -- Absolutely positioned boxes ------------------------------------

/// The static position is where the box would have been (CSS 2.1 §10.3.7).
#[test]
fn the_static_position_follows_text_align() {
    let p = text_page(
        "<style>b{position:absolute}</style><p style='text-align:center'><b id=a>x</b></p>\
         <p id=l style='text-align:center'>words<b id=b>x</b></p>\
         <p style='text-align:right'><b id=c>x</b></p>",
    );
    assert_eq!(p.rect("a")[0], 240);
    let words = p.text("l")[0].0;
    assert_eq!(p.border("b").x, words.x + words.width);
    assert!((words.x + words.width / 2.0 - 240.0).abs() < 0.6);
    assert_eq!(p.rect("c")[0], 480);
}

/// A relatively positioned inline element is a containing block, too (CSS
/// 2.1 §10.1).
#[test]
fn absolute_boxes_are_placed_by_a_relative_inline_element() {
    for tag in ["i", "div"] {
        let p = text_page(&format!(
            "<div>some text <span id=r style='position:relative'>hover<{tag} id=a \
             style='position:absolute;top:100%;left:0;width:10px;height:5px'></{tag}></span></div>"
        ));
        let (r, a) = (p.border("r"), p.border("a"));
        assert!(r.x > 20.0);
        assert_eq!((a.x, a.y), (r.x, r.y + r.height), "<{tag}>");
    }
}

// -- Tables ---------------------------------------------------------

/// Two cells share the wider of their borders, and the last ones that of
/// the table (CSS 2.1 §17.6.2).
#[test]
fn collapsed_borders_are_shared() {
    let p = text_page(
        "<style>td{padding:0;width:50px;height:20px}</style>\
         <table id=t style='border-collapse:collapse;border:3px solid;padding:9px'>\
         <tr><td id=a style='border:4px solid'><td id=b style='border:2px solid'></table>",
    );
    let widths = |id: &str| {
        let b = p.boxed(id).dimensions.border;
        [b.top, b.right, b.bottom, b.left]
    };
    assert_eq!(widths("a"), [4.0, 0.0, 4.0, 4.0]);
    assert_eq!(widths("b"), [3.0, 3.0, 3.0, 4.0]);
    assert_eq!(p.rect("t"), [0, 0, 4 + 50 + 4 + 50 + 3, 28]);
    assert_eq!(p.rect("b")[0], 54);
}

/// `border-bottom` of a row or a row group is common for rules between
/// rows (the borders of rows only exist in the collapsing model).
#[test]
fn rows_have_borders() {
    let p = text_page(
        "<style>table{border-collapse:collapse} td{padding:0;border:0;width:50px;height:20px}\
         </style><table><thead style='border-bottom:3px solid'><tr><td>h</thead>\
         <tr id=r style='border-bottom:2px solid'><td id=a>1<tr><td id=b>2</table>",
    );
    assert_eq!(p.boxed("a").dimensions.border.top, 3.0);
    assert_eq!(p.boxed("b").dimensions.border.top, 2.0);
    assert_eq!(p.rect("r"), [0, 20, 50, 23]);
}

/// Missing parts of a table are made up (CSS 2.1 §17.2.1).
#[test]
fn table_parts_get_the_boxes_they_miss() {
    let p = text_page(
        "<style>.c{display:table-cell;width:50px;height:20px}</style>\
         <div id=t style='display:table;width:200px'>\n<div id=a class=c></div>\n\
         <div id=b class=c></div>\n</div>\
         <div><div id=c class=c></div><div id=d class=c></div></div>\
         <div style='display:table'><div id=e style='width:30px;height:10px'></div></div>\
         <p id=end>x</p>",
    );
    assert_eq!(p.rect("a"), [0, 0, 100, 20]);
    assert_eq!(p.rect("b"), [100, 0, 100, 20]);
    assert_eq!(p.rect("c"), [0, 20, 50, 20]);
    assert_eq!(p.rect("d"), [50, 20, 50, 20]);
    assert_eq!(p.rect("e"), [0, 40, 30, 10]);
    assert_eq!(p.rect("end")[1], 50);
}

/// CSS 2.1 §17.5.2 (an `auto` width is that of the columns), §17.5.3 and
/// HTML §15.3.8 (cells centre their content).
#[test]
fn tables_shrink_to_fit_and_centre_their_cells() {
    let p = text_page(
        "<style>table{border-spacing:0}td{padding:0}</style><table id=t style='margin:0 auto'>\
         <caption id=cap style='padding:0'>cap</caption>\
         <tr id=r style='height:60px'><td><p id=a style='width:80px;height:20px'></p>\
         <td style='vertical-align:top'><p id=b style='width:20px;height:20px'></p></table>\
         <table id=u style='height:90px'><tr id=v><td>x</table>",
    );
    assert_eq!(p.rect("cap"), [190, 0, 100, 20]);
    assert_eq!(p.rect("t"), [190, 0, 100, 80]);
    assert_eq!(p.rect("r"), [190, 20, 100, 60]);
    assert_eq!(p.rect("a"), [190, 40, 80, 20]);
    assert_eq!(p.rect("b"), [270, 20, 20, 20]);
    assert_eq!(p.rect("v")[3], 90);
}

/// HTML §15.3.8: cells are 2px apart with 1px of padding, and have lines
/// around them only with a `border` attribute.
#[test]
fn table_defaults_have_no_grid_lines() {
    let p = text_page(
        "<table id=t><tr><td id=a><p style='width:40px;height:20px'></p></table>\
         <table id=u border=3><tr><td id=b><p style='width:40px;height:20px'></p></table>\
         <table id=v cellspacing=0 cellpadding=5><tr><td id=c>\
         <p style='width:40px;height:20px'></p></table>",
    );
    assert_eq!(p.boxed("a").dimensions.border.top, 0.0);
    assert_eq!(p.rect("a"), [2, 2, 42, 22]);
    assert_eq!(p.rect("t"), [0, 0, 46, 26]);
    assert_eq!(p.boxed("u").dimensions.border.left, 3.0);
    assert_eq!(p.boxed("b").dimensions.border.left, 1.0);
    assert_eq!(p.rect("u"), [0, 26, 54, 34]);
    assert_eq!(p.rect("v"), [0, 60, 50, 30]);
}

/// A column with a percentage makes the table so wide that its content
/// fits into that share (CSS Tables §4.1).
#[test]
fn percentage_columns_widen_a_shrink_to_fit_table() {
    let p = text_page(
        "<style>table{border-spacing:0}td{padding:0}</style>\
         <table id=t><tr><td id=a width=25%><td id=b><p style='width:90px;height:9px'></p>\
         <td id=c width=25%></table>",
    );
    assert_eq!(p.rect("t")[2], 180);
    assert_eq!(p.rect("a")[2], 45);
    assert_eq!(p.rect("b"), [45, 0, 90, 9]);
}

/// Absolutely positioned images and controls take no space.
#[test]
fn absolute_replaced_elements_leave_the_flow() {
    let p = text_page(
        "<div id=a><img id=i width=20 height=100 style='position:absolute;top:50px'>\
         <p id=p>x</p></div><div id=b>x<input id=k style='position:absolute'></div>",
    );
    assert_eq!(p.rect("i"), [0, 50, 20, 100]);
    assert_eq!(p.rect("a"), [0, 0, 480, 20]);
    assert_eq!(p.rect("p")[1], 0);
    assert_eq!(p.rect("b")[3], 20);
    assert_eq!(p.rect("k")[1], 20);
}

/// The space at the start of a line is gone, so it is no place to break
/// before something too wide (it left an empty line).
#[test]
fn space_before_a_wide_box_makes_no_empty_line() {
    let p = text_page(
        "<style>div{width:60px} .w{display:inline-block;width:90px;height:20px;vertical-align:top}\
         </style>\
         <div id=a> <i id=i class=w></i> <u></u></div>\
         <div id=b><b style='background:red'> <i class=w></i></b></div>\
         <div id=c> <span>wwwwwwwwwwwwwwwwwwwww</span></div>\
         <div id=d>x <i class=w></i></div>\
         <div id=e style='overflow-wrap:anywhere'> <span>wwwwwwwwwwww</span></div>",
    );
    assert_eq!(p.rect("a"), [0, 0, 60, 20]);
    assert_eq!(p.rect("i")[0], 0);
    assert_eq!(p.rect("b")[3], 20);
    assert_eq!(p.rect("c")[3], 20);
    assert_eq!(p.rect("d")[3], 40);
    assert_eq!(p.text("e")[0].0.y, 105.0);
}

/// The rows of a table that is a flex container are in an anonymous table,
/// and `align` moves the table itself (HTML §15.3.8).
#[test]
fn flex_and_aligned_tables() {
    let p = text_page(
        "<style>table{border-spacing:0}td{padding:0} p{width:50px;height:10px}</style>\
         <table style='display:flex'><tr><td id=a><p></p><td id=b><p></p></table>\
         <table id=c align=center><tr><td><p></p></table>\
         <table id=r align=right><tr><td><p></p></table>",
    );
    assert_eq!(p.rect("a"), [0, 0, 50, 10]);
    assert_eq!(p.rect("b"), [50, 0, 50, 10]);
    assert_eq!(p.rect("c"), [215, 10, 50, 10]);
    assert_eq!(p.rect("r"), [430, 20, 50, 10]);
}

/// CSS Display 3 §2.3: `flow-root` is a block that contains its floats
/// and the margins of its children. (An empty table keeps its height.)
#[test]
fn flow_root_contains_floats_and_margins() {
    let p = text_page(
        "<div id=a style='display:flow-root'><p style='float:left;width:9px;height:30px'></p>\
         </div><div id=b style='display:flow-root'><p id=c style='margin:10px;height:5px'></p>\
         </div><div id=t style='display:table;height:15px'></div><p id=end>x</p>",
    );
    assert_eq!(p.rect("a"), [0, 0, 480, 30]);
    assert_eq!(p.rect("b"), [0, 30, 480, 25]);
    assert_eq!(p.rect("c")[1], 40);
    assert_eq!(p.rect("end")[1], 70);
}

// -- Flex (Flexbox §8.3, §9.4) --------------------------------------

#[test]
fn flex_items_align_by_their_baselines() {
    let p = text_page(
        "<div id=f style='display:flex;align-items:baseline'>\
         <div id=a style='font-size:30px;line-height:40px'>A</div><div id=b>b</div>\
         <div id=c style='width:5px;height:10px'></div>\
         <div id=d style='align-self:flex-end'>d</div></div>",
    );
    // Baselines: 5 + 25.5 and 5 + 8.5 down, and the bottom without text.
    assert_eq!(p.border("a").y, 0.0);
    assert_eq!(p.border("b").y, 30.5 - 13.5);
    assert_eq!(p.border("c").y, 30.5 - 10.0);
    assert_eq!(p.rect("f")[3], 40);
    assert_eq!(p.rect("d")[1], 20);
}

#[test]
fn the_lines_of_a_flex_column_are_as_wide_as_their_items() {
    let column = |align: &str| {
        text_page(&format!(
            "<style>#f{{display:flex;flex-flow:column wrap;height:100px;width:300px;gap:10px;\
             align-content:{align}}} #f>div{{height:40px}}</style><div id=f><div id=a></div>\
             <div id=b><p style='width:80px'></p></div><div id=c style='width:60px'></div></div>"
        ))
    };
    let p = column("flex-start");
    assert_eq!(p.rect("a"), [0, 0, 80, 40], "stretched to its line");
    assert_eq!(p.rect("b"), [0, 50, 80, 40]);
    assert_eq!(p.rect("c"), [90, 0, 60, 40]);
    // The lines share the 150 px left over.
    let p = column("stretch");
    assert_eq!(p.rect("a"), [0, 0, 155, 40]);
    assert_eq!(p.rect("c"), [165, 0, 60, 40]);
}

// -- Floats (CSS 2.1 §9.5) ------------------------------------------

/// A formatting context overlaps no float along its whole height.
#[test]
fn formatting_contexts_are_beside_all_the_floats_they_reach() {
    let floats = "<div style='float:left;width:100px;height:20px'></div>\
                  <div style='float:left;clear:left;width:200px;height:100px'></div>";
    let p = text_page(&format!(
        "{floats}<div id=a style='overflow:hidden'><p style='height:15px'></p></div>"
    ));
    assert_eq!(p.rect("a"), [100, 0, 380, 15]);
    let p = text_page(&format!(
        "{floats}<div id=a style='overflow:hidden'><p style='height:60px'></p></div>"
    ));
    assert_eq!(p.rect("a"), [200, 0, 280, 60]);
    let p = text_page(&format!(
        "{floats}<div id=a style='overflow:hidden;width:300px;height:60px'></div>"
    ));
    assert_eq!(p.rect("a"), [0, 120, 300, 60]);
}

/// Laying boxes out again for the size they got does not multiply with
/// the nesting depth.
#[test]
fn retried_layouts_do_not_explode_with_depth() {
    use crate::layout::block::LAYOUT_CALLS;
    let count = |open: &str, close: &str, depth: usize| {
        let html = format!("{}x{}", open.repeat(depth), close.repeat(depth));
        let before = LAYOUT_CALLS.get();
        text_page(&html);
        LAYOUT_CALLS.get() - before
    };
    for (open, close) in [
        (
            "<div style='float:left;width:9px;height:2px'></div>\
             <div style='float:left;clear:left;width:19px;height:9px'></div>\
             <div style='overflow:hidden'>",
            "</div>",
        ),
        (
            "<div style='display:flex;flex-flow:column wrap;height:99px'>",
            "</div>",
        ),
    ] {
        let (ten, twenty) = (count(open, close, 10), count(open, close, 20));
        assert!(twenty < 4 * ten, "{ten} -> {twenty} layouts: {open}");
    }
}
