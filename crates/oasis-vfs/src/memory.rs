//! In-memory VFS implementation.
//!
//! Useful for unit tests and ephemeral terminals. The entire file tree lives
//! in a `HashMap<String, Node>` where keys are normalized absolute paths.

use std::borrow::Cow;
use std::collections::BTreeMap;

use oasis_types::error::{OasisError, Result, VfsError};

use crate::{
    AccessMode, EntryKind, FilePermissions, RenamePlan, Vfs, VfsContext, VfsEntry, VfsMetadata,
    authorize_permission_change, normalize_path as normalize, parent_path as parent,
};

#[derive(Debug, Clone)]
enum Node {
    File(Vec<u8>),
    Dir,
}

/// A fully in-memory virtual file system.
#[derive(Debug)]
pub struct MemoryVfs {
    /// Map of normalized paths to file/directory nodes.
    nodes: BTreeMap<String, Node>,
    permissions: BTreeMap<String, FilePermissions>,
    /// Current user context for permission enforcement.
    ctx: VfsContext,
}

impl MemoryVfs {
    /// Create a new in-memory VFS with only the root directory.
    pub fn new() -> Self {
        let mut nodes = BTreeMap::new();
        nodes.insert("/".to_string(), Node::Dir);
        let mut permissions = BTreeMap::new();
        permissions.insert("/".to_string(), FilePermissions::default_dir());
        Self {
            nodes,
            permissions,
            ctx: VfsContext::default_user(),
        }
    }
}

impl MemoryVfs {
    /// Every node below directory `dir` (normalized, not `/`), parents
    /// before children: its path, and a file's contents (`None` for a
    /// directory). Borrows, and ignores permissions: for hosts that save
    /// and restore a tree.
    pub fn walk<'a>(&'a self, dir: &str) -> impl Iterator<Item = (&'a str, Option<&'a [u8]>)> {
        let prefix = format!("{dir}/");
        self.nodes
            .range(prefix.clone()..)
            .take_while(move |(path, _)| path.starts_with(&prefix))
            .map(|(path, node)| match node {
                Node::File(data) => (path.as_str(), Some(data.as_slice())),
                Node::Dir => (path.as_str(), None),
            })
    }
}

impl Default for MemoryVfs {
    fn default() -> Self {
        Self::new()
    }
}

impl MemoryVfs {
    /// Whether the current context has `mode` access to the existing
    /// normalized `path` (`None` if it does not exist). Borrows the stored
    /// permissions instead of cloning them through `get_permissions`.
    fn allows(&self, path: &str, mode: AccessMode) -> Option<bool> {
        let node = self.nodes.get(path)?;
        Some(match self.permissions.get(path) {
            Some(perms) => perms.allows(&self.ctx, mode),
            None => match node {
                Node::Dir => FilePermissions::default_dir().allows(&self.ctx, mode),
                Node::File(_) => FilePermissions::default_file().allows(&self.ctx, mode),
            },
        })
    }

    /// `crate::check_ancestors_searchable` without a context clone, permission
    /// clone or discarded "no such path" error per ancestor (this runs on
    /// every read and write).
    fn check_ancestors(&self, path: &str) -> Result<()> {
        if self.ctx.is_root {
            return Ok(());
        }
        let ancestors =
            std::iter::once("/").chain(path.match_indices('/').skip(1).map(|(i, _)| &path[..i]));
        for dir in ancestors.filter(|d| *d != path) {
            if self.allows(dir, AccessMode::Execute) == Some(false) {
                return Err(OasisError::Vfs(format!("permission denied: {dir}").into()));
            }
        }
        Ok(())
    }

    /// Fail unless `path` is an existing directory (the parent check of
    /// `write` / `mkdir`: nothing may be created beneath a file).
    fn require_dir(&self, path: &str) -> Result<()> {
        match self.nodes.get(path) {
            Some(Node::Dir) => Ok(()),
            Some(Node::File(_)) => Err(VfsError::NotADirectory { path: path.into() }.into()),
            None => Err(OasisError::Vfs(
                format!("parent directory does not exist: {path}").into(),
            )),
        }
    }
}

impl Vfs for MemoryVfs {
    fn vfs_type(&self) -> &'static str {
        "MemoryVfs"
    }

    fn readdir(&self, path: &str) -> Result<Vec<VfsEntry>> {
        let path = normalize(path)?;
        self.check_ancestors(&path)?;
        match self.nodes.get(path.as_ref()) {
            Some(Node::Dir) => {
                self.check_permission(path.as_ref(), AccessMode::Read)?;
            },
            Some(Node::File(_)) => {
                return Err(OasisError::Vfs(format!("not a directory: {path}").into()));
            },
            None => {
                return Err(OasisError::Vfs(format!("no such directory: {path}").into()));
            },
        }

        let prefix = if path.as_ref() == "/" {
            Cow::Borrowed("/")
        } else {
            Cow::Owned(format!("{path}/"))
        };

        // BTreeMap iteration is already sorted by key, so entries come out
        // in lexicographic order. We can use range to narrow the scan.
        let prefix_str = prefix.as_ref().to_string();
        let mut entries = Vec::new();
        for (key, node) in self.nodes.range(prefix_str.clone()..) {
            // Stop once we've passed the prefix.
            if !key.starts_with(&prefix_str) {
                break;
            }
            // Direct child only: non-empty name with no `/` after the prefix.
            let rest = &key[prefix_str.len()..];
            if !rest.is_empty() && !rest.contains('/') {
                entries.push(VfsEntry {
                    name: rest.to_string(),
                    kind: match node {
                        Node::Dir => EntryKind::Directory,
                        Node::File(_) => EntryKind::File,
                    },
                    size: match node {
                        Node::File(data) => data.len() as u64,
                        Node::Dir => 0,
                    },
                });
            }
        }
        // BTreeMap gives us sorted keys, but child names are sorted by full
        // path which is the same as sorting by name when they share a prefix.
        Ok(entries)
    }

    fn read(&self, path: &str) -> Result<Vec<u8>> {
        let path = normalize(path)?;
        self.check_ancestors(&path)?;
        match self.nodes.get(path.as_ref()) {
            Some(Node::File(data)) => {
                self.check_permission(path.as_ref(), AccessMode::Read)?;
                Ok(data.clone())
            },
            Some(Node::Dir) => Err(OasisError::Vfs(format!("is a directory: {path}").into())),
            None => Err(OasisError::Vfs(format!("no such file: {path}").into())),
        }
    }

    fn write(&mut self, path: &str, data: &[u8]) -> Result<()> {
        let path = normalize(path)?;
        self.check_ancestors(&path)?;
        // Ensure parent directory exists.
        let par = parent(&path);
        self.require_dir(par)?;
        // Check parent directory write permission.
        self.check_permission(par, AccessMode::Write)?;
        // Check target file write permission (if it already exists).
        match self.nodes.get(path.as_ref()) {
            Some(Node::Dir) => {
                return Err(VfsError::IsDirectory {
                    path: path.into_owned(),
                }
                .into());
            },
            Some(Node::File(_)) => self.check_permission(path.as_ref(), AccessMode::Write)?,
            None => {},
        }
        let owned = path.into_owned();
        self.permissions
            .entry(owned.clone())
            .or_insert_with(FilePermissions::default_file);
        self.nodes.insert(owned, Node::File(data.to_vec()));
        Ok(())
    }

    fn stat(&self, path: &str) -> Result<VfsMetadata> {
        let path = normalize(path)?;
        match self.nodes.get(path.as_ref()) {
            Some(Node::File(data)) => Ok(VfsMetadata {
                kind: EntryKind::File,
                size: data.len() as u64,
            }),
            Some(Node::Dir) => Ok(VfsMetadata {
                kind: EntryKind::Directory,
                size: 0,
            }),
            None => Err(OasisError::Vfs(format!("no such path: {path}").into())),
        }
    }

    fn mkdir(&mut self, path: &str) -> Result<()> {
        let path = normalize(path)?;
        self.check_ancestors(&path)?;
        match self.nodes.get(path.as_ref()) {
            Some(Node::Dir) => return Ok(()), // Already exists, no error.
            Some(Node::File(_)) => {
                return Err(OasisError::Vfs(format!("file exists: {path}").into()));
            },
            None => {},
        }
        // Ensure parent exists (create parents recursively).
        let par = parent(&path).to_string();
        if !self.nodes.contains_key(&par) {
            self.mkdir(&par)?;
        }
        self.require_dir(&par)?;
        // Check parent directory write permission.
        self.check_permission(&par, AccessMode::Write)?;
        let owned = path.into_owned();
        self.permissions
            .entry(owned.clone())
            .or_insert_with(FilePermissions::default_dir);
        self.nodes.insert(owned, Node::Dir);
        Ok(())
    }

    fn remove(&mut self, path: &str) -> Result<()> {
        let path = normalize(path)?;
        if path.as_ref() == "/" {
            return Err(OasisError::Vfs("cannot remove root".into()));
        }
        self.check_ancestors(&path)?;
        if !self.nodes.contains_key(path.as_ref()) {
            return Err(VfsError::NotFound {
                path: path.into_owned(),
            }
            .into());
        }
        // Check parent directory write permission, then the target's own.
        let par = parent(&path);
        self.check_permission(par, AccessMode::Write)?;
        self.check_permission(path.as_ref(), AccessMode::Write)?;
        match self.nodes.get(path.as_ref()) {
            Some(Node::Dir) => {
                // Check that directory is empty using BTreeMap range scan.
                let prefix = format!("{path}/");
                let has_children = self
                    .nodes
                    .range(prefix.clone()..)
                    .next()
                    .is_some_and(|(k, _)| k.starts_with(&prefix));
                if has_children {
                    return Err(OasisError::Vfs(
                        format!("directory not empty: {path}").into(),
                    ));
                }
            },
            Some(Node::File(_)) => {},
            None => {
                return Err(OasisError::Vfs(format!("no such path: {path}").into()));
            },
        }
        let ps = path.as_ref().to_string();
        self.nodes.remove(&ps);
        self.permissions.remove(&ps);
        Ok(())
    }

    fn rename(&mut self, from: &str, to: &str) -> Result<()> {
        let from = normalize(from)?;
        let to = normalize(to)?;
        self.check_ancestors(&from)?;
        self.check_ancestors(&to)?;
        if self.validate_rename(&from, &to)? == RenamePlan::NoOp {
            return Ok(());
        }
        // Renaming rewrites an entry in both parent directories.
        self.check_permission(parent(&from), AccessMode::Write)?;
        self.check_permission(parent(&to), AccessMode::Write)?;
        // Collect all entries to move: the source itself plus, for a
        // directory, every key under `from/` (a contiguous BTreeMap range).
        let from_str = from.as_ref().to_string();
        let prefix = format!("{from_str}/");
        let mut keys_to_move = vec![from_str.clone()];
        keys_to_move.extend(
            self.nodes
                .range(prefix.clone()..)
                .map(|(k, _)| k)
                .take_while(|k| k.starts_with(&prefix))
                .cloned(),
        );
        let to_str = to.into_owned();
        for old_key in keys_to_move {
            let new_key = if old_key == from_str {
                to_str.clone()
            } else {
                format!("{to_str}{}", &old_key[from_str.len()..])
            };
            if let Some(node) = self.nodes.remove(&old_key) {
                self.nodes.insert(new_key.clone(), node);
            }
            if let Some(perms) = self.permissions.remove(&old_key) {
                self.permissions.insert(new_key, perms);
            }
        }
        Ok(())
    }

    fn exists(&self, path: &str) -> bool {
        normalize(path).is_ok_and(|path| self.nodes.contains_key(path.as_ref()))
    }

    fn get_permissions(&self, path: &str) -> Result<FilePermissions> {
        let path = normalize(path)?;
        if !self.nodes.contains_key(path.as_ref()) {
            return Err(OasisError::Vfs(format!("no such path: {path}").into()));
        }
        Ok(self
            .permissions
            .get(path.as_ref())
            .cloned()
            .unwrap_or_else(|| match self.nodes.get(path.as_ref()) {
                Some(Node::Dir) => FilePermissions::default_dir(),
                _ => FilePermissions::default_file(),
            }))
    }

    fn set_permissions(&mut self, path: &str, perms: FilePermissions) -> Result<()> {
        let path = normalize(path)?;
        let current = self.get_permissions(&path)?;
        authorize_permission_change(&self.ctx, &path, &current)?;
        self.permissions.insert(path.into_owned(), perms);
        Ok(())
    }

    fn check_permission(&self, path: &str, mode: AccessMode) -> Result<()> {
        if self.ctx.is_root {
            return Ok(());
        }
        let path = normalize(path)?;
        match self.allows(&path, mode) {
            Some(true) => Ok(()),
            Some(false) => Err(OasisError::Vfs(format!("permission denied: {path}").into())),
            None => Err(OasisError::Vfs(format!("no such path: {path}").into())),
        }
    }

    fn context(&self) -> VfsContext {
        self.ctx.clone()
    }

    fn set_context(&mut self, ctx: VfsContext) {
        self.ctx = ctx;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn root_exists() {
        let vfs = MemoryVfs::new();
        assert!(vfs.exists("/"));
    }

    #[test]
    fn walk_visits_a_subtree_parents_first() {
        let mut vfs = MemoryVfs::new();
        for dir in ["/a", "/a/b", "/a-c", "/z"] {
            vfs.mkdir(dir).unwrap();
        }
        vfs.write("/a/b/f", b"x").unwrap();
        vfs.write("/a-c/g", b"y").unwrap();
        let seen: Vec<_> = vfs.walk("/a").collect();
        assert_eq!(seen, [("/a/b", None), ("/a/b/f", Some(&b"x"[..]))]);
        assert_eq!(vfs.walk("/a/b/f").count(), 0);
    }

    #[test]
    fn mkdir_and_readdir() {
        let mut vfs = MemoryVfs::new();
        vfs.mkdir("/home").unwrap();
        vfs.mkdir("/home/user").unwrap();
        let entries = vfs.readdir("/").unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].name, "home");
        assert_eq!(entries[0].kind, EntryKind::Directory);
    }

    #[test]
    fn write_and_read() {
        let mut vfs = MemoryVfs::new();
        vfs.mkdir("/tmp").unwrap();
        vfs.write("/tmp/test.txt", b"hello world").unwrap();
        let data = vfs.read("/tmp/test.txt").unwrap();
        assert_eq!(data, b"hello world");
    }

    #[test]
    fn stat_file() {
        let mut vfs = MemoryVfs::new();
        vfs.mkdir("/data").unwrap();
        vfs.write("/data/f.bin", &[1, 2, 3]).unwrap();
        let meta = vfs.stat("/data/f.bin").unwrap();
        assert_eq!(meta.kind, EntryKind::File);
        assert_eq!(meta.size, 3);
    }

    #[test]
    fn stat_dir() {
        let mut vfs = MemoryVfs::new();
        vfs.mkdir("/etc").unwrap();
        let meta = vfs.stat("/etc").unwrap();
        assert_eq!(meta.kind, EntryKind::Directory);
    }

    #[test]
    fn remove_file() {
        let mut vfs = MemoryVfs::new();
        vfs.mkdir("/tmp").unwrap();
        vfs.write("/tmp/x", b"data").unwrap();
        assert!(vfs.exists("/tmp/x"));
        vfs.remove("/tmp/x").unwrap();
        assert!(!vfs.exists("/tmp/x"));
    }

    #[test]
    fn remove_empty_dir() {
        let mut vfs = MemoryVfs::new();
        vfs.mkdir("/empty").unwrap();
        vfs.remove("/empty").unwrap();
        assert!(!vfs.exists("/empty"));
    }

    #[test]
    fn remove_nonempty_dir_fails() {
        let mut vfs = MemoryVfs::new();
        vfs.mkdir("/dir").unwrap();
        vfs.write("/dir/file", b"x").unwrap();
        assert!(vfs.remove("/dir").is_err());
    }

    #[test]
    fn remove_root_fails() {
        let mut vfs = MemoryVfs::new();
        assert!(vfs.remove("/").is_err());
    }

    #[test]
    fn write_without_parent_fails() {
        let mut vfs = MemoryVfs::new();
        assert!(vfs.write("/no/such/dir/file", b"x").is_err());
    }

    #[test]
    fn read_nonexistent_fails() {
        let vfs = MemoryVfs::new();
        assert!(vfs.read("/nope").is_err());
    }

    #[test]
    fn readdir_on_file_fails() {
        let mut vfs = MemoryVfs::new();
        vfs.write("/file", b"data").unwrap();
        assert!(vfs.readdir("/file").is_err());
    }

    #[test]
    fn mkdir_creates_parents() {
        let mut vfs = MemoryVfs::new();
        vfs.mkdir("/a/b/c").unwrap();
        assert!(vfs.exists("/a"));
        assert!(vfs.exists("/a/b"));
        assert!(vfs.exists("/a/b/c"));
    }

    #[test]
    fn normalize_paths() {
        let mut vfs = MemoryVfs::new();
        vfs.mkdir("/dir/").unwrap();
        assert!(vfs.exists("/dir"));
        vfs.write("//dir//file", b"ok").unwrap();
        let data = vfs.read("/dir/file").unwrap();
        assert_eq!(data, b"ok");
    }

    #[test]
    fn readdir_only_direct_children() {
        let mut vfs = MemoryVfs::new();
        vfs.mkdir("/a/b/c").unwrap();
        vfs.write("/a/file.txt", b"hi").unwrap();
        let entries = vfs.readdir("/a").unwrap();
        let names: Vec<&str> = entries.iter().map(|e| e.name.as_str()).collect();
        assert!(names.contains(&"b"));
        assert!(names.contains(&"file.txt"));
        assert!(!names.contains(&"c")); // c is a grandchild
    }

    #[test]
    fn overwrite_file() {
        let mut vfs = MemoryVfs::new();
        vfs.write("/file", b"old").unwrap();
        vfs.write("/file", b"new content").unwrap();
        assert_eq!(vfs.read("/file").unwrap(), b"new content");
    }

    // -- robustness / edge cases ----------------------------------------

    #[test]
    fn dotdot_is_resolved_lexically() {
        let mut vfs = MemoryVfs::new();
        vfs.mkdir("/a/b").unwrap();
        // /a/b/../c/file is /a/c/file, whose parent does not exist.
        assert!(vfs.write("/a/b/../c/file", b"data").is_err());
        vfs.write("/a/b/../file", b"data").unwrap();
        assert_eq!(vfs.read("/a/file").unwrap(), b"data");
        // No literal `..` entry is ever created.
        assert_eq!(vfs.readdir("/a/b").unwrap().len(), 0);
    }

    #[test]
    fn dot_component_in_path() {
        let mut vfs = MemoryVfs::new();
        vfs.mkdir("/dir").unwrap();
        // /dir/./file is /dir/file.
        vfs.write("/dir/./file", b"data").unwrap();
        assert_eq!(vfs.read("/dir/file").unwrap(), b"data");
    }

    #[test]
    fn write_onto_directory_keeps_the_directory() {
        let mut vfs = MemoryVfs::new();
        vfs.mkdir("/dir/sub").unwrap();
        assert!(vfs.write("/dir", b"data").is_err());
        assert_eq!(vfs.stat("/dir").unwrap().kind, EntryKind::Directory);
        assert!(vfs.exists("/dir/sub"));
    }

    #[test]
    fn nothing_is_created_beneath_a_file() {
        let mut vfs = MemoryVfs::new();
        vfs.write("/f", b"x").unwrap();
        assert!(vfs.write("/f/child", b"y").is_err());
        assert!(vfs.mkdir("/f/sub").is_err());
        assert!(vfs.mkdir("/f").is_err(), "mkdir onto a file");
        assert_eq!(vfs.read("/f").unwrap(), b"x");
        assert!(!vfs.exists("/f/child") && !vfs.exists("/f/sub"));
    }

    #[test]
    fn special_characters_in_filename() {
        let mut vfs = MemoryVfs::new();
        vfs.write("/file with spaces.txt", b"ok").unwrap();
        assert_eq!(vfs.read("/file with spaces.txt").unwrap(), b"ok");
    }

    #[test]
    fn unicode_in_filename() {
        let mut vfs = MemoryVfs::new();
        vfs.write("/\u{1F600}_emoji.txt", b"smiley").unwrap();
        assert_eq!(vfs.read("/\u{1F600}_emoji.txt").unwrap(), b"smiley");
    }

    #[test]
    fn filename_with_dots() {
        let mut vfs = MemoryVfs::new();
        vfs.write("/file.tar.gz", b"archive").unwrap();
        assert_eq!(vfs.read("/file.tar.gz").unwrap(), b"archive");
    }

    #[test]
    fn empty_filename_component() {
        // Path with empty component: /dir//file -> normalize collapses to /dir/file.
        let mut vfs = MemoryVfs::new();
        vfs.mkdir("/dir").unwrap();
        vfs.write("/dir//file", b"data").unwrap();
        assert_eq!(vfs.read("/dir/file").unwrap(), b"data");
    }

    #[test]
    fn write_empty_data() {
        let mut vfs = MemoryVfs::new();
        vfs.write("/empty", b"").unwrap();
        assert_eq!(vfs.read("/empty").unwrap(), b"");
        assert!(vfs.exists("/empty"));
    }

    #[test]
    fn write_large_file() {
        let mut vfs = MemoryVfs::new();
        let data = vec![0xFFu8; 1_000_000]; // 1MB
        vfs.write("/big", &data).unwrap();
        assert_eq!(vfs.read("/big").unwrap().len(), 1_000_000);
    }

    #[test]
    fn readdir_empty_dir() {
        let mut vfs = MemoryVfs::new();
        vfs.mkdir("/empty_dir").unwrap();
        let entries = vfs.readdir("/empty_dir").unwrap();
        assert!(entries.is_empty());
    }

    #[test]
    fn readdir_root() {
        let vfs = MemoryVfs::new();
        let entries = vfs.readdir("/").unwrap();
        // Fresh VFS has no children of root.
        assert!(entries.is_empty());
    }

    #[test]
    fn mkdir_existing_dir_is_ok() {
        let mut vfs = MemoryVfs::new();
        vfs.mkdir("/dir").unwrap();
        // Creating same directory again should be idempotent.
        vfs.mkdir("/dir").unwrap();
        assert!(vfs.exists("/dir"));
    }

    #[test]
    fn remove_file_then_readd() {
        let mut vfs = MemoryVfs::new();
        vfs.write("/file", b"first").unwrap();
        vfs.remove("/file").unwrap();
        assert!(!vfs.exists("/file"));
        vfs.write("/file", b"second").unwrap();
        assert_eq!(vfs.read("/file").unwrap(), b"second");
    }

    #[test]
    fn remove_nonexistent_fails() {
        let mut vfs = MemoryVfs::new();
        assert!(vfs.remove("/ghost").is_err());
    }

    #[test]
    fn deeply_nested_dirs() {
        let mut vfs = MemoryVfs::new();
        let path: String = (0..50).map(|i| format!("/d{i}")).collect();
        vfs.mkdir(&path).unwrap();
        assert!(vfs.exists(&path));
        vfs.write(&format!("{path}/leaf.txt"), b"deep").unwrap();
        assert_eq!(vfs.read(&format!("{path}/leaf.txt")).unwrap(), b"deep");
    }

    #[test]
    fn write_to_dir_path_fails() {
        let mut vfs = MemoryVfs::new();
        vfs.mkdir("/dir").unwrap();
        assert!(vfs.write("/dir", b"data").is_err());
        assert_eq!(vfs.stat("/dir").unwrap().kind, EntryKind::Directory);
    }

    #[test]
    fn read_dir_as_file_fails() {
        let mut vfs = MemoryVfs::new();
        vfs.mkdir("/dir").unwrap();
        assert!(vfs.read("/dir").is_err());
    }

    #[test]
    fn many_files_in_one_dir() {
        let mut vfs = MemoryVfs::new();
        vfs.mkdir("/dir").unwrap();
        for i in 0..200 {
            vfs.write(&format!("/dir/file_{i}"), b"x").unwrap();
        }
        let entries = vfs.readdir("/dir").unwrap();
        assert_eq!(entries.len(), 200);
    }

    // -- Path traversal attack tests --

    #[test]
    fn traversal_dotdot_at_root() {
        let mut vfs = MemoryVfs::new();
        // Attempting /../etc/passwd should not access outside root.
        let result = vfs.write("/../etc/passwd", b"hacked");
        assert!(result.is_err());
    }

    #[test]
    fn traversal_multiple_dotdot() {
        let mut vfs = MemoryVfs::new();
        vfs.mkdir("/a/b/c").unwrap();
        // ../../.. should not resolve and create entries.
        let result = vfs.write("/a/b/c/../../../etc/shadow", b"data");
        assert!(result.is_err());
    }

    #[test]
    fn traversal_encoded_dots_literal() {
        let mut vfs = MemoryVfs::new();
        // These are literal filenames, not traversal.
        vfs.mkdir("/..hidden").unwrap();
        assert!(vfs.exists("/..hidden"));
    }

    #[test]
    fn traversal_read_dotdot() {
        let vfs = MemoryVfs::new();
        assert!(vfs.read("/../etc/passwd").is_err());
    }

    #[test]
    fn traversal_stat_dotdot() {
        let vfs = MemoryVfs::new();
        assert!(vfs.stat("/../../../etc/shadow").is_err());
    }

    #[test]
    fn traversal_readdir_dotdot() {
        let vfs = MemoryVfs::new();
        assert!(vfs.readdir("/..").is_err());
    }

    #[test]
    fn traversal_remove_dotdot() {
        let mut vfs = MemoryVfs::new();
        assert!(vfs.remove("/..").is_err());
    }

    #[test]
    fn traversal_mkdir_dotdot() {
        let mut vfs = MemoryVfs::new();
        // `/a/../b` is `/b`: `..` is resolved, never stored literally.
        vfs.mkdir("/a/../b").unwrap();
        assert!(vfs.exists("/b"));
        assert!(!vfs.exists("/a"));
        // Climbing above the root is an error, not a clamp.
        assert!(vfs.mkdir("/../c").is_err());
        assert!(!vfs.exists("/c"));
    }

    #[test]
    fn nul_byte_in_path_is_rejected() {
        let mut vfs = MemoryVfs::new();
        assert!(vfs.write("/a\0b", b"x").is_err());
        assert!(vfs.mkdir("/d\0").is_err());
        assert!(!vfs.exists("/a\0b"));
        assert!(vfs.readdir("/").unwrap().is_empty());
    }

    // -- Concurrent access simulation tests --

    #[test]
    fn write_overwrite_consistency() {
        let mut vfs = MemoryVfs::new();
        vfs.write("/shared", b"version1").unwrap();
        vfs.write("/shared", b"version2").unwrap();
        assert_eq!(vfs.read("/shared").unwrap(), b"version2");
    }

    #[test]
    fn readdir_consistency_after_mutation() {
        let mut vfs = MemoryVfs::new();
        vfs.mkdir("/dir").unwrap();
        vfs.write("/dir/a", b"x").unwrap();
        vfs.write("/dir/b", b"y").unwrap();

        let entries = vfs.readdir("/dir").unwrap();
        assert_eq!(entries.len(), 2);

        vfs.remove("/dir/a").unwrap();
        let entries = vfs.readdir("/dir").unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].name, "b");
    }

    #[test]
    fn remove_then_mkdir_same_path() {
        let mut vfs = MemoryVfs::new();
        vfs.mkdir("/reuse").unwrap();
        vfs.remove("/reuse").unwrap();
        vfs.mkdir("/reuse").unwrap();
        assert!(vfs.exists("/reuse"));
    }

    #[test]
    fn chmod_enforces_readonly() {
        let mut vfs = MemoryVfs::new();
        vfs.write("/file", b"data").unwrap();
        vfs.set_permissions(
            "/file",
            FilePermissions {
                owner: "oasis".to_string(),
                mode: 0o444,
            },
        )
        .unwrap();
        assert!(vfs.write("/file", b"new").is_err());
        assert_eq!(vfs.read("/file").unwrap(), b"data");
    }

    #[test]
    fn chmod_restore_write() {
        let mut vfs = MemoryVfs::new();
        vfs.write("/file", b"data").unwrap();
        vfs.set_permissions(
            "/file",
            FilePermissions {
                owner: "oasis".to_string(),
                mode: 0o444,
            },
        )
        .unwrap();
        assert!(vfs.write("/file", b"new").is_err());
        vfs.set_permissions(
            "/file",
            FilePermissions {
                owner: "oasis".to_string(),
                mode: 0o644,
            },
        )
        .unwrap();
        vfs.write("/file", b"new").unwrap();
        assert_eq!(vfs.read("/file").unwrap(), b"new");
    }

    #[test]
    fn chown_sets_owner() {
        let mut vfs = MemoryVfs::new();
        vfs.write("/file", b"data").unwrap();
        vfs.set_permissions(
            "/file",
            FilePermissions {
                owner: "root".to_string(),
                mode: 0o644,
            },
        )
        .unwrap();
        let perms = vfs.get_permissions("/file").unwrap();
        assert_eq!(perms.owner, "root");
    }

    #[test]
    fn readonly_dir_blocks_write() {
        let mut vfs = MemoryVfs::new();
        vfs.mkdir("/locked").unwrap();
        vfs.set_permissions(
            "/locked",
            FilePermissions {
                owner: "oasis".to_string(),
                mode: 0o555, // read + execute, no write
            },
        )
        .unwrap();
        assert!(vfs.write("/locked/new_file", b"data").is_err());
    }

    #[test]
    fn readonly_dir_blocks_mkdir() {
        let mut vfs = MemoryVfs::new();
        vfs.mkdir("/locked").unwrap();
        vfs.set_permissions(
            "/locked",
            FilePermissions {
                owner: "oasis".to_string(),
                mode: 0o555,
            },
        )
        .unwrap();
        assert!(vfs.mkdir("/locked/subdir").is_err());
    }

    #[test]
    fn readonly_dir_blocks_remove() {
        let mut vfs = MemoryVfs::new();
        vfs.mkdir("/locked").unwrap();
        vfs.write("/locked/file", b"data").unwrap();
        vfs.set_permissions(
            "/locked",
            FilePermissions {
                owner: "oasis".to_string(),
                mode: 0o555,
            },
        )
        .unwrap();
        assert!(vfs.remove("/locked/file").is_err());
    }

    #[test]
    fn readonly_file_blocks_remove() {
        let mut vfs = MemoryVfs::new();
        vfs.write("/file", b"data").unwrap();
        vfs.set_permissions(
            "/file",
            FilePermissions {
                owner: "oasis".to_string(),
                mode: 0o444,
            },
        )
        .unwrap();
        assert!(vfs.remove("/file").is_err());
    }

    #[test]
    fn permissions_removed_on_delete() {
        let mut vfs = MemoryVfs::new();
        vfs.write("/tmp_file", b"data").unwrap();
        vfs.set_permissions(
            "/tmp_file",
            FilePermissions {
                owner: "oasis".to_string(),
                mode: 0o700,
            },
        )
        .unwrap();
        vfs.remove("/tmp_file").unwrap();
        assert!(vfs.get_permissions("/tmp_file").is_err());
    }

    #[test]
    fn rename_file() {
        let mut vfs = MemoryVfs::new();
        vfs.mkdir("/src").unwrap();
        vfs.mkdir("/dst").unwrap();
        vfs.write("/src/file.txt", b"hello").unwrap();
        vfs.rename("/src/file.txt", "/dst/moved.txt").unwrap();
        assert!(!vfs.exists("/src/file.txt"));
        assert_eq!(vfs.read("/dst/moved.txt").unwrap(), b"hello");
    }

    #[test]
    fn rename_directory_moves_children() {
        let mut vfs = MemoryVfs::new();
        vfs.mkdir("/old/sub").unwrap();
        vfs.write("/old/sub/file.txt", b"data").unwrap();
        vfs.rename("/old", "/new").unwrap();
        assert!(!vfs.exists("/old"));
        assert!(!vfs.exists("/old/sub"));
        assert!(!vfs.exists("/old/sub/file.txt"));
        assert!(vfs.exists("/new"));
        assert!(vfs.exists("/new/sub"));
        assert_eq!(vfs.read("/new/sub/file.txt").unwrap(), b"data");
    }

    #[test]
    fn rename_preserves_permissions() {
        let mut vfs = MemoryVfs::new();
        vfs.write("/file", b"data").unwrap();
        vfs.set_permissions(
            "/file",
            FilePermissions {
                owner: "root".to_string(),
                mode: 0o600,
            },
        )
        .unwrap();
        vfs.rename("/file", "/moved").unwrap();
        let perms = vfs.get_permissions("/moved").unwrap();
        assert_eq!(perms.owner, "root");
        assert_eq!(perms.mode, 0o600);
    }

    #[test]
    fn rename_nonexistent_fails() {
        let mut vfs = MemoryVfs::new();
        assert!(vfs.rename("/ghost", "/dest").is_err());
    }

    #[test]
    fn rename_missing_dest_parent_fails() {
        let mut vfs = MemoryVfs::new();
        vfs.write("/file", b"data").unwrap();
        assert!(vfs.rename("/file", "/no/such/dir/file").is_err());
    }

    // -- User-aware permission enforcement tests --

    #[test]
    fn read_denied_for_non_owner_without_other_read() {
        let mut vfs = MemoryVfs::new();
        vfs.write("/secret", b"classified").unwrap();
        // Owner "oasis" with mode 0o600 -- no other-read bit.
        vfs.set_permissions(
            "/secret",
            FilePermissions {
                owner: "oasis".to_string(),
                mode: 0o600,
            },
        )
        .unwrap();
        // Switch to a different user.
        vfs.set_context(VfsContext {
            current_user: "guest".to_string(),
            is_root: false,
        });
        assert!(vfs.read("/secret").is_err());
    }

    #[test]
    fn read_allowed_for_non_owner_with_other_read() {
        let mut vfs = MemoryVfs::new();
        vfs.write("/public", b"hello").unwrap();
        // Mode 0o644 has other-read bit set.
        vfs.set_context(VfsContext {
            current_user: "guest".to_string(),
            is_root: false,
        });
        assert_eq!(vfs.read("/public").unwrap(), b"hello");
    }

    #[test]
    fn write_denied_for_non_owner_without_other_write() {
        let mut vfs = MemoryVfs::new();
        vfs.write("/file", b"data").unwrap();
        // Mode 0o644: owner rw, other r only.
        vfs.set_context(VfsContext {
            current_user: "guest".to_string(),
            is_root: false,
        });
        assert!(vfs.write("/file", b"hacked").is_err());
    }

    #[test]
    fn write_allowed_for_non_owner_with_other_write() {
        let mut vfs = MemoryVfs::new();
        vfs.mkdir("/tmp").unwrap();
        // Make /tmp world-writable so guest can write into it.
        vfs.set_permissions(
            "/tmp",
            FilePermissions {
                owner: "oasis".to_string(),
                mode: 0o777,
            },
        )
        .unwrap();
        vfs.write("/tmp/shared", b"data").unwrap();
        vfs.set_permissions(
            "/tmp/shared",
            FilePermissions {
                owner: "oasis".to_string(),
                mode: 0o666, // everyone can read+write
            },
        )
        .unwrap();
        vfs.set_context(VfsContext {
            current_user: "guest".to_string(),
            is_root: false,
        });
        vfs.write("/tmp/shared", b"updated").unwrap();
        assert_eq!(vfs.read("/tmp/shared").unwrap(), b"updated");
    }

    #[test]
    fn root_bypasses_all_permission_checks() {
        let mut vfs = MemoryVfs::new();
        vfs.write("/locked", b"data").unwrap();
        vfs.set_permissions(
            "/locked",
            FilePermissions {
                owner: "oasis".to_string(),
                mode: 0o000, // no permissions at all
            },
        )
        .unwrap();
        vfs.set_context(VfsContext::root());
        // Root can read, write, and remove despite 0o000 mode.
        assert_eq!(vfs.read("/locked").unwrap(), b"data");
        vfs.write("/locked", b"new").unwrap();
        assert_eq!(vfs.read("/locked").unwrap(), b"new");
    }

    #[test]
    fn readdir_denied_for_non_owner_without_other_read() {
        let mut vfs = MemoryVfs::new();
        vfs.mkdir("/private").unwrap();
        vfs.set_permissions(
            "/private",
            FilePermissions {
                owner: "oasis".to_string(),
                mode: 0o700,
            },
        )
        .unwrap();
        vfs.set_context(VfsContext {
            current_user: "guest".to_string(),
            is_root: false,
        });
        assert!(vfs.readdir("/private").is_err());
    }

    #[test]
    fn default_context_is_oasis_user() {
        let vfs = MemoryVfs::new();
        let ctx = vfs.context();
        assert_eq!(ctx.current_user, "oasis");
        assert!(!ctx.is_root);
    }

    #[test]
    fn chown_then_deny_original_owner() {
        let mut vfs = MemoryVfs::new();
        vfs.write("/file", b"data").unwrap();
        // Change owner to "admin" with mode 0o600.
        vfs.set_permissions(
            "/file",
            FilePermissions {
                owner: "admin".to_string(),
                mode: 0o600,
            },
        )
        .unwrap();
        // Default user "oasis" is no longer the owner, other bits = 0.
        assert!(vfs.read("/file").is_err());
        assert!(vfs.write("/file", b"nope").is_err());
    }

    mod prop {
        use super::*;
        use proptest::prelude::*;

        proptest! {
            #[test]
            fn normalize_is_idempotent(path in "[/a-z0-9_.]{1,50}") {
                let Ok(once) = normalize(&path) else { return Ok(()) };
                let twice = normalize(&once).unwrap();
                prop_assert_eq!(&once, &twice, "normalize must be idempotent");
            }

            #[test]
            fn normalize_never_has_double_slashes(path in "[/a-z0-9_.]{1,50}") {
                let Ok(normed) = normalize(&path) else { return Ok(()) };
                prop_assert!(
                    !normed.contains("//"),
                    "normalized path must not contain //: {normed}"
                );
            }

            #[test]
            fn normalize_starts_with_slash(path in "[a-z0-9_./]{0,50}") {
                let Ok(normed) = normalize(&path) else { return Ok(()) };
                prop_assert!(
                    normed.starts_with('/'),
                    "normalized path must start with /: {normed}"
                );
            }

            #[test]
            fn normalize_no_trailing_slash_unless_root(path in "[/a-z0-9_.]{1,50}") {
                let Ok(normed) = normalize(&path) else { return Ok(()) };
                if normed != "/" {
                    prop_assert!(
                        !normed.ends_with('/'),
                        "non-root normalized path must not end with /: {normed}"
                    );
                }
            }

            #[test]
            fn write_then_read_roundtrips(
                dir in "[a-z]{1,8}",
                file in "[a-z]{1,8}",
                data in proptest::collection::vec(any::<u8>(), 0..256),
            ) {
                let mut vfs = MemoryVfs::new();
                let dir_path = format!("/{dir}");
                vfs.mkdir(&dir_path).unwrap();
                let file_path = format!("{dir_path}/{file}");
                vfs.write(&file_path, &data).unwrap();
                let read_back = vfs.read(&file_path).unwrap();
                prop_assert_eq!(data, read_back);
            }

            #[test]
            fn exists_after_write(
                dir in "[a-z]{1,8}",
                file in "[a-z]{1,8}",
            ) {
                let mut vfs = MemoryVfs::new();
                let dir_path = format!("/{dir}");
                vfs.mkdir(&dir_path).unwrap();
                let file_path = format!("{dir_path}/{file}");
                vfs.write(&file_path, b"x").unwrap();
                prop_assert!(vfs.exists(&file_path));
            }

            #[test]
            fn mkdir_then_exists(segments in proptest::collection::vec("[a-z]{1,6}", 1..5)) {
                let mut vfs = MemoryVfs::new();
                let path = format!("/{}", segments.join("/"));
                vfs.mkdir(&path).unwrap();
                prop_assert!(vfs.exists(&path));
                // All parent directories should exist too.
                let mut partial = String::new();
                for seg in &segments {
                    partial.push('/');
                    partial.push_str(seg);
                    prop_assert!(vfs.exists(&partial), "missing parent: {partial}");
                }
            }

            #[test]
            fn remove_then_not_exists(name in "[a-z]{1,8}") {
                let mut vfs = MemoryVfs::new();
                let path = format!("/{name}");
                vfs.mkdir(&path).unwrap();
                vfs.remove(&path).unwrap();
                prop_assert!(!vfs.exists(&path));
            }

            /// Joining path segments then splitting gives the same segments.
            #[test]
            fn join_then_split_roundtrips(
                segments in proptest::collection::vec("[a-z]{1,6}", 1..5),
            ) {
                let joined = format!("/{}", segments.join("/"));
                let normed = normalize(&joined).unwrap();
                // Split on '/' skipping the leading empty component.
                let parts: Vec<&str> = normed.split('/').filter(|s| !s.is_empty()).collect();
                prop_assert_eq!(parts.len(), segments.len());
                for (a, b) in parts.iter().zip(segments.iter()) {
                    prop_assert_eq!(*a, b.as_str());
                }
            }

            /// No path can escape the VFS root -- writes with ".." components
            /// should fail because the literal ".." parent doesn't exist.
            #[test]
            fn dotdot_cannot_escape_root(
                prefix in "[a-z]{1,4}",
                depth in 1usize..5,
            ) {
                let mut vfs = MemoryVfs::new();
                vfs.mkdir(&format!("/{prefix}")).unwrap();
                // Build a path like /prefix/../../etc
                let dotdots: String = (0..depth).map(|_| "/..").collect();
                let evil_path = format!("/{prefix}{dotdots}/etc/passwd");
                let result = vfs.write(&evil_path, b"hacked");
                // Must fail -- ".." is not a real directory.
                prop_assert!(result.is_err(),
                    "write to {evil_path} should fail (path traversal)");
                // The VFS should not contain any "etc" or "passwd" at root level.
                prop_assert!(!vfs.exists("/etc"));
                prop_assert!(!vfs.exists("/passwd"));
            }

            /// Stat after write returns the correct file size.
            #[test]
            fn stat_after_write_returns_correct_size(
                name in "[a-z]{1,8}",
                data in proptest::collection::vec(any::<u8>(), 0..512),
            ) {
                let mut vfs = MemoryVfs::new();
                let path = format!("/{name}");
                vfs.write(&path, &data).unwrap();
                let meta = vfs.stat(&path).unwrap();
                prop_assert_eq!(meta.size, data.len() as u64);
                prop_assert_eq!(meta.kind, EntryKind::File);
            }
        }
    }
}
