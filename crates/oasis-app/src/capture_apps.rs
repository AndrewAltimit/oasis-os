//! App screenshots for the documentation (`oasis-screenshot --apps`).
//!
//! Boots the real shell on the headless harness (software framebuffer,
//! frozen clock, no network) and drives it like a user, so the pictures
//! show the apps as they run. Everything that would differ between
//! machines is fixed: the files are bundled samples and the System
//! Monitor gets a made-up host status.

use std::path::Path;
use std::time::Duration;

use oasis_app::harness::{Harness, HarnessOptions};
use oasis_apps::system_monitor::probe::publish_status;
use oasis_apps::system_monitor::status::{BatteryStatus, HISTORY_LEN, SysStatus};
use oasis_core::input::{Button, Key, Modifiers};
use oasis_core::vfs::Vfs;

/// Bundled track the Music Player shows; it gets [`tagged`].
const TRACK: &str = "/home/user/music/ambient_dawn.mp3";

/// Skin, screen size and app of a picture's shell.
struct Scene {
    file: &'static str,
    skin: &'static str,
    size: (u32, u32),
    play: fn(&mut Harness) -> anyhow::Result<()>,
}

const SCENES: [Scene; 6] = [
    Scene {
        file: "games_brickfall.png",
        skin: "modern",
        size: (480, 272),
        play: brickfall,
    },
    Scene {
        file: "games_minefield.png",
        skin: "win95",
        size: (640, 480),
        play: minefield,
    },
    Scene {
        file: "file_manager.png",
        skin: "xp",
        size: (640, 480),
        play: file_manager,
    },
    Scene {
        file: "system_monitor.png",
        skin: "classic",
        size: (480, 272),
        play: system_monitor,
    },
    Scene {
        file: "music_player.png",
        skin: "altimit",
        size: (480, 272),
        play: music_player,
    },
    Scene {
        file: "terminal.png",
        skin: "gnome",
        size: (640, 480),
        play: terminal,
    },
];

/// Write every app picture to `out_dir`.
pub fn capture(out_dir: &Path) -> anyhow::Result<()> {
    std::fs::create_dir_all(out_dir)?;
    for scene in &SCENES {
        let mut h = Harness::with_options(HarnessOptions {
            resolution: Some(scene.size),
            ..HarnessOptions::new(scene.skin)
        })?;
        // Past the "Skin: ..." toast of a fresh boot.
        h.advance(Duration::from_secs(5));
        (scene.play)(&mut h)?;
        h.render_now();
        h.save_png(&out_dir.join(scene.file))?;
        println!("Saved {}", out_dir.join(scene.file).display());
    }
    Ok(())
}

fn open(h: &mut Harness, app: &str) -> anyhow::Result<()> {
    anyhow::ensure!(h.open_app(app), "no app '{app}'");
    h.settle();
    Ok(())
}

fn maximize(h: &mut Harness, title: &str) -> anyhow::Result<()> {
    let button = h.window_chrome(title).and_then(|c| c.maximize);
    let (x, y, w, h_px) = button.ok_or_else(|| anyhow::anyhow!("no maximize button"))?;
    h.click(x + w as i32 / 2, y + h_px as i32 / 2);
    h.settle();
    Ok(())
}

fn press(h: &mut Harness, button: Button, times: u32) {
    for _ in 0..times {
        h.button(button);
    }
}

fn brickfall(h: &mut Harness) -> anyhow::Result<()> {
    open(h, "Games")?;
    press(h, Button::Down, 3);
    h.button(Button::Confirm);
    // (turns, columns to the right) per brick, then drop.
    for (turns, shift) in [(0, -4), (1, 3), (0, -1), (1, -4), (0, 2), (1, 0), (0, 4)] {
        press(h, Button::Up, turns);
        let side = if shift < 0 {
            Button::Left
        } else {
            Button::Right
        };
        press(h, side, i32::unsigned_abs(shift));
        h.button(Button::Confirm);
        h.run_frames(20);
    }
    h.run_frames(150);
    Ok(())
}

fn minefield(h: &mut Harness) -> anyhow::Result<()> {
    open(h, "Games")?;
    press(h, Button::Down, 4);
    h.button(Button::Confirm);
    h.button(Button::Confirm);
    h.run_frames(60 * 12);
    Ok(())
}

fn file_manager(h: &mut Harness) -> anyhow::Result<()> {
    let vfs = h.vfs_mut();
    vfs.mkdir("/home/user/project")?;
    vfs.mkdir("/home/user/project/src")?;
    for (name, bytes) in [
        ("Makefile", 640),
        ("README.md", 3_100),
        ("budget.csv", 18_400),
        ("cover.png", 91_000),
        ("demo.mp3", 412_000),
        ("notes.txt", 1_250),
    ] {
        vfs.write(&format!("/home/user/project/{name}"), &vec![b'x'; bytes])?;
    }
    open(h, "File Manager")?;
    maximize(h, "File Manager")?;
    // Walk down from the root: filter to the folder, step past `..`, open.
    for (dir, has_parent) in [("home", false), ("user", true), ("project", true)] {
        h.key_with(Key::Char('f'), Modifiers::CTRL);
        h.type_text(dir);
        h.key(Key::Enter);
        if has_parent {
            h.key(Key::Right);
        }
        h.key(Key::Enter);
        h.settle();
    }
    anyhow::ensure!(
        h.text_drawn_contains("/home/user/project"),
        "File Manager does not show the sample folder"
    );
    // Mark three files; Space steps to the next one.
    h.key(Key::Right);
    h.key(Key::Right);
    for _ in 0..3 {
        h.key(Key::Space);
    }
    h.settle();
    Ok(())
}

/// Two minutes of an invented machine: a rising and falling load.
fn sample_status() -> SysStatus {
    let wave = |i: usize, period: f32| (i as f32 * std::f32::consts::TAU / period).sin();
    let cpu_history: Vec<f32> = (0..HISTORY_LEN)
        .map(|i| 34.0 + 18.0 * wave(i, 47.0) + 9.0 * wave(i, 11.0))
        .collect();
    let mem_history = (0..HISTORY_LEN)
        .map(|i| 38.0 + i as f32 * 0.05 + 1.5 * wave(i, 60.0))
        .collect();
    let frame_history = (0..HISTORY_LEN)
        .map(|i| 5.0 + 1.2 * wave(i, 23.0) + if i % 41 == 30 { 9.0 } else { 0.0 })
        .collect();
    SysStatus {
        platform: Some("Sample data".to_string()),
        backend: Some("Software".to_string()),
        cpu_percent: cpu_history.last().copied(),
        mem_used_kb: Some(3_607_101),
        mem_total_kb: Some(8 * 1024 * 1024),
        battery_percent: Some(75),
        battery_state: Some(BatteryStatus::Discharging),
        uptime_secs: Some(4_980),
        frame_ms: Some(4.2),
        frame_max_ms: Some(5.8),
        cpu_history,
        mem_history,
        frame_history,
        ..SysStatus::default()
    }
}

fn system_monitor(h: &mut Harness) -> anyhow::Result<()> {
    open(h, "System Monitor")?;
    let status = sample_status();
    // The shell publishes the real host's status once a second, the app
    // reads every half: write ours each frame until it is the one shown.
    for _ in 0..90 {
        publish_status(h.vfs_mut(), &status)?;
        h.run_frames(1);
    }
    h.render_now();
    anyhow::ensure!(
        h.text_drawn_contains("Sample data"),
        "System Monitor does not show the sample status"
    );
    Ok(())
}

/// `audio` with an ID3v2.4 tag in front.
fn tagged(audio: &[u8]) -> Vec<u8> {
    let mut frames = Vec::new();
    for (id, text) in [
        ("TIT2", "Ambient Dawn"),
        ("TPE1", "Sample Artist"),
        ("TALB", "Sample Album"),
    ] {
        frames.extend_from_slice(id.as_bytes());
        // Both sizes stay below 128: one syncsafe byte is enough.
        frames.extend_from_slice(&[0, 0, 0, text.len() as u8 + 1, 0, 0, 3]);
        frames.extend_from_slice(text.as_bytes());
    }
    let mut out = b"ID3\x04\0\0\0\0\0".to_vec();
    out.push(frames.len() as u8);
    out.extend(frames);
    out.extend_from_slice(audio);
    out
}

fn music_player(h: &mut Harness) -> anyhow::Result<()> {
    let audio = h.vfs().read(TRACK)?;
    h.vfs_mut().write(TRACK, &tagged(&audio))?;
    h.open_app_with_file("Music Player", TRACK);
    h.settle();
    Ok(())
}

fn terminal(h: &mut Harness) -> anyhow::Result<()> {
    open(h, "Terminal")?;
    maximize(h, "Terminal")?;
    for line in [
        "name=OASIS_OS",
        "cat <<EOF",
        "Hello from $name, this is a here-document.",
        "EOF",
        "for f in readme.txt notes.txt; do",
        "echo \"file: $f\"",
        "done",
        "ls /home/user",
    ] {
        h.type_text(line);
        h.key_with(Key::Enter, Modifiers::NONE);
    }
    h.settle();
    Ok(())
}
