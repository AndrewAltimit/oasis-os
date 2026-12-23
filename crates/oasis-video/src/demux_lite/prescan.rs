//! Locating the `moov` box while a file is still arriving.

/// What the first bytes of an MP4 say about its `moov` box.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MoovScan {
    /// Not decided yet: the next box header has not arrived.
    NeedMore,
    /// The `moov` box ends at this file offset.
    EndsAt(u64),
    /// No usable `moov` within the limit: it follows a large `mdat`, is
    /// itself larger than the limit, or the boxes are malformed.
    OutOfReach,
}

/// Walk the top-level boxes in `prefix`, the start of a file, for a `moov`
/// that ends within the first `limit` bytes.
///
/// A streaming client that has to hold everything up to the end of `moov`
/// can call this as data arrives and give up as soon as the box headers show
/// that the budget cannot suffice, instead of after filling it.
pub fn scan_moov(prefix: &[u8], limit: u64) -> MoovScan {
    let mut pos = 0u64;
    loop {
        if pos >= limit {
            return MoovScan::OutOfReach;
        }
        // `pos < limit`, and only offsets inside `prefix` are indexed.
        let Some(rest) = usize::try_from(pos).ok().and_then(|p| prefix.get(p..)) else {
            return MoovScan::NeedMore;
        };
        let Some((header, rest)) = rest.split_first_chunk::<8>() else {
            return MoovScan::NeedMore;
        };
        let [a, b, c, d, kind @ ..] = *header;
        let size = match u32::from_be_bytes([a, b, c, d]) {
            // Extends to the end of the file: nothing can follow it, and a
            // `moov` like that has no known end.
            0 => return MoovScan::OutOfReach,
            1 => match rest.first_chunk::<8>() {
                Some(big) => match u64::from_be_bytes(*big) {
                    // Smaller than its own 16-byte header.
                    0..16 => return MoovScan::OutOfReach,
                    big => big,
                },
                None => return MoovScan::NeedMore,
            },
            // Smaller than its own header.
            2..8 => return MoovScan::OutOfReach,
            n => u64::from(n),
        };
        let end = pos.saturating_add(size);
        if kind == *b"moov" {
            return if end <= limit {
                MoovScan::EndsAt(end)
            } else {
                MoovScan::OutOfReach
            };
        }
        pos = end;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LIMIT: u64 = 1000;

    fn header(size: u32, kind: &[u8; 4]) -> Vec<u8> {
        [&size.to_be_bytes()[..], kind].concat()
    }

    fn boxed(size: u32, kind: &[u8; 4]) -> Vec<u8> {
        let mut b = header(size, kind);
        b.resize(size as usize, 0);
        b
    }

    #[test]
    fn moov_up_front_is_found_from_its_header() {
        let mut data = boxed(24, b"ftyp");
        assert_eq!(scan_moov(&data[..5], LIMIT), MoovScan::NeedMore);
        assert_eq!(scan_moov(&data, LIMIT), MoovScan::NeedMore);
        data.extend(header(500, b"moov"));
        assert_eq!(scan_moov(&data, LIMIT), MoovScan::EndsAt(524));
    }

    #[test]
    fn a_large_mdat_before_moov_is_refused_at_its_header() {
        let mut data = boxed(24, b"ftyp");
        data.extend(header(5000, b"mdat"));
        assert_eq!(scan_moov(&data, LIMIT), MoovScan::OutOfReach);

        // The same with a 64-bit size, which only counts once it is there.
        let mut data = header(1, b"mdat");
        assert_eq!(scan_moov(&data, LIMIT), MoovScan::NeedMore);
        data.extend((6u64 << 32).to_be_bytes());
        assert_eq!(scan_moov(&data, LIMIT), MoovScan::OutOfReach);
    }

    #[test]
    fn a_small_mdat_before_moov_is_walked_over() {
        let mut data = boxed(100, b"mdat");
        assert_eq!(scan_moov(&data[..50], LIMIT), MoovScan::NeedMore);
        data.extend(header(64, b"moov"));
        assert_eq!(scan_moov(&data, LIMIT), MoovScan::EndsAt(164));
    }

    #[test]
    fn oversized_and_malformed_boxes_are_refused() {
        assert_eq!(
            scan_moov(&header(0xFFFF_FFF0, b"moov"), LIMIT),
            MoovScan::OutOfReach
        );
        for size in [0, 2, 7] {
            assert_eq!(
                scan_moov(&header(size, b"free"), LIMIT),
                MoovScan::OutOfReach
            );
        }
        let mut data = header(1, b"free");
        data.extend(0u64.to_be_bytes());
        assert_eq!(scan_moov(&data, LIMIT), MoovScan::OutOfReach);
    }
}
