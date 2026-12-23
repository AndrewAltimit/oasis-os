//! Backgrounds, gradients, rounded corners, clip shapes, backdrops and
//! `data:` images.

use super::*;

const RED: [u8; 3] = [255, 0, 0];
const GREEN: [u8; 3] = [0, 255, 0];
const BLUE: [u8; 3] = [0, 0, 255];
const YELLOW: [u8; 3] = [255, 255, 0];
const WHITE: [u8; 3] = [255, 255, 255];

/// A page of one `<div>`, 100 x 100 at the top left unless `css` says
/// otherwise.
fn div(css: &str, inner: &str) -> Screen {
    let mut s = screen(&format!(
        "<style>body{{margin:0;background:#fff}} #a{{width:100px;height:100px;{css}}}</style>\
         <div id=a>{inner}</div>"
    ));
    s.load();
    s
}

impl Screen {
    /// Let the images of the page load.
    fn load(&mut self) {
        self.browser.collect_page_image_requests();
        self.browser.load_next_image_batch(&self.vfs, 5000);
        self.paint();
    }
}

/// `at` is within `by` of `want` in every channel.
#[track_caller]
fn near(at: [u8; 3], want: [u8; 3], by: u8) {
    let close = at.iter().zip(want).all(|(a, b)| a.abs_diff(b) <= by);
    assert!(close, "{at:?} is not within {by} of {want:?}");
}

/// The first layer is the topmost, each has its own geometry, and the
/// colour is below them all.
#[test]
fn background_layers() {
    let flat = |c: &str| format!("linear-gradient({c},{c})");
    let (red, blue) = (flat("#f00"), flat("#00f"));
    let s = div(
        &format!(
            "background:{red} 10px 10px/20px 20px no-repeat, {blue} 0 0/50px 50px no-repeat, #0f0"
        ),
        "",
    );
    assert_eq!((s.at(5, 5), s.at(15, 15), s.at(35, 35)), (BLUE, RED, BLUE));
    assert_eq!((s.at(9, 15), s.at(30, 15)), (BLUE, BLUE));
    assert_eq!((s.at(60, 60), s.at(110, 60)), (GREEN, WHITE));

    // Lists of longhands repeat to the number of images.
    let s = div(
        &format!(
            "background-image:{red},{blue};background-size:10px 10px;\
             background-position:right bottom,center;background-repeat:no-repeat,repeat-x"
        ),
        "",
    );
    assert_eq!((s.at(95, 95), s.at(85, 95)), (RED, WHITE));
    assert_eq!(
        (s.at(2, 50), s.at(98, 50), s.at(50, 40)),
        (BLUE, BLUE, WHITE)
    );

    // A clip for each, and the colour is clipped as the last.
    let s = div(
        &format!(
            "box-sizing:border-box;padding:10px;border:10px solid transparent;\
             background:{red} content-box,#0f0 padding-box"
        ),
        "",
    );
    assert_eq!(
        (s.at(5, 50), s.at(15, 50), s.at(50, 50)),
        (WHITE, GREEN, RED)
    );
}

/// `to top left` runs so that the other two corners have the colour of
/// the middle, whatever the shape of the box (CSS Images 3, 3.1.1).
#[test]
fn corner_gradients() {
    let s = div(
        "width:200px;height:50px;background:linear-gradient(to top left,#f00,#00f)",
        "",
    );
    near(s.at(199, 49), RED, 4);
    near(s.at(0, 0), BLUE, 4);
    near(s.at(0, 49), [128, 0, 128], 5);
    near(s.at(199, 0), [128, 0, 128], 5);
}

#[test]
fn radial_gradients() {
    // To the farthest corner: the ellipse has the proportions of the box,
    // sqrt(2) times as large as the box.
    let s = div("background:radial-gradient(#f00 50%,#00f 50%)", "");
    assert_eq!((s.at(50, 50), s.at(84, 50), s.at(87, 50)), (RED, RED, BLUE));
    let s = div(
        "background:radial-gradient(circle 20px at 30px 40px,#f00 100%,#00f 100%)",
        "",
    );
    assert_eq!((s.at(30, 40), s.at(48, 40), s.at(52, 40)), (RED, RED, BLUE));
    assert_eq!(
        (s.at(30, 22), s.at(30, 18), s.at(45, 55)),
        (RED, BLUE, BLUE)
    );
    let s = div(
        "background:radial-gradient(closest-side at 20px 50%,#f00 99%,#00f 99%)",
        "",
    );
    assert_eq!((s.at(37, 50), s.at(42, 50), s.at(20, 5)), (RED, BLUE, RED));
    // Lengths in `em` and more than one period.
    let s = div(
        "font-size:10px;background:repeating-radial-gradient(circle at 0 0,\
         #f00 0,#f00 1em,#00f 1em,#00f 2em)",
        "",
    );
    let row = [5, 15, 25, 35, 45].map(|x| s.at(x, 1));
    assert_eq!(row, [RED, BLUE, RED, BLUE, RED]);
}

/// Clockwise from the top, and hard edges stay hard: a pie.
#[test]
fn conic_gradients() {
    let s = div(
        "background:conic-gradient(#f00 25%,#0f0 0 50%,#00f 0 75%,#ff0 0)",
        "",
    );
    let quarters = [(75, 25), (75, 75), (25, 75), (25, 25)].map(|(x, y)| s.at(x, y));
    assert_eq!(quarters, [RED, GREEN, BLUE, YELLOW]);
    let s = div(
        "background:conic-gradient(from 90deg at 20px 20px,#f00 90deg,#00f 0)",
        "",
    );
    assert_eq!(
        (s.at(60, 60), s.at(60, 10), s.at(10, 60)),
        (RED, BLUE, BLUE)
    );
    let s = div(
        "background:repeating-conic-gradient(#f00 0 45deg,#00f 0 90deg)",
        "",
    );
    assert_eq!((s.at(60, 10), s.at(90, 40), s.at(90, 60)), (RED, BLUE, RED));
}

/// Images, children and backgrounds under round corners.
#[test]
fn rounded_corners_cut_what_is_inside() {
    let gif = "data:image/gif;base64,R0lGODdhAQABAIAAAP8AAAAAACwAAAAAAQABAAACAkQBADs=";
    let s = div(
        "",
        &format!("<img src='{gif}' style='width:100px;height:100px;border-radius:50%'>"),
    );
    assert_eq!((s.at(50, 50), s.at(50, 2), s.at(97, 50)), (RED, RED, RED));
    assert_eq!(
        (s.at(5, 5), s.at(94, 5), s.at(94, 94)),
        (WHITE, WHITE, WHITE)
    );
    // A circle of radius 50: at 10 px down, 20 px in.
    assert_eq!((s.at(18, 10), s.at(23, 10)), (WHITE, RED));

    let s = div(
        "border-radius:0 40px;overflow:hidden",
        "<p style='margin:0;height:100px;background:#00f'>",
    );
    assert_eq!((s.at(1, 1), s.at(98, 98)), (BLUE, BLUE));
    assert_eq!((s.at(98, 1), s.at(1, 98)), (WHITE, WHITE));

    let s = div(
        "border-radius:40px;background:linear-gradient(to right,#f00,#f00)",
        "",
    );
    assert_eq!((s.at(3, 3), s.at(50, 3)), (WHITE, RED));

    // The ring of a border, and the corners inside it.
    let s = div(
        "box-sizing:border-box;border:10px solid #00f;border-radius:30px;background:#0f0",
        "",
    );
    assert_eq!(
        (s.at(2, 2), s.at(50, 5), s.at(50, 15)),
        (WHITE, BLUE, GREEN)
    );
    assert_eq!((s.at(12, 12), s.at(20, 20)), (BLUE, GREEN));
}

/// The text of a rounded box that clips is not a rounded box itself.
#[test]
fn rounded_boxes_leave_their_text_whole() {
    let page = |radius: &str| {
        let inner = "<p style='margin:0;height:40px'></p>Card";
        div(&format!("overflow:hidden;border-radius:{radius}"), inner)
    };
    let (square, round) = (page("0"), page("12px"));
    let text =
        |s: &Screen| -> Vec<_> { (0..100 * 20).map(|i| s.at(i % 100, 40 + i / 100)).collect() };
    assert!(text(&square).iter().any(|p| *p != WHITE));
    assert!(text(&square) == text(&round));
}

#[test]
fn clip_path_follows_its_shape() {
    let s = div("background:#f00;clip-path:circle(40px)", "");
    assert_eq!(
        (s.at(50, 50), s.at(50, 12), s.at(14, 14)),
        (RED, RED, WHITE)
    );
    let s = div(
        "background:#f00;clip-path:polygon(50% 0,100% 100%,0 100%)",
        "",
    );
    assert_eq!((s.at(50, 10), s.at(10, 95), s.at(90, 95)), (RED, RED, RED));
    assert_eq!((s.at(20, 20), s.at(80, 20)), (WHITE, WHITE));
    // Children, and shapes inside shapes.
    let s = div(
        "clip-path:ellipse(50px 25px at 50% 50%)",
        "<p style='margin:0;height:100px;background:#00f;clip-path:inset(0 0 0 50px)'>",
    );
    assert_eq!((s.at(75, 50), s.at(25, 50)), (BLUE, WHITE));
    assert_eq!((s.at(75, 20), s.at(97, 32)), (WHITE, WHITE));
    // Turned with the element: a triangle standing on its point.
    let s = div(
        "background:#f00;clip-path:polygon(50% 0,100% 100%,0 100%);transform:rotate(180deg)",
        "",
    );
    assert_eq!((s.at(50, 90), s.at(10, 5)), (RED, RED));
    assert_eq!((s.at(15, 80), s.at(85, 80)), (WHITE, WHITE));
}

/// The background shows through the glyphs only.
#[test]
fn background_clip_text() {
    let s = div(
        "font-size:40px;line-height:50px;color:transparent;background-clip:text;\
         background-image:linear-gradient(to right,#f00 50%,#00f 50%)",
        "HHHH",
    );
    let ink = |xs: std::ops::Range<u32>, want: [u8; 3]| {
        xs.flat_map(|x| (0..50).map(move |y| (x, y)))
            .filter(|&(x, y)| s.at(x, y) == want)
            .count()
    };
    assert!(ink(0..50, RED) > 100 && ink(50..100, BLUE) > 100);
    assert_eq!((ink(0..47, BLUE), ink(53..100, RED)), (0, 0));
    // (The colour may change in steps of a few pixels.) Nothing below the
    // text, nor between its strokes.
    assert_eq!(s.at(50, 80), WHITE);
    assert!(ink(0..100, WHITE) > 1000);
}

/// What is behind a box goes through its `backdrop-filter`, inside its
/// corners, and the box itself does not.
#[test]
fn backdrop_filters() {
    let page = |css: &str| {
        div(
            "background:linear-gradient(to right,#f00 50%,#00f 50%);position:relative",
            &format!("<p style='position:absolute;margin:0;inset:0 0 50px 0;{css}'>"),
        )
    };
    let s = page("backdrop-filter:invert(1)");
    assert_eq!((s.at(20, 20), s.at(80, 20)), ([0, 255, 255], YELLOW));
    assert_eq!((s.at(20, 70), s.at(80, 70)), (RED, BLUE));

    let s = page("backdrop-filter:blur(8px)");
    near(s.at(50, 25), [128, 0, 128], 24);
    near(s.at(5, 25), RED, 4);
    assert_eq!((s.at(48, 70), s.at(52, 70)), (RED, BLUE));

    // Its own background is on top, unfiltered.
    let s = page("backdrop-filter:invert(1);background:rgba(0,0,0,.5)");
    near(s.at(20, 20), [0, 127, 127], 2);
    let s = page("backdrop-filter:invert(1);border-radius:25px");
    assert_eq!((s.at(1, 1), s.at(50, 25)), (RED, YELLOW));
    let s = page("backdrop-filter:invert(1);opacity:.5");
    near(s.at(20, 20), [128, 128, 128], 2);
}

#[test]
fn box_shadows() {
    let page = |css: &str| {
        screen(&format!(
            "<style>body{{margin:0;background:#fff}} div{{margin:50px;width:100px;\
             height:100px;background:#0f0;{css}}}</style><div></div>"
        ))
    };
    let s = page("box-shadow:10px 5px #00f, 0 0 0 20px #f00");
    assert_eq!(
        (s.at(155, 100), s.at(155, 52), s.at(165, 100)),
        (BLUE, RED, RED)
    );
    assert_eq!((s.at(171, 100), s.at(100, 100)), (WHITE, GREEN));
    // Not under a box that can be seen through.
    let s = page("background:none;box-shadow:0 0 20px #000");
    assert_eq!(s.at(100, 100), WHITE);
    near(s.at(150, 100), [128, 128, 128], 24);
    assert!(s.at(160, 100)[0] > 200 && s.at(160, 100)[0] < 255);
    // Inside the padding box, over the background.
    let s = page("border:10px solid #00f;box-shadow:inset 0 0 0 5px #f00");
    assert_eq!(
        (s.at(55, 100), s.at(62, 100), s.at(67, 100)),
        (BLUE, RED, GREEN)
    );
}

/// A hole, by `evenodd`.
#[test]
fn svg_paths_with_holes() {
    let s = div(
        "",
        "<svg width=100 height=100 style='display:block'><path fill='#f00' fill-rule=evenodd \
         d='M0 0h100v100h-100zM20 20h60v60h-60z'/></svg>",
    );
    assert_eq!(
        (s.at(10, 50), s.at(50, 50), s.at(90, 90)),
        (RED, WHITE, RED)
    );
}

/// A sticky header: the backdrop is what is behind it now.
#[test]
fn backdrop_filters_follow_scrolling() {
    let mut s = screen(
        "<style>body{margin:0} header{position:sticky;top:0;height:30px;\
         backdrop-filter:invert(1)} div{height:400px}</style><header></header>\
         <div style='background:#f00'></div><div style='background:#00f'></div>",
    );
    s.scroll_to(100);
    assert_eq!((s.at(50, 10), s.at(50, 40)), ([0, 255, 255], RED));
    s.scroll_to(450);
    assert_eq!((s.at(50, 10), s.at(50, 40)), (YELLOW, BLUE));
}

/// Shapes that overlap in a drawing fade as one.
#[test]
fn faded_svg_in_a_transform() {
    let svg = "<svg width=100 height=100 style='display:block;opacity:.5'>\
               <rect width=100 height=100 fill='#f00'/>\
               <rect width=50 height=100 fill='#00f'/></svg>";
    for transform in ["none", "scale(1)", "rotate(180deg)", "rotate(90deg)"] {
        let s = div(&format!("transform:{transform}"), svg);
        let (x, y) = match transform {
            "rotate(180deg)" => (75, 50),
            "rotate(90deg)" => (50, 25),
            _ => (25, 50),
        };
        near(s.at(x, y), [128, 128, 255], 2);
        near(s.at(100 - x, 100 - y), [255, 128, 128], 2);
    }
}

/// `data:` images: raster and SVG, base64 and percent-encoded, in
/// `<img>`, `srcset` and CSS.
#[test]
fn data_images() {
    let gif = "data:image/gif;base64,R0lGODdhAQABAIAAAP8AAAAAACwAAAAAAQABAAACAkQBADs=";
    let svg = "data:image/svg+xml,%3Csvg xmlns='http://www.w3.org/2000/svg' width='20' \
               height='20'%3E%3Ccircle cx='10' cy='10' r='10' fill='%2300f'/%3E%3C/svg%3E";
    let s = div(
        "",
        &format!("<img src='{gif}' style='width:40px;height:40px'>"),
    );
    assert_eq!((s.at(20, 20), s.at(50, 20)), (RED, WHITE));

    let s = div(
        &format!("background:url(\"{svg}\") 0 0/50px 50px no-repeat,#0f0"),
        "",
    );
    assert_eq!(
        (s.at(25, 25), s.at(2, 2), s.at(70, 70)),
        (BLUE, GREEN, GREEN)
    );

    // At its own size.
    let s = div(
        "",
        &format!("<img id=i style='display:block' src=\"{svg}\">"),
    );
    assert_eq!((s.border("i").width, s.border("i").height), (20.0, 20.0));
    assert_eq!(
        (s.at(10, 10), s.at(1, 1), s.at(25, 10)),
        (BLUE, WHITE, WHITE)
    );

    let s = div(
        "",
        &format!("<img srcset='{gif} 1x' style='width:40px;height:40px;display:block'>"),
    );
    assert_eq!(s.at(20, 20), RED);

    // Not an image: not a background.
    let s = div("background:url(data:image/png;base64,AAAA),#0f0", "");
    assert_eq!(s.at(20, 20), GREEN);
}

/// An image over the size limit is not loaded, and the page still is.
#[test]
fn huge_data_url() {
    let mut url = "data:image/svg+xml,<svg xmlns='http://www.w3.org/2000/svg' width='9' \
                   height='9'><rect width='9' height='9' fill='red'/></svg>"
        .to_string();
    url.extend(std::iter::repeat_n(' ', 9 * 1024 * 1024));
    url.push('.');
    let s = div("background:#0f0", &format!("<img src=\"{url}\">"));
    assert_eq!(s.at(50, 80), GREEN);
    assert!(s.browser.decoded_images.is_empty());
}

/// `object-fit: cover` stays in its box.
#[test]
fn object_fit_cover_is_cut_off() {
    let svg = "data:image/svg+xml,%3Csvg xmlns='http://www.w3.org/2000/svg' width='200' \
               height='50'%3E%3Crect width='200' height='50' fill='%2300f'/%3E%3C/svg%3E";
    let s = div(
        "padding-left:50px",
        &format!("<img style='width:50px;height:50px;object-fit:cover' src=\"{svg}\">"),
    );
    assert_eq!(
        (s.at(75, 25), s.at(45, 25), s.at(105, 25)),
        (BLUE, WHITE, WHITE)
    );
}

/// Boxes, stops, tiles and radii no page needs take no time to speak of.
#[test]
fn hostile_sizes() {
    let start = std::time::Instant::now();
    let many = vec!["radial-gradient(red,blue)"; 200].join(",");
    let stops = vec!["red,blue"; 5000].join(",");
    let points = vec!["0 0,100% 100%"; 5000].join(",");
    for css in [
        "width:1e7px;height:1e7px;background:conic-gradient(red,blue)".to_string(),
        "width:1e7px;height:1e7px;border-radius:50%;background:red;overflow:hidden".to_string(),
        "height:1e7px;clip-path:circle(1e30px at 1e30px -1e30px);background:red".to_string(),
        "height:1e7px;border:1e6px dashed red;border-radius:1e7px".to_string(),
        "background:repeating-radial-gradient(red 0,blue 1e-9px)".to_string(),
        "height:1e7px;box-shadow:0 0 1e9px 1e9px red,inset 0 0 1e9px blue".to_string(),
        "background:radial-gradient(red,blue) 0 0/1px 1px".to_string(),
        "width:1e7px;height:1e7px;backdrop-filter:blur(1e9px)".to_string(),
        format!("background:{many}"),
        format!("background:linear-gradient({stops})"),
        format!("background:red;clip-path:polygon({points})"),
    ] {
        let one = std::time::Instant::now();
        div(&css, "<p>text</p>");
        eprintln!("{:?} {}", one.elapsed(), &css[..css.len().min(60)]);
    }
    assert!(start.elapsed().as_secs() < 60, "{:?}", start.elapsed());
}
