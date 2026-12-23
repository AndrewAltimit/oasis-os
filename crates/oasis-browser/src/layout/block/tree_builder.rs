//! DOM-to-layout-tree construction.
//!
//! Walks the DOM tree and builds a corresponding [`LayoutBox`] tree,
//! handling element box type determination, replaced elements, pseudo-
//! elements (`::before`/`::after`), anonymous box wrapping, and
//! insignificant whitespace elimination.

use super::{TextMeasurer, is_out_of_flow, layout_block_with_height, offset_descendant};
use crate::css::values::types::{BlendMode, Isolation};
use crate::css::values::{
    BackgroundImage, BorderRadius, Clear, ComputedStyle, Dimension, Display, Float, ListStyleType,
    Position, SharedStyle, VerticalAlign, WhiteSpace,
};
use crate::html::dom::{Document, ElementData, NodeId, NodeKind, TagName};
use crate::layout::box_model::*;
use crate::layout::positioning::apply_positioning;
use oasis_types::backend::Color;

use std::collections::HashMap;

/// Build a layout tree from a styled DOM tree.
///
/// Starts from the `<body>` element (or the document root if no body
/// is found). The returned `LayoutBox` is the root block box with its
/// dimensions laid out to fit the given viewport.
///
/// `base_url` and `image_info` are used to resolve `<img>` elements to
/// their intrinsic dimensions from decoded images. Pass `None` and an
/// empty map when image data is not available.
pub fn build_layout_tree(
    doc: &Document,
    styles: &[Option<SharedStyle>],
    measurer: &dyn TextMeasurer,
    viewport_width: f32,
    viewport_height: f32,
    base_url: Option<&str>,
    image_info: &HashMap<String, (u32, u32)>,
) -> LayoutBox {
    let start_node = doc.body().unwrap_or(doc.root);
    let style = styles
        .get(start_node)
        .and_then(|s| s.clone())
        .unwrap_or_else(|| {
            let style = ComputedStyle {
                display: Display::Block,
                ..ComputedStyle::default()
            };
            style.into()
        });

    let mut root = LayoutBox::new(BoxType::Block, style, Some(start_node));

    // Collect child IDs to avoid holding a borrow on the node while
    // recursing into `build_children` (which also borrows `doc`).
    let children = doc.get(start_node).children.clone();
    let child_boxes = build_children(doc, &children, styles, base_url, image_info);
    root.children = wrap_anonymous(split_inlines(doc, child_boxes), &root.style);
    collapse_spaces(&mut root.children, false);

    root.html = doc
        .body()
        .and_then(|body| doc.get(body).parent)
        .and_then(|html| {
            let style = styles.get(html)?.clone()?;
            Some(Box::new(LayoutBox::new(BoxType::Block, style, Some(html))))
        });

    relayout_tree(&mut root, measurer, viewport_width, viewport_height);
    root
}

/// Drop the white space that starts a text after a text ending in white
/// space, whatever inline elements the two are in (CSS Text 3 §4.1.1).
/// `after_space` tells whether such a text comes before `boxes`; returns
/// whether one comes after them.
fn collapse_spaces(boxes: &mut [LayoutBox], mut after_space: bool) -> bool {
    for b in boxes {
        if let Some(text) = &mut b.text {
            if !matches!(b.style.white_space, WhiteSpace::Normal | WhiteSpace::NoWrap) {
                after_space = false;
                continue;
            }
            let space = |c: char| c.is_ascii_whitespace();
            if after_space && text.starts_with(space) {
                *text = text.trim_start_matches(space).to_string();
            }
            after_space = text.ends_with(space) || after_space && text.is_empty();
        } else if is_out_of_flow(b) || b.style.float != Float::None {
            collapse_spaces(&mut b.children, false);
        } else if matches!(b.box_type, BoxType::Inline) {
            after_space = collapse_spaces(&mut b.children, after_space);
        } else {
            collapse_spaces(&mut b.children, false);
            after_space = false;
        }
    }
    after_space
}

/// Lay out a tree built by [`build_layout_tree`] again, in place, for a
/// `viewport_width` x `viewport_height` viewport: after its content
/// changed (decoded image sizes) or for a new viewport. The geometry is
/// the same as building the tree afresh; boxes, their canvas state and
/// textures are kept.
pub fn relayout_tree(
    root: &mut LayoutBox,
    measurer: &dyn TextMeasurer,
    viewport_width: f32,
    viewport_height: f32,
) {
    // Layout from the root.
    root.dimensions.content.x = 0.0;
    root.dimensions.content.y = 0.0;
    layout_block_with_height(root, viewport_width, Some(viewport_height), measurer);

    // Shift root content origin to include root's own box-model edges.
    // layout_block_children no longer adds parent padding to children,
    // so the root's edges must be baked into content.x/y.
    let dx =
        root.dimensions.margin.left + root.dimensions.border.left + root.dimensions.padding.left;
    let dy = root.dimensions.margin.top + root.dimensions.border.top + root.dimensions.padding.top;
    if dx != 0.0 || dy != 0.0 {
        offset_descendant(root, dx, dy);
    }

    // Apply CSS positioning (relative/absolute/fixed) as a post-pass.
    let viewport_rect = Rect::new(0.0, 0.0, viewport_width, viewport_height);
    apply_positioning(root, viewport_rect, measurer);

    // `<html>` is as wide as the viewport and as tall as the body with its
    // margins, unless it has a height.
    let body = root.dimensions.margin_box();
    if let Some(html) = &mut root.html {
        let resolve = |d: Dimension| match d {
            Dimension::Px(px) => Some(px),
            Dimension::Percent(p) => Some(viewport_height * p / 100.0),
            _ => None,
        };
        let height = resolve(html.style.height).unwrap_or(body.y + body.height);
        let height = height.max(resolve(html.style.min_height).unwrap_or(0.0));
        html.dimensions.content = Rect::new(0.0, 0.0, viewport_width, height);
        html.clamp_geometry();
    }
    root.clamp_geometry();
    root.measure_rows();
}

/// Recursively build child layout boxes for a list of DOM node IDs.
pub(super) fn build_children(
    doc: &Document,
    children: &[NodeId],
    styles: &[Option<SharedStyle>],
    base_url: Option<&str>,
    image_info: &HashMap<String, (u32, u32)>,
) -> Vec<LayoutBox> {
    // White space next to a block is at the start or end of a line, where
    // it has no effect: most of that in a page needs no box.
    let is_block = |i: usize| {
        let node = children.get(i)?;
        let style = styles.get(*node)?.as_ref()?;
        Some(is_flow_block(style))
    };
    let mut boxes = Vec::with_capacity(children.len());
    for (i, &child_id) in children.iter().enumerate() {
        let beside_block =
            is_block(i + 1) == Some(true) || i.checked_sub(1).and_then(is_block) == Some(true);
        build_box_for_node(
            doc,
            child_id,
            styles,
            base_url,
            image_info,
            beside_block,
            &mut boxes,
        );
    }
    boxes
}

/// Build the layout box for a DOM node and append it to `out`. Nothing
/// is appended for `display: none`, comments, and nodes without styles.
///
/// This is the recursive step of layout-tree construction, so its stack
/// frame (plus `build_children`'s) is multiplied by the DOM depth, up to
/// the tree builder's nesting cap. A `LayoutBox` is ~1.7 KB, so the
/// frame must not hold any by value: all per-element work lives in the
/// out-of-line [`begin_box_for_node`], which hands back heap boxes, and
/// the final move into `out` happens in [`push_box`]. This took a
/// 256-deep page from ~12 KB of stack per level (overflowing a 1 MiB
/// Windows main thread) to a few hundred bytes.
fn build_box_for_node(
    doc: &Document,
    node_id: NodeId,
    styles: &[Option<SharedStyle>],
    base_url: Option<&str>,
    image_info: &HashMap<String, (u32, u32)>,
    beside_block: bool,
    out: &mut Vec<LayoutBox>,
) {
    match begin_box_for_node(doc, node_id, styles, base_url, image_info, beside_block) {
        BoxStart::Skip => {},
        BoxStart::Leaf(lb) => push_box(out, lb),
        BoxStart::Container {
            mut lb,
            before,
            after,
        } => {
            // Collect child IDs to avoid holding a borrow on the node
            // while recursing into `build_children`.
            let child_ids = doc.get(node_id).children.clone();
            let mut child_boxes = build_children(doc, &child_ids, styles, base_url, image_info);

            // Insert ::before and ::after pseudo-element boxes.
            if let Some(before) = before {
                insert_box(&mut child_boxes, 0, before);
            }
            if let Some(after) = after {
                push_box(&mut child_boxes, after);
            }

            if matches!(lb.box_type, BoxType::Inline) && is_anchor(doc, node_id) {
                mark_link(&mut child_boxes, node_id);
            }

            lb.children = match lb.box_type {
                BoxType::Flex | BoxType::Grid => wrap_flex_items(doc, child_boxes, &lb.style),
                // (The box around it takes its blocks out.)
                BoxType::Inline => split_inlines(doc, child_boxes),
                BoxType::TableWrapper => fix_table(split_inlines(doc, child_boxes), &lb.style),
                BoxType::TableRowGroup => fix_row_group(split_inlines(doc, child_boxes), &lb.style),
                BoxType::TableRow => fix_row(split_inlines(doc, child_boxes), &lb.style),
                _ => wrap_anonymous(split_inlines(doc, child_boxes), &lb.style),
            };
            push_box(out, lb);
        },
    }
}

fn is_anchor(doc: &Document, node: NodeId) -> bool {
    matches!(&doc.get(node).kind, NodeKind::Element(e) if e.tag == TagName::A)
}

/// Note in the boxes of an inline `<a>` that they are its content.
fn mark_link(boxes: &mut [LayoutBox], link: NodeId) {
    for b in boxes {
        b.link.get_or_insert(link);
        if matches!(b.box_type, BoxType::Inline) {
            mark_link(&mut b.children, link);
        }
    }
}

/// Move a heap layout box into `out` (out of line so the by-value
/// temporary never lands in the recursive frame).
#[inline(never)]
fn push_box(out: &mut Vec<LayoutBox>, lb: Box<LayoutBox>) {
    out.push(*lb);
}

/// [`push_box`] at an index.
#[inline(never)]
fn insert_box(out: &mut Vec<LayoutBox>, index: usize, lb: Box<LayoutBox>) {
    out.insert(index, *lb);
}

/// First, non-recursive half of [`build_box_for_node`].
enum BoxStart {
    /// No box (`display: none`, comments, closed `<details>` content…).
    Skip,
    /// A finished box with no DOM children to recurse into.
    Leaf(Box<LayoutBox>),
    /// A box whose DOM children still have to be built, plus its
    /// `::before` / `::after` boxes.
    Container {
        lb: Box<LayoutBox>,
        before: Option<Box<LayoutBox>>,
        after: Option<Box<LayoutBox>>,
    },
}

#[inline(never)]
fn begin_box_for_node(
    doc: &Document,
    node_id: NodeId,
    styles: &[Option<SharedStyle>],
    base_url: Option<&str>,
    image_info: &HashMap<String, (u32, u32)>,
    beside_block: bool,
) -> BoxStart {
    let node = doc.get(node_id);

    match &node.kind {
        NodeKind::Element(elem) => {
            let Some(style) = styles.get(node_id).and_then(Option::clone) else {
                return BoxStart::Skip;
            };
            if style.display == Display::None {
                return BoxStart::Skip;
            }

            // Hide children of closed <details> (except <summary>).
            // A <details> element without the `open` attribute hides all
            // non-<summary> children.
            if elem.tag != TagName::Summary
                && let Some(parent_id) = node.parent
                && let NodeKind::Element(parent_elem) = &doc.get(parent_id).kind
                && parent_elem.tag == TagName::Details
                && parent_elem.get_attribute("open").is_none()
            {
                return BoxStart::Skip;
            }

            // Determine box type.
            let box_type = box_type_for_element(elem, &style);

            // Handle <canvas> as a replaced element.
            if elem.tag == TagName::Canvas {
                let w = elem
                    .get_attribute("width")
                    .and_then(|v| v.parse::<u32>().ok())
                    .unwrap_or(300);
                let h = elem
                    .get_attribute("height")
                    .and_then(|v| v.parse::<u32>().ok())
                    .unwrap_or(150);
                let state = std::rc::Rc::new(std::cell::RefCell::new(
                    crate::canvas::CanvasState::new(w, h),
                ));
                let replaced = ReplacedContent::Canvas { state };
                let mut lb = LayoutBox::new(BoxType::Replaced(replaced), style, Some(node_id));
                lb.children = Vec::new();
                return BoxStart::Leaf(Box::new(lb));
            }

            // Handle <svg> as a replaced element.
            if elem.tag == TagName::Svg
                && let Some(svg_elem) = crate::svg::parse_svg_with_styles(doc, node_id, styles)
            {
                let replaced = ReplacedContent::Svg {
                    element: std::rc::Rc::new(svg_elem),
                };
                let mut lb = LayoutBox::new(BoxType::Replaced(replaced), style, Some(node_id));
                lb.children = Vec::new();
                return BoxStart::Leaf(Box::new(lb));
            }

            // Handle <textarea> as a replaced element.
            if elem.tag == TagName::Textarea {
                let value = collect_text_content(doc, node_id);
                let placeholder = elem.get_attribute("placeholder").unwrap_or("").to_string();
                let rows = elem
                    .get_attribute("rows")
                    .and_then(|v| v.parse::<u32>().ok())
                    .unwrap_or(2);
                let cols = elem
                    .get_attribute("cols")
                    .and_then(|v| v.parse::<u32>().ok())
                    .unwrap_or(20);
                let replaced = ReplacedContent::TextArea {
                    value,
                    placeholder,
                    rows,
                    cols,
                };
                let mut lb = LayoutBox::new(BoxType::Replaced(replaced), style, Some(node_id));
                lb.children = Vec::new();
                return BoxStart::Leaf(Box::new(lb));
            }

            // Handle <select> specially: find selected/first <option> text.
            if elem.tag == TagName::Select {
                let (label, options, selected_index) = find_select_info(doc, node_id);
                let replaced = ReplacedContent::SelectBox {
                    label,
                    open: false,
                    options,
                    selected_index,
                };
                let mut lb = LayoutBox::new(BoxType::Replaced(replaced), style, Some(node_id));
                lb.children = Vec::new();
                return BoxStart::Leaf(Box::new(lb));
            }

            // Handle <button> specially: collect child text for label.
            if elem.tag == TagName::Button {
                let text = collect_text_content(doc, node_id);
                let label = if !text.trim().is_empty() {
                    text.trim().to_string()
                } else {
                    elem.get_attribute("value").unwrap_or("Button").to_string()
                };
                let replaced = ReplacedContent::SubmitButton { label };
                let mut lb = LayoutBox::new(BoxType::Replaced(replaced), style, Some(node_id));
                lb.children = Vec::new();
                return BoxStart::Leaf(Box::new(lb));
            }

            // Handle replaced elements.
            if let Some(replaced) = replaced_content(elem, base_url, image_info) {
                let mut lb = LayoutBox::new(BoxType::Replaced(replaced), style, Some(node_id));
                lb.children = Vec::new();
                return BoxStart::Leaf(Box::new(lb));
            }

            // Generate ::before pseudo-element content.
            let before_box = make_pseudo_box(&style.before_style);

            // Generate ::after pseudo-element content.
            let after_box = make_pseudo_box(&style.after_style);

            let mut lb = LayoutBox::new(box_type, style, Some(node_id));

            if matches!(lb.box_type, BoxType::TableCell) {
                lb.cell_span = CellSpan::from_attrs(
                    elem.get_attribute("colspan"),
                    elem.get_attribute("rowspan"),
                );
            }

            BoxStart::Container {
                lb: Box::new(lb),
                before: before_box.map(Box::new),
                after: after_box.map(Box::new),
            }
        },
        NodeKind::Text(text) => {
            // (Between inline siblings white space is the space of
            // `<em>hello</em> <strong>world</strong>`.)
            if text.trim().is_empty() && (beside_block || in_table_structure(doc, node.parent)) {
                return BoxStart::Skip;
            }
            let mut inline_style = find_inherited_style(doc, node_id, styles);
            if !leaves_no_box(&inline_style) {
                // The parent is a box of its own: its text is in that
                // box's normal flow, and neither floats nor is
                // positioned a second time. (An inline parent has its
                // effects on its text's fragments, so those keep its
                // `position`.)
                inline_style.float = Float::None;
                inline_style.clear = Clear::None;
                inline_style.position = Position::Static;
                inline_style.opacity = 1.0;
                inline_style.filters = Vec::new();
                inline_style.backdrop_filters = Vec::new();
                inline_style.mix_blend_mode = BlendMode::Normal;
                inline_style.mask_image = BackgroundImage::None;
                inline_style.clip_path = None;
                inline_style.will_change_promotes_layer = false;
                inline_style.isolation = Isolation::Auto;
                inline_style.vertical_align = VerticalAlign::Baseline;
            }
            strip_decorations(&mut inline_style);
            inline_style.display = Display::Inline;
            // (Every word of the text gets a copy of this style.)
            inline_style.before_style = None;
            inline_style.after_style = None;
            let mut lb = LayoutBox::new(BoxType::Inline, inline_style, Some(node_id));
            lb.text = Some(text.clone());
            BoxStart::Leaf(Box::new(lb))
        },
        NodeKind::Comment(_) | NodeKind::Document => BoxStart::Skip,
    }
}

/// Whether an element with this style is inline: laid out as what is on
/// its lines, which has a copy of the style.
pub(crate) fn leaves_no_box(style: &ComputedStyle) -> bool {
    style.display == Display::Inline && !blockified(style)
}

/// Remove what the box of an element draws, on every line for an inline
/// one, from the style its text has: the text repeated it (an outline
/// around every word).
pub(crate) fn strip_decorations(style: &mut ComputedStyle) {
    style.background_color = Color::rgba(0, 0, 0, 0);
    style.background_image = BackgroundImage::None;
    style.more_backgrounds = None;
    style.border_radius = BorderRadius::default();
    style.outline_width = 0.0;
    style.box_shadow = Vec::new();
}

/// Whether an element with this style is a block in normal flow.
fn is_flow_block(style: &ComputedStyle) -> bool {
    !blockified(style)
        && matches!(
            style.display,
            Display::Block
                | Display::FlowRoot
                | Display::ListItem
                | Display::Flex
                | Display::Grid
                | Display::Table
        )
}

fn blockified(style: &ComputedStyle) -> bool {
    style.float != Float::None || matches!(style.position, Position::Absolute | Position::Fixed)
}

/// Determine the box type for an element node based on its tag and
/// computed style.
fn box_type_for_element(_elem: &ElementData, style: &ComputedStyle) -> BoxType {
    match style.display {
        // Floating and absolute positioning blockify (CSS 2.1 §9.7).
        Display::Inline
        | Display::InlineBlock
        | Display::TableRowGroup
        | Display::TableRow
        | Display::TableCell
        | Display::TableCaption
            if blockified(style) =>
        {
            BoxType::Block
        },
        Display::Block | Display::FlowRoot => BoxType::Block,
        Display::Inline => BoxType::Inline,
        Display::InlineBlock => BoxType::InlineBlock,
        Display::Flex | Display::InlineFlex => BoxType::Flex,
        Display::Grid | Display::InlineGrid => BoxType::Grid,
        Display::ListItem => {
            let marker = resolve_list_marker(style);
            BoxType::ListItem { marker }
        },
        Display::Table => BoxType::TableWrapper,
        Display::TableRowGroup => BoxType::TableRowGroup,
        // (Only a table makes something else of its caption.)
        Display::TableCaption => BoxType::Block,
        Display::TableRow => BoxType::TableRow,
        Display::TableCell => BoxType::TableCell,
        Display::None => BoxType::Block, // unreachable in practice
    }
}

/// Resolve the list marker type from the computed style.
fn resolve_list_marker(style: &ComputedStyle) -> ListMarker {
    use crate::layout::box_model::ListMarkerStyle;
    match &style.list_style_type {
        ListStyleType::Disc => ListMarker::Disc,
        ListStyleType::Circle => ListMarker::Circle,
        ListStyleType::Square => ListMarker::Square,
        ListStyleType::Decimal => ListMarker::Ordered(ListMarkerStyle::Decimal, 1),
        ListStyleType::DecimalLeadingZero => {
            ListMarker::Ordered(ListMarkerStyle::DecimalLeadingZero, 1)
        },
        ListStyleType::LowerAlpha => ListMarker::Ordered(ListMarkerStyle::LowerAlpha, 1),
        ListStyleType::UpperAlpha => ListMarker::Ordered(ListMarkerStyle::UpperAlpha, 1),
        ListStyleType::LowerRoman => ListMarker::Ordered(ListMarkerStyle::LowerRoman, 1),
        ListStyleType::UpperRoman => ListMarker::Ordered(ListMarkerStyle::UpperRoman, 1),
        ListStyleType::Custom(name) => {
            ListMarker::Ordered(ListMarkerStyle::Custom(name.clone()), 1)
        },
        ListStyleType::None => ListMarker::None,
    }
}

/// Create a layout box for a `::before` or `::after` pseudo-element.
fn make_pseudo_box(pseudo_style: &Option<Box<ComputedStyle>>) -> Option<LayoutBox> {
    let ps = pseudo_style.as_ref()?;
    let content_text = ps.content.as_ref()?;
    let box_type = match ps.display {
        Display::None => return None,
        // `display: table` / `block` with `clear: both` is the clearfix
        // idiom: it must be a block for `clear` to apply. (The box holds
        // only text, so the other block-level displays lay out the same.)
        Display::Block
        | Display::FlowRoot
        | Display::Table
        | Display::Flex
        | Display::Grid
        | Display::ListItem => BoxType::Block,
        _ if blockified(ps) => BoxType::Block,
        _ => BoxType::Inline,
    };
    let mut pseudo = (**ps).clone();
    pseudo.before_content = None;
    pseudo.after_content = None;
    pseudo.before_style = None;
    pseudo.after_style = None;
    pseudo.content = Some(content_text.clone());
    let mut pb = LayoutBox::new(box_type, pseudo, None);
    if content_text.is_empty() {
        return Some(pb);
    }
    let mut style = if matches!(pb.box_type, BoxType::Inline) {
        let mut style = ComputedStyle::clone(&pb.style);
        strip_decorations(&mut style);
        style
    } else {
        ComputedStyle::inherit(&pb.style)
    };
    copy_inline_formatting(&mut style, &pb.style);
    style.display = Display::Inline;
    let mut text = LayoutBox::new(BoxType::Inline, style, None);
    text.text = Some(content_text.clone());
    pb.children.push(text);
    Some(pb)
}

/// Check if an element is a replaced element and return its content.
///
/// For `<img>` elements, uses decoded image intrinsic dimensions when
/// HTML width/height attributes are missing.
fn replaced_content(
    elem: &ElementData,
    base_url: Option<&str>,
    image_info: &HashMap<String, (u32, u32)>,
) -> Option<ReplacedContent> {
    match elem.tag {
        TagName::Img => {
            let (width, height) = image_size(elem, base_url, image_info);
            let alt = elem.get_attribute("alt").unwrap_or("").to_string();
            Some(ReplacedContent::Image {
                width,
                height,
                texture: None,
                alt,
                atlas_region: None,
            })
        },
        TagName::Hr => Some(ReplacedContent::HorizontalRule),
        TagName::Br => Some(ReplacedContent::LineBreak),
        TagName::Input => {
            let input_type = elem
                .get_attribute("type")
                .unwrap_or("text")
                .to_ascii_lowercase();
            match input_type.as_str() {
                "hidden" => None,
                "submit" | "button" | "reset" => {
                    let label = elem
                        .get_attribute("value")
                        .unwrap_or(if input_type == "submit" {
                            "Submit"
                        } else if input_type == "reset" {
                            "Reset"
                        } else {
                            "Button"
                        })
                        .to_string();
                    Some(ReplacedContent::SubmitButton { label })
                },
                "checkbox" => {
                    let checked = elem.get_attribute("checked").is_some();
                    Some(ReplacedContent::Checkbox { checked })
                },
                "radio" => {
                    let checked = elem.get_attribute("checked").is_some();
                    Some(ReplacedContent::RadioButton { checked })
                },
                _ => {
                    // text, password, search, etc.
                    let is_password = input_type == "password";
                    let value = elem.get_attribute("value").unwrap_or("").to_string();
                    let placeholder = elem.get_attribute("placeholder").unwrap_or("").to_string();
                    let size = elem
                        .get_attribute("size")
                        .and_then(|v| v.parse::<u32>().ok())
                        .unwrap_or(20);
                    Some(ReplacedContent::TextInput {
                        value,
                        placeholder,
                        size,
                        is_password,
                    })
                },
            }
        },
        // TagName::Button is handled in build_box_for_node before this
        // function is called, so child text content is used for the label.
        _ => None,
    }
}

/// The size an `<img>` lays out at: its `width` / `height` attributes,
/// with the missing ones taken from the decoded image in `image_info`
/// (scaled to keep its aspect ratio when one attribute is given).
pub(crate) fn image_size(
    elem: &ElementData,
    base_url: Option<&str>,
    image_info: &HashMap<String, (u32, u32)>,
) -> (u32, u32) {
    let attr = |name| {
        elem.get_attribute(name)
            .and_then(|v| v.parse::<u32>().ok())
            .unwrap_or(0)
    };
    let (mut width, mut height) = (attr("width"), attr("height"));
    if let Some(src) = elem.src() {
        let resolved = resolve_img_src(base_url, src);
        if let Some(&(iw, ih)) = image_info.get(&resolved) {
            if width == 0 && height == 0 {
                width = iw;
                height = ih;
            } else if width == 0 && ih > 0 {
                width = (iw as f32 * height as f32 / ih as f32) as u32;
            } else if height == 0 && iw > 0 {
                height = (ih as f32 * width as f32 / iw as f32) as u32;
            }
        }
    }
    (width, height)
}

/// Find the display label for a `<select>` element.
///
/// Searches for the first `<option>` with a `selected` attribute, or
/// falls back to the first `<option>`. Returns the option's text content.
fn find_select_info(doc: &Document, select_id: NodeId) -> (String, Vec<String>, Option<usize>) {
    let mut option_labels = Vec::new();
    let mut selected_idx: Option<usize> = None;
    let mut first_option_idx: Option<usize> = None;
    for &child_id in &doc.get(select_id).children {
        if let NodeKind::Element(ref elem) = doc.get(child_id).kind
            && elem.tag == TagName::Option
        {
            let idx = option_labels.len();
            let text = collect_text_content(doc, child_id);
            let trimmed = text.trim();
            let lbl = if trimmed.is_empty() {
                "Option".to_string()
            } else {
                trimmed.to_string()
            };
            option_labels.push(lbl);
            if first_option_idx.is_none() {
                first_option_idx = Some(idx);
            }
            if elem.get_attribute("selected").is_some() {
                selected_idx = Some(idx);
            }
        }
    }
    let display_idx = selected_idx.or(first_option_idx);
    let label = match display_idx {
        Some(i) => option_labels
            .get(i)
            .cloned()
            .unwrap_or_else(|| "Select".to_string()),
        None => "Select".to_string(),
    };
    (label, option_labels, selected_idx)
}

/// Recursively collect text content from a DOM node and its descendants.
fn collect_text_content(doc: &Document, node_id: NodeId) -> String {
    let mut text = String::new();
    for &child_id in &doc.get(node_id).children {
        match &doc.get(child_id).kind {
            NodeKind::Text(t) => text.push_str(t),
            NodeKind::Element(_) => text.push_str(&collect_text_content(doc, child_id)),
            _ => {},
        }
    }
    text
}

/// Resolve an `<img src>` attribute against a base URL.
pub(crate) fn resolve_img_src(base_url: Option<&str>, src: &str) -> String {
    if let Some(key) = crate::image::data_url_key(src) {
        return key;
    }
    match base_url {
        Some(base) => {
            if let Some(base_parsed) = crate::loader::Url::parse(base) {
                base_parsed
                    .resolve(src)
                    .map(|u| u.to_string())
                    .unwrap_or_else(|| src.to_string())
            } else {
                src.to_string()
            }
        },
        None => src.to_string(),
    }
}

/// Whether `parent` is a table, row group, row or column group, whose
/// whitespace-only text children are not rendered (CSS 2.1 §17.2.1):
/// the newlines between `<tr>` / `<td>` tags drew as spaces when the
/// table ended up in inline content.
fn in_table_structure(doc: &Document, parent: Option<NodeId>) -> bool {
    parent.is_some_and(|p| {
        matches!(
            &doc.get(p).kind,
            NodeKind::Element(e) if matches!(
                e.tag,
                TagName::Table
                    | TagName::Thead
                    | TagName::Tbody
                    | TagName::Tfoot
                    | TagName::Tr
                    | TagName::Colgroup
            )
        )
    })
}

/// Walk up the DOM to find an inherited style for a text node.
fn find_inherited_style(
    doc: &Document,
    node_id: NodeId,
    styles: &[Option<SharedStyle>],
) -> SharedStyle {
    if let Some(parent_id) = doc.get(node_id).parent
        && let Some(Some(style)) = styles.get(parent_id)
    {
        return style.clone();
    }
    SharedStyle::default()
}

// -------------------------------------------------------------------
// Anonymous box wrapping
// -------------------------------------------------------------------

/// Take the in-flow blocks out of the inline boxes among `children` (CSS
/// 2.1 §9.2.1.1): an inline box around a block is broken into the inline
/// content before the block, the block, and the inline content after it,
/// all siblings.
#[inline(never)]
fn split_inlines(doc: &Document, children: Vec<LayoutBox>) -> Vec<LayoutBox> {
    let holds_block = |c: &LayoutBox| {
        matches!(c.box_type, BoxType::Inline)
            && c.style.float == Float::None
            && c.children.iter().any(LayoutBox::is_in_flow_block)
    };
    if !children.iter().any(holds_block) {
        return children;
    }
    let mut out = Vec::with_capacity(children.len() + 2);
    for child in children {
        if holds_block(&child) {
            split_inline(doc, child, &mut out);
        } else {
            out.push(child);
        }
    }
    out
}

/// Append the parts of an inline box that holds blocks to `out`. A part
/// only gets a box of its own when that matters: inline content for the
/// background, padding, ... of the inline (whose left edge is on the first
/// one and right edge on the last), blocks to stay part of the link they
/// are in.
fn split_inline(doc: &Document, mut inline: LayoutBox, out: &mut Vec<LayoutBox>) {
    let node = inline.node;
    let relative = inline.style.position == Position::Relative;
    let is_link = node.is_some_and(|n| is_anchor(doc, n));
    let mut parts: Vec<(bool, Vec<LayoutBox>)> = Vec::new();
    for mut c in std::mem::take(&mut inline.children) {
        let block = c.is_in_flow_block();
        if block && relative && c.style.position == Position::Static {
            // Relative positioning moves the blocks inside, too.
            c.style.position = Position::Relative;
            c.style.top = inline.style.top;
            c.style.right = inline.style.right;
            c.style.bottom = inline.style.bottom;
            c.style.left = inline.style.left;
        }
        match parts.last_mut() {
            Some((b, run)) if *b == block => run.push(c),
            _ => parts.push((block, vec![c])),
        }
    }
    let last = parts.len() - 1;
    for (i, (block, mut run)) in parts.into_iter().enumerate() {
        if block {
            if is_link {
                let mut style = ComputedStyle::inherit(&inline.style);
                style.display = Display::Block;
                let mut part = LayoutBox::new(BoxType::Block, style, node);
                part.style_node = None;
                part.children = run;
                out.push(part);
            } else {
                out.append(&mut run);
            }
            continue;
        }
        let mut style = inline.style.clone();
        if i > 0 {
            style.margin_left = 0.0;
            style.margin_left_pct = None;
            style.border_left_width = 0.0;
            style.padding_left = 0.0;
            style.padding_left_pct = None;
        }
        if i < last {
            style.margin_right = 0.0;
            style.margin_right_pct = None;
            style.border_right_width = 0.0;
            style.padding_right = 0.0;
            style.padding_right_pct = None;
        }
        if crate::layout::inline::has_inline_box(&style) {
            let mut part = LayoutBox::new(BoxType::Inline, style, node);
            part.children = run;
            out.push(part);
            continue;
        }
        for c in &mut run {
            // Text belongs to the outermost inline element around it.
            if node.is_some() && matches!(c.box_type, BoxType::Inline) {
                c.node = node;
            }
        }
        out.append(&mut run);
    }
}

/// When a block box has a mix of block-level and inline-level children,
/// wrap consecutive runs of inline children in anonymous block boxes.
///
/// This ensures the block formatting context only contains block-level
/// boxes, as required by CSS 2.1. Floats and absolutely positioned blocks
/// in the middle of inline content stay in its run: they do not end the
/// line they are in.
#[inline(never)]
pub(super) fn wrap_anonymous(
    children: Vec<LayoutBox>,
    parent_style: &ComputedStyle,
) -> Vec<LayoutBox> {
    if children.is_empty() {
        return children;
    }
    let children = wrap_table_parts(children, parent_style);

    // Floats participate in the parent's block formatting context
    // even when their computed `display` is inline (CSS 2.1 §9.7 —
    // float computes-to-block for layout purposes). Treat them as
    // block-level here so they don't get swept into an anonymous
    // IFC wrapper and lose visibility to the parent's float context.
    let is_block_level = |c: &LayoutBox| c.is_block_level() || c.style.float != Float::None;

    let has_block = children.iter().any(is_block_level);
    let has_inline = children.iter().any(|c| !is_block_level(c));

    // If all children are the same level, no wrapping needed.
    if !has_block || !has_inline {
        return children;
    }

    // Mixed: wrap runs of inline children in anonymous block boxes.
    let mut result = Vec::with_capacity(children.len());
    let mut inline_run: Vec<LayoutBox> = Vec::new();

    // Whether the run has content on its line.
    let mut open_line = false;
    // (Absolutely positioned inline elements stay at their place in the
    // line, if there is one, for their static position.)
    let on_line = |c: &LayoutBox| {
        is_out_of_flow(c) && matches!(c.style.display, Display::Inline | Display::InlineBlock)
    };
    let flush = |run: &mut Vec<LayoutBox>, result: &mut Vec<LayoutBox>, has_line: bool| {
        // (An absolutely positioned block after the last text needs no
        // line to be in.)
        let text_end = run
            .iter()
            .rposition(|c| !(c.is_block_level() && is_out_of_flow(c)) || has_line && on_line(c))
            .map_or(0, |i| i + 1);
        let trailing = run.split_off(text_end);
        if !run.is_empty() {
            result.push(make_anonymous_block(std::mem::take(run), parent_style));
        }
        result.extend(trailing);
    };
    for child in children {
        if !is_block_level(&child) {
            open_line |= !child.text.as_deref().is_some_and(|t| t.trim().is_empty())
                && !matches!(
                    child.box_type,
                    BoxType::Replaced(ReplacedContent::LineBreak)
                );
            inline_run.push(child);
        } else if open_line && child.takes_no_space() || on_line(&child) {
            inline_run.push(child);
        } else {
            flush(&mut inline_run, &mut result, open_line);
            open_line = false;
            result.push(child);
        }
    }
    flush(&mut inline_run, &mut result, open_line);

    result
}

/// An anonymous box of a table around `children`.
fn anonymous_table_box(
    box_type: BoxType,
    display: Display,
    children: Vec<LayoutBox>,
    parent_style: &ComputedStyle,
) -> LayoutBox {
    let mut b = make_anonymous_block(children, parent_style);
    b.box_type = box_type;
    b.style.display = display;
    b
}

/// Sort `children` into those a part of a table can hold, by `is_part`,
/// and runs of others, which `wrap` puts in anonymous boxes. Space between
/// the parts is dropped, and absolutely positioned boxes are kept.
fn wrap_misplaced(
    children: Vec<LayoutBox>,
    is_part: impl Fn(&LayoutBox) -> bool,
    wrap: impl Fn(Vec<LayoutBox>) -> LayoutBox,
) -> Vec<LayoutBox> {
    let mut out = Vec::with_capacity(children.len());
    let mut run: Vec<LayoutBox> = Vec::new();
    let flush = |run: &mut Vec<LayoutBox>, out: &mut Vec<LayoutBox>| {
        if run.iter().any(|c| !is_blank_text(c)) {
            out.push(wrap(std::mem::take(run)));
        }
        run.clear();
    };
    for child in children {
        if is_part(&child) || is_out_of_flow(&child) {
            flush(&mut run, &mut out);
            out.push(child);
        } else {
            run.push(child);
        }
    }
    flush(&mut run, &mut out);
    out
}

fn is_blank_text(b: &LayoutBox) -> bool {
    b.text.as_deref().is_some_and(|t| t.trim().is_empty())
}

/// The rows, row groups and caption of a table: anything else in it is in
/// an anonymous row, whose cells it is (CSS 2.1 §17.2.1).
fn fix_table(children: Vec<LayoutBox>, style: &ComputedStyle) -> Vec<LayoutBox> {
    let is_caption = |c: &LayoutBox| c.style.display == Display::TableCaption && !is_out_of_flow(c);
    let mut out = wrap_misplaced(
        children,
        |c| matches!(c.box_type, BoxType::TableRowGroup | BoxType::TableRow) || is_caption(c),
        |run| anonymous_row(run, style),
    );
    // The caption is laid out as a first row of one cell across the table.
    for i in 0..out.len() {
        if is_caption(&out[i]) {
            let mut caption = out.remove(i);
            caption.box_type = BoxType::TableCell;
            caption.cell_span = CellSpan::CAPTION;
            out.insert(0, anonymous_row(vec![caption], style));
        }
    }
    out
}

fn fix_row_group(children: Vec<LayoutBox>, style: &ComputedStyle) -> Vec<LayoutBox> {
    wrap_misplaced(
        children,
        |c| matches!(c.box_type, BoxType::TableRow),
        |run| anonymous_row(run, style),
    )
}

fn anonymous_row(children: Vec<LayoutBox>, style: &ComputedStyle) -> LayoutBox {
    let cells = fix_row(children, style);
    anonymous_table_box(BoxType::TableRow, Display::TableRow, cells, style)
}

fn fix_row(children: Vec<LayoutBox>, style: &ComputedStyle) -> Vec<LayoutBox> {
    wrap_misplaced(
        children,
        |c| matches!(c.box_type, BoxType::TableCell),
        |run| {
            let content = wrap_anonymous(run, style);
            anonymous_table_box(BoxType::TableCell, Display::TableCell, content, style)
        },
    )
}

/// Put rows and cells that are not in a table in an anonymous one (CSS 2.1
/// §17.2.1).
fn wrap_table_parts(children: Vec<LayoutBox>, parent_style: &ComputedStyle) -> Vec<LayoutBox> {
    let is_part = |c: &LayoutBox| {
        let part = matches!(
            c.box_type,
            BoxType::TableRowGroup | BoxType::TableRow | BoxType::TableCell
        );
        part && !c.takes_no_space()
    };
    if !children.iter().any(is_part) {
        return children;
    }
    let mut out = Vec::with_capacity(children.len());
    let mut run: Vec<LayoutBox> = Vec::new();
    let flush = |run: &mut Vec<LayoutBox>, out: &mut Vec<LayoutBox>| {
        let end = run.iter().rposition(is_part).map_or(0, |i| i + 1);
        let rest = run.split_off(end);
        if !run.is_empty() {
            let rows = fix_table(std::mem::take(run), parent_style);
            out.push(anonymous_table_box(
                BoxType::TableWrapper,
                Display::Table,
                rows,
                parent_style,
            ));
        }
        out.extend(rest);
    };
    for child in children {
        if is_part(&child) || !run.is_empty() && is_blank_text(&child) {
            run.push(child);
        } else {
            flush(&mut run, &mut out);
            out.push(child);
        }
    }
    flush(&mut run, &mut out);
    out
}

/// Turn a flex or grid container's children into items (CSS Flexbox
/// §4): each inline element child (`<a>`, `<span>`) is blockified into
/// its own anonymous item carrying its flex properties, consecutive
/// text runs share one, and whitespace-only runs are dropped. Without
/// this an all-inline container (a nav bar of links) handed bare inline
/// boxes to block layout, which sized each one 0 x 0.
#[inline(never)]
pub(super) fn wrap_flex_items(
    doc: &Document,
    children: Vec<LayoutBox>,
    parent_style: &ComputedStyle,
) -> Vec<LayoutBox> {
    // (The rows of a `<table style="display:flex">` make one item.)
    let mut children = wrap_table_parts(children, parent_style);
    for child in &mut children {
        child.style.display = match child.style.display {
            Display::InlineFlex => Display::Flex,
            Display::InlineGrid => Display::Grid,
            other => other,
        };
    }
    if !children
        .iter()
        .any(|c| matches!(c.box_type, BoxType::Inline))
    {
        return children;
    }
    let is_blank = |c: &LayoutBox| c.text.as_deref().is_some_and(|t| t.trim().is_empty());
    let mut out = Vec::with_capacity(children.len());
    let mut text_run: Vec<LayoutBox> = Vec::new();
    let flush = |run: &mut Vec<LayoutBox>, out: &mut Vec<LayoutBox>| {
        if !run.is_empty() && !run.iter().all(is_blank) {
            // A text run's item: initial flex properties, none of the
            // container's box properties.
            out.push(make_anonymous_block(std::mem::take(run), parent_style));
        }
        run.clear();
    };
    for child in children {
        if !matches!(child.box_type, BoxType::Inline) {
            flush(&mut text_run, &mut out);
            out.push(child);
        } else if child.text.is_some() {
            text_run.push(child);
        } else {
            flush(&mut text_run, &mut out);
            out.push(blockified_flex_item(doc, child));
        }
    }
    flush(&mut text_run, &mut out);
    out
}

/// Blockify an inline element child of a flex / grid container (CSS
/// Display §2.7): the item box takes the element's whole style as a
/// block (its `margin-left: auto`, padding, width, background, flex
/// properties, `position`, ...), and the element's inline box inside
/// it keeps only what its text inherits, so nothing is applied twice.
fn blockified_flex_item(doc: &Document, mut child: LayoutBox) -> LayoutBox {
    let mut item_style = child.style.clone();
    item_style.display = Display::Block;
    let mut inner = ComputedStyle::inherit(&child.style);
    copy_inline_formatting(&mut inner, &child.style);
    child.style = inner.into();
    let (node, style_node) = (child.node, child.style_node.take());
    let mut content = split_inlines(doc, vec![child]);
    for part in &mut content {
        if part.is_inline_level() && part.node == node {
            part.node = None;
        }
    }
    let mut item = make_anonymous_block(wrap_anonymous(content, &item_style), &item_style);
    item.style = item_style;
    item.node = node;
    item.style_node = style_node;
    item
}

/// The non-inherited properties an anonymous block needs from the box it
/// stands in for to lay out its inline content the same way.
fn copy_inline_formatting(style: &mut ComputedStyle, from: &ComputedStyle) {
    style.overflow_wrap = from.overflow_wrap;
    style.word_break = from.word_break;
    style.tab_size = from.tab_size;
}

/// Create an anonymous block box wrapping the given inline children.
///
/// Starts from the parent's *inherited* properties so that inline
/// content inside the anonymous block retains the correct font-size,
/// color, line-height, text-align, etc. Non-inherited ones keep their
/// initial values: a clone of the parent would repeat its `position`,
/// `opacity`, `transform`, `filter`, shadows, background image and
/// overflow clip on every anonymous box (a `position: fixed` flex nav
/// drew all its links on top of each other at 0,0).
pub(crate) fn make_anonymous_block(
    children: Vec<LayoutBox>,
    parent_style: &ComputedStyle,
) -> LayoutBox {
    let mut style = ComputedStyle::inherit(parent_style);
    copy_inline_formatting(&mut style, parent_style);
    style.display = Display::Block;
    LayoutBox {
        box_type: BoxType::Anonymous,
        dimensions: Dimensions::default(),
        children,
        node: None,
        style_node: None,
        style: style.into(),
        text: None,
        dirty: true,
        background_textures: Vec::new(),
        mask_image_data: None,
        cell_span: CellSpan::default(),
        sizing: SizingState::default(),
        inline_source: None,
        collapsed_borders: None,
        link: None,
        layering: Layering::default(),
        html: None,
    }
}
