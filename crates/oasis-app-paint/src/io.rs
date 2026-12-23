//! File I/O for Paint: BMP decoding, unique save paths and the picture
//! folder listing used by the Open picker.
//!
//! Encoding lives next to the canvas in `canvas::encode_bmp`.

use oasis_types::backend::Color;
use oasis_vfs::{EntryKind, Vfs};

/// Folder Paint saves into and lists for File > Open.
pub const PICTURES_DIR: &str = "/home/user/pictures";

/// Largest image side Paint will open (matches `PaintApp::new_canvas`).
pub(crate) const MAX_SIDE: u32 = 256;

/// First free `PICTURES_DIR/paint_NNN.bmp` path (never overwrites).
pub(crate) fn unique_save_path(vfs: &dyn Vfs) -> String {
    let mut n = 1u32;
    loop {
        let path = format!("{PICTURES_DIR}/paint_{n:03}.bmp");
        if !vfs.exists(&path) {
            return path;
        }
        n += 1;
    }
}

/// Sorted absolute paths of the `.bmp` files in [`PICTURES_DIR`].
pub(crate) fn list_bmps(vfs: &dyn Vfs) -> Vec<String> {
    let Ok(entries) = vfs.readdir(PICTURES_DIR) else {
        return Vec::new();
    };
    let mut out: Vec<String> = entries
        .into_iter()
        .filter(|e| e.kind == EntryKind::File && e.name.to_ascii_lowercase().ends_with(".bmp"))
        .map(|e| format!("{PICTURES_DIR}/{}", e.name))
        .collect();
    out.sort();
    out
}

/// Decode a BMP no larger than Paint's canvas limit (see
/// [`oasis_app_core::bmp::decode_bmp`]).
pub fn decode_bmp(data: &[u8]) -> Result<(u32, u32, Vec<Color>), String> {
    oasis_app_core::bmp::decode_bmp(data, MAX_SIDE)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::canvas::encode_bmp;
    use oasis_vfs::MemoryVfs;

    #[test]
    fn encode_decode_round_trip() {
        let px = vec![
            Color::rgb(255, 0, 0),
            Color::rgb(0, 255, 0),
            Color::rgb(0, 0, 255),
            Color::rgba(1, 2, 3, 128),
        ];
        let bmp = encode_bmp(&px, 2, 2);
        let (w, h, out) = decode_bmp(&bmp).expect("decode");
        assert_eq!((w, h), (2, 2));
        assert_eq!(out, px);
    }

    #[test]
    fn decode_24bit_padded_rows() {
        // 3x1 24-bit image: 9 data bytes padded to a 12-byte row.
        let mut bmp = vec![0u8; 54];
        bmp[0..2].copy_from_slice(b"BM");
        bmp[10..14].copy_from_slice(&54u32.to_le_bytes());
        bmp[14..18].copy_from_slice(&40u32.to_le_bytes());
        bmp[18..22].copy_from_slice(&3i32.to_le_bytes());
        bmp[22..26].copy_from_slice(&1i32.to_le_bytes());
        bmp[28..30].copy_from_slice(&24u16.to_le_bytes());
        bmp.extend_from_slice(&[0, 0, 255, 0, 255, 0, 255, 0, 0, 0, 0, 0]);
        let (w, h, out) = decode_bmp(&bmp).expect("decode");
        assert_eq!((w, h), (3, 1));
        assert_eq!(out[0], Color::rgb(255, 0, 0));
        assert_eq!(out[2], Color::rgb(0, 0, 255));
    }

    #[test]
    fn decode_rejects_garbage_and_truncation() {
        assert!(decode_bmp(b"nope").is_err());
        let bmp = encode_bmp(&[Color::rgb(1, 1, 1); 4], 2, 2);
        assert!(decode_bmp(&bmp[..bmp.len() - 1]).is_err());
    }

    #[test]
    fn unique_paths_and_listing() {
        let mut vfs = MemoryVfs::new();
        oasis_app_core::vfs_util::ensure_dir(&mut vfs, PICTURES_DIR).expect("mkdir");
        let first = unique_save_path(&vfs);
        assert_eq!(first, format!("{PICTURES_DIR}/paint_001.bmp"));
        vfs.write(&first, b"x").expect("write");
        assert_eq!(
            unique_save_path(&vfs),
            format!("{PICTURES_DIR}/paint_002.bmp")
        );
        vfs.write(&format!("{PICTURES_DIR}/notes.txt"), b"x")
            .expect("write");
        assert_eq!(list_bmps(&vfs), vec![first]);
    }
}
