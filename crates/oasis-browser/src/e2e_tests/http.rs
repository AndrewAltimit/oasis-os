//! HTTP transport behaviour seen through the browser: redirects, error
//! statuses, slow / truncated / oversized / compressed / chunked
//! bodies, content types, caching and cookies.

use std::io::Write;
use std::time::{Duration, Instant};

use oasis_vfs::Vfs;

use super::harness::{Reply, Session, Step, TestServer};
use crate::LoadingState;

fn page(text: &str) -> Reply {
    Reply::html(format!("<html><body><p>{text}</p></body></html>"))
}

#[test]
fn redirect_chain_lands_on_final_url() {
    let server = TestServer::start(|req| match req.path() {
        "/a" => Reply::redirect(301, "/b"),
        "/b" => Reply::redirect(302, "c"),
        "/c" => page("FinalStop"),
        _ => Reply::not_found(),
    });
    let mut s = Session::new();
    s.open(&server.url("/a"));
    s.assert_shows("FinalStop");
    assert_eq!(s.url(), server.url("/c"));
    assert_eq!(server.requests().len(), 3);
}

#[test]
fn five_redirects_are_followed_and_loops_are_capped() {
    // /r5 -> /r4 -> ... -> /r1 -> /r0 (five redirects, the documented
    // maximum), and /loop -> /loop forever.
    let server = TestServer::start(|req| {
        let p = req.path();
        if p == "/loop" {
            return Reply::redirect(302, "/loop");
        }
        match p.strip_prefix("/r").and_then(|n| n.parse::<u32>().ok()) {
            Some(0) => page("ChainDone"),
            Some(n) => Reply::redirect(302, &format!("/r{}", n - 1)),
            None => Reply::not_found(),
        }
    });
    let mut s = Session::new();
    s.open(&server.url("/r5"));
    s.assert_shows("ChainDone");

    let start = Instant::now();
    s.open(&server.url("/loop"));
    assert!(start.elapsed() < Duration::from_secs(5));
    assert_eq!(s.browser.loading_state(), LoadingState::Error);
    assert!(
        s.browser
            .error_message()
            .is_some_and(|m| m.contains("redirect")),
        "{:?}",
        s.browser.error_message()
    );
    let loops = server.requests_to("/loop").len();
    assert!(
        (2..=21).contains(&loops),
        "redirect loop made {loops} requests"
    );
    assert_eq!(s.url(), server.url("/loop"));
}

/// `BrowserConfig::max_redirects` used to be ignored (the HTTP client
/// always allowed five).
#[test]
fn max_redirects_config_limits_page_loads() {
    let server = TestServer::start(|req| {
        match req
            .path()
            .strip_prefix("/r")
            .and_then(|n| n.parse::<u32>().ok())
        {
            Some(0) => page("ChainDone"),
            Some(n) => Reply::redirect(302, &format!("/r{}", n - 1)),
            None => Reply::not_found(),
        }
    });
    let mut s = Session::new();
    s.browser.config.max_redirects = 2;
    s.open(&server.url("/r3"));
    assert_eq!(s.browser.loading_state(), LoadingState::Error);
    assert!(
        s.browser
            .error_message()
            .is_some_and(|m| m.contains("redirect")),
        "{:?}",
        s.browser.error_message()
    );
    assert!(server.requests_to("/r0").is_empty(), "stopped after 2 hops");
    s.open(&server.url("/r2"));
    s.assert_shows("ChainDone");
}

#[test]
fn post_then_303_redirect_becomes_get() {
    let server = TestServer::start(|req| match (req.method.as_str(), req.path()) {
        ("GET", "/form") => Reply::html(
            "<html><body><form method=post action=/submit>\
             <input type=hidden name=k value=v>\
             <input type=submit id=b value=Save></form></body></html>",
        ),
        ("POST", "/submit") => Reply::redirect(303, "/done"),
        ("GET", "/done") => page("SavedOk"),
        _ => Reply::not_found(),
    });
    let mut s = Session::new();
    s.open(&server.url("/form"));
    s.click_element("b");
    s.assert_shows("SavedOk");
    let done = server.requests_to("/done");
    assert_eq!(done.len(), 1);
    assert_eq!(done[0].method, "GET");
    assert!(done[0].body.is_empty());
}

#[test]
fn gzip_and_deflate_bodies_are_decoded() {
    fn gz(s: &str) -> Vec<u8> {
        let mut e = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        e.write_all(s.as_bytes()).unwrap();
        e.finish().unwrap()
    }
    fn deflate(s: &str) -> Vec<u8> {
        let mut e = flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::default());
        e.write_all(s.as_bytes()).unwrap();
        e.finish().unwrap()
    }
    let server = TestServer::start(|req| match req.path() {
        "/gz" => Reply::with(
            200,
            &[("Content-Type", "text/html"), ("Content-Encoding", "gzip")],
            gz("<html><body><p>GzipWorks</p></body></html>"),
        ),
        "/df" => Reply::with(
            200,
            &[
                ("Content-Type", "text/html"),
                ("Content-Encoding", "deflate"),
            ],
            deflate("<html><body><p>DeflateWorks</p></body></html>"),
        ),
        _ => Reply::not_found(),
    });
    let mut s = Session::new();
    s.open(&server.url("/gz"));
    s.assert_shows("GzipWorks");
    s.open(&server.url("/df"));
    s.assert_shows("DeflateWorks");
    // The browser advertised the encodings it can decode.
    let ae = server.requests()[0]
        .header("accept-encoding")
        .unwrap()
        .to_string();
    assert!(ae.contains("gzip"), "{ae}");
}

/// Encode one chunk of a chunked body.
fn chunk(data: &str) -> Vec<u8> {
    format!("{:x}\r\n{data}\r\n", data.len()).into_bytes()
}

#[test]
fn chunked_body_split_across_slow_writes() {
    let server = TestServer::start(|req| match req.path() {
        "/chunked" => Reply::script(
            vec![
                Step::Write(
                    b"HTTP/1.1 200 OK\r\nContent-Type: text/html\r\n\
                      Transfer-Encoding: chunked\r\n\r\n"
                        .to_vec(),
                ),
                // A chunk whose data happens to end in "0\r\n" — the
                // tail then looks like a terminating zero chunk.
                Step::Write(chunk("<html><body><p>ChunkOne total 10\r\n")),
                Step::Sleep(150),
                Step::Write(chunk("</p><p>ChunkTwo</p>")),
                Step::Sleep(50),
                Step::Write(chunk("<p>ChunkThree</p></body></html>")),
                Step::Write(b"0\r\n\r\n".to_vec()),
            ],
            false,
        ),
        "/after" => page("AfterChunked"),
        _ => Reply::not_found(),
    });
    let mut s = Session::new();
    s.open(&server.url("/chunked"));
    s.assert_shows("ChunkOne");
    s.assert_shows("ChunkTwo");
    s.assert_shows("ChunkThree");
    // The kept-alive connection is still in a clean state.
    s.open(&server.url("/after"));
    s.assert_shows("AfterChunked");
}

#[test]
fn slow_response_keeps_the_frame_loop_responsive() {
    let server = TestServer::start(|req| match req.path() {
        "/slow" => Reply::script(
            vec![
                Step::Write(b"HTTP/1.1 200 OK\r\nContent-Type: text/html\r\n".to_vec()),
                Step::Sleep(400),
                Step::Write({
                    let body = "<html><body><p>SlowPage</p></body></html>";
                    format!("Content-Length: {}\r\n\r\n{body}", body.len()).into_bytes()
                }),
            ],
            true,
        ),
        _ => Reply::not_found(),
    });
    let mut s = Session::new();
    s.browser.navigate_vfs(&server.url("/slow"), &s.vfs);
    // While the load is in flight every frame returns promptly.
    let t = Instant::now();
    s.browser.tick(&s.vfs);
    let mut backend = crate::test_utils::MockBackend::new();
    s.browser.paint(&mut backend).unwrap();
    assert!(
        t.elapsed() < Duration::from_millis(200),
        "frame blocked on I/O"
    );
    assert_eq!(s.browser.loading_state(), LoadingState::Loading);
    assert!(s.browser.wants_frame());
    s.settle();
    s.assert_shows("SlowPage");
}

#[test]
fn truncated_body_renders_what_arrived_and_recovers() {
    let server = TestServer::start(|req| match req.path() {
        "/trunc" => Reply::script(
            vec![Step::Write(
                b"HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: 5000\r\n\r\n\
                  <html><body><p>TruncStart</p>"
                    .to_vec(),
            )],
            true,
        ),
        "/ok" => page("StillWorks"),
        _ => Reply::not_found(),
    });
    let mut s = Session::new();
    s.open(&server.url("/trunc"));
    s.assert_shows("TruncStart");
    s.open(&server.url("/ok"));
    s.assert_shows("StillWorks");
}

#[test]
fn oversized_and_decompression_bomb_bodies_are_refused() {
    const NINE_MB: usize = 9 * 1024 * 1024;
    let bomb = {
        let mut e = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::best());
        e.write_all(&vec![b'a'; 20 * 1024 * 1024]).unwrap();
        e.finish().unwrap()
    };
    let server = TestServer::start(move |req| match req.path() {
        "/huge" => Reply::with(200, &[("Content-Type", "text/html")], vec![b'x'; NINE_MB]),
        "/huge-chunked" => {
            let mut steps = vec![Step::Write(
                b"HTTP/1.1 200 OK\r\nContent-Type: text/html\r\n\
                  Transfer-Encoding: chunked\r\n\r\n"
                    .to_vec(),
            )];
            let piece = "y".repeat(512 * 1024);
            for _ in 0..18 {
                steps.push(Step::Write(chunk(&piece)));
            }
            steps.push(Step::Write(b"0\r\n\r\n".to_vec()));
            Reply::script(steps, true)
        },
        "/bomb" => Reply::with(
            200,
            &[("Content-Type", "text/html"), ("Content-Encoding", "gzip")],
            bomb.clone(),
        ),
        "/ok" => page("SmallPage"),
        _ => Reply::not_found(),
    });
    let mut s = Session::new();
    for path in ["/huge", "/huge-chunked", "/bomb"] {
        let start = Instant::now();
        s.open(&server.url(path));
        assert_eq!(
            s.browser.loading_state(),
            LoadingState::Error,
            "{path} should be refused"
        );
        assert!(
            s.browser
                .error_message()
                .is_some_and(|m| m.contains("large") || m.contains("8 MB")),
            "{path}: {:?}",
            s.browser.error_message()
        );
        assert!(start.elapsed() < Duration::from_secs(8), "{path} too slow");
        s.open(&server.url("/ok"));
        s.assert_shows("SmallPage");
    }
}

#[test]
fn plain_text_is_shown_verbatim_not_parsed_as_html() {
    let server = TestServer::start(|req| match req.path() {
        "/notes.txt" => Reply::with(
            200,
            &[("Content-Type", "text/plain; charset=utf-8")],
            "line <b>one</b>\n<script>document.title='pwned'</script>",
        ),
        _ => Reply::not_found(),
    });
    let mut s = Session::new();
    s.open(&server.url("/notes.txt"));
    s.assert_shows("<b>one</b>");
    s.assert_shows("<script>");
    assert_ne!(s.browser.title(), Some("pwned"));
}

#[test]
fn unexpected_content_types_do_not_break_the_browser() {
    let server = TestServer::start(|req| match req.path() {
        "/fake.png" => Reply::with(200, &[("Content-Type", "image/png")], "not a png"),
        "/bin" => Reply::with(
            200,
            &[("Content-Type", "application/octet-stream")],
            vec![0u8, 159, 146, 150, 255, 0, 1, 2],
        ),
        "/weird" => Reply::with(
            200,
            &[("Content-Type", ";;;===")],
            "<html><body><p>WeirdType</p></body></html>",
        ),
        "/ok" => page("StillFine"),
        _ => Reply::not_found(),
    });
    let mut s = Session::new();
    for path in ["/fake.png", "/bin", "/weird"] {
        s.open(&server.url(path));
        assert_ne!(s.browser.loading_state(), LoadingState::Loading);
    }
    s.open(&server.url("/ok"));
    s.assert_shows("StillFine");
}

#[test]
fn reload_revalidates_with_etag_and_uses_cached_body_on_304() {
    let server = TestServer::start(|req| match req.path() {
        "/cached" => {
            if req.header("if-none-match") == Some("\"v1\"") {
                Reply::with(304, &[("ETag", "\"v1\"")], Vec::new())
            } else {
                Reply::with(
                    200,
                    &[("Content-Type", "text/html"), ("ETag", "\"v1\"")],
                    "<html><body><p>CachedBody</p></body></html>",
                )
            }
        },
        _ => Reply::not_found(),
    });
    let mut s = Session::new();
    s.open(&server.url("/cached"));
    s.assert_shows("CachedBody");
    s.reload();
    let reqs = server.requests_to("/cached");
    assert_eq!(reqs.len(), 2);
    assert_eq!(reqs[1].header("if-none-match"), Some("\"v1\""));
    s.assert_shows("CachedBody");
}

#[test]
fn cookies_round_trip() {
    let server = TestServer::start(|req| match req.path() {
        "/login" => Reply::with(
            200,
            &[
                ("Content-Type", "text/html"),
                ("Set-Cookie", "sid=abc123; Path=/"),
            ],
            "<html><body><a href=\"/me\">MeLink</a></body></html>",
        ),
        "/me" => page(&format!(
            "cookie={}",
            req.header("cookie").unwrap_or("none")
        )),
        _ => Reply::not_found(),
    });
    let mut s = Session::new();
    s.open(&server.url("/login"));
    s.click_text("MeLink");
    s.assert_shows("cookie=sid=abc123");
    // The first request carried no cookie.
    assert_eq!(server.requests_to("/login")[0].header("cookie"), None);
}

/// A page that echoes the `Cookie` header it was sent.
fn cookie_echo(req: &super::harness::Req) -> Reply {
    page(&format!(
        "cookie={}",
        req.header("cookie").unwrap_or("none")
    ))
}

#[test]
fn cross_site_redirect_does_not_leak_or_misfile_cookies() {
    // "evil" is another host (cookies are per host, not per port).
    let evil = TestServer::start_on("127.0.0.2", |req| match req.path() {
        "/land" => Reply::with(
            200,
            &[
                ("Content-Type", "text/html"),
                ("Set-Cookie", "session=attacker; Path=/"),
            ],
            "<html><body><p>EvilLanding</p></body></html>",
        ),
        _ => cookie_echo(req),
    });
    let evil_land = evil.url("/land");
    let bank = TestServer::start(move |req| match req.path() {
        "/login" => Reply::with(
            200,
            &[
                ("Content-Type", "text/html"),
                ("Set-Cookie", "sid=bank; Path=/"),
            ],
            "<html><body><p>LoggedIn</p></body></html>",
        ),
        "/go" => Reply::redirect(302, &evil_land),
        _ => cookie_echo(req),
    });
    let mut s = Session::new();
    s.open(&bank.url("/login"));
    s.assert_shows("LoggedIn");
    s.open(&bank.url("/go"));
    s.assert_shows("EvilLanding");

    // (a) The bank's cookie was sent to the bank hop only.
    assert_eq!(
        bank.requests_to("/go")[0].header("cookie"),
        Some("sid=bank")
    );
    assert_eq!(evil.requests_to("/land")[0].header("cookie"), None);

    // (b) evil's Set-Cookie was filed under evil, not under the bank.
    s.open(&bank.url("/whoami"));
    s.assert_shows("cookie=sid=bank");
    assert!(!s.shows("attacker"), "evil cookie planted on the bank");
    s.open(&evil.url("/check"));
    s.assert_shows("cookie=session=attacker");
}

#[test]
fn set_cookie_on_a_redirect_hop_is_kept() {
    // login -> 302 (sets the session) -> dashboard.
    let server = TestServer::start(|req| match req.path() {
        "/login" => Reply::with(
            302,
            &[("Location", "/dash"), ("Set-Cookie", "sid=fresh; Path=/")],
            Vec::new(),
        ),
        _ => cookie_echo(req),
    });
    let mut s = Session::new();
    s.open(&server.url("/login"));
    assert_eq!(s.url(), server.url("/dash"));
    s.assert_shows("cookie=sid=fresh");
}

#[test]
fn max_age_zero_logout_deletes_the_session_cookie() {
    let server = TestServer::start(|req| match req.path() {
        "/login" => Reply::with(
            200,
            &[
                ("Content-Type", "text/html"),
                ("Set-Cookie", "sid=s1; Path=/"),
            ],
            "<html><body><p>In</p></body></html>",
        ),
        "/logout" => Reply::with(
            200,
            &[
                ("Content-Type", "text/html"),
                ("Set-Cookie", "sid=; Path=/; Max-Age=0"),
            ],
            "<html><body><p>Out</p></body></html>",
        ),
        _ => cookie_echo(req),
    });
    let mut s = Session::new();
    s.open(&server.url("/login"));
    s.open(&server.url("/me"));
    s.assert_shows("cookie=sid=s1");
    s.open(&server.url("/logout"));
    s.assert_shows("Out");
    s.open(&server.url("/me2"));
    s.assert_shows("cookie=none");
}

#[test]
fn redirect_307_keeps_the_post_body_and_303_drops_it() {
    let server = TestServer::start(|req| match req.path() {
        "/" => Reply::html(
            "<html><body><form action=\"/keep\" method=\"post\">\
             <p><input type=\"hidden\" name=\"a\" value=\"12345\">\
             <input type=\"submit\" id=\"keep\" value=\"Keep\"></p></form>\
             <form action=\"/drop\" method=\"post\">\
             <p><input type=\"hidden\" name=\"a\" value=\"12345\">\
             <input type=\"submit\" id=\"drop\" value=\"Drop\"></p></form></body></html>",
        ),
        "/keep" => Reply::redirect(307, "/land"),
        "/drop" => Reply::redirect(303, "/land"),
        _ => page(&format!("landed-{}-{}", req.method, req.body.len())),
    });
    let mut s = Session::new();
    s.open(&server.url("/"));
    s.click_element("keep");
    s.assert_shows("landed-POST-7");
    s.open(&server.url("/"));
    s.click_element("drop");
    s.assert_shows("landed-GET-0");
}

#[test]
fn same_site_cookies_are_withheld_from_cross_site_requests() {
    // The "bank" site sets one cookie of each SameSite flavour a plain
    // HTTP site can have; the one without the attribute counts as Lax.
    let bank = TestServer::start_on("127.0.0.2", |req| match req.path() {
        "/set" => Reply::with(
            200,
            &[
                ("Content-Type", "text/html"),
                ("Set-Cookie", "s=1; Path=/; SameSite=Strict"),
                ("Set-Cookie", "l=1; Path=/; SameSite=Lax"),
                ("Set-Cookie", "d=1; Path=/"),
            ],
            "<html><body><p>Set</p></body></html>",
        ),
        "/pixel.png" => Reply::with(200, &[("Set-Cookie", "planted=1; Path=/")], ""),
        _ => cookie_echo(req),
    });
    let (px, post, link) = (bank.url("/pixel.png"), bank.url("/post"), bank.url("/link"));
    let site = TestServer::start(move |_| {
        Reply::html(format!(
            "<html><body><p>Host</p><img src=\"{px}\" width=\"1\" height=\"1\">\
             <p><a href=\"{link}\">BankLink</a></p>\
             <form action=\"{post}\" method=\"post\">\
             <p><input type=\"hidden\" name=\"a\" value=\"1\">\
             <input type=\"submit\" id=\"send\" value=\"Send\"></p></form>\
             <form action=\"{link}\"><p><input type=\"hidden\" name=\"q\" value=\"1\">\
             <input type=\"submit\" id=\"get\" value=\"Get\"></p></form></body></html>"
        ))
    });
    let mut s = Session::new();
    s.open(&bank.url("/set"));
    s.assert_shows("Set");
    s.open(&bank.url("/me"));
    let sent = |path: &str| {
        let last = bank.requests_to(path).pop().expect("requested");
        last.header("cookie").map(String::from)
    };
    let all = Some("s=1; l=1; d=1".to_string());
    assert_eq!(sent("/me"), all);

    // A cross-site subresource gets no cookie, and cannot set one.
    s.open(&site.url("/"));
    s.assert_shows("Host");
    s.settle();
    let pixel = bank.requests_to("/pixel.png");
    assert_eq!(pixel.len(), 1, "image requested");
    assert_eq!(pixel[0].header("cookie"), None);

    // A cross-site form POST (top-level, unsafe method): none either.
    s.click_element("send");
    s.assert_shows("cookie=none");
    assert_eq!(sent("/post"), None);

    // A cross-site link click or GET form: Lax, not Strict; reloading the
    // page repeats the request on the same terms.
    let lax = Some("l=1; d=1".to_string());
    s.open(&site.url("/"));
    s.click_element("get");
    assert_eq!(sent("/link"), lax);
    s.open(&site.url("/"));
    s.click_text("BankLink");
    assert_eq!(sent("/link"), lax);
    s.browser.reload(&s.vfs);
    s.settle();
    assert_eq!(sent("/link"), lax);
    assert_eq!(bank.requests_to("/link").len(), 3);

    // The user going there by address: everything.
    s.open(&bank.url("/link"));
    assert_eq!(sent("/link"), all);
}

#[test]
fn cross_origin_redirect_reduces_the_referer_to_the_origin() {
    let other = TestServer::start_on("127.0.0.2", |_| page("OtherSite"));
    let other_url = other.url("/dest");
    let server = TestServer::start(move |req| match req.path() {
        "/" => Reply::html("<html><body><a href=\"/hop?secret=1\">HopLink</a></body></html>"),
        "/hop" => Reply::redirect(302, &other_url),
        _ => Reply::not_found(),
    });
    let mut s = Session::new();
    s.open(&server.url("/"));
    s.click_text("HopLink");
    s.assert_shows("OtherSite");
    let origin_only = format!("{}/", server.origin());
    assert_eq!(
        other.requests_to("/dest")[0].header("referer"),
        Some(origin_only.as_str())
    );
}

#[test]
fn web_pages_cannot_load_vfs_subresources() {
    // The shell's VFS holds a stylesheet that would hide the marker.
    let server = TestServer::start(|_| {
        Reply::html(
            "<html><head><link rel=\"stylesheet\" href=\"vfs://home/hide.css\"></head>\
             <body><p class=\"x\">StillVisible</p></body></html>",
        )
    });
    let mut s = Session::new();
    s.vfs.mkdir("/home").unwrap();
    s.vfs
        .write("/home/hide.css", b".x { display: none; }")
        .unwrap();
    s.open(&server.url("/"));
    s.assert_shows("StillVisible");

    // A local (vfs://) page keeps access to the same sheet.
    s.vfs
        .write(
            "/home/page.html",
            b"<html><head><link rel=\"stylesheet\" href=\"vfs://home/hide.css\"></head>\
              <body><p class=\"x\">HiddenLocally</p><p>LocalPage</p></body></html>",
        )
        .unwrap();
    s.open("vfs://home/page.html");
    s.assert_shows("LocalPage");
    assert!(!s.shows("HiddenLocally"));
}

#[test]
fn csp_style_src_blocks_inline_styles_but_allows_nonced_and_self() {
    let server = TestServer::start(|req| match req.path() {
        "/ok.css" => Reply::with(
            200,
            &[("Content-Type", "text/css")],
            ".l { display: none; }",
        ),
        _ => Reply::with(
            200,
            &[
                ("Content-Type", "text/html"),
                ("Content-Security-Policy", "style-src 'self' 'nonce-n0nce'"),
            ],
            "<html><head>\
             <style>.a { display: none; }</style>\
             <style nonce=\"n0nce\">.b { display: none; }</style>\
             <link rel=\"stylesheet\" href=\"/ok.css\">\
             </head><body>\
             <p class=\"a\">UnnoncedStyleIgnored</p>\
             <p class=\"b\">NoncedStyleHid</p>\
             <p class=\"l\">LinkedSelfHid</p>\
             <p style=\"display:none\">StyleAttrIgnored</p>\
             </body></html>",
        ),
    });
    let mut s = Session::new();
    s.open(&server.url("/"));
    s.assert_shows("UnnoncedStyleIgnored");
    s.assert_shows("StyleAttrIgnored");
    assert!(!s.shows("NoncedStyleHid"));
    assert!(!s.shows("LinkedSelfHid"));
}

#[test]
fn csp_meta_applies_to_what_follows_it() {
    let server = TestServer::start(|req| match req.path() {
        "/early.css" => Reply::with(200, &[("Content-Type", "text/css")], ".e{display:none}"),
        "/late.css" => Reply::with(200, &[("Content-Type", "text/css")], ".l{display:none}"),
        _ => Reply::html(
            "<html><head>\
             <style>.a { display: none; }</style>\
             <link rel=\"stylesheet\" href=\"/early.css\">\
             <meta http-equiv=\"Content-Security-Policy\" content=\"style-src 'none'\">\
             <style>.b { display: none; }</style>\
             <link rel=\"stylesheet\" href=\"/late.css\">\
             </head><body>\
             <p class=\"a\">EarlyStyleHid</p><p class=\"e\">EarlyLinkHid</p>\
             <p class=\"b\">LateStyleBlocked</p><p class=\"l\">LateLinkBlocked</p>\
             <p style=\"display:none\">AttrBlocked</p></body></html>",
        ),
    });
    let mut s = Session::new();
    s.open(&server.url("/"));
    for shown in ["LateStyleBlocked", "LateLinkBlocked", "AttrBlocked"] {
        s.assert_shows(shown);
    }
    assert!(!s.shows("EarlyStyleHid") && !s.shows("EarlyLinkHid"));
    assert!(server.requests_to("/late.css").is_empty());
}

#[test]
fn csp_meta_and_header_policies_must_both_pass() {
    let server = TestServer::start(|_| {
        Reply::with(
            200,
            &[
                ("Content-Type", "text/html"),
                ("Content-Security-Policy", "style-src 'nonce-a' 'nonce-b'"),
            ],
            "<html><head><meta http-equiv=\"Content-Security-Policy\" \
             content=\"style-src 'nonce-b' 'nonce-c'\">\
             <style nonce=\"a\">.a { display: none; }</style>\
             <style nonce=\"b\">.b { display: none; }</style>\
             <style nonce=\"c\">.c { display: none; }</style></head>\
             <body><p class=\"a\">HeaderOnly</p><p class=\"b\">BothAllow</p>\
             <p class=\"c\">MetaOnly</p></body></html>",
        )
    });
    let mut s = Session::new();
    s.open(&server.url("/"));
    s.assert_shows("HeaderOnly");
    s.assert_shows("MetaOnly");
    assert!(!s.shows("BothAllow"));
}

/// Style attributes are judged one by one, so `'unsafe-hashes'` can allow
/// some of them.
#[test]
fn csp_hashes_allow_single_style_attributes() {
    // sha384 of `display:none`, base64.
    const HASH: &str = "u8ch/UJ1l7jE2/osmfhApoIYga32uYWeJX8m5Os5nYguLfiXSRNz8UOXiDxceflP";
    let server = TestServer::start(|_| {
        Reply::with(
            200,
            &[
                ("Content-Type", "text/html"),
                (
                    "Content-Security-Policy",
                    &*format!("style-src-attr 'unsafe-hashes' 'sha384-{HASH}'"),
                ),
            ],
            "<html><body><p style=\"display:none\">HashedHid</p>\
             <p style=\"display: none\">OtherText</p></body></html>",
        )
    });
    let mut s = Session::new();
    s.open(&server.url("/"));
    s.assert_shows("OtherText");
    assert!(!s.shows("HashedHid"));
}
