//! Title / artist / album of an audio file, shared by the file viewer and
//! the Music Player.
//!
//! Reads ID3v2.3 / v2.4 ([`crate::id3`]) with ID3v1 filling the gaps, and
//! the Vorbis comments of Ogg (Vorbis, Opus) and FLAC files. Tags come from
//! untrusted files: every length is checked against the data, work is
//! bounded by the file size, and anything malformed reads as "no tag".

use crate::id3;

/// Longest tag value kept, in characters.
const MAX_CHARS: usize = 256;
/// Most bytes of an Ogg comment header assembled from its pages. Embedded
/// cover art can make it larger; the text fields come first in practice.
const MAX_COMMENT_BYTES: usize = 1 << 20;

/// What a file says about itself. Values are single-line and never empty.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AudioTags {
    /// Track title.
    pub title: Option<String>,
    /// Track artist.
    pub artist: Option<String>,
    /// Album title.
    pub album: Option<String>,
}

impl AudioTags {
    /// Take the fields missing here from `other`.
    fn or(self, other: Self) -> Self {
        Self {
            title: self.title.or(other.title),
            artist: self.artist.or(other.artist),
            album: self.album.or(other.album),
        }
    }
}

/// Read the tags of an audio file.
pub fn read(data: &[u8]) -> AudioTags {
    let tags = id3::read(data);
    let audio = data.get(id3::tag_len(data)..).unwrap_or(&[]);
    if audio.starts_with(b"OggS") {
        tags.or(read_ogg(audio))
    } else if audio.starts_with(b"fLaC") {
        tags.or(read_flac(audio))
    } else {
        tags.or(id3::read_v1(data))
    }
}

/// `text` as a displayable value: one line, trimmed, bounded; `None` when
/// nothing is left.
pub(crate) fn clean(text: &str) -> Option<String> {
    let line: String = text
        .chars()
        .filter(|c| *c != '\u{FEFF}')
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let line: String = line.trim().chars().take(MAX_CHARS).collect();
    (!line.is_empty()).then_some(line)
}

/// Little-endian `u32` at `at`.
fn u32_le(data: &[u8], at: usize) -> Option<usize> {
    let b = data.get(at..at.checked_add(4)?)?;
    Some(u32::from_le_bytes([b[0], b[1], b[2], b[3]]) as usize)
}

/// Parse a Vorbis comment block: vendor string, count, `KEY=value` entries.
/// A truncated block yields the entries before the cut.
fn read_comments(block: &[u8]) -> AudioTags {
    let mut tags = AudioTags::default();
    let Some(mut at) = u32_le(block, 0).and_then(|vendor| vendor.checked_add(8)) else {
        return tags;
    };
    // The entry count is redundant: entries end with the block.
    while let Some(len) = u32_le(block, at)
        && let Some(end) = at.checked_add(4).and_then(|start| start.checked_add(len))
        && let Some(entry) = block.get(at + 4..end)
    {
        at = end;
        let Some(eq) = entry.iter().position(|&b| b == b'=') else {
            continue;
        };
        let (key, value) = (&entry[..eq], &entry[eq + 1..]);
        let slot = if key.eq_ignore_ascii_case(b"TITLE") {
            &mut tags.title
        } else if key.eq_ignore_ascii_case(b"ARTIST") {
            &mut tags.artist
        } else if key.eq_ignore_ascii_case(b"ALBUM") {
            &mut tags.album
        } else {
            continue;
        };
        if slot.is_none() {
            let value = &value[..value.len().min(4 * MAX_CHARS)];
            *slot = clean(&String::from_utf8_lossy(value));
        }
    }
    tags
}

/// Comments of an Ogg stream: its second packet, reassembled from the pages
/// of the first logical stream.
fn read_ogg(data: &[u8]) -> AudioTags {
    let mut packet = Vec::new();
    let mut packets_done = 0;
    let mut serial = None;
    let mut at = 0;
    'pages: while let Some(header) = data.get(at..at + 27)
        && header.starts_with(b"OggS")
    {
        let Some(lacing) = data.get(at + 27..at + 27 + usize::from(header[26])) else {
            break;
        };
        let mut body = at + 27 + lacing.len();
        at = body + lacing.iter().map(|&l| usize::from(l)).sum::<usize>();
        if *serial.get_or_insert(&header[14..18]) != &header[14..18] {
            continue;
        }
        for &lace in lacing {
            let end = (body + usize::from(lace)).min(data.len());
            if packets_done == 1 {
                packet.extend_from_slice(&data[body.min(end)..end]);
            }
            body += usize::from(lace);
            if lace < 255 {
                packets_done += 1;
            }
            if packets_done == 2 || packet.len() >= MAX_COMMENT_BYTES {
                break 'pages;
            }
        }
    }
    let block = packet
        .strip_prefix(b"\x03vorbis")
        .or_else(|| packet.strip_prefix(b"OpusTags"));
    block.map(read_comments).unwrap_or_default()
}

/// Comments of a FLAC file: metadata block 4.
fn read_flac(data: &[u8]) -> AudioTags {
    let mut at = 4;
    while let Some(&[kind, a, b, c]) = data.get(at..at + 4) {
        let start = at + 4;
        at = start + u32::from_be_bytes([0, a, b, c]) as usize;
        if kind & 0x7F == 4 {
            return read_comments(&data[start..at.min(data.len())]);
        }
        if kind & 0x80 != 0 {
            break;
        }
    }
    AudioTags::default()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn comments(entries: &[&[u8]]) -> Vec<u8> {
        let mut out = 4u32.to_le_bytes().to_vec();
        out.extend_from_slice(b"test");
        out.extend_from_slice(&(entries.len() as u32).to_le_bytes());
        for e in entries {
            out.extend_from_slice(&(e.len() as u32).to_le_bytes());
            out.extend_from_slice(e);
        }
        out
    }

    /// One Ogg page per `(serial, lacing, body)`.
    fn page(serial: u32, lacing: &[u8], body: &[u8]) -> Vec<u8> {
        let mut out = b"OggS\0\0".to_vec();
        out.extend_from_slice(&[0; 8]);
        out.extend_from_slice(&serial.to_le_bytes());
        out.extend_from_slice(&[0; 8]);
        out.push(lacing.len() as u8);
        out.extend_from_slice(lacing);
        out.extend_from_slice(body);
        out
    }

    /// An Ogg stream whose comment packet spans pages of at most
    /// `segments` segments.
    fn ogg(magic: &[u8], block: &[u8], segments: usize) -> Vec<u8> {
        let mut packet = magic.to_vec();
        packet.extend_from_slice(block);
        let mut lacing = vec![255u8; packet.len() / 255];
        lacing.push((packet.len() % 255) as u8);
        let mut out = page(7, &[30], &[1; 30]);
        let mut at = 0;
        for laces in lacing.chunks(segments) {
            let len: usize = laces.iter().map(|&l| usize::from(l)).sum();
            // Another logical stream in between is skipped.
            out.extend(page(9, &[3], b"zzz"));
            out.extend(page(7, laces, &packet[at..at + len]));
            at += len;
        }
        out
    }

    fn flac(block: &[u8]) -> Vec<u8> {
        let mut out = b"fLaC\x00\x00\x00\x22".to_vec();
        out.extend_from_slice(&[0; 34]);
        out.push(0x84);
        out.extend_from_slice(&(block.len() as u32).to_be_bytes()[1..]);
        out.extend_from_slice(block);
        out
    }

    fn tags(title: &str, artist: &str, album: &str) -> AudioTags {
        AudioTags {
            title: clean(title),
            artist: clean(artist),
            album: clean(album),
        }
    }

    #[test]
    fn vorbis_opus_and_flac_comments() {
        let block = comments(&[
            b"ENCODER=x",
            b"Title=Caf\xC3\xA9",
            b"ARTIST=Band",
            b"artist=Second",
            b"no equals sign",
            b"album=Live = Loud",
        ]);
        let want = tags("Caf\u{e9}", "Band", "Live = Loud");
        assert_eq!(read(&ogg(b"\x03vorbis", &block, 255)), want);
        assert_eq!(read(&ogg(b"OpusTags", &block, 255)), want);
        assert_eq!(read(&flac(&block)), want);
        assert_eq!(read(&ogg(b"\x05vorbis", &block, 255)), tags("", "", ""));
    }

    #[test]
    fn comment_packets_span_segments_and_pages() {
        let long = [b"COMMENT=".to_vec(), vec![b'x'; 2000]].concat();
        let block = comments(&[&long, b"TITLE=After"]);
        for segments in [1, 2, 3, 255] {
            let data = ogg(b"\x03vorbis", &block, segments);
            assert_eq!(read(&data), tags("After", "", ""), "{segments}");
        }
    }

    #[test]
    fn values_are_single_line_and_bounded() {
        let long = [b"TITLE=".to_vec(), vec![b'y'; 100_000]].concat();
        let block = comments(&[&long, b"ARTIST= a\nState: x\0 ", b"ALBUM= \t"]);
        let got = read(&flac(&block));
        assert_eq!(got.title.map(|t| t.len()), Some(MAX_CHARS));
        assert_eq!(got.artist.as_deref(), Some("a State: x"));
        assert_eq!(got.album, None);
    }

    #[test]
    fn id3v1_fills_what_id3v2_leaves_out() {
        let mut v1 = b"TAG".to_vec();
        for field in ["Old title", "Old artist", "Old album"] {
            let mut bytes = field.as_bytes().to_vec();
            bytes.resize(30, 0);
            v1.extend(bytes);
        }
        v1.resize(128, 0);
        let mut data =
            b"ID3\x03\x00\x00\x00\x00\x00\x0ETIT2\x00\x00\x00\x04\x00\x00\x00New".to_vec();
        data.extend_from_slice(&[0xFF, 0xFB, 0x90, 0x00]);
        data.extend_from_slice(&v1);
        assert_eq!(read(&data), tags("New", "Old artist", "Old album"));
    }

    /// Every truncation, every single-byte corruption and lengths set to
    /// their maximum must parse to something, without panicking.
    #[test]
    fn malformed_files_never_panic() {
        let block = comments(&[b"TITLE=Song", b"ARTIST=Band", b"ALBUM=Disc"]);
        for data in [
            ogg(b"\x03vorbis", &block, 1),
            ogg(b"OpusTags", &block, 255),
            flac(&block),
        ] {
            assert_eq!(read(&data), tags("Song", "Band", "Disc"));
            for end in 0..data.len() {
                let _ = read(&data[..end]);
            }
            for at in 0..data.len() {
                for byte in [0x00, 0x01, 0x7F, 0x80, 0xFF] {
                    let mut bad = data.clone();
                    bad[at] = byte;
                    let _ = read(&bad);
                }
                let mut bad = data.clone();
                let end = (at + 4).min(bad.len());
                bad[at..end].fill(0xFF);
                let _ = read(&bad);
            }
        }
        for magic in [&b"OggS"[..], b"fLaC", b"ID3\x04", b"TAG"] {
            for len in 0..300 {
                for fill in [0x00, 0x20, 0xFF] {
                    let mut data = magic.to_vec();
                    data.resize(magic.len() + len, fill);
                    let _ = read(&data);
                }
            }
        }
    }
}
