//! `pixel` preset: Windows 95-style pixel art on a 32x32 grid.
//!
//! Outlined objects in the 16-colour system palette (dithering aside), lit
//! from the top left. One design unit is one pixel at 32x32, so whole
//! multiples of that size are the crispest.
use super::*;

/// Design grid for the pixel set.
pub(super) const PIXEL_SIZE: u32 = 32;

// The 16-colour system palette, as far as it is used.
const BLACK: Color = Color::rgb(0, 0, 0);
const WHITE: Color = Color::rgb(255, 255, 255);
const SILVER: Color = Color::rgb(192, 192, 192);
const GRAY: Color = Color::rgb(128, 128, 128);
const NAVY: Color = Color::rgb(0, 0, 128);
const BLUE: Color = Color::rgb(0, 0, 255);
const TEAL: Color = Color::rgb(0, 128, 128);
const CYAN: Color = Color::rgb(0, 255, 255);
const GREEN: Color = Color::rgb(0, 128, 0);
const LIME: Color = Color::rgb(0, 255, 0);
const OLIVE: Color = Color::rgb(128, 128, 0);
const YELLOW: Color = Color::rgb(255, 255, 0);
const MAROON: Color = Color::rgb(128, 0, 0);
const RED: Color = Color::rgb(255, 0, 0);
/// Folder / parchment yellow (the palette's yellow dithered with white).
const CREAM: Color = Color::rgb(255, 255, 128);

/// Return the pixel-art icon for a category. `color` tints the title bar of
/// the generic (plugin) app window; every other icon has a fixed palette.
pub fn pixel_icon(category: IconCategory, color: Color) -> IconDef {
    let (name, ops) = match category {
        IconCategory::Browser => ("pixel_browser", browser()),
        IconCategory::Files => ("pixel_files", files()),
        IconCategory::Audio => ("pixel_audio", audio()),
        IconCategory::Tv => ("pixel_tv", tv()),
        IconCategory::Radio => ("pixel_radio", radio()),
        IconCategory::Settings => ("pixel_settings", settings()),
        IconCategory::Video => ("pixel_video", video()),
        IconCategory::Home => ("pixel_home", home()),
        IconCategory::Network => ("pixel_network", network()),
        IconCategory::Power => ("pixel_power", power()),
        IconCategory::Gallery => ("pixel_gallery", gallery()),
        IconCategory::Weather => ("pixel_weather", weather()),
        IconCategory::Terminal => ("pixel_terminal", terminal()),
        IconCategory::Packages => ("pixel_packages", packages()),
        IconCategory::Monitor => ("pixel_monitor", monitor()),
        IconCategory::Calculator => ("pixel_calculator", calculator()),
        IconCategory::Paint => ("pixel_paint", paint()),
        IconCategory::TextEditor => ("pixel_text_editor", text_editor()),
        IconCategory::Games => ("pixel_games", games()),
        IconCategory::Generic => ("pixel_generic", generic(color)),
    };
    IconDef {
        name,
        ops,
        width: PIXEL_SIZE,
        height: PIXEL_SIZE,
    }
}

/// A raised box: black outline, white top/left and grey bottom/right edges.
fn raised(x: i32, y: i32, w: u32, h: u32, face: Color) -> [VectorOp; 4] {
    [
        rect(x, y, w, h, BLACK),
        rect(x + 1, y + 1, w - 2, h - 2, GRAY),
        rect(x + 1, y + 1, w - 3, h - 3, WHITE),
        rect(x + 2, y + 2, w - 4, h - 4, face),
    ]
}

/// Rows of equal-length runs `(y, x, w)`, e.g. the scanlines of a ball.
fn runs(rows: &[(i32, i32, u32)], color: Color) -> impl Iterator<Item = VectorOp> + '_ {
    rows.iter().map(move |&(y, x, w)| rect(x, y, w, 1, color))
}

/// A 28x28 ball: black rim, `face` inside.
fn ball(face: Color) -> Vec<VectorOp> {
    // (inset from the ball's box, first row, rows) of a disc 28 across.
    const BANDS: [(i32, i32, u32); 7] = [
        (10, 0, 28),
        (7, 1, 26),
        (5, 2, 24),
        (4, 3, 22),
        (3, 4, 20),
        (2, 5, 18),
        (1, 7, 14),
    ];
    let mut ops = Vec::new();
    for (color, d) in [(BLACK, 0), (face, 1)] {
        for (inset, top, rows) in BANDS {
            ops.push(rect(
                2 + inset + d,
                2 + top + d,
                (28 - 2 * (inset + d)) as u32,
                rows - 2 * d as u32,
                color,
            ));
        }
        ops.push(rect(
            2 + d,
            12 + d,
            28 - 2 * d as u32,
            8 - 2 * d as u32,
            color,
        ));
    }
    ops
}

fn browser() -> Vec<VectorOp> {
    let mut ops = ball(BLUE);
    ops.extend(runs(
        &[
            (5, 11, 7),
            (6, 9, 10),
            (7, 8, 10),
            (8, 7, 11),
            (9, 6, 10),
            (10, 6, 8),
            (11, 5, 8),
            (12, 5, 7),
            (13, 5, 5),
            (14, 6, 4),
            (15, 7, 4),
            (16, 8, 4),
            // South.
            (18, 10, 6),
            (19, 10, 8),
            (20, 10, 9),
            (21, 11, 8),
            (22, 11, 7),
            (23, 12, 5),
            (24, 12, 4),
            (25, 12, 3),
        ],
        LIME,
    ));
    ops.extend(runs(
        &[
            (9, 21, 4),
            (10, 20, 7),
            (11, 20, 7),
            (12, 21, 7),
            (13, 22, 6),
            (14, 22, 6),
            (15, 23, 5),
            (16, 23, 4),
            (17, 24, 3),
        ],
        GREEN,
    ));
    ops.push(rect(8, 7, 3, 1, WHITE));
    ops.push(rect(7, 8, 2, 2, WHITE));
    ops
}

fn files() -> Vec<VectorOp> {
    vec![
        rect(4, 5, 10, 3, BLACK),
        rect(2, 7, 27, 20, BLACK),
        rect(5, 6, 8, 2, CREAM),
        rect(3, 8, 25, 18, CREAM),
        rect(3, 8, 24, 1, WHITE),
        rect(3, 8, 1, 17, WHITE),
        rect(5, 11, 21, 1, OLIVE),
        rect(4, 25, 24, 1, OLIVE),
        rect(27, 9, 1, 17, OLIVE),
        rect(29, 9, 1, 19, GRAY),
        rect(4, 27, 26, 1, GRAY),
    ]
}

fn audio() -> Vec<VectorOp> {
    // Speaker with sound waves.
    vec![
        rect(3, 11, 7, 10, BLACK),
        poly(
            &[(9, 11), (17, 3), (19, 3), (19, 29), (17, 29), (9, 21)],
            BLACK,
        ),
        rect(4, 12, 5, 8, CREAM),
        rect(4, 19, 5, 1, OLIVE),
        poly(
            &[(10, 12), (17, 5), (18, 5), (18, 27), (17, 27), (10, 20)],
            YELLOW,
        ),
        rect(16, 6, 2, 20, OLIVE),
        rect(22, 12, 2, 8, NAVY),
        rect(21, 11, 1, 2, NAVY),
        rect(21, 19, 1, 2, NAVY),
        rect(26, 10, 2, 12, BLUE),
        rect(25, 8, 1, 3, BLUE),
        rect(25, 21, 1, 3, BLUE),
        rect(24, 7, 1, 1, BLUE),
        rect(24, 24, 1, 1, BLUE),
    ]
}

fn tv() -> Vec<VectorOp> {
    let mut ops = vec![
        poly(&[(9, 1), (11, 1), (16, 6), (14, 6)], BLACK),
        poly(&[(21, 1), (23, 1), (18, 6), (16, 6)], BLACK),
    ];
    ops.extend(raised(2, 6, 28, 22, MAROON));
    ops.extend([
        rect(5, 9, 17, 16, BLACK),
        rect(6, 10, 15, 14, TEAL),
        rect(7, 11, 8, 2, CYAN),
        rect(7, 13, 2, 5, CYAN),
        rect(24, 10, 3, 3, YELLOW),
        rect(24, 15, 3, 3, SILVER),
        rect(24, 20, 3, 1, BLACK),
        rect(24, 22, 3, 1, BLACK),
        rect(24, 24, 3, 1, BLACK),
        rect(5, 28, 4, 2, BLACK),
        rect(23, 28, 4, 2, BLACK),
    ]);
    ops
}

fn radio() -> Vec<VectorOp> {
    let mut ops = vec![
        rect(8, 3, 16, 2, BLACK),
        rect(8, 3, 2, 7, BLACK),
        rect(22, 3, 2, 7, BLACK),
    ];
    ops.extend(raised(1, 9, 30, 19, SILVER));
    for x in [4, 20] {
        ops.push(rect(x, 15, 8, 10, BLACK));
        ops.push(rect(x + 1, 14, 6, 12, BLACK));
        ops.push(rect(x + 1, 16, 6, 8, GRAY));
        ops.push(rect(x + 3, 18, 2, 4, BLACK));
    }
    ops.extend([
        rect(5, 11, 22, 2, NAVY),
        rect(18, 11, 1, 2, RED),
        rect(13, 16, 6, 4, BLACK),
        rect(14, 17, 4, 2, WHITE),
        rect(13, 22, 2, 2, RED),
        rect(17, 22, 2, 2, GREEN),
    ]);
    ops
}

fn settings() -> Vec<VectorOp> {
    // Control panel: a window of sliders and a check mark.
    let mut ops = raised(2, 3, 28, 26, SILVER).to_vec();
    ops.push(rect(4, 5, 24, 4, NAVY));
    ops.push(rect(25, 6, 2, 2, SILVER));
    for (i, knob) in [6, 12, 8].into_iter().enumerate() {
        let y = 12 + i as i32 * 5;
        ops.push(rect(5, y + 1, 14, 1, BLACK));
        ops.push(rect(5, y + 2, 14, 1, WHITE));
        ops.push(rect(knob, y - 1, 4, 5, BLACK));
        ops.push(rect(knob + 1, y, 2, 3, [RED, YELLOW, LIME][i]));
    }
    ops.extend([
        rect(21, 12, 6, 6, BLACK),
        rect(22, 13, 4, 4, WHITE),
        rect(23, 15, 1, 1, BLACK),
        rect(24, 14, 1, 1, BLACK),
        rect(21, 21, 6, 5, BLACK),
        rect(22, 22, 4, 3, CYAN),
    ]);
    ops
}

fn video() -> Vec<VectorOp> {
    let mut ops = vec![rect(2, 5, 28, 22, BLACK), rect(3, 10, 26, 12, TEAL)];
    for i in 0..7 {
        ops.push(rect(4 + i * 4, 7, 2, 2, WHITE));
        ops.push(rect(4 + i * 4, 23, 2, 2, WHITE));
    }
    ops.push(poly(
        &[(13, 11), (15, 11), (20, 16), (15, 21), (13, 21)],
        WHITE,
    ));
    ops
}

fn home() -> Vec<VectorOp> {
    vec![
        rect(22, 4, 4, 9, BLACK),
        rect(23, 5, 2, 8, MAROON),
        rect(5, 15, 22, 14, BLACK),
        rect(6, 15, 20, 13, WHITE),
        rect(24, 15, 2, 13, SILVER),
        poly(&[(16, 3), (30, 17), (2, 17)], BLACK),
        poly(&[(16, 5), (27, 16), (5, 16)], RED),
        rect(13, 19, 6, 10, BLACK),
        rect(14, 20, 4, 8, OLIVE),
        rect(8, 20, 4, 4, NAVY),
        rect(20, 20, 4, 4, NAVY),
    ]
}

/// A 16x14 monitor with its top left at `(x, y)`.
fn small_monitor(x: i32, y: i32) -> Vec<VectorOp> {
    let mut ops = raised(x, y, 17, 12, SILVER).to_vec();
    ops.push(rect(x + 3, y + 3, 11, 6, BLACK));
    ops.push(rect(x + 4, y + 4, 9, 4, CYAN));
    ops.push(rect(x + 3, y + 12, 11, 2, BLACK));
    ops
}

fn network() -> Vec<VectorOp> {
    let mut ops = vec![
        rect(7, 7, 6, 2, BLACK),
        rect(7, 7, 2, 9, BLACK),
        rect(22, 17, 2, 8, BLACK),
        rect(18, 24, 6, 2, BLACK),
    ];
    ops.extend(small_monitor(13, 2));
    ops.extend(small_monitor(2, 15));
    ops
}

fn power() -> Vec<VectorOp> {
    let mut ops = ball(RED);
    ops.extend([
        rect(10, 11, 12, 12, WHITE),
        rect(9, 13, 14, 8, WHITE),
        rect(12, 13, 8, 8, RED),
        rect(13, 9, 6, 9, RED),
        rect(15, 8, 2, 10, WHITE),
    ]);
    ops
}

fn gallery() -> Vec<VectorOp> {
    let mut ops = raised(2, 4, 28, 24, YELLOW).to_vec();
    ops.extend([
        rect(5, 7, 22, 18, BLACK),
        rect(6, 8, 20, 10, CYAN),
        rect(6, 18, 20, 6, GREEN),
        rect(20, 10, 4, 4, YELLOW),
        poly(&[(6, 18), (12, 11), (13, 11), (19, 18)], GRAY),
        rect(11, 12, 3, 1, WHITE),
        rect(6, 20, 20, 1, LIME),
    ]);
    ops
}

fn weather() -> Vec<VectorOp> {
    vec![
        rect(7, 3, 10, 14, BLACK),
        rect(5, 5, 14, 10, BLACK),
        rect(7, 5, 10, 10, YELLOW),
        rect(6, 6, 12, 8, YELLOW),
        rect(11, 11, 12, 17, BLACK),
        rect(9, 13, 17, 15, BLACK),
        rect(4, 18, 26, 10, BLACK),
        rect(3, 20, 28, 7, BLACK),
        rect(12, 12, 10, 15, WHITE),
        rect(10, 14, 15, 13, WHITE),
        rect(5, 19, 24, 8, WHITE),
        rect(4, 21, 26, 5, WHITE),
        rect(5, 25, 24, 2, SILVER),
    ]
}

fn terminal() -> Vec<VectorOp> {
    let mut ops = raised(1, 4, 30, 24, SILVER).to_vec();
    ops.extend([
        rect(3, 6, 26, 3, NAVY),
        rect(26, 7, 2, 1, WHITE),
        rect(3, 10, 26, 16, BLACK),
        // C:\_
        rect(6, 13, 3, 1, WHITE),
        rect(5, 14, 1, 5, WHITE),
        rect(6, 19, 3, 1, WHITE),
        rect(11, 15, 1, 1, WHITE),
        rect(11, 18, 1, 1, WHITE),
        rect(13, 13, 1, 2, WHITE),
        rect(14, 15, 1, 2, WHITE),
        rect(15, 17, 1, 2, WHITE),
        rect(16, 19, 1, 1, WHITE),
        rect(18, 20, 4, 1, WHITE),
    ]);
    ops
}

fn packages() -> Vec<VectorOp> {
    let mut ops = raised(3, 11, 26, 18, OLIVE).to_vec();
    ops.extend([
        poly(&[(3, 11), (7, 5), (25, 5), (29, 11)], BLACK),
        poly(&[(5, 11), (8, 6), (24, 6), (27, 11)], CREAM),
        rect(14, 6, 4, 10, WHITE),
        rect(14, 11, 4, 1, SILVER),
        rect(6, 22, 8, 1, BLACK),
        rect(6, 24, 6, 1, BLACK),
    ]);
    ops
}

fn monitor() -> Vec<VectorOp> {
    let mut ops = raised(2, 3, 28, 21, SILVER).to_vec();
    ops.extend([
        rect(5, 6, 22, 14, BLACK),
        rect(6, 10, 20, 1, GREEN),
        rect(6, 15, 20, 1, GREEN),
        rect(11, 6, 1, 14, GREEN),
        rect(17, 6, 1, 14, GREEN),
        rect(23, 6, 1, 14, GREEN),
    ]);
    // Trace, as (x, y, w, h) steps.
    for (x, y, w, h) in [
        (6, 16, 3, 1),
        (8, 13, 1, 4),
        (8, 13, 3, 1),
        (10, 13, 1, 5),
        (10, 17, 4, 1),
        (13, 8, 1, 10),
        (13, 8, 3, 1),
        (15, 8, 1, 7),
        (15, 14, 4, 1),
        (18, 11, 1, 4),
        (18, 11, 8, 1),
    ] {
        ops.push(rect(x, y, w, h, LIME));
    }
    ops.extend([
        rect(12, 24, 8, 2, GRAY),
        rect(8, 26, 16, 3, BLACK),
        rect(9, 27, 14, 1, SILVER),
    ]);
    ops
}

fn calculator() -> Vec<VectorOp> {
    let mut ops = raised(5, 2, 22, 28, SILVER).to_vec();
    ops.extend([
        rect(8, 5, 16, 6, BLACK),
        rect(9, 6, 14, 4, LIME),
        rect(20, 7, 1, 2, BLACK),
        rect(18, 7, 1, 2, BLACK),
    ]);
    for row in 0..4 {
        for col in 0..4 {
            let (x, y) = (8 + col * 4, 13 + row * 4);
            let face = if col == 3 { RED } else { WHITE };
            ops.push(rect(x, y, 4, 3, BLACK));
            ops.push(rect(x, y, 3, 2, face));
        }
    }
    ops
}

fn paint() -> Vec<VectorOp> {
    // Palette, tubes of paint and a brush across it.
    vec![
        rect(6, 9, 18, 19, BLACK),
        rect(3, 12, 24, 13, BLACK),
        rect(4, 10, 21, 17, BLACK),
        rect(6, 10, 18, 17, CREAM),
        rect(5, 11, 20, 15, CREAM),
        rect(4, 13, 22, 11, CREAM),
        rect(7, 26, 16, 1, OLIVE),
        rect(16, 21, 5, 4, BLACK),
        rect(17, 22, 3, 2, TEAL),
        rect(6, 14, 4, 4, RED),
        rect(11, 12, 4, 3, YELLOW),
        rect(6, 20, 4, 4, BLUE),
        rect(11, 21, 3, 3, GREEN),
        poly(&[(27, 1), (30, 4), (20, 15), (17, 12)], BLACK),
        poly(&[(27, 3), (28, 4), (22, 11), (20, 9)], RED),
        poly(&[(20, 9), (22, 11), (19, 14), (17, 12)], SILVER),
        rect(14, 14, 4, 3, BLACK),
        rect(13, 16, 3, 2, BLACK),
    ]
}

fn text_editor() -> Vec<VectorOp> {
    let mut ops = vec![
        rect(5, 4, 22, 26, BLACK),
        rect(6, 5, 20, 24, WHITE),
        rect(6, 5, 20, 4, CYAN),
        rect(25, 9, 1, 20, SILVER),
        rect(27, 6, 1, 24, GRAY),
    ];
    for i in 0..5 {
        ops.push(rect(8 + i * 4, 2, 2, 5, BLACK));
        ops.push(rect(8 + i * 4, 3, 1, 3, WHITE));
    }
    for (i, w) in [15, 13, 15, 9, 12].into_iter().enumerate() {
        ops.push(rect(8, 12 + 3 * i as i32, w, 1, NAVY));
    }
    ops
}

fn games() -> Vec<VectorOp> {
    // Joystick on its base.
    let mut ops = vec![
        rect(14, 9, 4, 11, BLACK),
        rect(15, 9, 1, 11, SILVER),
        rect(16, 9, 1, 11, GRAY),
        rect(12, 2, 8, 8, BLACK),
        rect(11, 3, 10, 6, BLACK),
        rect(13, 3, 6, 6, RED),
        rect(12, 4, 8, 4, RED),
        rect(13, 4, 2, 2, WHITE),
    ];
    ops.extend(raised(3, 19, 26, 10, SILVER));
    ops.extend([
        rect(11, 18, 10, 3, BLACK),
        rect(12, 19, 8, 1, GRAY),
        rect(6, 22, 5, 4, BLACK),
        rect(7, 23, 3, 2, RED),
        rect(21, 22, 5, 4, BLACK),
        rect(22, 23, 3, 2, YELLOW),
    ]);
    ops
}

fn generic(color: Color) -> Vec<VectorOp> {
    let mut ops = raised(2, 4, 28, 24, SILVER).to_vec();
    ops.extend([
        rect(4, 6, 24, 4, color),
        rect(25, 7, 2, 2, WHITE),
        rect(4, 11, 24, 15, WHITE),
        rect(6, 13, 7, 7, color),
        rect(15, 14, 11, 1, BLACK),
        rect(15, 17, 9, 1, BLACK),
        rect(6, 22, 20, 1, BLACK),
    ]);
    ops
}
