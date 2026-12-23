//! The same random operations on every `Vfs`: each step must succeed or fail
//! in all of them, and leave the same tree with the same contents.

#![allow(clippy::unwrap_used)]

use oasis_vfs::{EntryKind, GameAssetVfs, MemoryVfs, RealVfs, SubtreeVfs, Vfs};

/// Every path below `dir` with its kind, size and contents.
fn dump(vfs: &dyn Vfs, dir: &str, out: &mut Vec<String>) {
    let mut entries = vfs.readdir(dir).unwrap();
    entries.sort_by(|a, b| a.name.cmp(&b.name));
    for e in entries {
        let path = format!("{}/{}", dir.trim_end_matches('/'), e.name);
        assert_eq!(vfs.stat(&path).unwrap().kind, e.kind, "{path}");
        if e.kind == EntryKind::Directory {
            out.push(format!("{path}/"));
            dump(vfs, &path, out);
        } else {
            let data = vfs.read(&path).unwrap();
            assert_eq!(vfs.stat(&path).unwrap().size, data.len() as u64, "{path}");
            assert_eq!(e.size, data.len() as u64, "{path}");
            out.push(format!("{path} {}", String::from_utf8_lossy(&data)));
        }
    }
}

struct Rng(u64);

impl Rng {
    fn below(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % n as u64) as usize
    }

    /// Up to four segments of few names, so paths keep meeting.
    fn path(&mut self) -> String {
        const SEGMENTS: [&str; 9] = ["a", "b", "c", "a", "b", ".", "..", "", "a b"];
        let mut path = String::new();
        for i in 0..1 + self.below(4) {
            if i > 0 || self.below(8) > 0 {
                path.push('/');
            }
            path.push_str(SEGMENTS[self.below(SEGMENTS.len())]);
        }
        if self.below(10) == 0 {
            path.push('/');
        }
        path
    }
}

/// One operation; the outcome as text, without the error's wording.
fn step(vfs: &mut dyn Vfs, op: usize, a: &str, b: &str, n: usize) -> String {
    match op {
        0..=2 => format!("{}", vfs.write(a, format!("data{n}").as_bytes()).is_ok()),
        3..=4 => format!("{}", vfs.mkdir(a).is_ok()),
        5 => format!("{}", vfs.remove(a).is_ok()),
        6..=7 => format!("{}", vfs.rename(a, b).is_ok()),
        8 => format!("{:?}", vfs.read(a).ok()),
        9 => format!("{:?}", vfs.stat(a).ok().map(|m| m.kind)),
        10 => format!("{:?}", vfs.readdir(a).ok().map(|e| e.len())),
        _ => format!("{}", vfs.exists(a)),
    }
}

#[test]
fn every_vfs_agrees_on_random_operations() {
    for seed in 1..=8u64 {
        let mut rng = Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15));
        let dir = tempfile::tempdir().unwrap();
        let mut memory = MemoryVfs::new();
        let mut game = GameAssetVfs::new();
        let mut real = RealVfs::new(dir.path()).unwrap();
        let mut host = MemoryVfs::new();
        host.mkdir("/srv/ftp").unwrap();
        let mut log = Vec::new();
        for n in 0..120 {
            let (op, a, b) = (rng.below(12), rng.path(), rng.path());
            log.push(format!("{op} {a:?} {b:?}"));
            let want = step(&mut memory, op, &a, &b, n);
            let mut subtree = SubtreeVfs::new(&mut host, "/srv/ftp").unwrap();
            let others: [(&str, &mut dyn Vfs); 3] = [
                ("game asset", &mut game),
                ("real", &mut real),
                ("subtree", &mut subtree),
            ];
            let mut tree = Vec::new();
            dump(&memory, "/", &mut tree);
            for (name, vfs) in others {
                let got = step(vfs, op, &a, &b, n);
                assert_eq!(got, want, "{name}, seed {seed}, after {log:#?}");
                let mut its = Vec::new();
                dump(vfs, "/", &mut its);
                assert_eq!(its, tree, "{name}, seed {seed}, after {log:#?}");
            }
        }
    }
}
