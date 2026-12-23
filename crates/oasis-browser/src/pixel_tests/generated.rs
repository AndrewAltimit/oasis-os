//! The `background` shorthand and counters in generated content.

use super::*;
use crate::layout::box_model::LayoutBox;

/// The page with `sprite.png`, 20x10 px, half red and half blue.
fn with_sprite(html: &str) -> Screen {
    let mut s = screen(html);
    let row = [[255, 0, 0, 255]; 10]
        .into_iter()
        .chain([[0, 0, 255, 255]; 10]);
    let pixels = row.flatten().collect::<Vec<u8>>().repeat(10);
    let sprite = crate::image::DecodedImage::new(20, 10, pixels);
    for url in ["sprite.png", "vfs://pixels/sprite.png", "vfs://sprite.png"] {
        s.browser
            .decoded_images
            .insert(url.to_string(), sprite.clone());
    }
    s.browser.image_info_dirty = true;
    s.browser.layout_dirty = true;
    s.paint();
    s
}

/// Position, size and repeat reach the painter from the shorthand as from
/// the longhands.
#[test]
fn background_shorthand_places_an_image() {
    let page = |style: &str| {
        with_sprite(&format!(
            "<body style='margin:0'><div style='width:100px;height:50px;{style}'></div>"
        ))
    };
    for style in [
        "background:#0f0 url(sprite.png) no-repeat 10px 5px/40px 20px",
        "background:url(sprite.png) no-repeat left 10px top 5px/40px, #0f0",
        "background:#0f0;background-image:url(sprite.png);background-repeat:no-repeat;\
         background-position:10px 5px;background-size:40px 20px",
    ] {
        let s = page(style);
        let seen = [
            (8, 10),
            (12, 10),
            (28, 23),
            (32, 7),
            (48, 23),
            (52, 10),
            (20, 27),
        ];
        let seen = seen.map(|(x, y)| s.at(x, y));
        assert_eq!(seen, [GREEN, RED, RED, BLUE, BLUE, GREEN, GREEN], "{style}");
    }
    let s = page("background:url(sprite.png) right bottom repeat-x #0f0");
    assert_eq!(
        [(1, 45), (15, 45), (95, 45), (95, 35)].map(|(x, y)| s.at(x, y)),
        [RED, BLUE, BLUE, GREEN]
    );
    // Tiles end at the box.
    let s = page("background:url(sprite.png) 90px 45px no-repeat #0f0");
    assert_eq!(
        (s.at(95, 47), s.at(105, 47), s.at(95, 52)),
        (RED, [255; 3], [255; 3])
    );
}

/// Gradients are images: `background-size`, position and repeat apply.
#[test]
fn background_gradients_are_tiled() {
    let s = screen(
        "<body style='margin:0'><div style='width:100px;height:40px;\
         background:linear-gradient(#f00,#f00) no-repeat 20px 10px/30px 10px #0f0'></div>\
         <div style='width:100px;height:40px;\
         background:linear-gradient(to right,#f00 50%,#00f 50%) 0 0/20px 20px'></div>",
    );
    let seen = [(15, 15), (25, 15), (45, 15), (55, 15), (25, 25)].map(|(x, y)| s.at(x, y));
    assert_eq!(seen, [GREEN, RED, RED, GREEN, GREEN]);
    let seen = [(5, 45), (15, 45), (25, 65), (95, 75)].map(|(x, y)| s.at(x, y));
    assert_eq!(seen, [RED, BLUE, RED, BLUE]);
}

/// The channel `c` at each of `at`, on row 20 of a 100x40 px box on white
/// with that background, is within 6 of what is expected.
#[track_caller]
fn assert_gradient(background: &str, c: usize, expected: &[(u32, u8)]) {
    let s = screen(&format!(
        "<body style='margin:0'><div style='width:100px;height:40px;background:{background}'></div>"
    ));
    let seen: Vec<_> = expected.iter().map(|&(x, _)| (x, s.at(x, 20)[c])).collect();
    let near = |(a, b): (&(u32, u8), &(u32, u8))| a.1.abs_diff(b.1) <= 6;
    assert!(
        seen.iter().zip(expected).all(near),
        "{background}: {seen:?}, not {expected:?}"
    );
}

/// Color functions, positions in % and px, several stops, stops without a
/// position and hard edges; what is beyond the ends has their color.
#[test]
fn linear_gradient_stops() {
    let at = assert_gradient;
    at(
        "linear-gradient(to right, rgb(0, 0, 0) 20%, #f00 80%)",
        0,
        &[(5, 0), (50, 128), (95, 255)],
    );
    at(
        "linear-gradient(to left, rgb(0, 0, 0) 20%, #f00 80%)",
        0,
        &[(95, 0), (50, 128), (5, 255)],
    );
    // Half of black over white.
    at(
        "linear-gradient(rgba(0,0,0,.5), rgba(0,0,0,.5))",
        1,
        &[(50, 127)],
    );
    // `transparent` does not darken.
    at(
        "linear-gradient(to right, #f00, transparent)",
        0,
        &[(20, 255), (80, 255)],
    );
    at(
        "linear-gradient(to right, #f00, transparent)",
        1,
        &[(20, 52), (80, 205)],
    );
    at(
        "linear-gradient(to right, #000 10px, #f00 30px, #000 70px, #f00 70px)",
        0,
        &[
            (5, 0),
            (20, 134),
            (30, 252),
            (50, 124),
            (68, 10),
            (72, 255),
            (95, 255),
        ],
    );
    // The one in the middle is at 60%.
    at(
        "linear-gradient(90deg, #000 20%, #f00, #000)",
        0,
        &[(10, 0), (40, 131), (60, 252)],
    );
    at(
        "linear-gradient(90deg, #f00 0 50%, #000 0)",
        0,
        &[(2, 255), (48, 255), (52, 0)],
    );
    // At an angle: (0, 20) and (100, 20) are 14% and 86% of the way.
    let hard = "linear-gradient(45deg, #f00 40%, #000 40%, #000 60%, #f00 60%)";
    at(
        hard,
        0,
        &[(20, 255), (33, 255), (39, 0), (61, 0), (67, 255), (90, 255)],
    );
    at(
        "repeating-linear-gradient(90deg, #f00 0 10px, #000 10px 20px)",
        0,
        &[(5, 255), (15, 0), (45, 255), (55, 0), (85, 255), (95, 0)],
    );
    at(
        "repeating-linear-gradient(-90deg, #f00 5px 15px, #000 15px 25px)",
        0,
        &[(98, 0), (90, 255), (80, 0), (10, 255), (2, 0)],
    );
}

/// A radial gradient keeps its transparency, is round, and reaches the
/// farthest corner.
#[test]
fn radial_gradient_stops() {
    let at = assert_gradient;
    at(
        "radial-gradient(rgba(0,0,0,.5), rgba(0,0,0,.5))",
        0,
        &[(1, 127), (50, 127), (99, 127)],
    );
    at(
        "radial-gradient(circle, transparent 20px, #000 20px 30px, transparent 30px)",
        0,
        &[
            (15, 255),
            (25, 0),
            (32, 255),
            (50, 255),
            (68, 255),
            (75, 0),
            (85, 255),
        ],
    );
    // Its left end is 1 / sqrt(2) of the way to a corner.
    at(
        "radial-gradient(#000, #f00)",
        0,
        &[(0, 180), (25, 90), (50, 3), (75, 90)],
    );
    let s = screen(
        "<body style='margin:0'><div style='width:80px;height:80px;\
         background:radial-gradient(circle, #f00 30px, #00f 30px)'></div>",
    );
    let seen = [(40, 40), (40, 12), (40, 7), (20, 22), (16, 16), (1, 1)];
    let seen = seen.map(|(x, y)| s.at(x, y));
    assert_eq!(seen, [RED, RED, BLUE, RED, BLUE, BLUE]);
}

/// Masks read their stops the same way.
#[test]
fn gradient_mask_stops() {
    for mask in [
        "linear-gradient(to right, rgba(0,0,0,1) 40px, rgba(0,0,0,0) 40px)",
        "linear-gradient(to left, transparent 60%, #000 60%)",
        "repeating-linear-gradient(90deg, #000 0 40px, transparent 0 120px)",
    ] {
        let s = screen(&format!(
            "<body style='margin:0'><div style='width:100px;height:40px;background:#f00;\
             mask-image:{mask}'></div>"
        ));
        let seen = [2, 38, 42, 98].map(|x| s.at(x, 20));
        assert_eq!(seen, [RED, RED, [255; 3], [255; 3]], "{mask}");
    }
}

/// `background-clip` bounds what is painted: by default the border box,
/// which shows through a dashed or translucent border.
#[test]
fn background_clip_and_origin() {
    let page = |style: &str| {
        screen(&format!(
            "<body style='margin:0'><div style='width:40px;height:40px;padding:10px;\
             border:10px solid rgba(0,0,0,0);{style}'></div>"
        ))
    };
    let seen = |s: &Screen| [5, 15, 40].map(|x| s.at(x, 40));
    let white = [255; 3];
    assert_eq!(seen(&page("background:#f00")), [RED, RED, RED]);
    assert_eq!(
        seen(&page("background:#f00 padding-box")),
        [white, RED, RED]
    );
    assert_eq!(
        seen(&page("background:#f00 content-box")),
        [white, white, RED]
    );
    let s =
        page("background:linear-gradient(#f00,#f00) no-repeat 0 0/50% 50% content-box border-box");
    let seen = [15, 25, 35, 45].map(|x| s.at(x, 30));
    assert_eq!(seen, [white, RED, RED, white]);
}

/// The text of the page, in the order it is laid out.
fn text(s: &Screen) -> String {
    fn walk(b: &LayoutBox, out: &mut String) {
        out.push_str(b.text.as_deref().unwrap_or(""));
        b.children.iter().for_each(|c| walk(c, out));
    }
    let mut out = String::new();
    walk(s.browser.layout_root.as_ref().expect("laid out"), &mut out);
    out
}

#[test]
fn counters_show_in_generated_content() {
    let s = screen(
        "<style>body{counter-reset:h} h2{counter-increment:h;counter-reset:s}\
         h2::before{content:counter(h,upper-roman) ') '} h3{counter-increment:s}\
         h3::before{content:counter(h) '.' counter(s) ' '}</style>\
         <h2>a</h2><h3>b</h3><h3>c</h3><h2>d</h2><h3>e</h3>",
    );
    assert_eq!(text(&s), "I) a1.1 b1.2 cII) d2.1 e");
    let s = screen(
        "<style>ol{counter-reset:i;list-style:none} li{counter-increment:i}\
         li::before{content:counters(i,'.') ' '}</style>\
         <ol><li>a<ol><li>b<li>c</ol><li>d</ol>",
    );
    assert_eq!(text(&s), "1 a1.1 b1.2 c2 d");
}

/// Restyling a part of the page keeps the numbers right.
#[test]
fn counters_survive_a_hover() {
    let mut s = screen(
        "<style>body{margin:0;counter-reset:i} a{display:block;height:20px;counter-increment:i}\
         a::before{content:counter(i) ' '} a:hover{color:#f00} .j:hover{counter-increment:i 5}\
         </style><a href=1>a</a><a href=2 class=j>b</a><a href=3>c</a>",
    );
    assert_eq!(text(&s), "1 a2 b3 c");
    s.hover(5, 45);
    assert_eq!(text(&s), "1 a2 b3 c");
    std::thread::sleep(std::time::Duration::from_millis(60));
    s.hover(5, 25);
    assert_eq!(text(&s), "1 a6 b7 c");
}
