//! Styles for a zoomed page.

use std::sync::Arc;

use super::apply::MAX_FONT_SIZE;
use super::computed::ComputedStyle;
use super::types::{
    BackgroundImage, BackgroundPosition, BackgroundSize, BorderRadius, ClipLength, ClipPath,
    ClipRadius, Dimension, FilterFunction, GradientLength, GradientStop, GridTemplate,
    GridTrackSize, RadialSize, TrackBreadth, TransformFunction, VerticalAlign,
};

impl ComputedStyle {
    /// Multiply every length by `z`: laid out in a viewport as many times
    /// as large, the page looks the same, only larger.
    pub fn zoom(&mut self, z: f32) {
        for v in [
            &mut self.margin_top,
            &mut self.margin_right,
            &mut self.margin_bottom,
            &mut self.margin_left,
            &mut self.padding_top,
            &mut self.padding_right,
            &mut self.padding_bottom,
            &mut self.padding_left,
            &mut self.font_size,
            &mut self.line_height,
            &mut self.text_indent,
            &mut self.letter_spacing,
            &mut self.word_spacing,
            &mut self.border_spacing,
            &mut self.text_underline_offset,
            &mut self.outline_offset,
            &mut self.gap,
            &mut self.column_gap,
            &mut self.row_gap,
            &mut self.column_width,
        ] {
            *v *= z;
        }
        self.font_size = self.font_size.min(MAX_FONT_SIZE);
        for v in [
            &mut self.border_top_width,
            &mut self.border_right_width,
            &mut self.border_bottom_width,
            &mut self.border_left_width,
            &mut self.outline_width,
        ] {
            // (Lines do not vanish.)
            *v = (*v * z).max(v.min(1.0));
        }
        for d in [
            &mut self.width,
            &mut self.height,
            &mut self.max_width,
            &mut self.min_width,
            &mut self.max_height,
            &mut self.min_height,
            &mut self.top,
            &mut self.right,
            &mut self.bottom,
            &mut self.left,
            &mut self.flex_basis,
        ] {
            if let Dimension::Px(v) = d {
                *v *= z;
            }
        }
        for v in [&mut self.text_decoration_thickness, &mut self.perspective] {
            option(v, z);
        }
        if let VerticalAlign::Length(v) = &mut self.vertical_align {
            *v *= z;
        }
        radius(&mut self.border_radius, z);
        for s in &mut self.box_shadow {
            for v in [&mut s.offset_x, &mut s.offset_y, &mut s.blur, &mut s.spread] {
                *v *= z;
            }
        }
        if let Some(s) = &mut self.text_shadow {
            for v in [&mut s.offset_x, &mut s.offset_y, &mut s.blur] {
                *v *= z;
            }
        }

        image(&mut self.background_image, z);
        image(&mut self.mask_image, z);
        size(&mut self.background_size, z);
        size(&mut self.mask_size, z);
        position(&mut self.background_position, z);
        position(&mut self.mask_position, z);
        if let Some(more) = &mut self.more_backgrounds {
            let more = Arc::make_mut(more);
            more.images.iter_mut().for_each(|i| image(i, z));
            more.sizes.iter_mut().for_each(|s| size(s, z));
            more.positions.iter_mut().for_each(|p| position(p, z));
        }

        template(&mut self.grid_template_columns, z);
        template(&mut self.grid_template_rows, z);
        self.grid_auto_rows.iter_mut().for_each(|t| track(t, z));
        self.grid_auto_columns.iter_mut().for_each(|t| track(t, z));

        self.transforms.iter_mut().for_each(|t| transform(t, z));
        if let Some(o) = &mut self.transform_origin {
            o.x *= z;
            o.y *= z;
            o.z *= z;
        }
        if let Some(o) = &mut self.perspective_origin {
            o.x *= z;
            o.y *= z;
        }
        for f in self.filters.iter_mut().chain(&mut self.backdrop_filters) {
            if let FilterFunction::Blur(v) = f {
                *v *= z;
            }
        }
        if let Some(clip) = &mut self.clip_path {
            clip_path(clip, z);
        }
        let generated = [&mut self.before_style, &mut self.after_style];
        for style in generated.into_iter().flatten() {
            style.zoom(z);
        }
    }
}

fn option(v: &mut Option<f32>, z: f32) {
    if let Some(v) = v {
        *v *= z;
    }
}

fn radius(r: &mut BorderRadius, z: f32) {
    for v in [
        &mut r.top_left,
        &mut r.top_right,
        &mut r.bottom_right,
        &mut r.bottom_left,
    ] {
        // (Negative: a percentage.)
        if *v > 0.0 {
            *v *= z;
        }
    }
}

fn length(l: &mut GradientLength, z: f32) {
    l.px *= z;
}

fn stops(stops: &mut [GradientStop], z: f32) {
    stops.iter_mut().for_each(|s| s.px *= z);
}

fn image(image: &mut BackgroundImage, z: f32) {
    match image {
        BackgroundImage::None | BackgroundImage::Url(_) => {},
        BackgroundImage::Gradient(g) => stops(&mut g.stops, z),
        BackgroundImage::RadialGradient(g) => {
            stops(&mut g.stops, z);
            length(&mut g.center.0, z);
            length(&mut g.center.1, z);
            if let RadialSize::Explicit(x, y) = &mut g.size {
                length(x, z);
                length(y, z);
            }
        },
        // (Its stops are angles.)
        BackgroundImage::ConicGradient(g) => {
            length(&mut g.center.0, z);
            length(&mut g.center.1, z);
        },
    }
}

fn size(size: &mut BackgroundSize, z: f32) {
    if let BackgroundSize::Explicit(w, h) = size {
        for v in [w, h].into_iter().flatten() {
            // (Negative: a percentage.)
            if *v > 0.0 {
                *v *= z;
            }
        }
    }
}

fn position(p: &mut BackgroundPosition, z: f32) {
    if p.x_is_px {
        p.x *= z;
    }
    if p.y_is_px {
        p.y *= z;
    }
    p.offset.0 *= z;
    p.offset.1 *= z;
}

fn template(t: &mut GridTemplate, z: f32) {
    t.tracks.iter_mut().for_each(|t| track(t, z));
    if let Some(repeat) = &mut t.auto_repeat {
        repeat.tracks.iter_mut().for_each(|t| track(t, z));
    }
}

fn track(track: &mut GridTrackSize, z: f32) {
    match track {
        GridTrackSize::Px(v) | GridTrackSize::FitContent(v) => *v *= z,
        GridTrackSize::Minmax(min, max) => {
            for breadth in [min, max] {
                if let TrackBreadth::Px(v) = breadth {
                    *v *= z;
                }
            }
        },
        _ => {},
    }
}

fn transform(t: &mut TransformFunction, z: f32) {
    match t {
        TransformFunction::Translate(x, y) => {
            *x *= z;
            *y *= z;
        },
        TransformFunction::Translate3d(x, y, d) => {
            *x *= z;
            *y *= z;
            *d *= z;
        },
        TransformFunction::TranslateZ(v) | TransformFunction::Perspective(v) => *v *= z,
        TransformFunction::Matrix(.., x, y) => {
            *x *= z;
            *y *= z;
        },
        TransformFunction::Matrix3d(m) => m[12..15].iter_mut().for_each(|v| *v *= z),
        _ => {},
    }
}

fn clip_length(l: &mut ClipLength, z: f32) {
    if let ClipLength::Px(v) | ClipLength::Sum(_, v) = l {
        *v *= z;
    }
}

fn clip_path(clip: &mut ClipPath, z: f32) {
    let clip_radius = |r: &mut ClipRadius| {
        if let ClipRadius::Length(l) = r {
            clip_length(l, z);
        }
    };
    match clip {
        ClipPath::Inset {
            top,
            right,
            bottom,
            left,
            radius: r,
        } => {
            for l in [top, right, bottom, left] {
                clip_length(l, z);
            }
            radius(r, z);
        },
        ClipPath::Rect {
            top,
            right,
            bottom,
            left,
        } => {
            for v in [top, right, bottom, left] {
                option(v, z);
            }
        },
        ClipPath::Circle { cx, cy, r } => {
            clip_length(cx, z);
            clip_length(cy, z);
            clip_radius(r);
        },
        ClipPath::Ellipse { cx, cy, rx, ry } => {
            clip_length(cx, z);
            clip_length(cy, z);
            clip_radius(rx);
            clip_radius(ry);
        },
        ClipPath::Polygon { points, .. } => {
            *points = points
                .iter()
                .map(|&(mut x, mut y)| {
                    clip_length(&mut x, z);
                    clip_length(&mut y, z);
                    (x, y)
                })
                .collect();
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cascade::{CascadeContext, style_tree};
    use crate::parser::Stylesheet;
    use oasis_html::tokenizer::Tokenizer;
    use oasis_html::tree_builder::TreeBuilder;

    #[test]
    fn only_lengths_are_zoomed() {
        let doc = TreeBuilder::build(Tokenizer::new("<p id=a>x</p>").tokenize());
        let sheet = Stylesheet::parse(
            "#a { margin: 3px; width: 50%; height: 10px; border-radius: 4px 50%; flex-grow: 2;
             grid-template-columns: 1fr 20px minmax(5px, 30%); opacity: .5; line-height: 2;
             clip-path: circle(calc(50% + 6px) at 1px 10%); transform: translate(2px) scale(3);
             background: linear-gradient(red 5px, blue 50%) 7px 50% / 8px 25% }",
        );
        let ctx = CascadeContext::default();
        let styles = style_tree(&doc, &[&sheet], &[], &ctx);
        let id = doc.get_element_by_id("a").expect("#a");
        let mut s = styles[id].clone().expect("style");
        let before = s.clone();
        s.zoom(2.0);
        assert_eq!((s.margin_top, s.height), (6.0, Dimension::Px(20.0)));
        assert_eq!((s.width, s.opacity), (before.width, before.opacity));
        assert_eq!(
            (s.flex_grow, s.line_height),
            (2.0, before.line_height * 2.0)
        );
        assert_eq!(s.border_radius.top_left, 8.0);
        assert_eq!(s.border_radius.top_right, before.border_radius.top_right);
        assert_eq!(
            s.grid_template_columns.tracks,
            [
                GridTrackSize::Fr(1.0),
                GridTrackSize::Px(40.0),
                GridTrackSize::Minmax(TrackBreadth::Px(10.0), TrackBreadth::Percent(30.0)),
            ]
        );
        let ClipPath::Circle { cx, cy, r } = s.clip_path.as_ref().expect("clip") else {
            panic!("{:?}", s.clip_path);
        };
        assert_eq!((cx.resolve(100.0), cy.resolve(100.0)), (2.0, 10.0));
        assert_eq!(r, &ClipRadius::Length(ClipLength::Sum(0.5, 12.0)));
        assert_eq!(s.transforms[0], TransformFunction::Translate(4.0, 0.0));
        assert_eq!(s.transforms[1], before.transforms[1]);
        let BackgroundImage::Gradient(g) = &s.background_image else {
            panic!("{:?}", s.background_image);
        };
        assert_eq!((g.stops[0].px, g.stops[1].position), (10.0, 0.5));
        let BackgroundSize::Explicit(w, h) = s.background_size else {
            panic!("{:?}", s.background_size);
        };
        let BackgroundSize::Explicit(_, h0) = before.background_size else {
            panic!("{:?}", before.background_size);
        };
        assert_eq!((w, h), (Some(16.0), h0));
        // Back to where it was.
        s.zoom(0.5);
        assert_eq!(s, before);
    }
}
