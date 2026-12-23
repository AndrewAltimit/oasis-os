//! Minimal image decode for the Photo Viewer.
//!
//! Handles PNG, JPEG (turned the way its EXIF orientation says) and
//! uncompressed BMP, which is what Paint saves. Larger images are
//! downscaled at decode time so a 10-megapixel phone photo doesn't blow a
//! 4 MB pixel budget on an embedded target. The other formats (GIF/WebP)
//! fall through to text metadata like before.

/// Decoded RGBA pixel buffer, pre-scaled to fit inside a budget.
#[derive(Debug, Clone)]
pub struct DecodedImage {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
    /// Size of the picture in the file, turned the same way, before any
    /// downscaling.
    pub source_size: (u32, u32),
}

/// Maximum dimension (width or height) we keep in memory. Anything
/// larger is downscaled after decode.
pub const MAX_DIMENSION: u32 = 1024;

/// Largest source image (in pixels) we agree to decode at all: the full
/// frame is decoded before downscaling, so a file claiming e.g.
/// 65535x65535 would otherwise ask for gigabytes (an allocation failure
/// aborts, which no `catch_unwind` can stop). 40 MP covers phone photos.
pub const MAX_SOURCE_PIXELS: u64 = 40_000_000;

/// Whether a `w` x `h` source passes [`MAX_SOURCE_PIXELS`] (and isn't
/// empty).
fn source_size_ok(w: u32, h: u32) -> bool {
    w > 0 && h > 0 && u64::from(w) * u64::from(h) <= MAX_SOURCE_PIXELS
}

/// RGBA byte length of a `w` x `h` image.
fn rgba_len(w: u32, h: u32) -> usize {
    (w as usize) * (h as usize) * 4
}

/// Decode a PNG, JPEG or BMP from bytes, returning `None` for unsupported
/// formats or corrupt data. The `catch_unwind` is a second net: release and
/// WASM builds abort on a panic, so the decoders must not (see the test
/// `damaged_images_are_refused_without_a_panic`).
pub fn decode(data: &[u8]) -> Option<DecodedImage> {
    let decoded = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        if data.len() >= 8 && &data[..8] == b"\x89PNG\r\n\x1a\n" {
            decode_png(data)
        } else if data.len() >= 3 && data[..3] == [0xFF, 0xD8, 0xFF] {
            decode_jpeg(data)
        } else if data.starts_with(b"BM") {
            decode_bmp(data)
        } else {
            None
        }
    }))
    .ok()
    .flatten()?;
    if decoded.rgba.len() != rgba_len(decoded.width, decoded.height) {
        return None;
    }

    Some(oriented(
        fit_within(decoded, MAX_DIMENSION),
        exif_orientation(data).unwrap_or(1),
    ))
}

fn decode_bmp(data: &[u8]) -> Option<DecodedImage> {
    // The pixels must be in the file, so its size bounds the allocation.
    let (w, h, pixels) = oasis_app_core::bmp::decode_bmp(data, u32::from(u16::MAX)).ok()?;
    if !source_size_ok(w, h) {
        return None;
    }
    let rgba = pixels.iter().flat_map(|c| [c.r, c.g, c.b, c.a]).collect();
    Some(DecodedImage {
        width: w,
        height: h,
        rgba,
        source_size: (w, h),
    })
}

/// The EXIF orientation tag (1-8) of a JPEG, if it has one: how to turn
/// the stored pixels to see the picture upright.
fn exif_orientation(data: &[u8]) -> Option<u16> {
    // Walk the marker segments up to the APP1 / Exif one.
    let mut at = 2;
    let tiff = loop {
        let header = data.get(at..at + 4)?;
        if data[..2] != [0xFF, 0xD8] || header[0] != 0xFF || header[1] == 0xDA {
            return None;
        }
        let len = usize::from(u16::from_be_bytes([header[2], header[3]]));
        let body = data.get(at + 4..at + 2 + len.max(2))?;
        if let Some(tiff) = body.strip_prefix(b"Exif\0\0")
            && header[1] == 0xE1
        {
            break tiff;
        }
        at += 2 + len.max(2);
    };
    let little = match tiff.get(..4)? {
        b"II*\0" => true,
        b"MM\0*" => false,
        _ => return None,
    };
    let u16_at = |off: usize| {
        let b: [u8; 2] = tiff.get(off..off.checked_add(2)?)?.try_into().ok()?;
        Some(if little {
            u16::from_le_bytes(b)
        } else {
            u16::from_be_bytes(b)
        })
    };
    let ifd: [u8; 4] = tiff.get(4..8)?.try_into().ok()?;
    let ifd = if little {
        u32::from_le_bytes(ifd)
    } else {
        u32::from_be_bytes(ifd)
    } as usize;
    let entries = ifd.checked_add(2)?;
    (0..usize::from(u16_at(ifd)?))
        .map_while(|i| entries.checked_add(i * 12))
        .find(|&entry| u16_at(entry) == Some(0x0112))
        .and_then(|entry| u16_at(entry.checked_add(8)?))
        .filter(|o| (1..=8).contains(o))
}

/// `img` turned upright from EXIF orientation `orientation`.
fn oriented(img: DecodedImage, orientation: u16) -> DecodedImage {
    let (mirrored, quarter_turns) = match orientation {
        2 => (true, 0),
        3 => (false, 2),
        4 => (true, 2),
        5 => (true, 3),
        6 => (false, 1),
        7 => (true, 1),
        8 => (false, 3),
        _ => (false, 0),
    };
    let mut img = img;
    if mirrored {
        for row in img.rgba.chunks_exact_mut(img.width as usize * 4) {
            row.as_chunks_mut::<4>().0.reverse();
        }
    }
    for _ in 0..quarter_turns {
        img = rotate_cw(&img);
    }
    img
}

/// Whether the palette, if there is one, is whole colors: the `png` crate
/// panics on any other when it expands the first row.
fn palette_ok(info: &png::Info) -> bool {
    let len = info.palette.as_ref().map_or(0, |p| p.len());
    len.is_multiple_of(3) && len <= 256 * 3
}

fn decode_png(data: &[u8]) -> Option<DecodedImage> {
    let mut decoder = png::Decoder::new(data);
    // EXPAND: promote palettes and sub-byte grayscale to 8-bit channels.
    // STRIP_16: downsample 16-bit channels to 8-bit so the match arms
    // below can assume 1 byte per channel.
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut reader = decoder.read_info().ok()?;
    let info = reader.info();
    let (w, h) = (info.width, info.height);
    // Checked before `output_buffer_size()` is allocated.
    if !source_size_ok(w, h) || !palette_ok(info) {
        return None;
    }
    // Use the post-transformation color type so palette-indexed PNGs
    // (expanded to RGB/RGBA by EXPAND) match the correct arm below.
    let (color, _) = reader.output_color_type();
    let mut buf = vec![0u8; reader.output_buffer_size()];
    reader.next_frame(&mut buf).ok()?;

    let rgba = match color {
        png::ColorType::Rgba => buf,
        png::ColorType::Rgb => {
            let mut out = Vec::with_capacity(rgba_len(w, h));
            for px in buf.as_chunks::<3>().0.iter() {
                out.extend_from_slice(&[px[0], px[1], px[2], 255]);
            }
            out
        },
        png::ColorType::Grayscale => {
            let mut out = Vec::with_capacity(rgba_len(w, h));
            for &v in &buf {
                out.extend_from_slice(&[v, v, v, 255]);
            }
            out
        },
        png::ColorType::GrayscaleAlpha => {
            let mut out = Vec::with_capacity(rgba_len(w, h));
            for px in buf.as_chunks::<2>().0.iter() {
                out.extend_from_slice(&[px[0], px[0], px[0], px[1]]);
            }
            out
        },
        // Palette would have been expanded to RGB/RGBA by
        // Transformations::EXPAND; bail for anything else.
        _ => return None,
    };
    Some(DecodedImage {
        width: w,
        height: h,
        rgba,
        source_size: (w, h),
    })
}

fn decode_jpeg(data: &[u8]) -> Option<DecodedImage> {
    let mut dec = jpeg_decoder::Decoder::new(data);
    // Read the header first and refuse oversized frames before the
    // decoder allocates its buffers; the buffer cap backs that up.
    dec.read_info().ok()?;
    let info = dec.info()?;
    let (w, h) = (u32::from(info.width), u32::from(info.height));
    if !source_size_ok(w, h) {
        return None;
    }
    dec.set_max_decoding_buffer_size(MAX_SOURCE_PIXELS as usize * 3);
    let pixels = dec.decode().ok()?;
    let rgba = match info.pixel_format {
        jpeg_decoder::PixelFormat::RGB24 => {
            let mut out = Vec::with_capacity(rgba_len(w, h));
            for px in pixels.as_chunks::<3>().0.iter() {
                out.extend_from_slice(&[px[0], px[1], px[2], 255]);
            }
            out
        },
        jpeg_decoder::PixelFormat::L8 => {
            let mut out = Vec::with_capacity(rgba_len(w, h));
            for &v in &pixels {
                out.extend_from_slice(&[v, v, v, 255]);
            }
            out
        },
        // Progressive CMYK, L16, RGB48 — rare; fall through.
        _ => return None,
    };
    Some(DecodedImage {
        width: w,
        height: h,
        rgba,
        source_size: (w, h),
    })
}

/// Rotate `img` 90 degrees clockwise (width and height swap).
pub fn rotate_cw(img: &DecodedImage) -> DecodedImage {
    let (w, h) = (img.width as usize, img.height as usize);
    let mut out = vec![0u8; img.rgba.len()];
    for y in 0..h {
        for x in 0..w {
            // Source (x, y) lands at (h - 1 - y, x) in the h-wide output.
            let src = (y * w + x) * 4;
            let dst = (x * h + (h - 1 - y)) * 4;
            out[dst..dst + 4].copy_from_slice(&img.rgba[src..src + 4]);
        }
    }
    DecodedImage {
        width: img.height,
        height: img.width,
        rgba: out,
        source_size: (img.source_size.1, img.source_size.0),
    }
}

/// Downscale so neither dimension exceeds `max`, averaging the source
/// pixels behind each result (picking one of them made fine detail in
/// large photos break up).
fn fit_within(img: DecodedImage, max: u32) -> DecodedImage {
    let (w, h) = (img.width, img.height);
    if w <= max && h <= max {
        return img;
    }
    let scale = (max as f32 / w.max(h) as f32).min(1.0);
    let nw = ((w as f32 * scale) as u32).max(1);
    let nh = ((h as f32 * scale) as u32).max(1);
    // Source span behind result pixel `i` of `n`, never empty.
    let span = |i: u32, n: u32, size: u32| {
        let edge = |i: u32| (u64::from(i) * u64::from(size) / u64::from(n)) as usize;
        edge(i)..edge(i + 1).max(edge(i) + 1)
    };
    let mut out = Vec::with_capacity(rgba_len(nw, nh));
    for y in 0..nh {
        let rows = span(y, nh, h);
        for x in 0..nw {
            let cols = span(x, nw, w);
            // Colour weighted by alpha, so transparent pixels don't tint.
            let (mut rgb, mut alpha, mut count) = ([0u64; 3], 0u64, 0u64);
            for sy in rows.clone() {
                let row = sy * w as usize * 4;
                let px = &img.rgba[row + cols.start * 4..row + cols.end * 4];
                for p in px.as_chunks::<4>().0 {
                    let a = u64::from(p[3]);
                    for (sum, &v) in rgb.iter_mut().zip(p) {
                        *sum += u64::from(v) * a;
                    }
                    alpha += a;
                    count += 1;
                }
            }
            let color = rgb.map(|sum| sum.checked_div(alpha).unwrap_or(0) as u8);
            out.extend_from_slice(&color);
            out.push((alpha / count) as u8);
        }
    }
    DecodedImage {
        width: nw,
        height: nh,
        rgba: out,
        source_size: img.source_size,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tiny_png() -> Vec<u8> {
        // 2x2 RGB PNG generated via png crate.
        let mut buf = Vec::new();
        {
            let mut enc = png::Encoder::new(&mut buf, 2, 2);
            enc.set_color(png::ColorType::Rgb);
            enc.set_depth(png::BitDepth::Eight);
            let mut writer = enc.write_header().unwrap();
            writer
                .write_image_data(&[255, 0, 0, 0, 255, 0, 0, 0, 255, 128, 128, 128])
                .unwrap();
        }
        buf
    }

    /// A PNG whose IHDR claims `w` x `h` (no image data needed: the size
    /// check runs right after the header).
    fn png_header_only(w: u32, h: u32) -> Vec<u8> {
        let mut buf = Vec::new();
        {
            let mut enc = png::Encoder::new(&mut buf, w, h);
            enc.set_color(png::ColorType::Rgba);
            enc.set_depth(png::BitDepth::Eight);
            let _writer = enc.write_header().unwrap();
        }
        buf
    }

    #[test]
    fn rotate_cw_moves_pixels_and_swaps_dims() {
        // 2x1: red, green -> 1x2: red on top, green below.
        let img = DecodedImage {
            width: 2,
            height: 1,
            rgba: vec![255, 0, 0, 255, 0, 255, 0, 255],
            source_size: (2, 1),
        };
        let r = rotate_cw(&img);
        assert_eq!((r.width, r.height), (1, 2));
        assert_eq!(r.rgba, vec![255, 0, 0, 255, 0, 255, 0, 255]);
        // Four turns are the identity.
        let sq = DecodedImage {
            width: 2,
            height: 2,
            rgba: (0..16).collect(),
            source_size: (2, 2),
        };
        let back = rotate_cw(&rotate_cw(&rotate_cw(&rotate_cw(&sq))));
        assert_eq!(back.rgba, sq.rgba);
        assert_ne!(rotate_cw(&sq).rgba, sq.rgba);
    }

    #[test]
    fn oversized_png_is_rejected_before_allocating() {
        assert!(decode(&png_header_only(65_535, 65_535)).is_none());
        assert!(!source_size_ok(10_000, 10_000));
        assert!(source_size_ok(4000, 3000));
        assert!(!source_size_ok(0, 10));
    }

    #[test]
    fn oversized_jpeg_header_is_rejected() {
        // SOI + SOF0 claiming 65000x65000, 3 components; no scan data.
        let mut jpg = vec![0xFF, 0xD8];
        jpg.extend_from_slice(&[0xFF, 0xC0, 0x00, 0x11, 0x08]);
        jpg.extend_from_slice(&65_000u16.to_be_bytes());
        jpg.extend_from_slice(&65_000u16.to_be_bytes());
        jpg.extend_from_slice(&[0x03, 1, 0x11, 0, 2, 0x11, 0, 3, 0x11, 0]);
        jpg.extend_from_slice(&[0xFF, 0xD9]);
        assert!(decode(&jpg).is_none());
    }

    #[test]
    fn decode_png_rgb() {
        let png = tiny_png();
        let img = decode(&png).expect("png decode");
        assert_eq!(img.width, 2);
        assert_eq!(img.height, 2);
        assert_eq!(img.rgba.len(), 16);
        // First pixel is red with opaque alpha.
        assert_eq!(&img.rgba[..4], &[255, 0, 0, 255]);
    }

    #[test]
    fn decode_png_palette() {
        // Palette-indexed PNG. EXPAND converts it to RGB; the decoder
        // must use the post-transformation color type to match the buffer.
        let mut buf = Vec::new();
        {
            let mut enc = png::Encoder::new(&mut buf, 2, 2);
            enc.set_color(png::ColorType::Indexed);
            enc.set_depth(png::BitDepth::Eight);
            enc.set_palette(vec![255, 0, 0, 0, 255, 0, 0, 0, 255, 128, 128, 128]);
            let mut writer = enc.write_header().expect("png header");
            writer
                .write_image_data(&[0, 1, 2, 3])
                .expect("palette png data");
        }
        let img = decode(&buf).expect("palette png decode");
        assert_eq!(img.width, 2);
        assert_eq!(img.height, 2);
        assert_eq!(img.rgba.len(), 16);
        assert_eq!(&img.rgba[..4], &[255, 0, 0, 255]);
    }

    #[test]
    fn decode_unsupported_returns_none() {
        assert!(decode(b"not an image").is_none());
    }

    #[test]
    fn decode_empty_returns_none() {
        assert!(decode(&[]).is_none());
    }

    #[test]
    fn fit_within_preserves_small() {
        let img = DecodedImage {
            width: 10,
            height: 10,
            rgba: vec![0; 400],
            source_size: (10, 10),
        };
        let out = fit_within(img, 100);
        assert_eq!(out.width, 10);
        assert_eq!(out.height, 10);
    }

    #[test]
    fn fit_within_scales_large() {
        let img = DecodedImage {
            width: 2000,
            height: 1000,
            rgba: vec![0; 2000 * 1000 * 4],
            source_size: (2000, 1000),
        };
        let out = fit_within(img, 1024);
        assert_eq!(out.width, 1024);
        assert_eq!(out.height, 512);
    }

    /// A `w` x `h` image whose red channel numbers the pixels.
    fn numbered(w: u32, h: u32) -> DecodedImage {
        DecodedImage {
            width: w,
            height: h,
            rgba: (0..(w * h) as u8).flat_map(|i| [i, 0, 0, 255]).collect(),
            source_size: (w, h),
        }
    }

    #[test]
    fn exif_orientations_turn_the_picture_upright() {
        // Stored 3x2: 0 1 2 / 3 4 5.
        let expected: [(u16, u32, [u8; 6]); 8] = [
            (1, 3, [0, 1, 2, 3, 4, 5]),
            (2, 3, [2, 1, 0, 5, 4, 3]),
            (3, 3, [5, 4, 3, 2, 1, 0]),
            (4, 3, [3, 4, 5, 0, 1, 2]),
            (5, 2, [0, 3, 1, 4, 2, 5]),
            (6, 2, [3, 0, 4, 1, 5, 2]),
            (7, 2, [5, 2, 4, 1, 3, 0]),
            (8, 2, [2, 5, 1, 4, 0, 3]),
        ];
        for (orientation, width, pixels) in expected {
            let img = oriented(numbered(3, 2), orientation);
            assert_eq!(img.width, width, "{orientation}");
            assert_eq!(img.source_size.0, width, "{orientation}");
            let reds: Vec<u8> = img.rgba.iter().step_by(4).copied().collect();
            assert_eq!(reds, pixels, "{orientation}");
        }
    }

    /// SOI + a JFIF APP0 + an Exif APP1 with one orientation entry.
    fn jpeg_with_orientation(little: bool, value: u16) -> Vec<u8> {
        let n16 = |v: u16| {
            if little {
                v.to_le_bytes()
            } else {
                v.to_be_bytes()
            }
        };
        let n32 = |v: u32| {
            if little {
                v.to_le_bytes()
            } else {
                v.to_be_bytes()
            }
        };
        let mut tiff = if little {
            b"II*\0".to_vec()
        } else {
            b"MM\0*".to_vec()
        };
        tiff.extend(n32(8));
        tiff.extend(n16(1));
        tiff.extend(n16(0x0112));
        tiff.extend(n16(3));
        tiff.extend(n32(1));
        tiff.extend(n16(value));
        tiff.extend([0, 0]);
        let mut out = vec![0xFF, 0xD8, 0xFF, 0xE0, 0, 4, 1, 2];
        out.extend([0xFF, 0xE1]);
        out.extend((tiff.len() as u16 + 8).to_be_bytes());
        out.extend(b"Exif\0\0");
        out.extend(tiff);
        out
    }

    #[test]
    fn exif_orientation_is_read_in_both_byte_orders() {
        for little in [true, false] {
            let jpg = jpeg_with_orientation(little, 6);
            assert_eq!(exif_orientation(&jpg), Some(6));
            // Cut anywhere it is just absent.
            for end in 0..jpg.len() - 2 {
                assert_eq!(exif_orientation(&jpg[..end]), None, "{end}");
            }
        }
        assert_eq!(exif_orientation(&jpeg_with_orientation(true, 9)), None);
        assert_eq!(exif_orientation(&tiny_png()), None);
    }

    #[test]
    fn decode_24_bit_bmp() {
        let mut bmp = vec![0u8; 54];
        bmp[..2].copy_from_slice(b"BM");
        bmp[10] = 54;
        bmp[18] = 1;
        bmp[22] = 2;
        bmp[28] = 24;
        // Bottom row first, BGR, padded to 4 bytes.
        bmp.extend([255, 0, 0, 0, 0, 0, 255, 0]);
        let img = decode(&bmp).expect("bmp");
        assert_eq!((img.width, img.height), (1, 2));
        assert_eq!(img.rgba, [255, 0, 0, 255, 0, 0, 255, 255]);
    }

    #[test]
    fn downscaling_averages() {
        // Alternating black and white columns become grey, not one or the
        // other.
        let img = DecodedImage {
            width: 2000,
            height: 2,
            rgba: (0..4000)
                .flat_map(|i| if i % 2 == 0 { [0, 0, 0, 255] } else { [255; 4] })
                .collect(),
            source_size: (2000, 2),
        };
        let out = fit_within(img, 1000);
        assert!(out.rgba.chunks(4).all(|p| p == [127, 127, 127, 255]));
        assert_eq!(out.source_size, (2000, 2));
    }

    /// Make the checksums of a PNG good again: nearly every change to one
    /// would stop there.
    fn restore_checksums(out: &mut [u8]) {
        let mut at = 8;
        while out.starts_with(b"\x89PNG") && at + 12 <= out.len() {
            let len = [out[at], out[at + 1], out[at + 2], out[at + 3]];
            let end = (at + 8).saturating_add(u32::from_be_bytes(len) as usize);
            if end > out.len() - 4 {
                break;
            }
            let crc = out[at + 4..end].iter().fold(!0u32, |crc, b| {
                (0..8).fold(crc ^ u32::from(*b), |c, _| {
                    (c >> 1) ^ (0xEDB8_8320 & (c & 1).wrapping_neg())
                })
            });
            out[end..end + 4].copy_from_slice(&(!crc).to_be_bytes());
            at = end + 4;
        }
    }

    /// `data` with up to four bytes changed, or cut short.
    fn damaged(data: &[u8], seed: &mut u32) -> Vec<u8> {
        let mut next = |n: usize| {
            *seed ^= *seed << 13;
            *seed ^= *seed >> 17;
            *seed ^= *seed << 5;
            *seed as usize % n
        };
        let mut out = data.to_vec();
        for _ in 0..=next(4) {
            let at = next(out.len());
            out[at] = [0, 0xFF, 0x7F, next(256) as u8][next(4)];
        }
        if next(8) == 0 {
            out.truncate(next(data.len()));
        }
        restore_checksums(&mut out);
        out
    }

    /// Release and WASM builds abort on a panic, so `catch_unwind` protects
    /// neither: the decoders themselves have to refuse damaged files.
    #[test]
    fn damaged_images_are_refused_without_a_panic() {
        let rounds = std::env::var("OASIS_FUZZ_ROUNDS")
            .ok()
            .and_then(|n| n.parse().ok())
            .unwrap_or(400);
        macro_rules! fixture {
            ($name:literal) => {
                include_bytes!(concat!("../../oasis-browser/tests/fixtures/images/", $name))
                    .as_slice()
            };
        }
        type Decode = fn(&[u8]) -> Option<DecodedImage>;
        let files: [(&[u8], Decode); 5] = [
            (fixture!("small.jpg"), decode_jpeg),
            (fixture!("small_progressive.jpg"), decode_jpeg),
            (fixture!("small_gray.jpg"), decode_jpeg),
            (fixture!("small_palette.png"), decode_png),
            (fixture!("small_rgba.png"), decode_png),
        ];
        for (file, (data, decode)) in files.into_iter().enumerate() {
            assert!(decode(data).is_some());
            let mut seed = 0x9E37_79B9;
            for round in 0..rounds {
                let damaged = damaged(data, &mut seed);
                let run = std::panic::AssertUnwindSafe(|| decode(&damaged).is_some());
                assert!(
                    std::panic::catch_unwind(run).is_ok(),
                    "file {file}, round {round}: the decoder panicked"
                );
            }
        }
    }

    /// Found by the test above: a palette cut within a color.
    #[test]
    fn png_with_a_broken_palette_is_refused() {
        let good = include_bytes!("../../oasis-browser/tests/fixtures/images/small_palette.png");
        let at = good.windows(4).position(|w| w == b"PLTE").unwrap();
        let len = usize::from(good[at - 1]);
        for cut in [1, 2] {
            let mut png = good.to_vec();
            png[at - 1] -= cut as u8;
            png.drain(at + 4 + len - cut..at + 4 + len);
            restore_checksums(&mut png);
            assert!(decode_png(&png).is_none());
        }
    }
}
