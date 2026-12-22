//! What the Music Player shows about a file: its tags
//! ([`oasis_app_core::audio_tags`]) and its duration, read from the headers.

use oasis_app_core::{audio_tags, id3};

/// Display metadata of an audio file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TrackMeta {
    /// Tagged title, else the file name without extension.
    pub(crate) title: String,
    pub(crate) artist: Option<String>,
    pub(crate) album: Option<String>,
    /// `mm:ss`.
    pub(crate) duration: Option<String>,
}

/// Read the metadata of the audio file `data` stored at `path`.
pub(crate) fn read(path: &str, data: &[u8]) -> TrackMeta {
    let tags = audio_tags::read(data);
    let title = tags.title.unwrap_or_else(|| {
        let filename = path.rsplit('/').next().unwrap_or(path);
        filename
            .rsplit_once('.')
            .map_or(filename, |(stem, _)| stem)
            .replace(['_', '-'], " ")
    });
    TrackMeta {
        title,
        artist: tags.artist,
        album: tags.album,
        duration: duration_secs(data).map(|s| format!("{:02}:{:02}", s / 60, s % 60)),
    }
}

/// Playing time in seconds, or `None` when the headers don't tell.
fn duration_secs(data: &[u8]) -> Option<u64> {
    let audio = data.get(id3::tag_len(data)..)?;
    let samples_and_rate = if audio.starts_with(b"RIFF") {
        wav_length(audio)
    } else if audio.starts_with(b"OggS") {
        ogg_length(audio)
    } else if audio.starts_with(b"fLaC") {
        flac_length(audio)
    } else if audio.get(4..8) == Some(b"ftyp") {
        None // MP4: not read, and its data can look like MP3 headers.
    } else {
        mp3_length(audio)
    };
    samples_and_rate.and_then(|(samples, rate)| samples.checked_div(rate))
}

/// `N` bytes at `at`.
fn bytes<const N: usize>(data: &[u8], at: usize) -> Option<[u8; N]> {
    data.get(at..at.checked_add(N)?)?.try_into().ok()
}

/// WAV: data bytes and bytes per second.
fn wav_length(data: &[u8]) -> Option<(u64, u64)> {
    let mut rate = None;
    let mut at = 12;
    while let Some(id) = bytes::<4>(data, at) {
        let size = u32::from_le_bytes(bytes(data, at + 4)?);
        match &id {
            b"fmt " => rate = Some(u32::from_le_bytes(bytes(data, at + 16)?)),
            b"data" => return Some((size.into(), rate?.into())),
            _ => {},
        }
        // Chunks are padded to even sizes.
        at = at.checked_add(8)?.checked_add(size as usize)?;
        at = at.checked_add(size as usize & 1)?;
    }
    None
}

/// Ogg Vorbis / Opus: the last page's end position and the sample rate.
fn ogg_length(data: &[u8]) -> Option<(u64, u64)> {
    let ident = data.get(27 + usize::from(*data.get(26)?)..)?;
    let rate = if ident.starts_with(b"\x01vorbis") {
        u32::from_le_bytes(bytes(ident, 12)?)
    } else if ident.starts_with(b"OpusHead") {
        48_000 // Opus positions always count at 48 kHz.
    } else {
        return None;
    };
    // A page is at most 65307 bytes, so the last one starts in this tail.
    let tail = &data[data.len().saturating_sub(65_307)..];
    let page = tail.windows(4).rposition(|w| w == b"OggS")?;
    let position = u64::from_le_bytes(bytes(tail, page + 6)?);
    // All ones: no packet ends on that page.
    (position != u64::MAX).then_some((position, rate.into()))
}

/// FLAC: STREAMINFO's 20-bit rate and 36-bit sample count (0 = unknown).
fn flac_length(data: &[u8]) -> Option<(u64, u64)> {
    let packed = u64::from_be_bytes(bytes(data, 18)?);
    let samples = packed & 0xF_FFFF_FFFF;
    (samples > 0).then_some((samples, packed >> 44))
}

/// MP3: the frame count of a Xing / Info header, else an estimate from the
/// first frame's bitrate and the file size (exact for constant bitrates).
fn mp3_length(audio: &[u8]) -> Option<(u64, u64)> {
    const KBPS_V1: [u32; 15] = [
        0, 32, 40, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320,
    ];
    const KBPS_V2: [u32; 15] = [0, 8, 16, 24, 32, 40, 48, 56, 64, 80, 96, 112, 128, 144, 160];
    let (at, kbps, rate, v1, mono) = audio.windows(4).enumerate().find_map(|(at, h)| {
        // Layer III of MPEG 1 (11), 2 (10) or 2.5 (00).
        if h[0] != 0xFF || h[1] & 0xE6 != 0xE2 || h[1] & 0x18 == 0x08 {
            return None;
        }
        let v1 = h[1] & 0x18 == 0x18;
        let kbps = *if v1 { &KBPS_V1 } else { &KBPS_V2 }.get(usize::from(h[2] >> 4))?;
        let base = *[44_100u32, 48_000, 32_000].get(usize::from(h[2] >> 2 & 3))?;
        let rate = match h[1] & 0x18 {
            0x18 => base,
            0x10 => base / 2,
            _ => base / 4,
        };
        (kbps > 0).then_some((at, kbps, rate, v1, h[3] >> 6 == 3))
    })?;
    let side_info = match (v1, mono) {
        (true, false) => 32,
        (true, true) | (false, false) => 17,
        (false, true) => 9,
    };
    let tag = at + 4 + side_info;
    if matches!(&bytes::<4>(audio, tag)?, b"Xing" | b"Info")
        && u32::from_be_bytes(bytes(audio, tag + 4)?) & 1 != 0
    {
        let frames = u32::from_be_bytes(bytes(audio, tag + 8)?);
        let per_frame = if v1 { 1152 } else { 576 };
        return Some((u64::from(frames) * per_frame, rate.into()));
    }
    Some((audio.len() as u64 * 8, u64::from(kbps) * 1000))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mp3(header: [u8; 4], len: usize) -> Vec<u8> {
        let mut data = header.to_vec();
        data.resize(len, 0);
        data
    }

    #[test]
    fn huge_frame_size_falls_back_to_file_name() {
        // v2.3 tag, TIT2 frame claiming 0xFFFFFFFF bytes.
        let mut data = b"ID3\x03\x00\x00\x00\x00\x00\x14".to_vec();
        data.extend_from_slice(b"TIT2\xFF\xFF\xFF\xFF\x00\x00");
        data.extend_from_slice(&[0; 10]);
        assert_eq!(read("/music/my_song.mp3", &data).title, "my song");
    }

    #[test]
    fn mp3_duration_by_bitrate_and_mpeg_version() {
        // 128 kbps MPEG-1: 960 000 bytes = 60 s.
        assert_eq!(
            duration_secs(&mp3([0xFF, 0xFB, 0x90, 0], 960_000)),
            Some(60)
        );
        // The same bitrate index means 80 kbps in MPEG-2.
        assert_eq!(
            duration_secs(&mp3([0xFF, 0xF3, 0x90, 0], 600_000)),
            Some(60)
        );
        // Not a frame header: reserved rate, free / bad bitrate, layer I.
        for h in [
            [0xFF, 0xFB, 0x9C, 0],
            [0xFF, 0xFB, 0x00, 0],
            [0xFF, 0xFB, 0xF0, 0],
            [0xFF, 0xFF, 0x90, 0],
        ] {
            assert_eq!(duration_secs(&mp3(h, 1000)), None, "{h:x?}");
        }
    }

    #[test]
    fn variable_bitrate_uses_the_frame_count() {
        let mut data = mp3([0xFF, 0xFB, 0x90, 0], 5000);
        data[36..48].copy_from_slice(b"Xing\0\0\0\x01\0\0\x23\xE8");
        // 0x23E8 = 9192 frames of 1152 samples at 44.1 kHz.
        assert_eq!(duration_secs(&data), Some(240));
    }

    /// Any file used to be scanned for an MP3 sync word, so WAV and Ogg
    /// files showed a made-up duration.
    #[test]
    fn wav_ogg_and_flac_durations_come_from_their_headers() {
        let mut wav = b"RIFF\0\0\0\0WAVELIST\x03\0\0\0abc\0fmt \x10\0\0\0\x01\0\x02\0".to_vec();
        wav.extend_from_slice(&44_100u32.to_le_bytes());
        wav.extend_from_slice(&176_400u32.to_le_bytes());
        wav.extend_from_slice(b"\x04\0\x10\0data");
        wav.extend_from_slice(&(176_400u32 * 90).to_le_bytes());
        wav.extend_from_slice(&[0xFF, 0xFB, 0x90, 0]);
        assert_eq!(duration_secs(&wav), Some(90));

        let page = |position: u64, body: &[u8]| {
            let mut p = b"OggS\0\0".to_vec();
            p.extend_from_slice(&position.to_le_bytes());
            p.extend_from_slice(&[0; 12]);
            p.extend_from_slice(&[1, body.len() as u8]);
            p.extend_from_slice(body);
            p
        };
        let mut ident = b"\x01vorbis\0\0\0\0\x02".to_vec();
        ident.extend_from_slice(&22_050u32.to_le_bytes());
        let mut ogg = page(0, &ident);
        ogg.extend(page(22_050 * 75, b"audio"));
        assert_eq!(duration_secs(&ogg), Some(75));

        let mut flac = b"fLaC\0\0\0\x22".to_vec();
        flac.extend_from_slice(&[0; 10]);
        flac.extend_from_slice(&((48_000u64 << 44) | (48_000 * 33)).to_be_bytes());
        assert_eq!(duration_secs(&flac), Some(33));

        let mp4 = b"\0\0\0\x08ftyp\xFF\xFB\x90\0".to_vec();
        assert_eq!(duration_secs(&[mp4, vec![0; 99_000]].concat()), None);

        for data in [wav, ogg, flac, mp3([0xFF, 0xFB, 0x90, 0], 60)] {
            for end in 0..data.len() {
                let _ = duration_secs(&data[..end]);
            }
            for at in 0..data.len() {
                let mut bad = data.clone();
                let end = (at + 4).min(bad.len());
                bad[at..end].fill(0xFF);
                let _ = duration_secs(&bad);
                bad[at..end].fill(0);
                let _ = duration_secs(&bad);
            }
        }
    }
}
