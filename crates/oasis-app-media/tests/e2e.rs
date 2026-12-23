//! End-to-end Music Player and Photo Viewer sessions driven through the
//! `App` trait (gamepad / keyboard input, ticks, host VFS IPC), checked
//! against app state, the rendered output and backend texture lifetime.
#![allow(clippy::unwrap_used)]

use oasis_app_core::testing::{AppHarness, THEMES, fuzz_app, theme};
use oasis_app_core::{App, AppAction};
use oasis_app_media::{
    BrowsingApp, MEDIA_POSITION_PATH, MEDIA_REQUEST_PATH, MEDIA_STATUS_PATH, SLIDESHOW_INTERVAL_MS,
};
use oasis_test_backend::ClipAuditBackend;
use oasis_types::input::{Button, Key};
use oasis_types::ipc::RepeatMode;
use oasis_vfs::{MemoryVfs, Vfs};

const MUSIC: &str = "/home/user/music";
const PHOTOS: &str = "/home/user/photos";

fn mkdirs(vfs: &mut MemoryVfs, path: &str) {
    let mut cur = String::new();
    for part in path.split('/').filter(|p| !p.is_empty()) {
        cur.push('/');
        cur.push_str(part);
        if !vfs.exists(&cur) {
            vfs.mkdir(&cur).unwrap();
        }
    }
}

/// ID3v2.3 tag with a TIT2 frame, followed by a 128 kbps MPEG frame header
/// and `audio_len` bytes of "audio".
fn tagged_mp3(title: &str, audio_len: usize) -> Vec<u8> {
    let mut frame = b"TIT2".to_vec();
    frame.extend_from_slice(&((title.len() + 1) as u32).to_be_bytes());
    frame.extend_from_slice(&[0, 0, 0]);
    frame.extend_from_slice(title.as_bytes());
    let size = frame.len() as u32;
    let mut out = b"ID3\x03\x00\x00".to_vec();
    out.extend_from_slice(&[
        ((size >> 21) & 0x7F) as u8,
        ((size >> 14) & 0x7F) as u8,
        ((size >> 7) & 0x7F) as u8,
        (size & 0x7F) as u8,
    ]);
    out.extend_from_slice(&frame);
    out.extend_from_slice(&plain_mp3(audio_len));
    out
}

/// Bare MPEG-1 layer III frames at 128 kbps.
fn plain_mp3(len: usize) -> Vec<u8> {
    let mut out = vec![0xFF, 0xFB, 0x90, 0x00];
    out.resize(len.max(4), 0);
    out
}

fn music_vfs() -> MemoryVfs {
    let mut vfs = MemoryVfs::new();
    mkdirs(&mut vfs, &format!("{MUSIC}/albums"));
    vfs.write(
        &format!("{MUSIC}/a_tagged.mp3"),
        &tagged_mp3("Sunrise Song", 32_000),
    )
    .unwrap();
    // 128 kbps * 60 s = 960 000 bytes -> "01:00".
    vfs.write(&format!("{MUSIC}/b_plain_track.mp3"), &plain_mp3(960_000))
        .unwrap();
    vfs.write(
        &format!("{MUSIC}/c_garbage.mp3"),
        b"\x00\xffID3 not really\xff",
    )
    .unwrap();
    vfs.write(&format!("{MUSIC}/d_empty.mp3"), b"").unwrap();
    vfs.write(&format!("{MUSIC}/albums/deep.mp3"), &plain_mp3(100))
        .unwrap();
    vfs
}

fn music(vfs: MemoryVfs) -> AppHarness {
    let app = BrowsingApp::music_player("/apps/Music Player", &vfs);
    AppHarness::with_vfs(Box::new(app), vfs)
}

fn browsing(h: &AppHarness) -> &BrowsingApp {
    h.app_as::<BrowsingApp>()
}

/// Move the list cursor to the row whose text starts with `name`.
fn select_row(h: &mut AppHarness, name: &str) {
    for _ in 0..50 {
        let app = browsing(h);
        let idx = app.content.scroll + app.content.cursor;
        if app.lines().get(idx).is_some_and(|l| l.starts_with(name)) {
            return;
        }
        h.press(Button::Down);
    }
    // Wrap to the top and try once more.
    for _ in 0..50 {
        h.press(Button::Up);
    }
    for _ in 0..50 {
        let app = browsing(h);
        let idx = app.content.scroll + app.content.cursor;
        if app.lines().get(idx).is_some_and(|l| l.starts_with(name)) {
            return;
        }
        h.press(Button::Down);
    }
    panic!("row {name:?} not reachable in {:?}", browsing(h).lines());
}

fn viewing(h: &AppHarness) -> Option<String> {
    h.app().viewing_file().map(str::to_string)
}

#[test]
fn music_listing_playlist_next_prev_and_ipc() {
    let mut h = music(music_vfs());
    let screen = h.screen_text();
    for name in [
        "albums/",
        "a_tagged.mp3",
        "b_plain_track.mp3",
        "c_garbage.mp3",
    ] {
        assert!(screen.contains(name), "{name} not listed:\n{screen}");
    }

    // Queue three tracks with Triangle; directories are ignored.
    select_row(&mut h, "albums/");
    h.press(Button::Triangle);
    for name in ["a_tagged", "b_plain_track", "c_garbage"] {
        select_row(&mut h, name);
        h.press(Button::Triangle);
    }
    let playlist: Vec<_> = browsing(&h)
        .playlist()
        .iter()
        .map(|p| p.rsplit('/').next().unwrap().to_string())
        .collect();
    assert_eq!(
        playlist,
        ["a_tagged.mp3", "b_plain_track.mp3", "c_garbage.mp3"]
    );
    assert!(h.screen_text().contains("3 queued"));

    // Confirm opens the track: ID3 title on screen, play request for the host.
    select_row(&mut h, "a_tagged");
    h.press(Button::Confirm);
    assert_eq!(
        viewing(&h).as_deref(),
        Some("/home/user/music/a_tagged.mp3")
    );
    assert_eq!(browsing(&h).track_info().0, Some("Sunrise Song"));
    assert!(h.screen_text().contains("Sunrise Song"));
    assert_eq!(
        h.take_request(),
        Some((
            MEDIA_REQUEST_PATH.to_string(),
            "play_file /home/user/music/a_tagged.mp3".to_string()
        ))
    );
    // The host gets the play order too, to go on by itself.
    assert_eq!(
        h.take_request().map(|r| r.1),
        Some(format!(
            "queue {MUSIC}/a_tagged.mp3\t{MUSIC}/b_plain_track.mp3\t{MUSIC}/c_garbage.mp3"
        ))
    );

    // Right / Left step through the playlist (wrapping).
    h.press(Button::Right);
    assert_eq!(
        viewing(&h).as_deref(),
        Some("/home/user/music/b_plain_track.mp3")
    );
    // No ID3 tag: title from the file name, duration from the bitrate.
    assert_eq!(
        browsing(&h).track_info(),
        (Some("b plain track"), Some("01:00"), Some(960_000))
    );
    let screen = h.screen_text();
    assert!(screen.contains("b plain track") && screen.contains("Duration: 01:00"));
    h.press(Button::Right);
    assert!(viewing(&h).unwrap().ends_with("c_garbage.mp3"));
    // Garbage bytes: no duration, title from the file name, no panic.
    assert_eq!(browsing(&h).track_info().1, None);
    h.press(Button::Right);
    assert!(
        viewing(&h).unwrap().ends_with("a_tagged.mp3"),
        "wraps to first"
    );
    h.press(Button::Left);
    assert!(
        viewing(&h).unwrap().ends_with("c_garbage.mp3"),
        "wraps to last"
    );

    // The host reports progress through the VFS; stale reports are ignored.
    let current = viewing(&h).unwrap();
    h.vfs_mut().mkdir("/var").ok();
    h.vfs_mut().mkdir("/var/audio").ok();
    h.vfs_mut()
        .write(
            MEDIA_POSITION_PATH,
            b"30000 60000 /home/user/music/other.mp3",
        )
        .unwrap();
    h.frame(16);
    assert_eq!(browsing(&h).playback(), None);
    h.vfs_mut()
        .write(
            MEDIA_POSITION_PATH,
            format!("30000 60000 {current}").as_bytes(),
        )
        .unwrap();
    assert!(h.frame(16));
    assert_eq!(browsing(&h).playback(), Some((30_000, 60_000)));
    assert!(h.screen_text().contains("0:30 / 1:00"));

    // Cancel returns to the listing with the music still playing below it;
    // Cancel again exits (the host stops the music with the window).
    while h.take_request().is_some() {}
    assert_eq!(h.press(Button::Cancel), AppAction::None);
    assert_eq!(viewing(&h), None);
    assert_eq!(h.take_request(), None);
    let screen = h.screen_text();
    assert!(screen.contains("a_tagged.mp3") && screen.contains("0:30 / 1:00"));
    assert_eq!(h.press(Button::Cancel), AppAction::Exit);
}

#[test]
fn music_shuffle_never_repeats_and_previous_retraces() {
    let mut vfs = MemoryVfs::new();
    mkdirs(&mut vfs, MUSIC);
    for i in 0..6 {
        vfs.write(&format!("{MUSIC}/t{i}.mp3"), &plain_mp3(1000))
            .unwrap();
    }
    let mut h = music(vfs);
    for i in 0..6 {
        select_row(&mut h, &format!("t{i}"));
        h.press(Button::Triangle);
    }
    select_row(&mut h, "t0");
    h.press(Button::Confirm);
    h.press(Button::Select);
    assert!(browsing(&h).shuffle());
    assert!(h.screen_text().contains("Shuffle: ON"));

    let mut order = vec![viewing(&h).unwrap()];
    for _ in 0..12 {
        h.frame(16); // Frame timing feeds the shuffle PRNG.
        h.press(Button::Right);
        let now = viewing(&h).unwrap();
        assert_ne!(Some(&now), order.last(), "shuffle repeated a track");
        order.push(now);
    }
    let distinct: std::collections::HashSet<_> = order.iter().collect();
    assert!(distinct.len() >= 3, "shuffle is stuck: {order:?}");
    // Previous walks the shuffled order backwards.
    for expected in order.iter().rev().skip(1).take(5) {
        h.press(Button::Left);
        assert_eq!(viewing(&h).as_ref(), Some(expected));
    }
    // Shuffle off: plain sequential order again.
    h.press(Button::Select);
    assert!(!browsing(&h).shuffle());
    let before = viewing(&h).unwrap();
    let idx: usize = before
        .rsplit('/')
        .next()
        .unwrap()
        .trim_start_matches('t')
        .trim_end_matches(".mp3")
        .parse()
        .unwrap();
    h.press(Button::Right);
    assert_eq!(
        viewing(&h).unwrap(),
        format!("{MUSIC}/t{}.mp3", (idx + 1) % 6)
    );
}

#[test]
fn music_directory_navigation_and_missing_folder() {
    let mut h = music(music_vfs());
    select_row(&mut h, "albums/");
    h.press(Button::Confirm);
    assert_eq!(h.app().browse_dir(), Some("/home/user/music/albums"));
    assert!(h.screen_text().contains("deep.mp3"));
    select_row(&mut h, "..");
    h.press(Button::Confirm);
    assert_eq!(h.app().browse_dir(), Some(MUSIC));
    // Empty track file opens without panicking.
    select_row(&mut h, "d_empty");
    h.press(Button::Confirm);
    assert!(viewing(&h).unwrap().ends_with("d_empty.mp3"));
    assert_eq!(browsing(&h).track_info().2, Some(0));
    let _ = h.draw();

    // No music folder at all: a helpful message, not a crash.
    let mut h = music(MemoryVfs::new());
    assert!(h.screen_text().contains("Music directory not found"));
    h.press(Button::Confirm);
    h.press(Button::Triangle);
    h.press(Button::Right);
    assert!(browsing(&h).playlist().is_empty());
    assert_eq!(h.key(Key::Escape), AppAction::Exit);
}

#[test]
fn music_player_at_opens_track_directly() {
    let vfs = music_vfs();
    let app = BrowsingApp::music_player_at("/apps/m", "/home/user/music/a_tagged.mp3", &vfs);
    let mut h = AppHarness::with_vfs(Box::new(app), vfs);
    assert_eq!(browsing(&h).track_info().0, Some("Sunrise Song"));
    assert_eq!(h.app().browse_dir(), Some(MUSIC));
    h.draw_all_sizes_and_themes();
    h.press(Button::Cancel);
    assert!(h.screen_text().contains("b_plain_track.mp3"));
}

/// An Ogg Vorbis header: identification and comment packet, no audio.
fn tagged_ogg(entries: &[&str]) -> Vec<u8> {
    let page = |body: &[u8]| {
        let mut p = b"OggS".to_vec();
        p.resize(26, 0);
        p.extend_from_slice(&[1, body.len() as u8]);
        p.extend_from_slice(body);
        p
    };
    let mut comments = b"\x03vorbis\0\0\0\0".to_vec();
    comments.extend_from_slice(&(entries.len() as u32).to_le_bytes());
    for e in entries {
        comments.extend_from_slice(&(e.len() as u32).to_le_bytes());
        comments.extend_from_slice(e.as_bytes());
    }
    [page(b"\x01vorbis\0\0\0\0\x02\x44\xAC\0\0"), page(&comments)].concat()
}

#[test]
fn music_shows_title_artist_and_album() {
    let mut vfs = MemoryVfs::new();
    mkdirs(&mut vfs, MUSIC);
    let ogg = tagged_ogg(&["TITLE=Night Drive", "ARTIST=The Testers", "ALBUM=Fixtures"]);
    vfs.write(&format!("{MUSIC}/x.ogg"), &ogg).unwrap();
    // ID3v2 title only; artist and album come from the ID3v1 block.
    let mut mp3 = tagged_mp3("Sunrise Song", 1000);
    let mut v1 = b"TAG".to_vec();
    for field in ["Sunrise So", "Old Artist", "Old Album"] {
        v1.extend_from_slice(format!("{field:\0<30}").as_bytes());
    }
    v1.resize(128, 0);
    mp3.extend_from_slice(&v1);
    vfs.write(&format!("{MUSIC}/y.mp3"), &mp3).unwrap();

    let mut h = music(vfs);
    select_row(&mut h, "x.ogg");
    h.press(Button::Confirm);
    let screen = h.screen_text();
    for text in ["Night Drive", "The Testers", "Fixtures"] {
        assert!(screen.contains(text), "{text}:\n{screen}");
    }
    h.draw_all_sizes_and_themes();
    // Without a playlist, Right goes on in the folder.
    h.press(Button::Right);
    let screen = h.screen_text();
    for text in ["Sunrise Song", "Old Artist", "Old Album"] {
        assert!(screen.contains(text), "{text}:\n{screen}");
    }
}

#[test]
fn music_pauses_and_resumes_and_the_transport_row_is_clickable() {
    let mut vfs = music_vfs();
    mkdirs(&mut vfs, "/var/audio");
    let mut h = music(vfs);
    select_row(&mut h, "a_tagged");
    h.press(Button::Confirm);
    let track = viewing(&h).unwrap();
    let request = |h: &mut AppHarness| next_request(h);
    assert_eq!(request(&mut h), Some(format!("play_file {track}")));
    let report = |h: &mut AppHarness, state: &str, path: &str| {
        let status = format!("State: {state}\nVolume: 80%\nPath: {path}");
        h.vfs_mut()
            .write(MEDIA_STATUS_PATH, status.as_bytes())
            .unwrap();
        h.frame(16)
    };

    assert!(report(&mut h, "playing", &track));
    assert!(!h.frame(16), "same state, no redraw");
    h.press(Button::Confirm);
    assert_eq!(request(&mut h), Some("pause".to_string()));
    assert!(h.screen_text().contains("Paused"));
    report(&mut h, "paused", &track);
    h.press(Button::Confirm);
    assert_eq!(request(&mut h), Some("resume".to_string()));
    // Finished, or another track took over: Confirm plays it again.
    for (state, path) in [("stopped", track.as_str()), ("playing", "/other.mp3")] {
        report(&mut h, state, path);
        h.press(Button::Confirm);
        assert_eq!(request(&mut h), Some(format!("play_file {track}")));
    }

    // The row at the bottom: previous, play / pause, next, ...
    report(&mut h, "playing", &track);
    let slot = |i: i32| 12 + 68 * i + 34;
    h.click(slot(1), 236);
    assert_eq!(request(&mut h), Some("pause".to_string()));
    h.click(slot(2), 236);
    assert!(viewing(&h).unwrap().ends_with("b_plain_track.mp3"));
    h.click(slot(0), 236);
    assert_eq!(viewing(&h), Some(track));
    h.click(slot(3), 236);
    assert!(browsing(&h).shuffle());
    assert!(h.screen_text().contains("Shuffle: ON"));
    // Elsewhere: nothing.
    while h.take_request().is_some() {}
    h.click(200, 100);
    h.click(4, 236);
    h.click(478, 236);
    assert_eq!(request(&mut h), None);
    assert!(browsing(&h).shuffle());
}

/// The next request line that isn't the play order.
fn next_request(h: &mut AppHarness) -> Option<String> {
    loop {
        let line = h.take_request()?.1;
        if !line.starts_with("queue ") {
            return Some(line);
        }
    }
}

/// What the host reports about `path`.
fn report(h: &mut AppHarness, status: &str, position: &str, path: &str) {
    mkdirs(h.vfs_mut(), "/var/audio");
    let status = format!("{status}\nPath: {path}");
    h.vfs_mut()
        .write(MEDIA_STATUS_PATH, status.as_bytes())
        .unwrap();
    let position = format!("{position} {path}");
    h.vfs_mut()
        .write(MEDIA_POSITION_PATH, position.as_bytes())
        .unwrap();
    h.frame(16);
}

/// The app used to keep showing the track it had opened while the host had
/// long gone on to the next one.
#[test]
fn music_follows_the_track_the_host_goes_on_to() {
    let mut h = music(music_vfs());
    let track = |name: &str| format!("{MUSIC}/{name}");
    // Something else plays already when the first track is picked.
    report(&mut h, "State: stopped", "0 0", "/x.mp3");
    select_row(&mut h, "a_tagged");
    h.press(Button::Confirm);
    h.frame(16);
    assert_eq!(viewing(&h), Some(track("a_tagged.mp3")));
    report(&mut h, "State: playing", "0 2000", &track("a_tagged.mp3"));
    report(
        &mut h,
        "State: playing",
        "0 60000",
        &track("b_plain_track.mp3"),
    );
    assert_eq!(viewing(&h), Some(track("b_plain_track.mp3")));
    assert!(h.screen_text().contains("b plain track"));
    while let Some(line) = next_request(&mut h) {
        assert_eq!(line, format!("play_file {}", track("a_tagged.mp3")));
    }

    // Behind the listing as well, which stays where it is.
    h.press(Button::Cancel);
    select_row(&mut h, "d_empty");
    report(
        &mut h,
        "State: playing",
        "1000 9000",
        &track("a_tagged.mp3"),
    );
    assert_eq!(viewing(&h), None);
    let screen = h.screen_text();
    assert!(
        screen.contains("Sunrise Song") && screen.contains("0:01 / 0:09"),
        "{screen}"
    );
    assert!(screen.contains("> d_empty"), "{screen}");

    // The strip: its button pauses, the rest opens the track.
    let _ = h.draw();
    h.click(10, 262);
    assert_eq!(next_request(&mut h), Some("pause".into()));
    h.click(200, 262);
    assert_eq!(viewing(&h), Some(track("a_tagged.mp3")));
    // Opening the playing track from the list goes there without a restart.
    report(&mut h, "State: paused", "1000 9000", &track("a_tagged.mp3"));
    h.press(Button::Cancel);
    select_row(&mut h, "a_tagged");
    h.press(Button::Confirm);
    assert_eq!(viewing(&h), Some(track("a_tagged.mp3")));
    assert_eq!(next_request(&mut h), None);
}

#[test]
fn music_seek_volume_and_repeat_controls() {
    let mut h = music(music_vfs());
    select_row(&mut h, "b_plain");
    h.press(Button::Confirm);
    let track = viewing(&h).unwrap();
    assert_eq!(next_request(&mut h), Some(format!("play_file {track}")));
    // Unknown length: the bar is not there to be clicked.
    h.click(100, 200);
    assert_eq!(next_request(&mut h), None);
    let status = "State: playing\nVolume: 60%\nRepeat: all\nShuffle: on";
    report(&mut h, status, "0 60000", &track);
    assert_eq!(browsing(&h).volume(), 60);
    assert_eq!(browsing(&h).repeat(), RepeatMode::All);
    assert!(browsing(&h).shuffle());

    // Dragging the seek bar previews the time and jumps on release.
    let bar = h
        .draw()
        .rects()
        .iter()
        .find(|r| r.h == 4 && r.y - 20 > 190 && r.w > 200)
        .map(|r| (r.x - 8, r.y - 20, r.w as i32))
        .unwrap();
    h.click(bar.0 + 5, bar.1 + 2);
    h.drag_to(bar.0 + bar.2 / 2, bar.1 + 40);
    assert_eq!(next_request(&mut h), None, "not before the release");
    assert!(h.screen_text().contains("0:29 / 1:00") || h.screen_text().contains("0:30 / 1:00"));
    h.release();
    let line = next_request(&mut h).unwrap();
    let at: u64 = line.strip_prefix("seek ").unwrap().parse().unwrap();
    assert!((29_000..=31_000).contains(&at), "{line}");
    // The host's last report from before the jump doesn't move it back.
    h.frame(16);
    assert_eq!(browsing(&h).playback(), Some((at, 60_000)));
    report(&mut h, status, "30250 60000", &track);
    assert_eq!(browsing(&h).playback(), Some((30_250, 60_000)));
    // A host that cannot seek: the bar goes back after a moment.
    h.key(Key::Char(']'));
    assert_eq!(next_request(&mut h), Some("seek 40250".into()));
    h.frames(80, 16);
    assert_eq!(browsing(&h).playback(), Some((30_250, 60_000)));
    h.key(Key::Char('['));
    assert_eq!(next_request(&mut h), Some("seek 20250".into()));

    // Volume: Up / Down, wheel, +/-, and its bar.
    h.press(Button::Up);
    assert_eq!(next_request(&mut h), Some("vol 65".into()));
    h.frame(16);
    assert_eq!(browsing(&h).volume(), 65, "an old report changes nothing");
    h.scroll(1);
    assert_eq!(next_request(&mut h), Some("vol 60".into()));
    h.key(Key::Char('-'));
    assert_eq!(next_request(&mut h), Some("vol 55".into()));
    h.click(460, 236);
    h.drag_to(900, 0);
    h.release();
    assert_eq!(browsing(&h).volume(), 100);
    h.press(Button::Up);
    while let Some(line) = next_request(&mut h) {
        assert!(line.starts_with("vol "), "{line}");
    }
    h.press(Button::Up);
    assert_eq!(next_request(&mut h), None, "already at the top");
    report(&mut h, "State: playing\nVolume: 20%", "0 60000", &track);
    assert_eq!(browsing(&h).volume(), 20, "changed elsewhere");

    // Repeat: Square or its button cycle the modes.
    h.press(Button::Square);
    assert_eq!(next_request(&mut h), Some("repeat one".into()));
    assert!(h.screen_text().contains("Repeat: one"));
    h.click(12 + 68 * 4 + 34, 236);
    assert_eq!(next_request(&mut h), Some("repeat off".into()));
    assert!(!h.screen_text().contains("Repeat"));
    h.press(Button::Select);
    assert_eq!(next_request(&mut h), Some("shuffle".into()));
    assert!(!browsing(&h).shuffle());
}

/// An ID3v2.3 tag with `frames`.
fn id3(frames: &[(&[u8; 4], Vec<u8>)]) -> Vec<u8> {
    let mut body = Vec::new();
    for (id, data) in frames {
        body.extend_from_slice(*id);
        body.extend_from_slice(&(data.len() as u32).to_be_bytes());
        body.extend_from_slice(&[0, 0]);
        body.extend_from_slice(data);
    }
    let size = body.len() as u32;
    let mut out = b"ID3\x03\x00\x00".to_vec();
    out.extend([21, 14, 7, 0].map(|shift| (size >> shift & 0x7F) as u8));
    out.extend(body);
    out.extend(plain_mp3(1000));
    out
}

#[test]
fn music_shows_the_cover_picture_and_frees_its_texture() {
    let picture = |kind: u8, png: Vec<u8>| {
        let mut body = b"\x00image/png\x00".to_vec();
        body.push(kind);
        body.extend_from_slice(b"cover\x00");
        body.extend(png);
        body
    };
    let mut vfs = MemoryVfs::new();
    mkdirs(&mut vfs, MUSIC);
    let tags = [
        (b"APIC", picture(0, png(9, 9))),
        (b"APIC", picture(3, png(40, 20))),
    ];
    vfs.write(&format!("{MUSIC}/a.mp3"), &id3(&tags)).unwrap();
    let broken = [(b"APIC", picture(3, b"no picture".to_vec()))];
    vfs.write(&format!("{MUSIC}/b.mp3"), &id3(&broken)).unwrap();
    let mut h = music(vfs);
    let mut b = ClipAuditBackend::new(1100, 800, (8, 20, 480, 272));
    select_row(&mut h, "a.mp3");
    h.press(Button::Confirm);
    draw_into(&h, &mut b);
    let art = b.rects().iter().find(|r| r.color.is_none()).unwrap();
    assert_eq!(art.w, 2 * art.h, "the front cover, not distorted");
    assert_eq!(b.live_texture_count(), 1);
    h.press(Button::Right);
    draw_into(&h, &mut b);
    assert_eq!(blits(&b), 0, "a broken picture shows the note");
    assert_eq!(b.live_texture_count(), 0);
}

#[test]
fn empty_folders_say_what_belongs_there() {
    let mut vfs = MemoryVfs::new();
    mkdirs(&mut vfs, MUSIC);
    mkdirs(&mut vfs, PHOTOS);
    let viewer = BrowsingApp::photo_viewer("/apps/Photo Viewer", &vfs);
    assert!(viewer.lines().iter().any(|l| l.contains(".jpg")));
    let mut h = music(vfs);
    let hint = "No music yet: add .mp3, .ogg, .wav";
    assert!(h.screen_text().contains(hint), "{}", h.screen_text());
    // The hint is not a file.
    for _ in 0..4 {
        h.press(Button::Down);
        h.press(Button::Triangle);
    }
    h.press(Button::Confirm);
    assert_eq!(viewing(&h), None);
    assert!(browsing(&h).playlist().is_empty());
}

// ── Photo viewer ──────────────────────────────────────────────────

fn png(w: u32, h: u32) -> Vec<u8> {
    let mut buf = Vec::new();
    {
        let mut enc = png::Encoder::new(&mut buf, w, h);
        enc.set_color(png::ColorType::Rgba);
        enc.set_depth(png::BitDepth::Eight);
        let mut writer = enc.write_header().unwrap();
        let data: Vec<u8> = (0..w * h * 4).map(|i| (i % 251) as u8).collect();
        writer.write_image_data(&data).unwrap();
    }
    buf
}

fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &b in bytes {
        crc ^= u32::from(b);
        for _ in 0..8 {
            crc = if crc & 1 != 0 {
                (crc >> 1) ^ 0xEDB8_8320
            } else {
                crc >> 1
            };
        }
    }
    !crc
}

fn chunk(kind: &[u8; 4], data: &[u8]) -> Vec<u8> {
    let mut out = (data.len() as u32).to_be_bytes().to_vec();
    let mut body = kind.to_vec();
    body.extend_from_slice(data);
    out.extend_from_slice(&body);
    out.extend_from_slice(&crc32(&body).to_be_bytes());
    out
}

/// A well-formed PNG header claiming a `w` x `h` RGBA image, with a tiny
/// (far too short) IDAT: exercises allocation limits, not the inflater.
fn png_claiming(w: u32, h: u32) -> Vec<u8> {
    let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
    let mut ihdr = w.to_be_bytes().to_vec();
    ihdr.extend_from_slice(&h.to_be_bytes());
    ihdr.extend_from_slice(&[8, 6, 0, 0, 0]);
    out.extend(chunk(b"IHDR", &ihdr));
    out.extend(chunk(
        b"IDAT",
        &[0x78, 0x9C, 0x03, 0x00, 0x00, 0x00, 0x00, 0x01],
    ));
    out.extend(chunk(b"IEND", &[]));
    out
}

/// Baseline JPEG SOF0 claiming `w` x `h`, then truncated.
fn jpeg_claiming(w: u16, h: u16) -> Vec<u8> {
    let mut out = vec![0xFF, 0xD8, 0xFF, 0xC0, 0x00, 0x11, 0x08];
    out.extend_from_slice(&h.to_be_bytes());
    out.extend_from_slice(&w.to_be_bytes());
    out.extend_from_slice(&[3, 1, 0x11, 0, 2, 0x11, 0, 3, 0x11, 0]);
    out.extend_from_slice(&[0xFF, 0xDA, 0x00, 0x0C, 3, 1, 0, 2, 0x11, 3, 0x11, 0, 63, 0]);
    out.extend_from_slice(&[0x12; 64]);
    out
}

fn photo_vfs() -> MemoryVfs {
    let mut vfs = MemoryVfs::new();
    mkdirs(&mut vfs, PHOTOS);
    vfs.write(&format!("{PHOTOS}/a_small.png"), &png(4, 3))
        .unwrap();
    vfs.write(&format!("{PHOTOS}/b_wide.png"), &png(1500, 10))
        .unwrap();
    let mut truncated = png(8, 8);
    truncated.truncate(truncated.len() / 2);
    vfs.write(&format!("{PHOTOS}/c_truncated.png"), &truncated)
        .unwrap();
    vfs.write(&format!("{PHOTOS}/d_zero.png"), b"").unwrap();
    vfs.write(
        &format!("{PHOTOS}/e_huge.png"),
        &png_claiming(60_000, 60_000),
    )
    .unwrap();
    vfs.write(
        &format!("{PHOTOS}/f_huge.jpg"),
        &jpeg_claiming(65_000, 65_000),
    )
    .unwrap();
    vfs.write(&format!("{PHOTOS}/g_text.jpg"), b"just text")
        .unwrap();
    vfs.write(&format!("{PHOTOS}/notes.txt"), b"not an image")
        .unwrap();
    // Names that merely contain an image extension are not images.
    vfs.write(&format!("{PHOTOS}/b_readme.png.txt"), b"text")
        .unwrap();
    mkdirs(&mut vfs, &format!("{PHOTOS}/f.jpg.d"));
    vfs
}

fn photos(vfs: MemoryVfs) -> AppHarness {
    let app = BrowsingApp::photo_viewer("/apps/Photo Viewer", &vfs);
    AppHarness::with_vfs(Box::new(app), vfs)
}

/// Draw with a persistent backend (textures survive across frames, like
/// a real host).
fn draw_into(h: &AppHarness, b: &mut ClipAuditBackend) {
    b.clear_records();
    b.push_host_clip();
    h.app()
        .draw_windowed(8, 20, 480, 272, b, &theme("classic"))
        .unwrap();
    b.pop_host_clip();
    assert!(b.violations().is_empty(), "{:?}", b.violations());
}

fn blits(b: &ClipAuditBackend) -> usize {
    b.rects().iter().filter(|r| r.color.is_none()).count()
}

#[test]
fn photo_viewer_shows_valid_images_and_reports_broken_ones() {
    let mut h = photos(photo_vfs());
    let mut b = ClipAuditBackend::new(1100, 800, (8, 20, 480, 272));
    select_row(&mut h, "a_small.png");
    h.press(Button::Confirm);
    let img = browsing(&h).decoded_image().unwrap();
    assert_eq!((img.width, img.height), (4, 3));
    draw_into(&h, &mut b);
    assert_eq!(blits(&b), 1, "image blitted");
    assert!(b.visible_text().contains("a_small.png  4x3"));
    assert_eq!(b.live_texture_count(), 1);

    // Right walks the images in the folder (skipping notes.txt,
    // b_readme.png.txt and the f.jpg.d/ folder): a wide
    // image is downscaled to the decode budget, broken ones show a
    // placeholder instead of a texture.
    let expect = [
        ("b_wide.png", Some((1024, 6))),
        ("c_truncated.png", None),
        ("d_zero.png", None),
        ("e_huge.png", None),
        ("f_huge.jpg", None),
        ("g_text.jpg", None),
        ("a_small.png", Some((4, 3))),
    ];
    for (name, dims) in expect {
        h.press(Button::Right);
        assert!(viewing(&h).unwrap().ends_with(name), "expected {name}");
        let got = browsing(&h).decoded_image().map(|i| (i.width, i.height));
        assert_eq!(got, dims, "{name}");
        draw_into(&h, &mut b);
        if dims.is_some() {
            assert_eq!(blits(&b), 1, "{name}");
        } else {
            assert_eq!(blits(&b), 0, "{name}");
            assert!(
                b.visible_text().contains("(preview not available)"),
                "{name}: {}",
                b.visible_text()
            );
        }
        // Old textures are released: never more than the one on screen.
        assert!(b.live_texture_count() <= 1, "{name}: texture leak");
    }
    h.press(Button::Left);
    assert!(viewing(&h).unwrap().ends_with("g_text.jpg"));
}

#[test]
fn photo_zoom_rotate_and_slideshow() {
    let mut h = photos(photo_vfs());
    select_row(&mut h, "a_small.png");
    h.press(Button::Confirm);
    h.press(Button::Triangle);
    assert_eq!(browsing(&h).zoom_level(), 2);
    assert!(h.screen_text().contains("4x3  2x"));
    h.press(Button::Triangle);
    h.press(Button::Triangle);
    assert_eq!(browsing(&h).zoom_level(), 1);
    for want in [90, 180, 270, 0] {
        h.press(Button::Square);
        assert_eq!(browsing(&h).rotation(), want);
    }
    // Square has no key of its own.
    h.key(Key::Char('r'));
    assert_eq!(browsing(&h).rotation(), 90);
    // Zoomed-in images overflow their area but stay inside the window.
    h.press(Button::Triangle);
    h.press(Button::Triangle);
    h.draw_all_sizes_and_themes();

    // Slideshow advances once per interval, by wall time not frames.
    h.press(Button::Start);
    assert!(browsing(&h).slideshow_active());
    assert!(!h.frame(SLIDESHOW_INTERVAL_MS - 1));
    assert!(viewing(&h).unwrap().ends_with("a_small.png"));
    assert!(h.frame(1));
    assert!(viewing(&h).unwrap().ends_with("b_wide.png"));
    // A long stall advances a single slide.
    assert!(h.frame(SLIDESHOW_INTERVAL_MS * 10));
    assert!(viewing(&h).unwrap().ends_with("c_truncated.png"));
    h.press(Button::Start);
    assert!(!h.frame(SLIDESHOW_INTERVAL_MS * 2));

    // Cancel resets view state and returns to the gallery.
    h.press(Button::Cancel);
    assert_eq!(viewing(&h), None);
    assert_eq!(browsing(&h).zoom_level(), 1);
    assert!(!browsing(&h).slideshow_active());
    assert_eq!(h.press(Button::Cancel), AppAction::Exit);
}

/// Where the photo is drawn, relative to the window.
fn photo_rect(h: &mut AppHarness) -> (i32, i32, i32, i32) {
    let b = h.draw();
    let r = b.rects().iter().find(|r| r.color.is_none()).unwrap();
    (r.x - 8, r.y - 20, r.w as i32, r.h as i32)
}

#[test]
fn photo_zoomed_image_pans_to_its_edges_and_no_further() {
    let mut vfs = MemoryVfs::new();
    mkdirs(&mut vfs, PHOTOS);
    vfs.write(&format!("{PHOTOS}/a.png"), &png(960, 500))
        .unwrap();
    vfs.write(&format!("{PHOTOS}/b.png"), &png(20, 500))
        .unwrap();
    let mut h = photos(vfs);
    select_row(&mut h, "a.png");
    h.press(Button::Confirm);

    // Fitted: the whole image is visible.
    let (x, y, w, ih) = photo_rect(&mut h);
    assert!(x >= 0 && y >= 0 && x + w <= 480);
    let area_h = ih + 2 * y;

    h.press(Button::Confirm); // Zoom 2x.
    let (x, _, zw, zh) = photo_rect(&mut h);
    assert!((zw - 2 * w).abs() <= 1 && (zh - 2 * ih).abs() <= 1);
    assert!((x + zw / 2 - 240).abs() <= 1, "still centred");
    // Right shows more of the right side, up to the edge.
    h.press(Button::Right);
    assert!(photo_rect(&mut h).0 < x);
    assert!(
        viewing(&h).unwrap().ends_with("a.png"),
        "panned, not browsed"
    );
    for _ in 0..10 {
        h.press(Button::Right);
        h.press(Button::Down);
    }
    let (px, py, ..) = photo_rect(&mut h);
    assert!((px + zw - 480).abs() <= 1, "right edge at {}", px + zw);
    assert!((py + zh - area_h).abs() <= 1, "bottom edge at {}", py + zh);
    for _ in 0..10 {
        h.press(Button::Left);
        h.press(Button::Up);
    }
    let (px, py, ..) = photo_rect(&mut h);
    assert!(
        (-1..=0).contains(&px) && (-1..=0).contains(&py),
        "{px},{py}"
    );

    // A smaller window re-clamps the view.
    h.set_size(300, 200);
    let (px, py, pw, ph) = photo_rect(&mut h);
    assert!(px <= 0 && py <= 0 && px + pw >= 299 && py + ph >= 180);
    h.set_size(480, 272);
    let _ = h.draw();

    // Back at 1x, Right goes to the next image, which starts fitted.
    h.key(Key::Char('0'));
    assert_eq!(browsing(&h).zoom_level(), 1);
    h.key(Key::Char('+'));
    h.key(Key::Char('+'));
    h.key(Key::Char('+'));
    assert_eq!(browsing(&h).zoom_level(), 4);
    h.key(Key::Char('-'));
    assert_eq!(browsing(&h).zoom_level(), 2);
    h.key(Key::Char('0'));
    h.press(Button::Right);
    assert!(viewing(&h).unwrap().ends_with("b.png"));
    // Narrow image: zoomed, only up / down pan; left / right browse.
    h.press(Button::Triangle);
    let _ = h.draw();
    h.press(Button::Down);
    assert!(browsing(&h).pan().1 < 0);
    h.press(Button::Right);
    assert!(viewing(&h).unwrap().ends_with("a.png"));
    assert_eq!(browsing(&h).zoom_level(), 1);
    assert_eq!(browsing(&h).pan(), (0, 0));
}

#[test]
fn photo_mouse_zooms_at_the_pointer_and_browses_at_the_edges() {
    let mut vfs = MemoryVfs::new();
    mkdirs(&mut vfs, PHOTOS);
    for name in ["a", "b", "c"] {
        vfs.write(&format!("{PHOTOS}/{name}.png"), &png(960, 500))
            .unwrap();
    }
    let mut h = photos(vfs);
    select_row(&mut h, "a.png");
    h.press(Button::Confirm);
    // The image point under the click moves to the middle of the area.
    let (x, _, w, _) = photo_rect(&mut h);
    h.click(300, 120);
    assert_eq!(browsing(&h).zoom_level(), 2);
    let (zx, _, zw, _) = photo_rect(&mut h);
    let point = f64::from(300 - x) / f64::from(w);
    assert!((f64::from(zx) + point * f64::from(zw) - 240.0).abs() <= 2.0);
    // The wheel zooms too, and reports whether anything changed.
    assert!(h.scroll(-1));
    assert!(!h.scroll(-1));
    assert!(h.scroll(1) && h.scroll(1));
    assert!(!h.scroll(1));
    assert_eq!(browsing(&h).zoom_level(), 1);

    h.click(470, 100);
    assert!(viewing(&h).unwrap().ends_with("b.png"));
    h.click(5, 100);
    h.click(5, 100);
    assert!(viewing(&h).unwrap().ends_with("c.png"), "wraps");
    h.click(240, 268); // Footer.
    assert_eq!(browsing(&h).zoom_level(), 1);
    // In the listing the wheel moves the selection.
    h.press(Button::Cancel);
    let before = browsing(&h).content.selected();
    assert!(h.scroll(-1));
    assert_eq!(browsing(&h).content.selected(), before - 1);
}

#[test]
fn photo_footer_marks_a_running_slideshow() {
    let mut h = photos(photo_vfs());
    select_row(&mut h, "a_small.png");
    h.press(Button::Confirm);
    assert!(!h.screen_text().contains("4x3  slideshow"));
    h.press(Button::Start);
    assert!(h.screen_text().contains("4x3  slideshow"));
}

#[test]
fn photo_viewer_at_and_all_themes() {
    let vfs = photo_vfs();
    let app = BrowsingApp::photo_viewer_at("/apps/p", "/home/user/photos/b_wide.png", &vfs);
    let mut h = AppHarness::with_vfs(Box::new(app), vfs);
    assert!(browsing(&h).decoded_image().is_some());
    h.draw_all_sizes_and_themes();
    for name in THEMES {
        h.set_theme(name);
        assert!(h.screen_text().contains("b_wide.png"), "{name}");
    }
}

/// Image headers too short for the metadata the text viewer reads.
/// `oasis_app_core::file_viewer::view_image_file` indexes `data[24]` /
/// `data[25]` after checking only `len >= 24` (PNG) and `data[6..10]`
/// after `len >= 6` (GIF), so a 24-byte PNG or a bare `GIF89a` panics.
#[test]
fn photo_viewer_survives_minimal_headers() {
    let mut vfs = MemoryVfs::new();
    mkdirs(&mut vfs, PHOTOS);
    vfs.write(&format!("{PHOTOS}/a.png"), &png(1, 1)[..24])
        .unwrap();
    vfs.write(&format!("{PHOTOS}/b.gif"), b"GIF89a").unwrap();
    let mut h = photos(vfs);
    select_row(&mut h, "a.png");
    h.press(Button::Confirm);
    h.press(Button::Right);
    let _ = h.draw();
}

#[test]
fn fuzz_music_and_photos() {
    let music = |vfs: &dyn Vfs| -> Box<dyn App> {
        Box::new(BrowsingApp::music_player("/apps/Music Player", vfs))
    };
    let photos = |vfs: &dyn Vfs| -> Box<dyn App> {
        Box::new(BrowsingApp::photo_viewer("/apps/Photo Viewer", vfs))
    };
    for seed in 1..=3 {
        fuzz_app(&music, music_vfs(), seed, 3000);
        fuzz_app(&photos, photo_vfs(), seed, 3000);
    }
}

#[test]
fn a_zoomed_photo_is_dragged_not_clicked() {
    let mut vfs = MemoryVfs::new();
    mkdirs(&mut vfs, PHOTOS);
    vfs.write(&format!("{PHOTOS}/a.png"), &png(960, 500))
        .unwrap();
    let mut h = photos(vfs);
    select_row(&mut h, "a.png");
    h.press(Button::Confirm);
    h.press(Button::Triangle);
    assert_eq!(browsing(&h).zoom_level(), 2);
    let _ = h.draw();
    h.drag(&[(240, 120), (300, 90)]);
    assert_eq!(browsing(&h).pan(), (60, -30));
    assert_eq!(browsing(&h).zoom_level(), 2, "a drag does not zoom");
    // It stops at the picture's edge.
    h.drag(&[(240, 120), (5000, 120)]);
    let (x, ..) = photo_rect(&mut h);
    assert_eq!(x, 0, "left edge at the window's left edge");
    // Pressing without moving still zooms, on release.
    h.click(240, 120);
    assert_eq!(browsing(&h).zoom_level(), 2);
    h.release();
    assert_eq!(browsing(&h).zoom_level(), 4);
}
