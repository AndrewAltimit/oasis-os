//! Uncompressed BMP decoding, shared by Paint and the Photo Viewer.

use oasis_types::backend::Color;

fn u16_at(d: &[u8], off: usize) -> Option<u16> {
    Some(u16::from_le_bytes(d.get(off..off + 2)?.try_into().ok()?))
}

fn u32_at(d: &[u8], off: usize) -> Option<u32> {
    Some(u32::from_le_bytes(d.get(off..off + 4)?.try_into().ok()?))
}

/// Decode an uncompressed 24- or 32-bit BMP (bottom-up or top-down) no
/// side of which exceeds `max_side`.
///
/// Returns `(width, height, pixels)` in top-down row order. 32-bit files
/// whose alpha bytes are all zero (common for writers that ignore alpha)
/// are treated as fully opaque.
pub fn decode_bmp(data: &[u8], max_side: u32) -> Result<(u32, u32, Vec<Color>), String> {
    let bad = || "not a supported BMP file".to_string();
    if data.get(0..2) != Some(b"BM") {
        return Err(bad());
    }
    let pixel_off = u32_at(data, 10).ok_or_else(bad)? as usize;
    let width = u32_at(data, 18).ok_or_else(bad)? as i32;
    let height = u32_at(data, 22).ok_or_else(bad)? as i32;
    let bpp = u16_at(data, 28).ok_or_else(bad)?;
    let compression = u32_at(data, 30).ok_or_else(bad)?;
    // BI_RGB, or BI_BITFIELDS with the standard BGRA masks for 32 bpp.
    if !(bpp == 24 && compression == 0 || bpp == 32 && (compression == 0 || compression == 3)) {
        return Err(format!("unsupported BMP format ({bpp} bpp)"));
    }
    let top_down = height < 0;
    let (w, h) = (width.unsigned_abs(), height.unsigned_abs());
    if w == 0 || h == 0 {
        return Err(bad());
    }
    if w > max_side || h > max_side {
        return Err(format!(
            "image {w}x{h} is larger than {max_side}x{max_side}"
        ));
    }
    let bytes_pp = (bpp / 8) as usize;
    let truncated = || "BMP file is truncated".to_string();
    // Checked: the sizes come straight from the file and could overflow a
    // 32-bit usize (WASM). Nothing is allocated before the data is known
    // to be there.
    let stride = (w as usize)
        .checked_mul(bytes_pp)
        .and_then(|n| n.checked_next_multiple_of(4))
        .ok_or_else(truncated)?;
    let needed = stride
        .checked_mul(h as usize)
        .and_then(|n| n.checked_add(pixel_off))
        .ok_or_else(truncated)?;
    if data.len() < needed {
        return Err(truncated());
    }
    let mut pixels = Vec::with_capacity(w as usize * h as usize);
    let mut any_alpha = false;
    for row in 0..h as usize {
        let src_row = if top_down { row } else { h as usize - 1 - row };
        let base = pixel_off + src_row * stride;
        for p in data[base..base + w as usize * bytes_pp].chunks_exact(bytes_pp) {
            let a = if bytes_pp == 4 { p[3] } else { 255 };
            any_alpha |= a != 0;
            pixels.push(Color::rgba(p[2], p[1], p[0], a));
        }
    }
    if !any_alpha {
        for c in &mut pixels {
            c.a = 255;
        }
    }
    Ok((w, h, pixels))
}
