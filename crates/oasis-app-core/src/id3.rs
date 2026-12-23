//! ID3 tag reader (title / artist / album) behind [`crate::audio_tags`].
//!
//! Handles v2.3 (plain big-endian frame sizes) and v2.4 (syncsafe frame
//! sizes) tags, unsynchronisation, the frame flags and the four ID3 text
//! encodings, plus the fixed ID3v1 block at the end of a file. v2.2 (3-byte
//! frame ids) and anything malformed yield no tags. All size arithmetic is
//! checked, so hostile sizes can't wrap `usize` on 32-bit targets.

use std::borrow::Cow;

use crate::audio_tags::{AudioTags, clean};

/// Most bytes of a text frame decoded.
const MAX_TEXT_BYTES: usize = 4096;
/// Largest picture read.
const MAX_PICTURE_BYTES: usize = 16 << 20;

/// Length of the ID3v2 tag at the start of `data` (header included), or
/// 0 when `data` has no tag. Where the audio frames start.
pub fn tag_len(data: &[u8]) -> usize {
    if data.len() < 10 || &data[..3] != b"ID3" {
        return 0;
    }
    // v2.4 flag 0x10: a 10-byte footer follows the tag body.
    let footer = if data[3] == 4 && data[5] & 0x10 != 0 {
        10
    } else {
        0
    };
    10 + body_len(data) + footer
}

/// Size of the tag body (frames, padding and any extended header): the
/// header's syncsafe size field, which excludes the header and footer.
fn body_len(data: &[u8]) -> usize {
    syncsafe([data[6], data[7], data[8], data[9]])
}

/// Bytes of the extended header at the start of `body` (flag 0x40), or 0.
/// Its size field counts itself in v2.4 (syncsafe) but not in v2.3.
fn ext_header_len(major: u8, flags: u8, body: &[u8]) -> usize {
    if flags & 0x40 == 0 || body.len() < 4 {
        return 0;
    }
    let b = [body[0], body[1], body[2], body[3]];
    if major == 4 {
        syncsafe(b)
    } else {
        (u32::from_be_bytes(b) as usize).saturating_add(4)
    }
}

/// Undo unsynchronisation: every `FF 00` stands for `FF`.
fn resync(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(data.len());
    let mut after_ff = false;
    for &b in data {
        if !(after_ff && b == 0) {
            out.push(b);
        }
        after_ff = b == 0xFF;
    }
    out
}

/// Whether a frame, the padding or the end of `tag` can be at `pos`.
fn frame_can_start(tag: &[u8], pos: usize) -> bool {
    match tag.get(pos..) {
        None => false,
        Some([] | [0, ..]) => true,
        Some(rest) => rest.get(..4).is_some_and(|id| {
            id.iter()
                .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
        }),
    }
}

/// Size field of the frame whose body starts at `body`.
fn frame_size(major: u8, bytes: [u8; 4], tag: &[u8], body: usize) -> usize {
    let plain = u32::from_be_bytes(bytes) as usize;
    if major != 4 {
        return plain;
    }
    // Some writers put plain sizes into v2.4 tags. They only differ from
    // 128 up; believe the reading that leads to another frame.
    let safe = syncsafe(bytes);
    let leads_on = |size: usize| {
        body.checked_add(size)
            .is_some_and(|p| frame_can_start(tag, p))
    };
    if leads_on(plain) && !leads_on(safe) {
        plain
    } else {
        safe
    }
}

/// The first `max` bytes of a frame's body with its format flags undone, or
/// `None` for compressed and encrypted frames.
fn frame_body(
    major: u8,
    flags: u8,
    all_unsync: bool,
    mut body: &[u8],
    max: usize,
) -> Option<Cow<'_, [u8]>> {
    let (opaque, grouped, unsync, has_length) = if major == 4 {
        (
            0x0C,
            0x40,
            flags & 0x02 != 0 || all_unsync,
            flags & 0x01 != 0,
        )
    } else {
        (0xC0, 0x20, false, false)
    };
    if flags & opaque != 0 {
        return None;
    }
    if flags & grouped != 0 {
        body = body.get(1..)?;
    }
    if has_length {
        body = body.get(4..)?;
    }
    let body = &body[..body.len().min(max)];
    Some(if unsync {
        resync(body).into()
    } else {
        body.into()
    })
}

/// Hand every frame of the ID3v2 tag at the start of `data` to `visit`: its
/// id and a function that reads up to so many bytes of its body. Stops when
/// `visit` returns `false`.
fn for_each_frame(
    data: &[u8],
    mut visit: impl FnMut(&[u8], &dyn Fn(usize) -> Option<Vec<u8>>) -> bool,
) {
    if data.len() < 10 || &data[..3] != b"ID3" {
        return;
    }
    let (major, flags) = (data[3], data[5]);
    if major != 3 && major != 4 {
        return;
    }
    let body = &data[10..(10 + body_len(data)).min(data.len())];
    // v2.3 unsynchronises the tag as a whole, v2.4 each frame.
    let unsync = flags & 0x80 != 0;
    let body: Cow<'_, [u8]> = if unsync && major == 3 {
        resync(body).into()
    } else {
        body.into()
    };
    let tag = body
        .get(ext_header_len(major, flags, &body)..)
        .unwrap_or(&[]);
    let mut i = 0;
    while i + 10 <= tag.len() {
        let id = &tag[i..i + 4];
        if id[0] == 0 {
            break; // padding
        }
        let size_bytes = [tag[i + 4], tag[i + 5], tag[i + 6], tag[i + 7]];
        let body_start = i + 10;
        let size = frame_size(major, size_bytes, tag, body_start);
        let Some(body_end) = body_start.checked_add(size).filter(|&e| e <= tag.len()) else {
            break;
        };
        let read = |max: usize| {
            let frame = &tag[body_start..body_end];
            frame_body(major, tag[i + 9], unsync, frame, max).map(Cow::into_owned)
        };
        if !visit(id, &read) {
            break;
        }
        i = body_end;
    }
}

/// Read the title / artist / album frames of the ID3v2 tag at the start of
/// `data`.
pub fn read(data: &[u8]) -> AudioTags {
    let mut tags = AudioTags::default();
    let major = data.get(3).copied().unwrap_or(0);
    for_each_frame(data, |id, body| {
        let slot = match id {
            b"TIT2" => Some(&mut tags.title),
            b"TPE1" => Some(&mut tags.artist),
            b"TALB" => Some(&mut tags.album),
            _ => None,
        };
        if let Some(slot) = slot
            && slot.is_none()
        {
            *slot = body(MAX_TEXT_BYTES).and_then(|text| decode_text(major, &text));
        }
        tags.title.is_none() || tags.artist.is_none() || tags.album.is_none()
    });
    tags
}

/// The picture file (JPEG, PNG, ...) attached to the ID3v2 tag at the start
/// of `data`: the front cover, else the first one.
pub fn read_picture(data: &[u8]) -> Option<Vec<u8>> {
    const FRONT_COVER: u8 = 3;
    let mut found = None;
    for_each_frame(data, |id, body| {
        if id != b"APIC" {
            return true;
        }
        let Some((kind, picture)) = body(MAX_PICTURE_BYTES).as_deref().and_then(split_picture)
        else {
            return true;
        };
        if found.is_none() || kind == FRONT_COVER {
            found = Some(picture);
        }
        kind != FRONT_COVER
    });
    found
}

/// The picture type and data of an `APIC` body: text encoding, NUL-ended
/// MIME type, type, NUL-ended description, data.
fn split_picture(body: &[u8]) -> Option<(u8, Vec<u8>)> {
    let (&encoding, rest) = body.split_first()?;
    let mime_end = rest.iter().position(|&b| b == 0)?;
    let (&kind, rest) = rest.get(mime_end + 1..)?.split_first()?;
    let data_at = if matches!(encoding, 1 | 2) {
        // UTF-16 ends with a whole NUL unit.
        let units = rest.as_chunks::<2>().0;
        units.iter().position(|unit| *unit == [0, 0])? * 2 + 2
    } else {
        rest.iter().position(|&b| b == 0)? + 1
    };
    let picture = rest.get(data_at..).filter(|p| !p.is_empty())?;
    Some((kind, picture.to_vec()))
}

/// Read the ID3v1 block: the last 128 bytes, `TAG` and fixed 30-byte
/// Latin-1 fields.
pub fn read_v1(data: &[u8]) -> AudioTags {
    let block = data.len().checked_sub(128).map(|at| &data[at..]);
    let Some(block) = block.filter(|b| b.starts_with(b"TAG")) else {
        return AudioTags::default();
    };
    let field = |at: usize| {
        let text = block[at..at + 30].iter().map(|&b| char::from(b));
        clean(&text.take_while(|c| *c != '\0').collect::<String>())
    };
    AudioTags {
        title: field(3),
        artist: field(33),
        album: field(63),
    }
}

/// Decode a text frame body (encoding byte + text); `None` when empty.
fn decode_text(major: u8, body: &[u8]) -> Option<String> {
    let (&encoding, text) = body.split_first()?;
    let s = match encoding {
        // ISO-8859-1: every byte is the code point.
        0 => text.iter().map(|&b| char::from(b)).collect(),
        // UTF-16 with BOM (1) / UTF-16BE without BOM (2).
        1 | 2 => {
            let (big_endian, text) = match text {
                [0xFE, 0xFF, rest @ ..] => (true, rest),
                [0xFF, 0xFE, rest @ ..] => (false, rest),
                _ => (encoding == 2, text),
            };
            let units = text.as_chunks::<2>().0.iter().map(|c| {
                if big_endian {
                    u16::from_be_bytes([c[0], c[1]])
                } else {
                    u16::from_le_bytes([c[0], c[1]])
                }
            });
            char::decode_utf16(units)
                .map(|r| r.unwrap_or(char::REPLACEMENT_CHARACTER))
                .collect()
        },
        // UTF-8.
        3 => String::from_utf8_lossy(text).into_owned(),
        _ => return None,
    };
    // NUL separates the values of a v2.4 frame; in v2.3 the text ends there.
    let mut values = s.split('\0').filter_map(clean);
    if major == 4 {
        clean(&values.collect::<Vec<_>>().join(" / "))
    } else {
        values.next()
    }
}

/// Decode a 4-byte syncsafe integer (7 bits per byte).
fn syncsafe(b: [u8; 4]) -> usize {
    ((b[0] as usize & 0x7F) << 21)
        | ((b[1] as usize & 0x7F) << 14)
        | ((b[2] as usize & 0x7F) << 7)
        | (b[3] as usize & 0x7F)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A tag with the given frames (`(id, encoding, text bytes)`).
    fn tag(major: u8, frames: &[(&[u8; 4], u8, &[u8])]) -> Vec<u8> {
        let mut body = Vec::new();
        for (id, enc, text) in frames {
            let size = (text.len() + 1) as u32;
            body.extend_from_slice(*id);
            if major == 4 {
                body.extend_from_slice(&[
                    ((size >> 21) & 0x7F) as u8,
                    ((size >> 14) & 0x7F) as u8,
                    ((size >> 7) & 0x7F) as u8,
                    (size & 0x7F) as u8,
                ]);
            } else {
                body.extend_from_slice(&size.to_be_bytes());
            }
            body.extend_from_slice(&[0, 0, *enc]);
            body.extend_from_slice(text);
        }
        let n = body.len();
        let mut out = vec![b'I', b'D', b'3', major, 0, 0];
        out.extend_from_slice(&[
            ((n >> 21) & 0x7F) as u8,
            ((n >> 14) & 0x7F) as u8,
            ((n >> 7) & 0x7F) as u8,
            (n & 0x7F) as u8,
        ]);
        out.extend_from_slice(&body);
        out
    }

    #[test]
    fn reads_title_and_artist_v23_and_v24() {
        for major in [3, 4] {
            let data = tag(major, &[(b"TIT2", 3, b"Song"), (b"TPE1", 0, b"Band")]);
            let t = read(&data);
            assert_eq!(t.title.as_deref(), Some("Song"), "v2.{major}");
            assert_eq!(t.artist.as_deref(), Some("Band"), "v2.{major}");
        }
    }

    #[test]
    fn decodes_utf16_and_latin1() {
        let utf16le = [0xFF, 0xFE, b'H', 0, b'i', 0];
        let data = tag(3, &[(b"TIT2", 1, &utf16le), (b"TPE1", 0, &[0xE9])]);
        let t = read(&data);
        assert_eq!(t.title.as_deref(), Some("Hi"));
        assert_eq!(t.artist.as_deref(), Some("\u{e9}"));
    }

    #[test]
    fn rejects_huge_frame_size_and_unknown_versions() {
        let mut data = b"ID3\x03\x00\x00\x00\x00\x00\x14".to_vec();
        data.extend_from_slice(b"TIT2\xFF\xFF\xFF\xFF\x00\x00");
        data.extend_from_slice(&[0; 10]);
        assert_eq!(read(&data), AudioTags::default());
        let v22 = tag(2, &[(b"TIT2", 3, b"x")]);
        assert_eq!(read(&v22), AudioTags::default());
        assert_eq!(read(b"not a tag"), AudioTags::default());
    }

    #[test]
    fn tag_len_covers_header_and_body() {
        let data = tag(3, &[(b"TIT2", 3, b"abc")]);
        assert_eq!(tag_len(&data), data.len());
        assert_eq!(tag_len(b"\xFF\xFB\x90"), 0);
    }

    #[test]
    fn tag_len_includes_v24_footer() {
        let mut data = tag(4, &[(b"TIT2", 3, b"abc")]);
        let body_end = data.len();
        data[5] |= 0x10;
        data.extend_from_slice(b"3DI\x04\x00\x10\x00\x00\x00\x00");
        assert_eq!(tag_len(&data), body_end + 10);
        // The footer is not parsed as a frame.
        assert_eq!(read(&data).title.as_deref(), Some("abc"));
    }

    /// Tags come from user files: every truncation and every single-byte
    /// corruption of a valid tag must parse (to something) without
    /// panicking, and `tag_len` must never claim less than the header.
    #[test]
    fn truncated_and_corrupted_tags_never_panic() {
        let mut ext = tag(
            4,
            &[(b"TIT2", 1, &[0xFE, 0xFF, 0, b'A']), (b"TPE1", 2, b"\0B")],
        );
        ext[5] |= 0x50; // extended header + footer flags on a body without them
        for data in [
            tag(3, &[(b"TIT2", 3, b"Song"), (b"TPE1", 0, b"Band")]),
            tag(4, &[(b"TALB", 3, b"x"), (b"TIT2", 3, b"Song")]),
            ext,
        ] {
            for end in 0..=data.len() {
                let prefix = &data[..end];
                let _ = read(prefix);
                let len = tag_len(prefix);
                assert!(
                    len == 0 || len >= 10,
                    "tag_len {len} of a {end}-byte prefix"
                );
            }
            for at in 0..data.len() {
                for byte in [0x00, 0x7F, 0x80, 0xFF] {
                    let mut bad = data.clone();
                    bad[at] = byte;
                    let _ = read(&bad);
                    let _ = tag_len(&bad);
                }
            }
        }
    }

    #[test]
    fn odd_encodings_and_padding() {
        // Unknown encoding byte: no text. Odd UTF-16 byte counts drop the
        // trailing half unit; unpaired surrogates become U+FFFD.
        let data = tag(
            3,
            &[(b"TIT2", 9, b"nope"), (b"TPE1", 2, &[0, b'O', 0, b'K', 0])],
        );
        let t = read(&data);
        assert_eq!(t.title, None);
        assert_eq!(t.artist.as_deref(), Some("OK"));
        let data = tag(3, &[(b"TIT2", 1, &[0xFF, 0xFE, 0x00, 0xD8])]);
        assert_eq!(read(&data).title.as_deref(), Some("\u{FFFD}"));
        // Whitespace / NUL-only text is no title.
        let data = tag(3, &[(b"TIT2", 0, b" \0 ")]);
        assert_eq!(read(&data).title, None);
        // The first TIT2 wins over a later duplicate.
        let data = tag(3, &[(b"TIT2", 3, b"first"), (b"TIT2", 3, b"second")]);
        assert_eq!(read(&data).title.as_deref(), Some("first"));
    }

    #[test]
    fn skips_extended_header() {
        for major in [3u8, 4] {
            let plain = tag(major, &[(b"TIT2", 3, b"Song")]);
            // v2.3: 4-byte size excluding itself (6), then 6 bytes.
            // v2.4: syncsafe size including itself (6), then 2 bytes.
            let ext: &[u8] = if major == 4 {
                &[0, 0, 0, 6, 1, 0]
            } else {
                &[0, 0, 0, 6, 0, 0, 0, 0, 0, 0]
            };
            let mut data = plain[..10].to_vec();
            data[5] |= 0x40;
            let body_len = plain.len() - 10 + ext.len();
            data[6..10].copy_from_slice(&[0, 0, (body_len >> 7) as u8, (body_len & 0x7F) as u8]);
            data.extend_from_slice(ext);
            data.extend_from_slice(&plain[10..]);
            assert_eq!(read(&data).title.as_deref(), Some("Song"), "v2.{major}");
            assert_eq!(tag_len(&data), data.len(), "v2.{major}");
        }
    }

    #[test]
    fn reads_album_and_v24_value_lists() {
        for major in [3, 4] {
            let data = tag(major, &[(b"TALB", 0, b"Disc"), (b"TPE1", 3, b"One\0Two\0")]);
            let t = read(&data);
            assert_eq!(t.album.as_deref(), Some("Disc"));
            let artist = if major == 4 { "One / Two" } else { "One" };
            assert_eq!(t.artist.as_deref(), Some(artist));
        }
    }

    /// `tag` with the frame at `at` given `flags` and a body prefix.
    fn with_frame_flags(major: u8, flags: u8, body: &[u8]) -> Vec<u8> {
        let mut data = tag(major, &[(b"TIT2", body[0], &body[1..])]);
        data[19] = flags;
        data
    }

    #[test]
    fn frame_flags_are_undone() {
        // v2.4: group byte + data length + unsynchronised UTF-16.
        let body = [9, 0, 0, 0, 7, 1, 0xFF, 0x00, 0xFE, b'H', 0, b'i', 0];
        let data = with_frame_flags(4, 0x43, &body);
        assert_eq!(read(&data).title.as_deref(), Some("Hi"));
        // v2.3: group byte.
        let data = with_frame_flags(3, 0x20, &[9, 3, b'O', b'K']);
        assert_eq!(read(&data).title.as_deref(), Some("OK"));
        // Compressed or encrypted: no text rather than garbage.
        for (major, flags) in [(4, 0x08), (4, 0x04), (3, 0x80), (3, 0x40)] {
            let data = with_frame_flags(major, flags, &[3, b'x', b'y']);
            assert_eq!(read(&data).title, None, "v2.{major} {flags:#x}");
        }
        // Flags that eat more than the body.
        assert_eq!(read(&with_frame_flags(4, 0x41, &[3, b'x'])).title, None);
    }

    #[test]
    fn v23_tag_wide_unsynchronisation() {
        // Sizes describe the original body: BOM FF FE, stored FF 00 FE.
        let plain = tag(
            3,
            &[(b"TIT2", 1, &[0xFF, 0xFE, b'A', 0]), (b"TPE1", 3, b"B")],
        );
        let mut data = plain[..10].to_vec();
        data[5] |= 0x80;
        for &b in &plain[10..] {
            data.push(b);
            if b == 0xFF {
                data.push(0);
            }
        }
        data[9] += 1;
        let t = read(&data);
        assert_eq!(t.title.as_deref(), Some("A"));
        assert_eq!(t.artist.as_deref(), Some("B"));
    }

    #[test]
    fn plain_sizes_in_v24_tags() {
        let long = [b'x'; 200];
        let mut data = tag(4, &[(b"TXXX", 3, &long), (b"TIT2", 3, b"Song")]);
        assert_eq!(read(&data).title.as_deref(), Some("Song"));
        data[14..18].copy_from_slice(&201u32.to_be_bytes());
        assert_eq!(read(&data).title.as_deref(), Some("Song"));
    }

    #[test]
    fn v1_block_needs_its_marker_and_full_length() {
        let mut block = b"TAG".to_vec();
        block.extend_from_slice(b"Caf\xE9\0junk after the end of tex");
        block.resize(128, b' ');
        assert_eq!(read_v1(&block).title.as_deref(), Some("Caf\u{e9}"));
        assert_eq!(read_v1(&block).artist, None, "blank field");
        assert_eq!(read_v1(&block[1..]), AudioTags::default());
        assert_eq!(read_v1(b"TAG"), AudioTags::default());
        block[0] = b'X';
        assert_eq!(read_v1(&block), AudioTags::default());
    }
}
