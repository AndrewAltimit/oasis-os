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
