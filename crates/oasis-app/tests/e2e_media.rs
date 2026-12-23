#![allow(clippy::unwrap_used)] // Test code -- unwrap is acceptable.
//! End-to-end media scenarios: TV Guide playback volume reaching the
//! audio output, the Music Player and Games windows, and the boot splash
//! rendering.

use oasis_app::boot_splash::{BootSplash, SplashTheme};
use oasis_app::harness::{Harness, HarnessOptions};
use oasis_app::headless::HeadlessBackend;
use oasis_app::{BootObserver, Mode};
use oasis_apps::TvGuideRunnerExt as _;
use oasis_core::backend::{SdiCore, SdiTextures};

// ---------------------------------------------------------------------------
// TV Guide volume -> audio output
// ---------------------------------------------------------------------------

#[cfg(feature = "_video")]
mod tv {
    use super::*;
    use oasis_apps::tv_guide::catalog::ChannelCatalog;
    use oasis_apps::tv_guide::{TvGuideState, VideoEpisode};
    use oasis_core::input::Key;

    fn mock_episodes(channel: u32, count: usize) -> Vec<VideoEpisode> {
        (0..count)
            .map(|i| VideoEpisode {
                item_id: format!("mock-{channel}-{i}"),
                filename: format!("ep{i:02}.mp4"),
                title: format!("Episode {}", i + 1),
                duration_secs: 1800.0,
                width: 640,
                height: 480,
                size_bytes: 50_000_000,
                format: "MPEG4".into(),
                original: None,
            })
            .collect()
    }

    fn guide(h: &mut Harness) -> &mut TvGuideState {
        h.app_runner("TV Guide")
            .expect("TV Guide runner")
            .tv_guide_state()
            .expect("TV Guide state")
    }

    /// Open the TV Guide from the dashboard, give it offline catalogs and
    /// tune the selected channel with Enter.
    fn open_and_tune() -> Harness {
        let mut h = Harness::new("classic");
        h.settle();
        assert!(h.click_app_icon("TV Guide"), "{:?}", h.dashboard_apps());
        h.settle();
        assert!(h.find_window("TV Guide").is_some(), "{:?}", h.windows());

        let g = guide(&mut h);
        for (i, ch) in g.channels.clone().iter().enumerate() {
            let mut catalog = ChannelCatalog::new(ch.number);
            catalog.add_episodes(mock_episodes(ch.number, 4));
            g.catalogs[i] = Some(catalog);
            g.rebuild_cached_schedule(i);
        }
        g.fetch_attempted = true;
        h.app_runner("TV Guide").unwrap().refresh_tv_text();

        h.key(Key::Enter);
        h.run_frames(3);
        assert!(
            guide(&mut h).tuned_channel.is_some(),
            "Enter tunes the channel"
        );
        let st = h.state();
        assert!(
            st.tv.video_player.is_active(),
            "tune started (injected) playback"
        );
        assert!(
            st.tv.audio_track.is_some(),
            "tune opened a streaming audio track"
        );
        assert_eq!(st.mode, Mode::Desktop);
        h
    }

    /// Feed one chunk of full-scale PCM through the video player and return
    /// the samples that reached the audio output.
    fn feed_unit_chunk(h: &mut Harness) -> Vec<f32> {
        let before = h.audio().pcm_chunks.len();
        assert!(h.inject_video_audio(vec![1.0; 960], 2, 48_000));
        h.run_frames(1);
        let log = h.audio();
        assert_eq!(log.pcm_chunks.len(), before + 1, "chunk reached the output");
        let chunk = log.pcm_chunks.last().unwrap();
        assert_eq!((chunk.channels, chunk.sample_rate), (2, 48_000));
        assert_eq!(Some(chunk.track), h.state().tv.audio_track);
        chunk.samples.clone()
    }

    fn assert_gain(samples: &[f32], volume: u8) {
        let want = f32::from(volume) / 100.0;
        assert_eq!(samples.len(), 960);
        for s in samples {
            assert!(
                (s - want).abs() < 1e-4,
                "sample {s} != gain {want} (volume {volume})"
            );
        }
    }

    /// Find the painted volume bar: returns `(x0, width, y)`.
    ///
    /// Located from pixels: the "VOL..." label is drawn left of the bar,
    /// centered on it, and ends just inside the bar's border. So on the row
    /// above the label's glyphs the longest single-color run right of the
    /// label's start is the bar's top border.
    fn locate_volume_bar(h: &Harness) -> (i32, u32, i32) {
        let label = h
            .frame_text_calls()
            .iter()
            .find(|t| t.text.starts_with("VOL"))
            .unwrap_or_else(|| panic!("volume label drawn: {:?}", h.frame_text()));
        let row = (label.y - 1) as u32;
        let (w, _) = h.size();
        let mut best = (0, 0);
        let mut x = label.x as u32;
        while x < w {
            let color = h.pixel(x, row);
            let len = (x..w).take_while(|&x| h.pixel(x, row) == color).count() as u32;
            if len > best.1 {
                best = (x, len);
            }
            x += len;
        }
        let y = label.y + i32::from(label.font_size) / 2;
        (best.0 as i32, best.1, y)
    }

    #[test]
    fn tv_guide_volume_slider_scales_audio_reaching_the_output() {
        let mut h = open_and_tune();

        // Default guide volume already applies to the decoded audio.
        let volume = guide(&mut h).volume;
        assert!(volume < 100, "default guide volume below full scale");
        assert_gain(&feed_unit_chunk(&mut h), volume);

        // Click 80% of the way along the painted bar.
        h.render_now();
        let (x0, bw, y) = locate_volume_bar(&h);
        let x = x0 + ((bw - 1) as f32 * 0.8).round() as i32;
        h.click(x, y);
        let volume = guide(&mut h).volume;
        assert!(
            (78..=82).contains(&volume),
            "click at 80% of the bar set volume {volume}"
        );
        assert_gain(&feed_unit_chunk(&mut h), volume);

        // The new level is what the bar shows.
        h.render_now();
        assert!(
            h.text_drawn_contains(&format!("{volume}%")),
            "label shows {volume}%: {:?}",
            h.frame_text()
        );

        // And muting (left edge) silences the output.
        let (x0, _, y) = locate_volume_bar(&h);
        h.click(x0, y);
        assert_eq!(guide(&mut h).volume, 0);
        assert_gain(&feed_unit_chunk(&mut h), 0);
    }

    #[test]
    fn closing_the_tv_guide_stops_playback_and_releases_audio() {
        let mut h = open_and_tune();
        let track = h.state().tv.audio_track.unwrap();
        // Tuning enters kiosk fullscreen; leave it (F11) so the titlebar
        // close button exists, then close the window with the mouse.
        assert!(
            h.find_window("TV Guide").unwrap().fullscreen,
            "tune -> kiosk"
        );
        h.send(&[oasis_core::input::InputEvent::ToggleFullscreen]);
        h.settle();
        assert!(!h.find_window("TV Guide").unwrap().fullscreen);
        assert!(
            h.state().tv.video_player.is_active(),
            "still playing windowed"
        );
        assert!(
            h.close_window("TV Guide"),
            "close button: {:?}",
            h.find_window("TV Guide")
        );
        h.settle();
        assert!(h.find_window("TV Guide").is_none());
        assert!(!h.state().tv.video_player.is_active(), "playback stopped");
        assert!(h.state().tv.audio_track.is_none(), "track released");
        assert!(h.audio().tracks_unloaded.contains(&track));
        assert_eq!(h.mode(), Mode::Dashboard);
    }
}

// ---------------------------------------------------------------------------
// `music` terminal command -> media controller -> audio output
// ---------------------------------------------------------------------------

/// Whether the last terminal output contains `needle`.
fn term_shows(h: &Harness, needle: &str) -> bool {
    h.state()
        .terminal
        .output_lines
        .iter()
        .any(|l| l.contains(needle))
}

#[test]
fn music_command_drives_playback_and_publishes_status() {
    use oasis_core::vfs::Vfs;
    const TRACK: &str = "/home/user/music/ambient_dawn.mp3";
    let mut h = Harness::new("classic");
    h.settle();

    h.terminal(&format!("music play {TRACK}"));
    h.settle();
    let track = h
        .state()
        .media_track
        .expect("`music play <file>` started a track");
    assert_eq!(h.audio().playing, Some(track));
    assert!(h.state().audio_backend.is_playing());

    h.terminal("music pause");
    h.settle();
    assert!(!h.state().audio_backend.is_playing(), "backend paused");
    assert_eq!(h.audio().playing, Some(track), "paused, not stopped");

    h.terminal("music status");
    h.settle();
    for line in [
        "State: paused",
        "Track: ambient_dawn.mp3",
        "Repeat: off",
        "Playlist: 1 tracks",
    ] {
        assert!(
            term_shows(&h, line),
            "{line:?} in {:?}",
            h.state().terminal.output_lines
        );
    }

    h.terminal("music resume");
    h.settle();
    assert!(h.state().audio_backend.is_playing(), "backend resumed");

    h.terminal("music vol 30; music repeat all; music shuffle");
    h.settle();
    assert_eq!(h.audio().volume, 30);
    let status = String::from_utf8(h.vfs().read(oasis_audio::AUDIO_STATUS_PATH).unwrap()).unwrap();
    assert!(status.contains("Volume: 30%"), "{status}");
    assert!(status.contains("Repeat: all"), "{status}");
    assert!(status.contains("Shuffle: on"), "{status}");

    // A one-track repeating playlist: `next` restarts it as a fresh track.
    h.terminal("music next");
    h.settle();
    let again = h.state().media_track.expect("next replays the only track");
    assert_ne!(again, track);
    assert!(h.audio().tracks_unloaded.contains(&track));

    h.terminal("music stop");
    h.settle();
    assert!(h.state().media_track.is_none());
    assert_eq!(h.audio().playing, None);
    h.terminal("music status");
    h.settle();
    assert!(term_shows(&h, "State: stopped"));
}

/// The Music Player's transport row in a real window: a click pauses and
/// resumes the audio output, and the button follows the `music` command.
#[test]
fn music_player_play_button_pauses_and_resumes_the_output() {
    let mut h = Harness::new("classic");
    h.settle();
    h.open_app_with_file("Music Player", "/home/user/music/ambient_dawn.mp3");
    h.settle();
    assert!(h.state().audio_backend.is_playing());
    h.render_now();
    assert!(h.text_drawn_contains("Now Playing"));

    let (cx, cy, cw, ch) = h.find_window("Music Player").unwrap().content;
    // Second button in the row at the bottom.
    let button = (cx + cw as i32 / 4, cy + ch as i32 - 36);
    h.click(button.0, button.1);
    h.settle();
    assert!(!h.state().audio_backend.is_playing(), "paused");
    assert!(h.audio().playing.is_some(), "paused, not stopped");
    h.render_now();
    assert!(h.text_drawn_contains("Paused"), "{:?}", h.frame_text());
    h.click(button.0, button.1);
    h.settle();
    assert!(h.state().audio_backend.is_playing(), "resumed");

    h.terminal("music pause");
    h.settle();
    assert!(!h.state().audio_backend.is_playing());
    assert!(h.open_app("Music Player"));
    h.settle();
    h.render_now();
    assert!(h.text_drawn_contains("Paused"), "{:?}", h.frame_text());
}

/// The Music Player used to go silent after the opened track, although the
/// folder has more, and leaving "Now Playing" stopped the music. Seeking
/// and the volume reach the output.
#[test]
fn music_player_goes_on_in_the_folder_and_keeps_playing_in_the_listing() {
    use oasis_core::input::Key;
    use oasis_core::vfs::Vfs;
    let mut h = Harness::new("classic");
    h.settle();
    let data = h.vfs().read("/home/user/music/ambient_dawn.mp3").unwrap();
    h.vfs_mut()
        .write("/home/user/music/zz_second.mp3", &data)
        .unwrap();
    h.set_track_length(100_000);
    h.open_app_with_file("Music Player", "/home/user/music/ambient_dawn.mp3");
    h.settle();
    h.key(Key::Char(']'));
    h.settle();
    assert_eq!(h.audio().position_ms, 10_000);
    let volume = h.audio().volume;
    h.key(Key::Down);
    h.settle();
    assert_eq!(h.audio().volume, volume - 5);

    // The track ends: the next one of the folder plays and is shown.
    let first = h.state().media_track.expect("playing");
    h.finish_audio_track();
    h.settle();
    assert_ne!(h.state().media_track.expect("goes on"), first);
    h.render_now();
    assert!(
        h.text_drawn_contains("zz_second.mp3"),
        "{:?}",
        h.frame_text()
    );

    h.key(Key::Escape);
    h.settle();
    assert!(h.state().audio_backend.is_playing(), "plays on");
    h.render_now();
    assert!(h.text_drawn_contains("zz_second.mp3"));
    assert!(h.text_drawn_contains("0:00 / 1:40"), "{:?}", h.frame_text());
    h.key(Key::Escape);
    h.settle();
    assert!(h.find_window("Music Player").is_none());
    assert!(h.state().media_track.is_none(), "closing stops it");
}

/// Games by mouse in a real window: pick one from the menu, dig, close.
#[test]
fn games_are_played_with_the_mouse_in_a_window() {
    let mut h = Harness::new("classic");
    h.settle();
    assert!(h.open_app("Games"));
    h.settle();
    h.render_now();
    let (x, y) = h
        .frame_text_calls()
        .iter()
        .find(|t| t.text == "Minefield")
        .map(|t| (t.x + 4, t.y + 4))
        .unwrap_or_else(|| panic!("menu row: {:?}", h.frame_text()));
    h.click(x, y);
    h.settle();
    h.render_now();
    assert!(!h.text_drawn_contains("Snake"), "left the menu");
    let before = h.screenshot();
    let (cx, cy, _, ch) = h.find_window("Games").unwrap().content;
    h.click(cx + ch as i32 / 2, cy + ch as i32 / 2);
    h.settle();
    h.render_now();
    assert_ne!(before, h.screenshot(), "the dig opened cells");
    assert!(h.close_window("Games"));
    h.settle();
    assert!(h.find_window("Games").is_none());
}

/// A two-track playlist (`ambient_dawn.mp3`, then `second.mp3`), playing
/// the first.
fn two_track_playlist(h: &mut Harness) -> (&'static str, &'static str) {
    use oasis_core::vfs::Vfs;
    const A: &str = "/home/user/music/ambient_dawn.mp3";
    const B: &str = "/home/user/music/second.mp3";
    let data = h.vfs().read(A).unwrap();
    h.vfs_mut().write(B, &data).unwrap();
    h.terminal(&format!("music play {A}; music play {B}; music prev"));
    h.settle();
    (A, B)
}

fn audio_status(h: &Harness) -> String {
    use oasis_core::vfs::Vfs;
    String::from_utf8(h.vfs().read(oasis_audio::AUDIO_STATUS_PATH).unwrap()).unwrap()
}

/// A track that finished on its own used to leave the shell "playing"
/// silence. The shared music controller now advances the playlist per
/// repeat mode: on to the next track, then stop at the end.
#[test]
fn finished_music_track_advances_the_playlist() {
    let mut h = Harness::new("classic");
    h.settle();
    two_track_playlist(&mut h);
    let first = h.state().media_track.expect("first track playing");
    assert!(audio_status(&h).contains("Track: ambient_dawn.mp3"));

    h.finish_audio_track();
    h.settle();
    let second = h.state().media_track.expect("advanced to the next track");
    assert_ne!(second, first);
    assert_eq!(h.audio().playing, Some(second));
    assert!(h.audio().tracks_unloaded.contains(&first));
    let status = audio_status(&h);
    assert!(status.contains("State: playing"), "{status}");
    assert!(status.contains("Track: second.mp3"), "{status}");

    // Repeat off: the end of the playlist stops and releases the track.
    h.finish_audio_track();
    h.settle();
    assert!(h.state().media_track.is_none());
    assert!(audio_status(&h).contains("State: stopped"));
}

/// `music next` while paused used to start the next track. It now keeps
/// the paused state: the new track is selected (shown at 0:00) and starts
/// on `music resume`.
#[test]
fn music_next_while_paused_stays_paused() {
    let mut h = Harness::new("classic");
    h.settle();
    two_track_playlist(&mut h);
    h.terminal("music pause");
    h.settle();
    h.terminal("music next");
    h.settle();
    assert!(!h.state().audio_backend.is_playing(), "still silent");
    assert_eq!(h.audio().playing, None);
    let status = audio_status(&h);
    assert!(status.contains("State: paused"), "{status}");
    assert!(status.contains("Track: second.mp3"), "{status}");

    h.terminal("music resume");
    h.settle();
    let track = h
        .state()
        .media_track
        .expect("resume started the cued track");
    assert_eq!(h.audio().playing, Some(track));
    assert!(audio_status(&h).contains("State: playing"));
}

/// Tuning the radio releases the music track (the WASM host already did):
/// otherwise the radio's takeover of the shared stream looked like the end
/// of the music track and the playlist auto-advanced over the radio.
#[test]
fn radio_tune_releases_the_music_track() {
    use oasis_core::vfs::Vfs;
    let mut h = Harness::new("classic");
    h.settle();
    two_track_playlist(&mut h);
    let track = h.state().media_track.expect("music playing");
    h.vfs_mut()
        .write(oasis_audio::RADIO_REQUEST_PATH, b"tune 0")
        .unwrap();
    h.settle();
    assert!(h.state().media_track.is_none(), "music released");
    assert!(h.audio().tracks_unloaded.contains(&track));
    assert!(audio_status(&h).contains("State: stopped"));
}

// ---------------------------------------------------------------------------
// TV Guide catalog fetch outcomes
// ---------------------------------------------------------------------------

mod tv_catalog {
    use std::sync::mpsc;
    use std::time::{Duration, Instant};

    use oasis_apps::tv_guide::catalog::ChannelCatalog;
    use oasis_apps::tv_guide::{TvGuideState, VideoEpisode};

    use super::*;

    type FetchResult = Result<Vec<Option<ChannelCatalog>>, String>;

    fn guide(h: &mut Harness) -> &mut TvGuideState {
        h.app_runner("TV Guide")
            .expect("TV Guide runner")
            .tv_guide_state()
            .expect("TV Guide state")
    }

    /// Open the TV Guide with a fetch "in flight" on a channel the test
    /// controls (the harness is offline, so the shell starts none itself).
    fn open_with_pending_fetch() -> (Harness, mpsc::Sender<FetchResult>) {
        let mut h = Harness::new("classic");
        h.settle();
        assert!(h.click_app_icon("TV Guide"), "{:?}", h.dashboard_apps());
        h.settle();
        let g = guide(&mut h);
        g.fetch_attempted = true;
        g.fetch_in_progress = true;
        let (tx, rx) = mpsc::channel();
        h.state_mut().tv.pending_catalog_fetch = Some(rx);
        h.state_mut().tv.fetch_start = Some(Instant::now());
        (h, tx)
    }

    /// The guide stopped loading and shows `error`.
    fn assert_shows_error(h: &mut Harness, error: &str) {
        assert!(
            h.state().tv.pending_catalog_fetch.is_none(),
            "fetch cleared"
        );
        let g = guide(h);
        assert!(!g.fetch_in_progress, "no longer loading");
        assert_eq!(g.fetch_error.as_deref(), Some(error));
        h.app_runner("TV Guide").unwrap().refresh_tv_text();
        h.settle();
        h.render_now();
        // The guide cuts a line that is wider than its window.
        let line = format!("Error: {error}");
        let shown = h.frame_text().iter().any(|t| {
            let stem = t.trim_end_matches('.');
            t == &line || (stem.len() > 20 && line.starts_with(stem))
        });
        assert!(shown, "'{error}' on screen: {:?}", h.frame_text());
    }

    #[test]
    fn fetch_error_reaches_the_guide() {
        let (mut h, tx) = open_with_pending_fetch();
        tx.send(Err("archive.org unreachable".into())).unwrap();
        h.settle();
        assert_shows_error(&mut h, "archive.org unreachable");
    }

    #[test]
    fn all_empty_catalogs_report_no_episodes() {
        let (mut h, tx) = open_with_pending_fetch();
        let n = guide(&mut h).channels.len();
        tx.send(Ok(vec![None; n])).unwrap();
        h.settle();
        assert_shows_error(&mut h, "No episodes found for any channel");
    }

    #[test]
    fn a_dead_fetch_thread_is_an_error_not_an_endless_spinner() {
        let (mut h, tx) = open_with_pending_fetch();
        drop(tx);
        h.settle();
        assert_shows_error(&mut h, "catalog fetch failed");
    }

    #[test]
    fn a_fetch_that_never_answers_times_out() {
        let (mut h, _tx) = open_with_pending_fetch();
        h.run_frames(3);
        assert!(
            guide(&mut h).fetch_in_progress,
            "still waiting before the timeout"
        );
        h.state_mut().tv.fetch_start = Instant::now().checked_sub(Duration::from_secs(121));
        h.settle();
        assert!(h.state().tv.fetch_start.is_none());
        assert_shows_error(&mut h, "Fetch timed out (2 min)");
    }

    #[test]
    fn arriving_catalogs_fill_the_guide() {
        let (mut h, tx) = open_with_pending_fetch();
        let channels = guide(&mut h).channels.clone();
        let catalogs = channels
            .iter()
            .enumerate()
            .map(|(i, ch)| {
                // The first channel only: the rest stay empty.
                (i == 0).then(|| {
                    let mut c = ChannelCatalog::new(ch.number);
                    c.add_episodes(vec![VideoEpisode {
                        item_id: "item".into(),
                        filename: "ep.mp4".into(),
                        title: "Pilot Episode".into(),
                        duration_secs: 1800.0,
                        width: 640,
                        height: 480,
                        size_bytes: 1,
                        format: "MPEG4".into(),
                        original: None,
                    }]);
                    c
                })
            })
            .collect();
        tx.send(Ok(catalogs)).unwrap();
        h.settle();
        assert!(h.state().tv.pending_catalog_fetch.is_none());
        let g = guide(&mut h);
        assert!(!g.fetch_in_progress && g.fetch_error.is_none());
        assert!(g.catalogs[0].is_some());
        assert!(g.catalogs[1..].iter().all(Option::is_none));
        h.render_now();
        assert!(
            h.text_drawn_contains("PILOT EPISODE"),
            "the scheduled episode is listed: {:?}",
            h.frame_text()
        );
    }
}

// ---------------------------------------------------------------------------
// Boot splash
// ---------------------------------------------------------------------------

/// Largest per-channel difference between pixel `(x, y)` and its mirror
/// `(w-1-x, y)` over one row.
fn row_mirror_error(px: &[u8], w: u32, y: u32) -> u8 {
    let mut worst = 0u8;
    for x in 0..w / 2 {
        let a = ((y * w + x) * 4) as usize;
        let b = ((y * w + (w - 1 - x)) * 4) as usize;
        for c in 0..3 {
            worst = worst.max(px[a + c].abs_diff(px[b + c]));
        }
    }
    worst
}

/// The splash phase just before the logo appears is left/right mirror
/// symmetric by construction: row-uniform gradients, a row-uniform horizon
/// glow texture and a radially symmetric vignette texture. A texture
/// uploaded or sampled with the wrong row stride smears into diagonal
/// stripes, which breaks the symmetry.
fn assert_splash_symmetric(w: u32, h: u32) {
    let mut be = HeadlessBackend::new(w, h);
    be.init(w, h).unwrap();
    let splash = BootSplash::start_themed(&mut be, w, h, SplashTheme::default()).unwrap();
    // 3.9s: flicker over, horizon glow on, logo not yet (4.0s).
    splash.render_at(&mut be, 3.9).unwrap();
    be.swap_buffers().unwrap();
    let px = be.pixels().to_vec();
    let mut distinct = std::collections::HashSet::new();
    for p in px.as_chunks::<4>().0 {
        distinct.insert([p[0], p[1], p[2]]);
    }
    assert!(distinct.len() > 16, "{w}x{h}: splash painted a picture");
    for y in 0..h {
        let err = row_mirror_error(&px, w, y);
        assert!(
            err <= 2,
            "{w}x{h}: row {y} not mirror-symmetric (max channel diff {err}) -- \
             texture stride artifact?"
        );
    }
    splash.finish(&mut be).unwrap();
}

#[test]
fn boot_splash_frames_have_no_stride_artifacts() {
    // Even + odd half-widths exercise the half-resolution vignette.
    for (w, h) in [
        (1280, 720),
        (1366, 768),
        (1024, 768),
        (800, 600),
        (480, 272),
    ] {
        assert_splash_symmetric(w, h);
    }
}

#[test]
fn boot_splash_renders_every_phase() {
    let (w, h) = (1280, 720);
    let mut be = HeadlessBackend::new(w, h);
    let mut splash = BootSplash::start_themed(&mut be, w, h, SplashTheme::default()).unwrap();
    splash.set_bios_line(0, "E2E BIOS LINE");
    splash.set_status("E2E status");
    for t in [0.1, 0.5, 1.0, 2.0, 3.0, 3.45, 3.7, 4.2, 5.0, 6.0, 6.49] {
        splash.render_at(&mut be, t).unwrap();
        be.swap_buffers().unwrap();
        let px = be.pixels();
        let first = &px[..3];
        assert!(
            px.as_chunks::<4>().0.iter().any(|p| &p[..3] != first),
            "t={t}: splash frame is a single flat color"
        );
        if t > 0.5 && t < 3.4 {
            // BIOS lines are typed out glyph by glyph.
            let typed: String = be
                .frame_text()
                .iter()
                .filter(|d| d.font_size == 22)
                .map(|d| d.text.as_str())
                .collect();
            assert!(
                typed.contains("E2E BIOS LINE"),
                "t={t}: BIOS line painted: {typed}"
            );
        }
    }
    splash.finish(&mut be).unwrap();
}

/// Boot the shell with a splash observer, like `main.rs` does, and check
/// the BIOS lines it reports carry real boot data.
#[test]
fn boot_reports_real_progress_to_the_splash() {
    #[derive(Default)]
    struct Recorder {
        lines: Vec<(usize, String)>,
        waits: Vec<f32>,
        statuses: Vec<String>,
    }
    impl BootObserver<HeadlessBackend> for Recorder {
        fn status(&mut self, text: &str) {
            self.statuses.push(text.to_string());
        }
        fn bios_line(&mut self, idx: usize, text: String) {
            self.lines.push((idx, text));
        }
        fn wait_until(&mut self, backend: &mut HeadlessBackend, secs: f32) {
            // The backend must be usable mid-boot (the splash draws on it).
            backend
                .clear(oasis_core::backend::Color::rgb(1, 2, 3))
                .unwrap();
            backend.swap_buffers().unwrap();
            self.waits.push(secs);
        }
    }
    let mut rec = Recorder::default();
    let mut h = Harness::with_observer(HarnessOptions::new("xp"), &mut rec).unwrap();
    let idx: Vec<usize> = rec.lines.iter().map(|(i, _)| *i).collect();
    assert_eq!(
        idx,
        vec![0, 1, 2, 3, 4, 5, 6],
        "all seven BIOS lines, in order"
    );
    assert!(
        rec.waits.windows(2).all(|p| p[0] < p[1]),
        "waits ascend: {:?}",
        rec.waits
    );
    let line = |i: usize| rec.lines[i].1.clone();
    assert!(line(3).contains("FILES"), "VFS line: {}", line(3));
    assert!(line(4).contains("\"XP\""), "skin line: {}", line(4));
    assert!(
        line(6).contains("BACKEND: Headless"),
        "display line: {}",
        line(6)
    );
    assert_eq!(
        rec.statuses.last().map(String::as_str),
        Some(""),
        "status cleared"
    );
    h.settle();
    assert_eq!(h.mode(), Mode::Dashboard);
}

/// Textures survive a round trip through the headless backend's resize
/// (the Settings resolution path relies on ids staying valid).
#[test]
fn headless_resize_preserves_texture_ids() {
    use oasis_app::ShellBackend;
    let mut be = HeadlessBackend::new(64, 64);
    let a = be.load_texture(2, 2, &[255; 16]).unwrap();
    let b = be.load_texture(1, 1, &[0, 255, 0, 255]).unwrap();
    be.destroy_texture(a).unwrap();
    be.set_window_size(32, 16).unwrap();
    assert_eq!(be.dimensions(), (32, 16));
    be.clear(oasis_core::backend::Color::rgb(0, 0, 0)).unwrap();
    be.blit(b, 0, 0, 4, 4).unwrap();
    assert!(
        be.blit(a, 0, 0, 4, 4).is_err(),
        "destroyed id stays destroyed"
    );
    be.blit_sub(b, 0, 0, 1, 1, 8, 0, 2, 2).unwrap();
    assert_eq!(&be.pixels()[..4], &[0, 255, 0, 255]);
}

/// psix-hifi's dock used to be a picture of a player.
#[test]
fn the_media_dock_plays_pauses_seeks_and_sets_the_volume() {
    use oasis_audio::PlaybackState;
    use oasis_core::vfs::Vfs;
    let mut h = Harness::new("psix-hifi");
    // (The bars slide in at boot, their content after them.)
    h.settle();
    h.run_frames(2);
    let track = h.vfs().read("/home/user/music/ambient_dawn.mp3").unwrap();
    let second = "/home/user/music/zz_second.mp3";
    h.vfs_mut().write(second, &track).unwrap();
    let click = |h: &mut Harness, name: &str, percent: i32| {
        let (x, y, w, hh) = h.sdi_rect(name).unwrap_or_else(|| panic!("no {name}"));
        h.click(x + (w as i32 - 1) * percent / 100, y + hh as i32 / 2);
        h.run_frames(3);
    };
    // Nothing to play: the player, to pick something.
    click(&mut h, "bar_dock_play", 50);
    assert!(h.find_window("Music Player").is_some());
    h.close_window("Music Player");
    h.settle();

    h.set_track_length(100_000);
    h.open_app_with_file("Music Player", "/home/user/music/ambient_dawn.mp3");
    h.settle();
    assert_eq!(h.state().media.state(), PlaybackState::Playing);
    assert!(
        h.sdi_rect("bar_dock_pause_0").is_some(),
        "shows it is playing"
    );
    click(&mut h, "bar_dock_play", 50);
    assert_eq!(h.state().media.state(), PlaybackState::Paused);
    assert!(h.sdi_rect("bar_dock_pause_0").is_none());
    click(&mut h, "bar_dock_play", 50);
    assert_eq!(h.state().media.state(), PlaybackState::Playing);

    click(&mut h, "bar_dock_progress_track", 50);
    let at = h.state().audio_backend.position_ms();
    assert!((45_000..55_000).contains(&at), "seeked to {at} ms");
    let (_, _, track, _) = h.sdi_rect("bar_dock_progress_track").unwrap();
    let (_, _, fill, _) = h.sdi_rect("bar_dock_progress_fill").unwrap();
    assert!(fill.abs_diff(track / 2) <= 2, "{fill} of {track}");

    click(&mut h, "bar_dock_vol_track", 100);
    assert_eq!(h.state().audio_backend.get_volume(), 100);
    click(&mut h, "bar_dock_vol_track", 0);
    assert_eq!(h.state().audio_backend.get_volume(), 0);
    click(&mut h, "bar_dock_next", 50);
    assert_eq!(h.state().media.current_path(), Some(second));
}
