//! Link regions, clicks and keyboard selection of links that are not
//! plain text.

use super::*;

const PAGE: &str = "<style>body{margin:0} img,svg{vertical-align:top}</style>\
    <p style='margin:0;height:30px'><a href=1><img width=30 height=20></a> \
    <span>in <a href=2>two words</a></span></p>\
    <a href=3><img style='display:block;padding:5px;border:2px solid red' width=30 height=16></a>\
    <a href=4><svg width=20 height=20><rect width=20 height=20 fill=blue /></svg></a>\
    <a href=5><div style='width:50px;height:20px;background:#0f0'></div></a>\
    <a href=6 style='display:block;height:20px'><b><img width=10 height=10></b></a>\
    <a href=7><i style='display:inline-block;width:40px;height:20px'></i></a>\
    <div style='height:30px'>none</div>";

impl Screen {
    /// Target of the link at a point of the content viewport.
    fn link(&self, x: i32, y: i32) -> &str {
        let y = y + self.browser.config.url_bar_height as i32;
        self.browser.link_at(x, y).map_or("", |(_, href)| href)
    }

    fn regions(&self) -> Vec<(&str, Rect)> {
        let bar = self.browser.config.url_bar_height as f32;
        let region = |l: &crate::paint::LinkRegion| {
            Rect::new(l.rect.x, l.rect.y - bar, l.rect.width, l.rect.height)
        };
        let links = &self.browser.link_map;
        links.iter().map(|l| (l.href.as_str(), region(l))).collect()
    }
}

/// Images, inline SVG, blocks and inline-blocks in an inline `<a>`, and an
/// `<a>` in another inline element, are links as a whole.
#[test]
fn any_content_of_a_link_is_a_region() {
    let s = screen(PAGE);
    let regions = s.regions();
    let hrefs: Vec<&str> = regions.iter().map(|r| r.0).collect();
    assert_eq!(hrefs, ["1", "2", "3", "4", "5", "6", "7"], "{regions:?}");
    assert_eq!(regions[0].1, Rect::new(0.0, 0.0, 30.0, 20.0));
    // The image's padding and border belong to it.
    assert_eq!((s.link(1, 31), s.link(42, 58)), ("3", "3"));
    for (point, href) in [
        ((10, 10), "1"),
        ((60, 5), "2"),
        ((10, 70), "4"),
        ((10, 90), "5"),
        ((5, 105), "6"),
        ((200, 115), "6"),
        ((30, 130), "7"),
        ((100, 10 + 135), ""),
        ((37, 5), ""),
    ] {
        assert_eq!(s.link(point.0, point.1), href, "at {point:?}");
    }
}

#[test]
fn clicking_an_image_follows_its_link() {
    let mut s = screen(PAGE);
    s.click(10, 40);
    let url = s.browser.current_url().map(str::to_string);
    assert!(url.as_deref().is_some_and(|u| u.ends_with('3')), "{url:?}");
}

#[test]
fn hovering_an_image_hovers_its_link() {
    let mut s = screen(
        "<style>body{margin:0} img{display:block;border:10px solid #00f}\
         a:hover img{border-color:#f00}</style><a href=x><img width=30 height=20></a>",
    );
    assert_eq!(s.at(5, 5), BLUE);
    s.hover(25, 20);
    assert!(s.browser.hover_node.is_some());
    assert_eq!(s.at(5, 5), RED);
}

/// Selecting with the keyboard stops once at each link, also at one over
/// several lines, and brings it into view.
#[test]
fn link_navigation_stops_once_per_link() {
    let mut s = screen(
        "<style>body{margin:0;width:120px}</style><a href=1><img width=30 height=20></a> \
         <a href=2>a link with enough words for some lines</a><p><a href=3>three</a>",
    );
    assert!(s.regions().len() > 4, "one region a line");
    let mut stops = Vec::new();
    for forward in [true, true, true, true, false, false, false] {
        if forward {
            s.browser.select_next_link();
        } else {
            s.browser.select_prev_link();
        }
        let link = &s.browser.link_map[s.browser.selected_link as usize];
        stops.push(link.href.clone());
    }
    assert_eq!(stops, ["1", "2", "3", "1", "3", "2", "1"]);
}

/// A selected link that shows already does not scroll the page, wherever
/// the page is scrolled to.
#[test]
fn selecting_a_visible_link_does_not_scroll() {
    let mut s = screen(
        "<style>body{margin:0}</style><a href=f style='position:fixed;top:0'>top</a>\
         <div style='height:400px'></div><a href=1>one</a><div style='height:900px'></div>",
    );
    s.scroll_to(350);
    for _ in 0..2 {
        s.browser.select_next_link();
        assert_eq!(s.browser.scroll.scroll_y, 350);
    }
}

/// What covers a link takes its clicks.
#[test]
fn covered_links_are_not_clicked() {
    let s = screen(
        "<style>body{margin:0} a{display:block;height:40px}\
         div{position:absolute;left:0;top:0;width:50px;height:40px;background:#ff0}</style>\
         <a href=1>under</a><div></div>\
         <a href=2>hidden<span style='visibility:hidden'>x</span></a>\
         <div style='top:40px;pointer-events:none'></div>",
    );
    assert_eq!((s.link(10, 10), s.link(100, 10)), ("", "1"));
    assert_eq!(s.link(10, 50), "2", "clicks go through it");
}
