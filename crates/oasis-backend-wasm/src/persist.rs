//! Saving the demo's user data across page loads, in `localStorage`.
//!
//! The VFS is in memory and rebuilt on every load, so without this a reload
//! (picking a skin in the page's menu is one) lost every file, setting and
//! icon position. What is saved is the *difference* between `/home/user`
//! and the files the demo ships there ([`Baseline`]) -- added and changed
//! files, new directories, deleted samples -- plus the settings file, which
//! holds preferences and icon positions.
//!
//! The browser may refuse (private windows, a full quota) and the stored
//! text may be anything (another version, a hand edit): both leave a
//! working shell with the shipped files.
//!
//! Every open tab has its own copy of the files. A tab saves only what it
//! changed itself, into what the others saved meanwhile ([`Saved::merge`]).

use std::collections::{BTreeMap, BTreeSet};
use std::hash::{DefaultHasher, Hash, Hasher};

use oasis_core::i18n::tr;
use oasis_core::settings::DEFAULT_PATH as SETTINGS_PATH;
use oasis_core::vfs::{EntryKind, MemoryVfs, Vfs};
use oasis_types::util::base64;
use serde::{Deserialize, Serialize};

/// `localStorage` key of the saved state.
const STORAGE_KEY: &str = "oasis-os.state";
/// Where a saved state this version cannot read is kept, as the next save
/// overwrites it.
const UNREADABLE_KEY: &str = "oasis-os.state.unreadable";
/// Format of the saved state; another version is ignored.
const VERSION: u32 = 1;
/// The tree that is saved.
const HOME: &str = "/home/user";
/// Most file data to save. Browsers allow a site 5 MB in all, and file data
/// grows by a third as base64.
const MAX_BYTES: usize = 2_000_000;

/// The saved state, as JSON.
#[derive(Debug, Default, Clone, Serialize, Deserialize)]
struct Saved {
    version: u32,
    /// Added or changed files: path to base64 contents.
    #[serde(default)]
    files: BTreeMap<String, String>,
    /// Added directories.
    #[serde(default)]
    dirs: BTreeSet<String>,
    /// Shipped files and directories the user deleted.
    #[serde(default)]
    removed: BTreeSet<String>,
    /// The settings file.
    #[serde(default)]
    settings: Option<String>,
}

impl Saved {
    fn parse(json: &str) -> Result<Self, String> {
        let saved: Self = serde_json::from_str(json).map_err(|e| e.to_string())?;
        if saved.version != VERSION {
            return Err(format!("version {} (this is {VERSION})", saved.version));
        }
        Ok(saved)
    }

    /// Carry over to `self`, which another tab may have saved, what changed
    /// in this one from `before` to `now`.
    fn merge(&mut self, before: &Self, now: &Self) {
        for path in before.files.keys().chain(now.files.keys()) {
            let data = now.files.get(path);
            if data == before.files.get(path) {
                continue;
            }
            match data {
                Some(data) => self.files.insert(path.clone(), data.clone()),
                None => self.files.remove(path),
            };
        }
        for (stored, before, now) in [
            (&mut self.dirs, &before.dirs, &now.dirs),
            (&mut self.removed, &before.removed, &now.removed),
        ] {
            stored.retain(|path| now.contains(path) || !before.contains(path));
            stored.extend(now.difference(before).cloned());
        }
        if now.settings != before.settings {
            self.settings.clone_from(&now.settings);
        }
    }
}

fn hash(value: impl Hash) -> u64 {
    let mut h = DefaultHasher::new();
    value.hash(&mut h);
    h.finish()
}

/// What ships under [`HOME`]: each path with its contents' hash (`None` for
/// a directory).
struct Baseline(BTreeMap<String, Option<u64>>);

impl Baseline {
    fn of(vfs: &MemoryVfs) -> Self {
        Self(
            vfs.walk(HOME)
                .map(|(path, data)| (path.to_string(), data.map(hash)))
                .collect(),
        )
    }

    /// The state to save, and the files left out of it: once
    /// [`MAX_BYTES`] is reached the largest ones, so that one big recording
    /// does not cost the user their notes.
    fn diff(&self, vfs: &MemoryVfs) -> (Saved, Vec<String>) {
        let mut saved = Saved {
            version: VERSION,
            settings: vfs
                .read(SETTINGS_PATH)
                .ok()
                .and_then(|data| String::from_utf8(data).ok()),
            ..Saved::default()
        };
        let mut files = Vec::new();
        for (path, data) in vfs.walk(HOME) {
            let shipped = self.0.get(path);
            match data {
                Some(data) if shipped != Some(&Some(hash(data))) => files.push((path, data)),
                None if shipped != Some(&None) => {
                    saved.dirs.insert(path.to_string());
                },
                _ => {},
            }
        }
        // A file in place of a shipped directory, or the reverse, counts as
        // deleted and added.
        let gone = |(path, shipped): &(&String, &Option<u64>)| {
            let is_dir = vfs.stat(path).map(|m| m.kind == EntryKind::Directory);
            is_dir.ok() != Some(shipped.is_none())
        };
        let gone = self.0.iter().filter(gone);
        saved.removed = gone.map(|(path, _)| path.clone()).collect();

        files.sort_by_key(|(_, data)| data.len());
        let mut left_out = Vec::new();
        let mut total = 0;
        for (path, data) in files {
            if total + data.len() > MAX_BYTES {
                left_out.push(path.to_string());
                continue;
            }
            total += data.len();
            saved.files.insert(path.to_string(), base64::encode(data));
        }
        (saved, left_out)
    }
}

/// Whether a stored path may be written: inside [`HOME`], without tricks.
fn is_home_path(path: &str) -> bool {
    path.strip_prefix(HOME)
        .and_then(|rest| rest.strip_prefix('/'))
        .is_some_and(|rest| rest.split('/').all(|part| !matches!(part, "" | "." | "..")))
}

/// Put the saved state `json` into a freshly populated `vfs`. Entries that
/// do not make sense are skipped; only an unreadable whole is an error.
fn apply(vfs: &mut MemoryVfs, json: &str) -> Result<(), String> {
    let saved = Saved::parse(json)?;
    // Children sort after their directory: delete backwards, create forwards.
    for path in saved.removed.iter().rev().filter(|p| is_home_path(p)) {
        let _ = vfs.remove(path);
    }
    for path in saved.dirs.iter().filter(|p| is_home_path(p)) {
        let _ = vfs.mkdir(path);
    }
    for (path, data) in saved.files.iter().filter(|(p, _)| is_home_path(p)) {
        match base64::decode(data) {
            Ok(data) => {
                // Another tab may have deleted the directory.
                if let Some((dir, _)) = path.rsplit_once('/') {
                    let _ = vfs.mkdir(dir);
                }
                if let Err(e) = vfs.write(path, &data) {
                    log::warn!("saved file {path} not restored: {e}");
                }
            },
            Err(e) => log::warn!("saved file {path} is damaged: {e}"),
        }
    }
    if let Some(settings) = &saved.settings {
        let _ = vfs.mkdir("/system");
        let _ = vfs.write(SETTINGS_PATH, settings.as_bytes());
    }
    Ok(())
}

/// Hash of everything that is saved.
fn fingerprint(vfs: &MemoryVfs) -> u64 {
    let mut h = DefaultHasher::new();
    for (path, data) in vfs.walk(HOME) {
        (path, data).hash(&mut h);
    }
    vfs.read(SETTINGS_PATH).ok().hash(&mut h);
    h.finish()
}

/// This page's `localStorage`; `None` when the browser denies it.
fn storage() -> Option<web_sys::Storage> {
    web_sys::window()?.local_storage().ok().flatten()
}

/// Saves the user's files and settings whenever they change.
pub(crate) struct Persistence {
    baseline: Baseline,
    /// [`fingerprint`] of what was last saved (or given up on).
    saved: u64,
    /// What this tab had when it last loaded or saved.
    last: Saved,
    /// Files the user was already told are not saved.
    left_out: Vec<String>,
    /// Told the user that nothing can be saved.
    warned: bool,
    /// Cleared by [`Self::reset`].
    enabled: bool,
}

impl Persistence {
    /// Restore what an earlier visit saved into the freshly populated `vfs`.
    pub(crate) fn restore(vfs: &mut MemoryVfs) -> Self {
        let baseline = Baseline::of(vfs);
        if let Some(storage) = storage()
            && let Ok(Some(json)) = storage.get_item(STORAGE_KEY)
            && let Err(e) = apply(vfs, &json)
        {
            log::warn!("saved state ignored, kept as {UNREADABLE_KEY}: {e}");
            let _ = storage.set_item(UNREADABLE_KEY, &json);
        }
        Self {
            last: baseline.diff(vfs).0,
            baseline,
            saved: fingerprint(vfs),
            left_out: Vec::new(),
            warned: false,
            enabled: true,
        }
    }

    /// Save if anything changed since the last time. Returns a message for
    /// the user when something newly could not be saved.
    pub(crate) fn save(&mut self, vfs: &MemoryVfs) -> Option<String> {
        if !self.enabled {
            return None;
        }
        let now = fingerprint(vfs);
        if now == self.saved {
            return None;
        }
        // Whatever comes of it, do not try again until the next change.
        self.saved = now;
        let (state, left_out) = self.baseline.diff(vfs);
        let stored = storage().is_some_and(|storage| {
            // Nothing there: a first save, or the browser cleared it. Then
            // everything this tab has counts.
            let there = storage.get_item(STORAGE_KEY).ok().flatten();
            let there = there.and_then(|json| Saved::parse(&json).ok());
            let mut merged = there.unwrap_or_else(|| self.last.clone());
            merged.merge(&self.last, &state);
            serde_json::to_string(&merged)
                .is_ok_and(|json| storage.set_item(STORAGE_KEY, &json).is_ok())
        });
        if !stored {
            let first = !std::mem::replace(&mut self.warned, true);
            return first.then(|| tr!("shell.files_not_saved").to_string());
        }
        self.last = state;
        self.warned = false;
        let new = left_out.iter().find(|p| !self.left_out.contains(p));
        let message = new.map(|path| {
            let name = path.rsplit('/').next().unwrap_or(path);
            tr!("shell.file_too_big", name = name)
        });
        self.left_out = left_out;
        message
    }

    /// `false` once the user asked to forget everything.
    pub(crate) fn enabled(&self) -> bool {
        self.enabled
    }

    /// Forget everything saved, for good: nothing is saved any more until
    /// the page is loaded again.
    pub(crate) fn reset(&mut self) {
        self.enabled = false;
        if let Some(s) = storage() {
            let _ = s.remove_item(STORAGE_KEY);
            let _ = s.remove_item(UNREADABLE_KEY);
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    fn shipped() -> MemoryVfs {
        let mut vfs = MemoryVfs::new();
        crate::vfs_content::populate_wasm_vfs(&mut vfs, &["Terminal"]);
        vfs
    }

    /// `vfs` as the next page load sees it.
    fn reload(vfs: &MemoryVfs) -> MemoryVfs {
        let (saved, left_out) = Baseline::of(&shipped()).diff(vfs);
        assert!(left_out.is_empty(), "{left_out:?}");
        let mut next = shipped();
        apply(&mut next, &serde_json::to_string(&saved).unwrap()).unwrap();
        next
    }

    #[test]
    fn user_changes_survive_a_reload() {
        let mut vfs = shipped();
        vfs.mkdir("/home/user/docs").unwrap();
        vfs.mkdir("/home/user/docs/empty").unwrap();
        vfs.write("/home/user/docs/a.bin", &[0, 159, 146, 150])
            .unwrap();
        vfs.write("/home/user/notes.txt", b"mine").unwrap();
        vfs.remove("/home/user/readme.txt").unwrap();
        vfs.mkdir("/system").unwrap();
        vfs.write(SETTINGS_PATH, b"\"prefs.volume\" = 5\n").unwrap();
        vfs.write("/tmp/scratch", b"x").unwrap();

        let next = reload(&vfs);
        assert_eq!(
            next.read("/home/user/docs/a.bin").unwrap(),
            [0, 159, 146, 150]
        );
        assert!(next.exists("/home/user/docs/empty"));
        assert_eq!(next.read("/home/user/notes.txt").unwrap(), b"mine");
        assert!(!next.exists("/home/user/readme.txt"));
        assert_eq!(next.read(SETTINGS_PATH).unwrap(), b"\"prefs.volume\" = 5\n");
        assert!(!next.exists("/tmp/scratch"), "only the home is saved");
        assert_eq!(fingerprint(&next), fingerprint(&vfs));
        assert_eq!(fingerprint(&reload(&next)), fingerprint(&vfs));
    }

    #[test]
    fn a_tab_saves_its_own_changes_only() {
        let base = Baseline::of(&shipped());
        let state = |edit: &dyn Fn(&mut MemoryVfs)| {
            let mut vfs = shipped();
            vfs.write("/home/user/shared.txt", b"old").unwrap();
            edit(&mut vfs);
            base.diff(&vfs).0
        };
        let before = state(&|_| {});
        let theirs = state(&|vfs| {
            vfs.write("/home/user/theirs.txt", b"t").unwrap();
            vfs.write("/home/user/shared.txt", b"new").unwrap();
            vfs.mkdir("/home/user/dir").unwrap();
            vfs.remove("/home/user/readme.txt").unwrap();
        });
        let ours = state(&|vfs| vfs.write("/home/user/ours.txt", b"o").unwrap());
        let mut merged = theirs;
        merged.merge(&before, &ours);

        let mut next = shipped();
        apply(&mut next, &serde_json::to_string(&merged).unwrap()).unwrap();
        assert_eq!(next.read("/home/user/theirs.txt").unwrap(), b"t");
        assert_eq!(next.read("/home/user/ours.txt").unwrap(), b"o");
        assert_eq!(next.read("/home/user/shared.txt").unwrap(), b"new");
        assert!(next.exists("/home/user/dir"));
        assert!(!next.exists("/home/user/readme.txt"));

        // What this tab deletes is gone, the other's files stay.
        let undone = state(&|vfs| vfs.remove("/home/user/shared.txt").unwrap());
        merged.merge(&ours, &undone);
        assert!(!merged.files.contains_key("/home/user/shared.txt"));
        assert!(!merged.files.contains_key("/home/user/ours.txt"));
        assert!(merged.files.contains_key("/home/user/theirs.txt"));
    }

    /// One tab saved a file in a directory the other deleted.
    #[test]
    fn a_file_outlives_its_directory() {
        let json = r#"{"version":1,"files":{"/home/user/a/b/c.txt":"aGk="}}"#;
        let mut vfs = shipped();
        apply(&mut vfs, json).unwrap();
        assert_eq!(vfs.read("/home/user/a/b/c.txt").unwrap(), b"hi");
    }

    #[test]
    fn a_shipped_file_replaced_by_a_directory_survives() {
        let mut vfs = shipped();
        vfs.remove("/home/user/readme.txt").unwrap();
        vfs.mkdir("/home/user/readme.txt").unwrap();
        vfs.write("/home/user/readme.txt/a", b"mine").unwrap();
        assert_eq!(fingerprint(&reload(&vfs)), fingerprint(&vfs));
    }

    #[test]
    fn shipped_files_are_not_saved() {
        let (saved, _) = Baseline::of(&shipped()).diff(&shipped());
        assert!(saved.files.is_empty() && saved.dirs.is_empty() && saved.removed.is_empty());
    }

    #[test]
    fn the_largest_files_are_left_out_when_space_runs_out() {
        let mut vfs = shipped();
        vfs.write("/home/user/big.wav", &vec![7; MAX_BYTES])
            .unwrap();
        vfs.write("/home/user/zz.txt", b"small").unwrap();
        let (saved, left_out) = Baseline::of(&shipped()).diff(&vfs);
        assert_eq!(left_out, ["/home/user/big.wav"]);
        assert!(saved.files.contains_key("/home/user/zz.txt"));
    }

    #[test]
    fn damaged_state_leaves_the_shipped_files() {
        for json in ["", "nonsense", "[]", "{}", r#"{"version":2,"files":{}}"#] {
            let mut vfs = shipped();
            assert!(apply(&mut vfs, json).is_err(), "{json}");
            assert_eq!(fingerprint(&vfs), fingerprint(&shipped()), "{json}");
        }
        // A readable state with entries that are not: the rest is restored.
        let json = r#"{"version":1,"files":{
            "/etc/version":"aGk=", "/home/user/../../etc/hostname":"aGk=",
            "/home/user/readme.txt/below":"aGk=", "/home/user/bad":"!!",
            "/home/user/good":"aGk="},
            "dirs":["/evil"],"removed":["/etc","/home/user"]}"#;
        let mut vfs = shipped();
        apply(&mut vfs, json).unwrap();
        assert_eq!(vfs.read("/home/user/good").unwrap(), b"hi");
        assert_ne!(vfs.read("/etc/version").unwrap(), b"hi");
        assert_ne!(vfs.read("/etc/hostname").unwrap(), b"hi");
        assert!(!vfs.exists("/home/user/bad") && !vfs.exists("/evil"));
        assert!(vfs.exists("/home/user/readme.txt"));
    }
}
