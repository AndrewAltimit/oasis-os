//! Request and status files: how apps, terminal commands and the shell talk
//! to each other.

use crate::Vfs;

/// Read and clear the IPC request file `path`, returning its trimmed
/// payload. `None` when the file is missing, empty or only whitespace (an
/// empty file is not rewritten, so idle frames do no VFS writes). The file
/// is always cleared once read, so a malformed request cannot loop.
pub fn take_request(vfs: &mut dyn Vfs, path: &str) -> Option<String> {
    // Every frame polls ~15 request files that are almost always missing
    // or empty: settle that with a cheap existence + size check instead of
    // a permission-checked read (whose missing-file error formats a
    // message). A file that has content is read exactly as before.
    if !vfs.exists(path) || vfs.stat(path).is_ok_and(|m| m.size == 0) {
        return None;
    }
    let data = vfs.read(path).ok().filter(|d| !d.is_empty())?;
    let _ = vfs.write(path, b"");
    let text = String::from_utf8_lossy(&data).trim().to_string();
    (!text.is_empty()).then_some(text)
}

/// Write the status file `path` only when its contents differ from `text`
/// (status files are republished every frame). A size mismatch settles it
/// from a stat, without copying the file out of the VFS.
pub fn publish_if_changed(vfs: &mut dyn Vfs, path: &str, text: &str) {
    let same_size = vfs.stat(path).is_ok_and(|m| m.size == text.len() as u64);
    if !same_size || vfs.read(path).ok().as_deref() != Some(text.as_bytes()) {
        let _ = vfs.write(path, text.as_bytes());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::MemoryVfs;

    #[test]
    fn a_request_is_taken_once() {
        let mut vfs = MemoryVfs::new();
        assert_eq!(take_request(&mut vfs, "/req"), None);
        vfs.write("/req", b" 35\n").unwrap();
        assert_eq!(take_request(&mut vfs, "/req").as_deref(), Some("35"));
        assert_eq!(take_request(&mut vfs, "/req"), None);
    }
}
