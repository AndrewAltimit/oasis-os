//! Backend-agnostic consumer of the `/var/audio/*` VFS IPC.
//!
//! Requests ([`MediaRequest`] lines) arrive at [`AUDIO_REQUEST_PATH`] from
//! the Music Player app (`play_file <path>` when the user opens a track,
//! `stop` when they back out), from the `music` terminal command and from
//! the MCP `play_media` tool. [`AudioManager`] keeps the playlist and the
//! playback state and says what to do; [`MusicController`] carries that out
//! on the host's [`AudioBackend`] and publishes, every tick:
//!
//! - [`AUDIO_POSITION_PATH`]: the music track's real playback position
//!   (`<position_ms> <duration_ms> <path>`), for the Music Player's
//!   progress bar;
//! - [`AUDIO_STATUS_PATH`]: the document `music status` prints (rewritten
//!   only when it changes).
//!
//! Every host that runs the Music Player drives one of these: the desktop
//! shell (`oasis-app/src/media_controller.rs`, SDL audio) and the WASM
//! backend (Web Audio / `<audio>`). The host keeps the [`AudioManager`] and
//! the music track id in its own state and lends them to a
//! [`MusicController`] for the duration of a call, together with the
//! two things only it knows: whether another consumer currently shares the
//! process-global audio stream, and what else must stop before music
//! starts (internet radio).

use oasis_types::backend::{AudioBackend, AudioTrackId};
use oasis_types::ipc::{AUDIO_POSITION_PATH, AUDIO_REQUEST_PATH, AUDIO_STATUS_PATH, MediaRequest};
use oasis_vfs::Vfs;

use crate::manager::{AudioManager, MediaAction};
use crate::types::PlaybackState;

/// Position-report granularity: the Music Player's readout is m:ss and
/// its bar a few hundred pixels wide, so 250 ms steps are plenty and
/// avoid rewriting the IPC file every frame.
pub const POSITION_STEP_MS: u64 = 250;

/// The host's music state and audio backend, borrowed for one call.
pub struct MusicController<'a> {
    /// Playlist + playback state.
    pub manager: &'a mut AudioManager,
    /// The loaded music track, if any (owned by the host's state).
    pub track: &'a mut Option<AudioTrackId>,
    /// Where the music plays.
    pub audio: &'a mut dyn AudioBackend,
    /// Another consumer (desktop: TV Guide video audio) currently plays
    /// through the same backend. `AudioBackend::pause` / `resume` / `stop`
    /// are process-global, so while this is set the controller leaves
    /// them alone and only unloads its own track.
    pub stream_shared: bool,
}

impl MusicController<'_> {
    /// Publish the position, advance past a track that finished on its
    /// own, carry out every pending request, publish the status.
    ///
    /// `before_play` runs right before a new track loads; hosts use it to
    /// tear down internet radio so the two never play at once.
    pub fn tick(&mut self, vfs: &mut dyn Vfs, before_play: &mut dyn FnMut(&mut dyn AudioBackend)) {
        self.publish_position(vfs);
        if self.track_ended() {
            self.play_next(vfs, before_play);
        }
        for request in drain_requests(vfs) {
            self.handle(vfs, &request, before_play);
        }
        self.publish_status(vfs);
    }

    /// Go on after a finished track, past files that do not play (a folder
    /// may hold broken or unsupported ones).
    fn play_next(&mut self, vfs: &mut dyn Vfs, before_play: &mut dyn FnMut(&mut dyn AudioBackend)) {
        for _ in 0..self.manager.playlist.len().max(1) {
            let action = self.manager.track_finished();
            let starts = matches!(action, MediaAction::PlayPath(_));
            self.carry_out(vfs, action, before_play);
            if !starts || self.track.is_some() {
                return;
            }
            self.manager.set_state(PlaybackState::Playing);
        }
        self.manager.set_state(PlaybackState::Stopped);
    }

    /// The music track played to its end: it is loaded, the model says
    /// playing, yet the backend stopped. Skipped while another consumer
    /// shares the process-global stream (`is_playing` then reports that
    /// consumer, not the music).
    fn track_ended(&self) -> bool {
        self.track.is_some()
            && !self.stream_shared
            && self.manager.state() == PlaybackState::Playing
            && !self.audio.is_playing()
    }

    /// Stop and unload the music track (the Music Player window closed:
    /// its own `stop` request only runs on its Cancel path).
    pub fn shutdown(&mut self) {
        self.stop_track();
        self.manager.set_state(PlaybackState::Stopped);
    }

    /// Apply one request to the playlist model and carry out its action.
    pub fn handle(
        &mut self,
        vfs: &mut dyn Vfs,
        request: &MediaRequest,
        before_play: &mut dyn FnMut(&mut dyn AudioBackend),
    ) {
        let action = self.manager.apply(request);
        self.carry_out(vfs, action, before_play);
    }

    /// Carry out one [`MediaAction`] on the backend.
    fn carry_out(
        &mut self,
        vfs: &mut dyn Vfs,
        action: MediaAction,
        before_play: &mut dyn FnMut(&mut dyn AudioBackend),
    ) {
        match action {
            MediaAction::None => {},
            MediaAction::PlayPath(path) => {
                self.play_file(vfs, &path, before_play);
                if self.track.is_some() {
                    self.write_position(vfs, &path);
                } else {
                    self.manager.set_state(PlaybackState::Stopped);
                }
            },
            MediaAction::Cue(path) => {
                // Selected but not started: release the old track and
                // point the progress bar at the new one, at 0:00.
                self.stop_track();
                let _ = vfs.write(AUDIO_POSITION_PATH, format!("0 0 {path}").as_bytes());
            },
            MediaAction::Pause => {
                if self.track.is_some() && !self.stream_shared {
                    if let Err(e) = self.audio.pause() {
                        log::warn!("music: pause failed: {e}");
                    }
                } else if self.track.is_none() {
                    self.manager.set_state(PlaybackState::Stopped);
                }
            },
            MediaAction::Resume => {
                if self.track.is_some() && !self.stream_shared {
                    if let Err(e) = self.audio.resume() {
                        log::warn!("music: resume failed: {e}");
                    }
                } else if self.track.is_none() {
                    self.manager.set_state(PlaybackState::Stopped);
                }
            },
            MediaAction::Stop => {
                self.stop_track();
                let _ = vfs.write(AUDIO_POSITION_PATH, b"");
            },
            MediaAction::SetVolume(volume) => {
                if let Err(e) = self.audio.set_volume(volume) {
                    log::warn!("music: set_volume({volume}) failed: {e}");
                }
            },
            MediaAction::Seek(ms) => {
                if self.track.is_some()
                    && !self.stream_shared
                    && let Err(e) = self.audio.seek(ms)
                {
                    log::warn!("music: seek to {ms} ms failed: {e}");
                }
            },
        }
    }

    /// Publish the `music status` document (written only when it changes).
    fn publish_status(&self, vfs: &mut dyn Vfs) {
        let (pos, dur) = if self.track.is_some() {
            (self.audio.position_ms(), self.audio.duration_ms())
        } else {
            (0, 0)
        };
        let volume = self.audio.get_volume();
        if let Err(e) = self.manager.publish_status(vfs, volume, pos, dur) {
            log::warn!("music: cannot publish {AUDIO_STATUS_PATH}: {e}");
        }
    }

    /// Write `<position_ms> <duration_ms> <path>` to
    /// [`AUDIO_POSITION_PATH`] (skipped when unchanged).
    fn write_position(&self, vfs: &mut dyn Vfs, path: &str) {
        let pos = self.audio.position_ms() / POSITION_STEP_MS * POSITION_STEP_MS;
        let line = format!("{pos} {} {path}", self.audio.duration_ms());
        let unchanged = vfs
            .read(AUDIO_POSITION_PATH)
            .is_ok_and(|prev| prev == line.as_bytes());
        if !unchanged {
            let _ = vfs.write(AUDIO_POSITION_PATH, line.as_bytes());
        }
    }

    /// Refresh the position report for the track that is playing (its
    /// path is carried in the report written when it started).
    fn publish_position(&self, vfs: &mut dyn Vfs) {
        if self.track.is_none() {
            return;
        }
        let Ok(prev) = vfs.read(AUDIO_POSITION_PATH) else {
            return;
        };
        let prev = String::from_utf8_lossy(&prev).into_owned();
        if let Some(path) = prev.trim().splitn(3, ' ').nth(2) {
            self.write_position(vfs, path);
        }
    }

    fn play_file(
        &mut self,
        vfs: &dyn Vfs,
        path: &str,
        before_play: &mut dyn FnMut(&mut dyn AudioBackend),
    ) {
        // Unload any previous track so memory doesn't grow across songs.
        self.stop_track();
        before_play(&mut *self.audio);

        let data = match vfs.read(path) {
            Ok(d) => d,
            Err(e) => {
                log::warn!("music: cannot read {path} from VFS: {e}");
                return;
            },
        };
        match self.audio.load_track(&data) {
            Ok(track) => {
                if let Err(e) = self.audio.play(track) {
                    log::warn!("music: play failed for {path}: {e}");
                    let _ = self.audio.unload_track(track);
                    return;
                }
                *self.track = Some(track);
                log::info!("music: playing {path} ({} bytes)", data.len());
            },
            Err(e) => log::warn!("music: load_track failed for {path}: {e}"),
        }
    }

    fn stop_track(&mut self) {
        if let Some(track) = self.track.take() {
            // `AudioBackend::stop()` is process-global: with another
            // consumer on the stream it would silence that one too.
            // `unload_track` already stops the music track when it is the
            // current one, so the explicit call is only for the sole-owner
            // case.
            if !self.stream_shared {
                let _ = self.audio.stop();
            }
            let _ = self.audio.unload_track(track);
        }
    }
}

/// Append one request line to [`AUDIO_REQUEST_PATH`]. Every producer must
/// append: a plain write would drop lines queued earlier in the same frame.
pub fn queue_request(vfs: &mut dyn Vfs, line: &str) -> oasis_types::error::Result<()> {
    let mut data = vfs.read(AUDIO_REQUEST_PATH).unwrap_or_default();
    if !data.is_empty() && !data.ends_with(b"\n") {
        data.push(b'\n');
    }
    data.extend_from_slice(line.trim_end_matches('\n').as_bytes());
    vfs.write(AUDIO_REQUEST_PATH, &data)
}

/// Take every recognised request line out of [`AUDIO_REQUEST_PATH`],
/// leaving unrecognised lines in place (so a future controller sharing the
/// path still sees its own payload).
///
/// The file is newline-delimited and drained whole every tick, so two
/// requests queued in one frame are both served.
pub fn drain_requests(vfs: &mut dyn Vfs) -> Vec<MediaRequest> {
    let Ok(data) = vfs.read(AUDIO_REQUEST_PATH) else {
        return Vec::new();
    };
    if data.is_empty() {
        return Vec::new();
    }
    let text = String::from_utf8_lossy(&data).into_owned();
    let mut requests = Vec::new();
    let mut unhandled: Vec<&str> = Vec::new();
    for line in text.split('\n') {
        if line.trim().is_empty() {
            continue;
        }
        match MediaRequest::parse(line) {
            Some(req) => requests.push(req),
            None => unhandled.push(line),
        }
    }
    if !requests.is_empty() {
        let remainder = unhandled.join("\n");
        let _ = vfs.write(AUDIO_REQUEST_PATH, remainder.as_bytes());
    }
    requests
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::NullAudioBackend;
    use oasis_vfs::MemoryVfs;

    struct Host {
        manager: AudioManager,
        track: Option<AudioTrackId>,
        audio: NullAudioBackend,
        vfs: MemoryVfs,
        before_play_calls: usize,
    }

    impl Host {
        fn new() -> Self {
            let mut vfs = MemoryVfs::new();
            vfs.mkdir("/var").unwrap();
            vfs.mkdir("/var/audio").unwrap();
            vfs.mkdir("/music").unwrap();
            vfs.write("/music/a.mp3", b"ID3a").unwrap();
            vfs.write("/music/b.mp3", b"ID3b").unwrap();
            Self {
                manager: AudioManager::new(),
                track: None,
                audio: NullAudioBackend::new(),
                vfs,
                before_play_calls: 0,
            }
        }

        fn request(&mut self, line: &str) {
            self.vfs.write(AUDIO_REQUEST_PATH, line.as_bytes()).unwrap();
            self.tick(false);
        }

        fn tick(&mut self, stream_shared: bool) {
            let calls = &mut self.before_play_calls;
            MusicController {
                manager: &mut self.manager,
                track: &mut self.track,
                audio: &mut self.audio,
                stream_shared,
            }
            .tick(&mut self.vfs, &mut |_| *calls += 1);
        }

        fn status(&self) -> String {
            String::from_utf8(self.vfs.read(AUDIO_STATUS_PATH).unwrap()).unwrap()
        }
    }

    #[test]
    fn play_file_loads_plays_and_reports() {
        let mut h = Host::new();
        h.request("play_file /music/a.mp3");
        assert!(h.track.is_some());
        assert!(h.audio.is_playing());
        assert_eq!(h.before_play_calls, 1);
        assert_eq!(h.manager.state(), PlaybackState::Playing);
        let pos = h.vfs.read(AUDIO_POSITION_PATH).unwrap();
        assert_eq!(pos, b"0 0 /music/a.mp3");
        assert!(
            h.status().to_lowercase().contains("playing"),
            "{}",
            h.status()
        );
        // The request file was drained.
        assert!(h.vfs.read(AUDIO_REQUEST_PATH).unwrap().is_empty());
    }

    #[test]
    fn two_requests_in_one_tick_are_both_served() {
        let mut h = Host::new();
        h.request("play_file /music/a.mp3\nplay_file /music/b.mp3");
        assert_eq!(h.manager.playlist.len(), 2);
        assert_eq!(h.manager.current_path(), Some("/music/b.mp3"));
        // The first track was unloaded when the second started.
        assert_eq!(h.audio.loaded_count(), 1);
    }

    #[test]
    fn missing_file_leaves_playback_stopped() {
        let mut h = Host::new();
        h.request("play_file /music/nope.mp3");
        assert!(h.track.is_none());
        assert_eq!(h.manager.state(), PlaybackState::Stopped);
    }

    #[test]
    fn pause_resume_stop_drive_the_backend() {
        let mut h = Host::new();
        h.request("play_file /music/a.mp3");
        h.request("pause");
        assert!(!h.audio.is_playing());
        assert_eq!(h.manager.state(), PlaybackState::Paused);
        h.request("resume");
        assert!(h.audio.is_playing());
        h.request("stop");
        assert!(h.track.is_none());
        assert_eq!(h.audio.loaded_count(), 0);
        assert!(h.vfs.read(AUDIO_POSITION_PATH).unwrap().is_empty());
    }

    #[test]
    fn shared_stream_is_not_paused() {
        let mut h = Host::new();
        h.request("play_file /music/a.mp3");
        h.vfs.write(AUDIO_REQUEST_PATH, b"pause").unwrap();
        h.tick(true);
        // The model pauses, but the process-global backend keeps playing
        // for the other consumer.
        assert_eq!(h.manager.state(), PlaybackState::Paused);
        assert!(h.audio.is_playing());
    }

    /// A finished track used to leave the player "playing" silence; it
    /// now advances to the next playlist entry (and stops at the end of
    /// a non-repeating playlist).
    #[test]
    fn finished_track_auto_advances() {
        let mut h = Host::new();
        h.request("play_file /music/a.mp3\nplay_file /music/b.mp3\nprev");
        assert_eq!(h.manager.current_path(), Some("/music/a.mp3"));
        let first = h.track;
        // The backend runs out of audio (end of track).
        h.audio.stop().unwrap();
        h.tick(false);
        assert_eq!(h.manager.current_path(), Some("/music/b.mp3"));
        assert_eq!(h.manager.state(), PlaybackState::Playing);
        assert!(h.audio.is_playing());
        assert_ne!(h.track, first, "the next track was loaded");
        assert_eq!(h.audio.loaded_count(), 1, "the finished track was released");
        assert_eq!(
            h.vfs.read(AUDIO_POSITION_PATH).unwrap(),
            b"0 0 /music/b.mp3"
        );

        // End of a non-repeating playlist: stop and release.
        h.audio.stop().unwrap();
        h.tick(false);
        assert_eq!(h.manager.state(), PlaybackState::Stopped);
        assert!(h.track.is_none());
        assert_eq!(h.audio.loaded_count(), 0);

        // Repeat one: the same track again.
        h.request("repeat one\nplay");
        h.audio.stop().unwrap();
        h.tick(false);
        assert_eq!(h.manager.current_path(), Some("/music/b.mp3"));
        assert!(h.audio.is_playing());
    }

    #[test]
    fn no_auto_advance_while_paused_or_shared() {
        let mut h = Host::new();
        h.request("play_file /music/a.mp3\nplay_file /music/b.mp3\nprev");
        // Paused: the backend is not playing, but nothing ended.
        h.request("pause");
        h.tick(false);
        assert_eq!(h.manager.current_path(), Some("/music/a.mp3"));
        assert_eq!(h.manager.state(), PlaybackState::Paused);
        // Shared stream: `is_playing` reports the other consumer.
        h.request("resume");
        h.audio.stop().unwrap();
        h.tick(true);
        assert_eq!(h.manager.current_path(), Some("/music/a.mp3"));
    }

    /// A folder's broken files are passed over; when none is left that
    /// plays, playback stops.
    #[test]
    fn finished_track_skips_files_that_do_not_load() {
        let mut h = Host::new();
        h.request("queue /music/a.mp3\t/music/gone.mp3\t/music/b.mp3\nplay_file /music/a.mp3");
        assert_eq!(h.manager.playlist.len(), 3);
        h.audio.stop().unwrap();
        h.tick(false);
        assert_eq!(h.manager.current_path(), Some("/music/b.mp3"));
        assert_eq!(h.manager.state(), PlaybackState::Playing);

        h.request("queue /music/b.mp3\t/music/gone.mp3");
        assert!(h.audio.is_playing(), "queueing does not interrupt");
        h.audio.stop().unwrap();
        h.tick(false);
        assert_eq!(h.manager.state(), PlaybackState::Stopped);
        assert!(h.track.is_none());
    }

    #[test]
    fn seek_moves_a_loaded_track_only() {
        let mut h = Host::new();
        h.request("seek 5000");
        assert_eq!(h.audio.position_ms(), 0);
        h.request("play_file /music/a.mp3\nseek 5000");
        assert_eq!(h.audio.position_ms(), 5000);
        h.request("pause\nseek 9000");
        assert_eq!(h.audio.position_ms(), 9000);
        assert!(!h.audio.is_playing(), "still paused");
        let report = String::from_utf8(h.vfs.read(AUDIO_POSITION_PATH).unwrap()).unwrap();
        h.tick(false);
        let report2 = String::from_utf8(h.vfs.read(AUDIO_POSITION_PATH).unwrap()).unwrap();
        assert!(report2.starts_with("9000 "), "{report} / {report2}");
    }

    /// `next` while paused used to start the next track. It now cues it:
    /// the old track is released, the new one shows at 0:00 and starts
    /// only on `resume`.
    #[test]
    fn next_while_paused_stays_paused() {
        let mut h = Host::new();
        h.request("play_file /music/a.mp3\nplay_file /music/b.mp3\nprev\npause");
        let calls = h.before_play_calls;
        h.request("next");
        assert_eq!(h.manager.state(), PlaybackState::Paused);
        assert_eq!(h.manager.current_path(), Some("/music/b.mp3"));
        assert!(!h.audio.is_playing());
        assert!(h.track.is_none());
        assert_eq!(h.audio.loaded_count(), 0);
        assert_eq!(h.before_play_calls, calls, "nothing started");
        assert_eq!(
            h.vfs.read(AUDIO_POSITION_PATH).unwrap(),
            b"0 0 /music/b.mp3"
        );
        assert!(h.status().contains("State: paused"), "{}", h.status());
        assert!(h.status().contains("Track: b.mp3"), "{}", h.status());

        h.request("resume");
        assert_eq!(h.manager.state(), PlaybackState::Playing);
        assert!(h.track.is_some());
        assert!(h.audio.is_playing());
        assert_eq!(h.before_play_calls, calls + 1);
    }

    #[test]
    fn volume_and_unknown_lines() {
        let mut h = Host::new();
        h.request("vol 30\nfrobnicate");
        assert_eq!(h.audio.get_volume(), 30);
        // The unrecognised line stays for whoever understands it.
        assert_eq!(h.vfs.read(AUDIO_REQUEST_PATH).unwrap(), b"frobnicate");
    }

    #[test]
    fn shutdown_unloads_and_stops() {
        let mut h = Host::new();
        h.request("play_file /music/a.mp3");
        MusicController {
            manager: &mut h.manager,
            track: &mut h.track,
            audio: &mut h.audio,
            stream_shared: false,
        }
        .shutdown();
        assert!(h.track.is_none());
        assert_eq!(h.audio.loaded_count(), 0);
        assert_eq!(h.manager.state(), PlaybackState::Stopped);
    }
}
