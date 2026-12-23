//! Kiosk fullscreen view rendering.
//!
//! Handles lazy-loading of directory entries and dispatches rendering
//! to view-specific SDI update functions and direct backend drawing.
//! Used when a kiosk app fills the screen.

use oasis_backend_psp::{Color, PspBackend, SCREEN_WIDTH, SdiRegistry};

use crate::app_states::*;
use crate::dashboard;
use crate::desktop;
use crate::skins;
use crate::theme::{CONTENT_H, CONTENT_TOP, HINT_Y_OFFSET};
use crate::types::{KioskApp, RadioStatus};
use crate::views;
use crate::views_sdi;

use oasis_core::terminal_sdi;

/// `(button, action)` pairs of the hint row.
pub(crate) type Hints = &'static [(&'static str, &'static str)];

/// Render the current kiosk fullscreen view. Returns its button hints, which
/// the caller draws after the SDI base layer (the list views' backgrounds
/// would cover them).
#[allow(clippy::too_many_arguments)]
pub(crate) fn render_classic(
    backend: &mut PspBackend,
    sdi: &mut SdiRegistry,
    dashboard_state: &mut oasis_core::dashboard::DashboardState,
    active_theme: &oasis_core::active_theme::ActiveTheme,
    kiosk_app: KioskApp,
    prev_kiosk_app: &mut KioskApp,
    fm: &mut FileManagerState,
    pv: &mut PhotoViewerState,
    mp: &mut MusicPlayerState,
    br: &mut BrowserState,
    radio: &mut RadioState,
    tv: &mut TvGuideState,
    settings: &SettingsState,
    games: &mut GamesState,
    current_preset: skins::PspSkinPreset,
    term: &mut TerminalState,
    audio: &oasis_backend_psp::AudioHandle,
    viz_frame: u32,
    dbg_log: &dyn Fn(&str),
) -> Hints {
    let mut hints: Hints = &[];
    // Lazy-load directory entries for browser modes.
    if kiosk_app == KioskApp::FileManager && !fm.left.loaded {
        fm.left.entries = oasis_backend_psp::list_directory(&fm.left.path);
        fm.left.selected = 0;
        fm.left.scroll = 0;
        fm.left.loaded = true;
    }
    if kiosk_app == KioskApp::FileManager && !fm.right.loaded {
        fm.right.entries = oasis_backend_psp::list_directory(&fm.right.path);
        fm.right.selected = 0;
        fm.right.scroll = 0;
        fm.right.loaded = true;
    }
    if kiosk_app == KioskApp::PhotoViewer && !pv.loaded && !pv.viewing {
        let all = oasis_backend_psp::list_directory(&pv.path);
        pv.entries = all
            .into_iter()
            .filter(|e| {
                e.is_dir || {
                    let lower: String = e.name.chars().map(|c| c.to_ascii_lowercase()).collect();
                    lower.ends_with(".jpg") || lower.ends_with(".jpeg")
                }
            })
            .collect();
        pv.selected = 0;
        pv.scroll = 0;
        pv.loaded = true;
    }
    if kiosk_app == KioskApp::MusicPlayer && !mp.loaded && !audio.is_playing() {
        let all = oasis_backend_psp::list_directory(&mp.path);
        mp.entries = all
            .into_iter()
            .filter(|e| {
                e.is_dir || {
                    let lower: String = e.name.chars().map(|c| c.to_ascii_lowercase()).collect();
                    lower.ends_with(".mp3")
                }
            })
            .collect();
        mp.selected = 0;
        mp.scroll = 0;
        mp.loaded = true;
    }

    // Hide dashboard icons when a kiosk app is fullscreen.
    dashboard::hide_dashboard_sdi(dashboard_state, sdi);

    // Hide terminal SDI objects when not in terminal.
    if kiosk_app != KioskApp::Terminal {
        terminal_sdi::set_terminal_visible(sdi, false);
    }

    // View transition: hide old SDI objects, set up new ones.
    if kiosk_app != *prev_kiosk_app {
        views_sdi::hide_all(sdi);
        views_sdi::setup_kiosk(sdi, kiosk_app);
        *prev_kiosk_app = kiosk_app;
    }

    match kiosk_app {
        KioskApp::None => {
            // Should not reach here -- caller skips render_classic when None.
        },
        KioskApp::Terminal => {
            terminal_sdi::setup_terminal_objects(
                sdi,
                &term.lines,
                "/",
                &term.input,
                term.scroll,
                active_theme,
                viz_frame % 30 < 15,
            );
            hints = &[
                ("X", "Run"),
                ("[]", "OSK"),
                ("Up/Dn", "Scroll"),
                ("Start", "Win"),
            ];
        },
        KioskApp::FileManager => {
            views_sdi::update_file_manager(
                sdi,
                &fm.left.path,
                &fm.left.entries,
                fm.left.selected,
                fm.left.scroll,
                &fm.right.path,
                &fm.right.entries,
                fm.right.selected,
                fm.right.scroll,
                fm.active_panel,
                active_theme,
            );
            hints = &[("X", "Open"), ("O", "Back"), ("<>", "Panel"), ("^v", "Nav")];
        },
        KioskApp::PhotoViewer => {
            if pv.viewing {
                views_sdi::update_photo_view(sdi, pv.tex, pv.img_w, pv.img_h);
                hints = &[("O", "Back")];
            } else if pv.loading {
                desktop::draw_loading_indicator(backend, "Decoding image...");
            } else {
                views_sdi::update_photo_browser(
                    sdi,
                    &pv.path,
                    &pv.entries,
                    pv.selected,
                    pv.scroll,
                    active_theme,
                );
                hints = &[("X", "View"), ("O", "Back"), ("^v", "Nav")];
            }
        },
        KioskApp::MusicPlayer => {
            if audio.is_playing() {
                views::draw_music_player_threaded(
                    backend,
                    &mp.file_name,
                    &mp.queue_label(),
                    audio,
                    viz_frame,
                );
                hints = &[
                    ("X", "Pause"),
                    ("<>", "Prev/Next"),
                    ("[]", "Stop"),
                    ("O", "Hide"),
                ];
            } else {
                views_sdi::update_music_browser(
                    sdi,
                    &mp.path,
                    &mp.entries,
                    mp.selected,
                    mp.scroll,
                    active_theme,
                );
                hints = &[("X", "Play"), ("O", "Back"), ("^v", "Nav")];
            }
        },
        KioskApp::Browser => {
            if let Some(ref mut w) = br.widget {
                // Between the bars and above the hint row (windowed mode may
                // have resized it).
                w.set_window(
                    0,
                    CONTENT_TOP as i32,
                    SCREEN_WIDTH,
                    CONTENT_H - HINT_Y_OFFSET as u32,
                );
                if br.loading || w.loading_state() == oasis_browser::LoadingState::Loading {
                    desktop::draw_loading_indicator(backend, "Loading page...");
                } else if w.loading_state() == oasis_browser::LoadingState::Error {
                    let msg = w.error_message().unwrap_or("Unknown error");
                    if br.cached_error_msg != msg {
                        br.cached_error_msg = msg.to_string();
                        br.cached_error_lines = views::wrap_text(msg, 58);
                    }
                    for (i, line) in br.cached_error_lines.iter().enumerate().take(25) {
                        backend.draw_text_inner(line, 4, 20 + (i as i32 * 9), 8, Color::WHITE);
                    }
                } else {
                    let _ = w.paint(backend);
                }
            } else {
                backend.draw_text_inner(&br.status_msg, 4, 30, 8, Color::WHITE);
            }
            hints = &[
                ("[]", "URL"),
                ("X", "Go"),
                ("<>", "Link"),
                ("^v", "Scroll"),
                ("L R", "Back/Forward"),
                ("O", "Close"),
            ];
        },
        KioskApp::Radio => match radio.status {
            RadioStatus::Stopped => {
                views_sdi::update_radio(sdi, radio.selected, radio.scroll, active_theme);
                hints = &[("X", "Tune"), ("^v", "Nav"), ("O", "Back")];
            },
            RadioStatus::Connecting => {
                desktop::draw_loading_indicator(backend, "Connecting...");
                hints = &[("O", "Cancel")];
            },
            RadioStatus::Buffering | RadioStatus::Playing => {
                views::draw_radio_playing(
                    backend,
                    &radio.station_name,
                    &radio.now_playing,
                    radio.status == RadioStatus::Buffering,
                    audio,
                    viz_frame,
                );
                hints = &[("[]", "Stop"), ("/\\", "Hide"), ("O", "Stop+Back")];
            },
            RadioStatus::Error => {
                views::draw_radio_error(backend, &radio.error_msg);
                hints = &[("X", "Retry"), ("O", "Back")];
            },
        },
        KioskApp::TvGuide => {
            if viz_frame < 3 || viz_frame % 60 == 0 {
                dbg_log(&format!("[TV] render frame {}", viz_frame));
            }
            let _ = desktop::draw_tvguide_windowed(
                &tv.channels,
                &tv.catalogs,
                tv.selected,
                tv.scroll,
                &tv.now_playing,
                tv.tuned.is_some(),
                tv.downloading,
                tv.download_progress,
                &tv.error_msg,
                tv.preview_tex,
                0,
                CONTENT_TOP as i32,
                SCREEN_WIDTH,
                CONTENT_H,
                backend,
            );
            if tv.tuned.is_some() && tv.preview_tex.is_none() {
                // Only draw hints when video texture isn't covering screen.
                hints = &[("O", "Untune"), ("/\\", "Hide")];
            } else if !tv.error_msg.is_empty() {
                hints = &[("X", "Retry"), ("O", "Back")];
            } else {
                hints = &[("X", "Tune"), ("^v", "Nav"), ("O", "Back")];
            }
        },
        KioskApp::Games => {
            let area = (
                0,
                CONTENT_TOP as i32,
                SCREEN_WIDTH,
                CONTENT_H - HINT_Y_OFFSET as u32,
            );
            let _ = games.draw(area, backend, active_theme);
            hints = &[("X", "Confirm"), ("O", "Cancel")];
        },
        KioskApp::Settings => {
            views_sdi::update_settings(
                sdi,
                settings.selected,
                settings.scroll,
                current_preset,
                active_theme,
            );
            hints = &[("X", "Apply"), ("^v", "Nav"), ("O", "Back")];
        },
    }
    hints
}
