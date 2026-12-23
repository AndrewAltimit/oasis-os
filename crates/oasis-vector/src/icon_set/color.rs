//! `color` preset: full-colour objects on a 64x64 grid.
//!
//! Small pictures of real things (a folder, a boom box, a notepad with a
//! pencil) in their own colours, each with a dark edge and a light-to-dark
//! body, so they read on any wallpaper without a container and stay sharp at
//! any size. Only [`IconCategory::Generic`] takes the app's colour.
use super::*;

const COLOR_SIZE: u32 = 64;

/// Return the full-colour icon for a category. `color` tints the title bar
/// of the generic (plugin) app window; every other icon has a fixed palette.
pub fn color_icon(category: IconCategory, color: Color) -> IconDef {
    let (name, ops) = match category {
        IconCategory::Browser => ("color_browser", browser()),
        IconCategory::Files => ("color_files", files()),
        IconCategory::Audio => ("color_audio", audio()),
        IconCategory::Tv => ("color_tv", tv()),
        IconCategory::Radio => ("color_radio", radio()),
        IconCategory::Settings => ("color_settings", settings()),
        IconCategory::Video => ("color_video", video()),
        IconCategory::Home => ("color_home", home()),
        IconCategory::Network => ("color_network", network()),
        IconCategory::Power => ("color_power", power()),
        IconCategory::Gallery => ("color_gallery", gallery()),
        IconCategory::Weather => ("color_weather", weather()),
        IconCategory::Terminal => ("color_terminal", terminal()),
        IconCategory::Packages => ("color_packages", packages()),
        IconCategory::Monitor => ("color_monitor", monitor()),
        IconCategory::Calculator => ("color_calculator", calculator()),
        IconCategory::Paint => ("color_paint", paint()),
        IconCategory::TextEditor => ("color_text_editor", text_editor()),
        IconCategory::Games => ("color_games", games()),
        IconCategory::Generic => ("color_generic", generic(color)),
    };
    IconDef {
        name,
        ops,
        width: COLOR_SIZE,
        height: COLOR_SIZE,
    }
}

const WHITE: Color = Color::WHITE;

/// Opaque colour from `0xRRGGBB`.
const fn hex(v: u32) -> Color {
    Color::rgb((v >> 16) as u8, (v >> 8) as u8, v as u8)
}

/// Filled rounded rectangle.
fn round(x: i32, y: i32, w: u32, h: u32, radius: u16, color: u32) -> VectorOp {
    VectorOp::FillRoundedRect {
        x,
        y,
        w,
        h,
        radius,
        color: hex(color),
    }
}

/// Rectangle shaded from `top` to `bottom`.
fn shade(x: i32, y: i32, w: u32, h: u32, top: u32, bottom: u32) -> VectorOp {
    VectorOp::RectGradient {
        x,
        y,
        w,
        h,
        gradient: GradientStyle::Vertical {
            top: hex(top),
            bottom: hex(bottom),
        },
    }
}

/// Polygon shaded from `top` to `bottom`.
fn shade_poly(points: &[(i32, i32)], top: u32, bottom: u32) -> VectorOp {
    VectorOp::PolygonGradient {
        points: points.to_vec(),
        color_start: hex(top),
        color_end: hex(bottom),
    }
}

/// A `t`-thick bar from `a` to `b` (as a polygon, so that unlike a line its
/// thickness scales with the icon).
fn bar((x1, y1): (i32, i32), (x2, y2): (i32, i32), t: f32, color: u32) -> VectorOp {
    let (dx, dy) = ((x2 - x1) as f32, (y2 - y1) as f32);
    let len = (dx * dx + dy * dy).sqrt().max(1.0);
    let (nx, ny) = (-dy / len * t / 2.0, dx / len * t / 2.0);
    let at = |x: i32, y: i32, s: f32| {
        (
            (x as f32 + s * nx).round() as i32,
            (y as f32 + s * ny).round() as i32,
        )
    };
    poly(
        &[
            at(x1, y1, 1.0),
            at(x2, y2, 1.0),
            at(x2, y2, -1.0),
            at(x1, y1, -1.0),
        ],
        hex(color),
    )
}

fn browser() -> Vec<VectorOp> {
    let land = hex(0x58B947);
    vec![
        disc(32, 32, 28, hex(0x0B3F86)),
        disc(32, 32, 26, hex(0x2A7FD9)),
        disc(28, 27, 18, hex(0x5FB0F4)),
        poly(
            &[
                (14, 18),
                (22, 11),
                (32, 10),
                (36, 15),
                (31, 22),
                (24, 25),
                (24, 31),
                (18, 36),
                (11, 32),
                (9, 26),
            ],
            land,
        ),
        poly(
            &[(20, 38), (28, 38), (32, 44), (28, 54), (23, 53), (19, 46)],
            land,
        ),
        poly(
            &[
                (38, 26),
                (48, 21),
                (54, 25),
                (56, 33),
                (52, 43),
                (46, 48),
                (41, 40),
                (36, 34),
            ],
            hex(0x3E9A35),
        ),
        poly(&[(41, 10), (48, 14), (45, 18), (39, 15)], hex(0x3E9A35)),
        disc(22, 18, 4, Color::rgba(255, 255, 255, 120)),
    ]
}

fn files() -> Vec<VectorOp> {
    vec![
        poly(
            &[
                (6, 12),
                (24, 12),
                (30, 18),
                (58, 18),
                (58, 54),
                (4, 54),
                (4, 14),
            ],
            hex(0x9A6A0C),
        ),
        shade_poly(
            &[(6, 14), (23, 14), (29, 20), (56, 20), (56, 36), (6, 36)],
            0xF6C445,
            0xE0A328,
        ),
        rect(12, 22, 40, 10, hex(0xB9B9C4)),
        rect(12, 23, 40, 10, WHITE),
        poly(&[(2, 28), (62, 28), (58, 56), (6, 56)], hex(0x9A6A0C)),
        shade_poly(&[(5, 30), (59, 30), (56, 54), (8, 54)], 0xFFE79A, 0xF0B432),
        rect(6, 30, 52, 2, hex(0xFFF6D2)),
    ]
}

fn audio() -> Vec<VectorOp> {
    let note = 0x1D4FB8;
    vec![
        disc(34, 34, 26, hex(0x5C6878)),
        disc(34, 34, 24, hex(0xD5DDE8)),
        poly(&[(34, 34), (40, 11), (52, 18)], hex(0xBFE3FF)),
        poly(&[(34, 34), (28, 57), (16, 50)], hex(0xFFD3EA)),
        disc(34, 34, 9, hex(0xA9B4C4)),
        disc(34, 34, 4, hex(0x4A5563)),
        // Two beamed notes in front of the disc.
        poly(&[(12, 8), (38, 3), (38, 13), (12, 18)], hex(0x0F2F78)),
        rect(12, 12, 5, 34, hex(note)),
        rect(33, 8, 5, 34, hex(note)),
        disc(10, 46, 7, hex(0x0F2F78)),
        disc(31, 42, 7, hex(0x0F2F78)),
        disc(9, 45, 5, hex(0x3F7BE8)),
        disc(30, 41, 5, hex(0x3F7BE8)),
        poly(&[(14, 10), (36, 6), (36, 9), (14, 13)], hex(0x3F7BE8)),
    ]
}

fn tv() -> Vec<VectorOp> {
    vec![
        bar((32, 17), (19, 4), 3.0, 0x7D8796),
        bar((32, 17), (45, 4), 3.0, 0x7D8796),
        round(4, 14, 56, 42, 6, 0x23272F),
        round(6, 16, 52, 38, 4, 0x59616F),
        rect(9, 19, 38, 32, hex(0x14181F)),
        shade(11, 21, 34, 28, 0x8FD0FF, 0x1C62B8),
        poly(
            &[(11, 21), (32, 21), (18, 49), (11, 49)],
            Color::rgba(255, 255, 255, 60),
        ),
        disc(53, 24, 3, hex(0xE8ECF2)),
        disc(53, 33, 3, hex(0xE8ECF2)),
        rect(50, 41, 6, 2, hex(0x23272F)),
        rect(50, 45, 6, 2, hex(0x23272F)),
        rect(13, 56, 8, 4, hex(0x23272F)),
        rect(43, 56, 8, 4, hex(0x23272F)),
    ]
}

fn radio() -> Vec<VectorOp> {
    vec![
        bar((44, 20), (57, 4), 3.0, 0x7D8796),
        disc(57, 4, 2, hex(0xD5DDE8)),
        round(3, 18, 58, 40, 6, 0x4A2208),
        shade(6, 21, 52, 34, 0xD98E4B, 0x8E4A1A),
        disc(20, 39, 13, hex(0x35190A)),
        disc(20, 39, 11, hex(0x6E5546)),
        disc(20, 39, 7, hex(0x4B3629)),
        disc(20, 39, 3, hex(0xA08B7C)),
        rect(36, 25, 20, 11, hex(0x4A2208)),
        rect(37, 26, 18, 9, hex(0xFFF0BE)),
        rect(48, 26, 2, 9, hex(0xD2201E)),
        disc(41, 46, 5, hex(0x4A2208)),
        disc(41, 46, 4, hex(0xF2DCAE)),
        disc(52, 46, 5, hex(0x4A2208)),
        disc(52, 46, 4, hex(0xF2DCAE)),
    ]
}

fn settings() -> Vec<VectorOp> {
    vec![
        poly(&gear_teeth_polygon(32, 32, 30, 23, 8), hex(0x3E4C61)),
        shade_poly(&gear_teeth_polygon(32, 32, 27, 21, 8), 0xDCE5F0, 0x8092AC),
        disc(32, 32, 14, hex(0x5D6E87)),
        disc(32, 32, 12, hex(0xC6D2E2)),
        disc(32, 32, 9, hex(0x174A94)),
        disc(32, 32, 7, hex(0x3F8BE6)),
        disc(30, 29, 3, hex(0x9CCBFF)),
    ]
}

fn video() -> Vec<VectorOp> {
    let mut ops = vec![
        round(3, 9, 58, 46, 6, 0x5E0D0D),
        shade(6, 12, 52, 40, 0xFF6F5E, 0xC01B1B),
        rect(6, 12, 52, 7, hex(0x2A1212)),
        rect(6, 45, 52, 7, hex(0x2A1212)),
    ];
    for i in 0..6 {
        ops.push(rect(8 + i * 9, 14, 4, 3, WHITE));
        ops.push(rect(8 + i * 9, 47, 4, 3, WHITE));
    }
    ops.push(poly(&[(25, 21), (44, 32), (25, 43)], WHITE));
    ops
}

fn home() -> Vec<VectorOp> {
    vec![
        rect(44, 8, 8, 16, hex(0x7A2B1C)),
        rect(10, 30, 44, 28, hex(0x8C7A58)),
        shade(12, 30, 40, 26, 0xFFF4D6, 0xE8D3A0),
        poly(&[(32, 4), (62, 33), (2, 33)], hex(0x7A2B1C)),
        shade_poly(&[(32, 8), (56, 31), (8, 31)], 0xF07A5A, 0xC2412A),
        rect(26, 38, 12, 20, hex(0x5E3A18)),
        rect(28, 40, 8, 16, hex(0xA8672F)),
        disc(34, 48, 1, hex(0xFFE28A)),
        rect(15, 38, 8, 8, hex(0x4F9FE8)),
        rect(41, 38, 8, 8, hex(0x4F9FE8)),
    ]
}

/// A desk monitor (30 units wide, 28 high) with its top left at `(x, y)`.
fn small_monitor(x: i32, y: i32) -> [VectorOp; 4] {
    [
        round(x, y, 34, 25, 3, 0x2C3542),
        shade(x + 3, y + 3, 28, 19, 0x9AD6FF, 0x1F66BE),
        rect(x + 13, y + 25, 8, 3, hex(0x59616F)),
        rect(x + 7, y + 28, 20, 3, hex(0x2C3542)),
    ]
}

fn network() -> Vec<VectorOp> {
    let mut ops = vec![
        rect(14, 14, 3, 14, hex(0xE0A328)),
        rect(14, 12, 12, 3, hex(0xE0A328)),
        rect(46, 36, 3, 16, hex(0xE0A328)),
        rect(34, 50, 15, 3, hex(0xE0A328)),
    ];
    ops.extend(small_monitor(26, 5));
    ops.extend(small_monitor(3, 27));
    ops
}

fn power() -> Vec<VectorOp> {
    vec![
        disc(32, 32, 28, hex(0x6E0E0E)),
        disc(32, 32, 26, hex(0xD9332B)),
        disc(30, 27, 18, hex(0xF0594C)),
        disc(32, 34, 15, WHITE),
        disc(32, 34, 11, hex(0xD9332B)),
        rect(26, 14, 12, 18, hex(0xE5463B)),
        rect(30, 14, 5, 20, WHITE),
    ]
}

fn gallery() -> Vec<VectorOp> {
    vec![
        rect(4, 8, 56, 48, hex(0x6B7380)),
        rect(6, 10, 52, 44, WHITE),
        shade(10, 14, 44, 36, 0x4FA6F0, 0xD6EEFF),
        disc(43, 23, 6, hex(0xFFD640)),
        poly(
            &[(10, 42), (24, 26), (38, 42), (38, 50), (10, 50)],
            hex(0x7C94B4),
        ),
        poly(&[(20, 31), (24, 26), (29, 32), (24, 34)], WHITE),
        poly(
            &[
                (10, 44),
                (22, 39),
                (34, 43),
                (46, 36),
                (54, 40),
                (54, 50),
                (10, 50),
            ],
            hex(0x4F9E3A),
        ),
    ]
}

fn weather() -> Vec<VectorOp> {
    let edge = hex(0x6F8BA8);
    vec![
        disc(23, 22, 15, hex(0xE69A12)),
        disc(23, 22, 13, hex(0xFFD23C)),
        disc(18, 43, 12, edge),
        disc(34, 35, 15, edge),
        disc(49, 43, 12, edge),
        rect(18, 42, 31, 14, edge),
        disc(18, 43, 10, hex(0xE9F1F9)),
        disc(34, 35, 13, WHITE),
        disc(49, 43, 10, hex(0xE9F1F9)),
        rect(18, 42, 31, 12, hex(0xE9F1F9)),
    ]
}

fn terminal() -> Vec<VectorOp> {
    vec![
        round(3, 7, 58, 50, 4, 0x39414E),
        shade(5, 9, 54, 8, 0xE6EBF2, 0xA2ADBD),
        rect(8, 11, 4, 4, hex(0xE0483C)),
        rect(14, 11, 4, 4, hex(0xF0B432)),
        rect(20, 11, 4, 4, hex(0x58B947)),
        shade(5, 18, 54, 37, 0x1C2230, 0x07090E),
        poly(
            &[(11, 24), (16, 24), (25, 33), (16, 42), (11, 42), (20, 33)],
            hex(0x6BF08A),
        ),
        rect(28, 39, 16, 4, WHITE),
    ]
}

fn packages() -> Vec<VectorOp> {
    vec![
        poly(
            &[(32, 4), (61, 16), (61, 47), (32, 61), (3, 47), (3, 16)],
            hex(0x5E3A18),
        ),
        poly(&[(32, 7), (57, 17), (32, 28), (7, 17)], hex(0xF1D09A)),
        shade_poly(&[(5, 19), (31, 30), (31, 58), (5, 46)], 0xDCA865, 0xB67B3C),
        shade_poly(
            &[(33, 30), (59, 19), (59, 46), (33, 58)],
            0xB67B3C,
            0x85521F,
        ),
        poly(&[(18, 13), (24, 10), (48, 21), (42, 24)], hex(0xFFF1CF)),
        poly(&[(42, 26), (48, 23), (48, 33), (42, 36)], hex(0xE6D2A4)),
    ]
}

fn monitor() -> Vec<VectorOp> {
    let grid = hex(0x1B5A34);
    let trace = 0x6BFF87;
    let points = [(8, 36), (17, 30), (24, 38), (34, 16), (42, 31), (56, 22)];
    let mut ops = vec![
        round(3, 5, 58, 44, 5, 0x2C3542),
        rect(7, 9, 50, 36, hex(0x06210F)),
        rect(7, 21, 50, 1, grid),
        rect(7, 33, 50, 1, grid),
        rect(20, 9, 1, 36, grid),
        rect(32, 9, 1, 36, grid),
        rect(44, 9, 1, 36, grid),
    ];
    for pair in points.windows(2) {
        ops.push(bar(pair[0], pair[1], 4.0, trace));
    }
    ops.push(rect(26, 49, 12, 5, hex(0x59616F)));
    ops.push(round(15, 53, 34, 6, 3, 0x2C3542));
    ops
}

fn calculator() -> Vec<VectorOp> {
    let mut ops = vec![
        round(10, 3, 44, 58, 5, 0x303A4A),
        shade(13, 6, 38, 52, 0xF4F7FB, 0x9FACC0),
        rect(16, 9, 32, 13, hex(0x2E4632)),
        rect(17, 10, 30, 11, hex(0xC3E5AC)),
        rect(41, 12, 3, 7, hex(0x24402A)),
        rect(35, 12, 3, 7, hex(0x24402A)),
    ];
    for row in 0..4 {
        for col in 0..4 {
            let key = if col == 3 { 0xE8791C } else { 0x4C5C76 };
            ops.push(rect(16 + col * 8 + col / 3, 26 + row * 8, 6, 5, hex(key)));
        }
    }
    ops
}

fn paint() -> Vec<VectorOp> {
    vec![
        disc(30, 34, 27, hex(0x7A4A18)),
        disc(30, 34, 25, hex(0xEBC184)),
        disc(26, 29, 16, hex(0xF5D6A4)),
        disc(38, 48, 6, hex(0x7A4A18)),
        disc(15, 30, 5, hex(0xD9332B)),
        disc(26, 18, 5, hex(0xF6C81E)),
        disc(15, 43, 5, hex(0x3E9A35)),
        disc(25, 51, 4, hex(0x2A7FD9)),
        // Brush.
        bar((57, 7), (42, 24), 7.0, 0x7A1712),
        bar((57, 7), (42, 24), 4.0, 0xE2473B),
        bar((42, 24), (37, 30), 7.0, 0xA2ADBD),
        poly(
            &[(34, 27), (40, 33), (36, 38), (28, 41), (30, 33)],
            hex(0x35230F),
        ),
    ]
}

fn text_editor() -> Vec<VectorOp> {
    let rule = hex(0x8AA4CC);
    vec![
        rect(8, 4, 44, 56, hex(0x55657C)),
        shade(10, 6, 40, 52, 0xFFFFFF, 0xDCE7F5),
        shade(10, 6, 40, 9, 0x6FB3F8, 0x2766C2),
        rect(15, 21, 30, 3, rule),
        rect(15, 28, 30, 3, rule),
        rect(15, 35, 22, 3, rule),
        rect(15, 42, 16, 3, rule),
        // Pencil.
        poly(
            &[(54, 21), (61, 28), (41, 50), (31, 55), (35, 43)],
            hex(0x6E4708),
        ),
        poly(&[(53, 24), (58, 29), (41, 47), (37, 43)], hex(0xF9C22E)),
        poly(&[(54, 23), (59, 28), (56, 31), (51, 26)], hex(0xF08A86)),
        poly(&[(36, 45), (40, 49), (34, 52)], hex(0xFFE9C4)),
    ]
}

fn games() -> Vec<VectorOp> {
    let edge = hex(0x2A3046);
    vec![
        disc(15, 42, 13, edge),
        disc(49, 42, 13, edge),
        round(2, 15, 60, 32, 15, 0x2A3046),
        disc(15, 42, 11, hex(0x6D79A0)),
        disc(49, 42, 11, hex(0x6D79A0)),
        round(4, 17, 56, 28, 13, 0x8490B8),
        round(10, 18, 44, 5, 2, 0xB4BEDD),
        rect(14, 24, 6, 16, edge),
        rect(9, 29, 16, 6, edge),
        rect(27, 32, 4, 3, edge),
        rect(33, 32, 4, 3, edge),
        disc(47, 24, 3, hex(0xF6C81E)),
        disc(53, 31, 3, hex(0xE0483C)),
        disc(47, 38, 3, hex(0x4CC45C)),
        disc(41, 31, 3, hex(0x3F9BF5)),
    ]
}

fn generic(color: Color) -> Vec<VectorOp> {
    vec![
        round(4, 7, 56, 50, 4, 0x303A4A),
        rect(6, 9, 52, 11, color),
        rect(6, 9, 52, 3, Color::rgba(255, 255, 255, 90)),
        rect(50, 12, 5, 5, WHITE),
        rect(43, 12, 5, 5, WHITE),
        shade(6, 21, 52, 34, 0xFFFFFF, 0xD3DCE8),
        rect(12, 27, 16, 16, color),
        rect(33, 28, 19, 3, hex(0x8794A8)),
        rect(33, 34, 19, 3, hex(0x8794A8)),
        rect(33, 40, 12, 3, hex(0x8794A8)),
        rect(12, 48, 40, 3, hex(0x8794A8)),
    ]
}
