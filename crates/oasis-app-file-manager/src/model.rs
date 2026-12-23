//! Data types and pure helpers for the File Manager app.
//!
//! This module owns the per-panel state ([`FilePanel`]), the value enums
//! ([`FileOp`], [`NavTarget`], [`ViewMode`]), the folder-tree row type
//! ([`TreeEntry`]), and the side-effect-free helpers used by both the
//! rendering layer and the input/command layer (`list_panel`,
//! `build_tree_entries`).

use std::collections::BTreeSet;

use oasis_app_core::file_viewer::{join_path, parent_dir};
use oasis_i18n::tr;
use oasis_vfs::Vfs;

// ---------------------------------------------------------------
// FilePanel: per-panel state for dual-panel browsing
// ---------------------------------------------------------------

/// What a panel's entries are ordered by (folders always come first).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum SortKey {
    /// Name, ignoring case.
    #[default]
    Name,
    /// Size in bytes.
    Size,
    /// File extension, then name.
    Type,
}

impl SortKey {
    /// The next key, in menu order.
    pub(crate) fn next(self) -> Self {
        match self {
            SortKey::Name => SortKey::Size,
            SortKey::Size => SortKey::Type,
            SortKey::Type => SortKey::Name,
        }
    }

    pub(crate) fn label(self) -> &'static str {
        match self {
            SortKey::Name => tr!("files.by_name"),
            SortKey::Size => tr!("files.by_size"),
            SortKey::Type => tr!("files.by_type"),
        }
    }
}

/// Per-panel state for dual-panel file browsing.
#[derive(Debug, Clone)]
pub struct FilePanel {
    /// Current directory being browsed.
    pub browse_dir: String,
    /// Display lines for the current directory.
    pub lines: Vec<String>,
    /// The real entry behind each display line (same index), or `None`
    /// for informational lines (`(empty directory)`, read errors). Names
    /// are never recovered by parsing `lines`: a file may legitimately be
    /// called `a  (old).txt`.
    pub(crate) entries: Vec<Option<PanelEntry>>,
    /// Scroll offset.
    pub scroll: usize,
    /// Cursor position (relative to visible area).
    pub cursor: usize,
    /// Cached folder-tree entries for the left-pane (Explorer view).
    /// Rebuilt on every navigation via [`Self::refresh`] so the tree
    /// shows siblings of the current path at each ancestor level.
    pub tree_entries: Vec<TreeEntry>,
    /// Order of the listing, and whether it is reversed.
    pub sort: SortKey,
    pub reversed: bool,
    /// Only entries whose name contains this (ignoring case) are listed;
    /// empty = all. Cleared by going to another folder.
    pub filter: String,
    /// Names of the marked entries; file operations act on them instead of
    /// the selected one when there are any.
    pub marked: BTreeSet<String>,
}

impl FilePanel {
    /// Create a new panel rooted at the given directory.
    pub fn new(dir: &str, vfs: &dyn Vfs) -> Self {
        let mut panel = Self {
            browse_dir: dir.to_string(),
            lines: Vec::new(),
            entries: Vec::new(),
            scroll: 0,
            cursor: 0,
            tree_entries: build_tree_entries(dir, vfs),
            sort: SortKey::default(),
            reversed: false,
            filter: String::new(),
            marked: BTreeSet::new(),
        };
        (panel.lines, panel.entries) = panel.listing(vfs);
        panel
    }

    /// List the panel's folder in its order, reduced to its filter.
    pub(crate) fn listing(&self, vfs: &dyn Vfs) -> Listing {
        let (lines, entries) = list_panel(vfs, &self.browse_dir);
        let filter = self.filter.to_lowercase();
        let shown = |e: &PanelEntry| {
            e.kind == EntryKind::ParentDir || e.name.to_lowercase().contains(&filter)
        };
        let mut rows: Vec<(String, Option<PanelEntry>)> = lines
            .into_iter()
            .zip(entries)
            .filter(|(_, e)| e.as_ref().is_none_or(shown))
            .collect();
        let name = |e: &PanelEntry| (e.name.to_lowercase(), e.name.clone());
        let extension = |e: &PanelEntry| match e.name.rsplit_once('.') {
            Some((stem, ext)) if !stem.is_empty() => ext.to_lowercase(),
            _ => String::new(),
        };
        // `..`, folders, files, notes: only folders and files are ordered.
        let group = |e: &Option<PanelEntry>| match e.as_ref().map(|e| e.kind) {
            Some(EntryKind::ParentDir) => 0,
            Some(EntryKind::Dir) => 1,
            Some(EntryKind::File) => 2,
            None => 3,
        };
        rows.sort_by(|(_, a), (_, b)| {
            let order = group(a).cmp(&group(b));
            let (Some(a), Some(b)) = (a, b) else {
                return order;
            };
            let by_key = match self.sort {
                SortKey::Name => std::cmp::Ordering::Equal,
                SortKey::Size => a.size.cmp(&b.size),
                SortKey::Type => extension(a).cmp(&extension(b)),
            };
            let by_key = by_key.then_with(|| name(a).cmp(&name(b)));
            order.then(if self.reversed {
                by_key.reverse()
            } else {
                by_key
            })
        });
        let nothing = rows
            .iter()
            .all(|(_, e)| e.as_ref().is_some_and(|e| e.kind == EntryKind::ParentDir));
        if nothing && !filter.is_empty() {
            rows.push((tr!("files.no_match").to_string(), None));
        }
        rows.into_iter().unzip()
    }

    pub(crate) fn visible_count(&self, max_visible: usize) -> usize {
        let remaining = self.lines.len().saturating_sub(self.scroll);
        remaining.min(max_visible)
    }

    pub(crate) fn navigate_up(&mut self) {
        if self.cursor > 0 {
            self.cursor -= 1;
        } else if self.scroll > 0 {
            self.scroll -= 1;
        }
    }

    pub(crate) fn navigate_down(&mut self, max_visible: usize) {
        let visible = self.visible_count(max_visible);
        if self.cursor + 1 < visible {
            self.cursor += 1;
        } else if self.scroll + max_visible < self.lines.len() {
            self.scroll += 1;
        }
    }

    /// The real entry behind display line `abs_idx`, if it is one.
    pub(crate) fn entry(&self, abs_idx: usize) -> Option<&PanelEntry> {
        self.entries.get(abs_idx).and_then(Option::as_ref)
    }

    /// The entry under the cursor, if any.
    pub(crate) fn selected_entry(&self) -> Option<&PanelEntry> {
        self.entry(self.scroll + self.cursor)
    }

    pub(crate) fn enter_selected(&mut self, vfs: &dyn Vfs) {
        let Some(entry) = self.selected_entry() else {
            return;
        };
        match entry.kind {
            EntryKind::ParentDir => {
                let parent = parent_dir(&self.browse_dir);
                self.navigate_to(&parent, vfs);
            },
            EntryKind::Dir => {
                let new_dir = join_path(&self.browse_dir, &entry.name);
                self.navigate_to(&new_dir, vfs);
            },
            EntryKind::File => {},
        }
    }

    pub(crate) fn enter_selected_parent(&mut self, vfs: &dyn Vfs) {
        let parent = parent_dir(&self.browse_dir);
        self.navigate_to(&parent, vfs);
    }

    /// Navigate to `dir` and rebuild the cached listing + folder tree.
    pub fn navigate_to(&mut self, dir: &str, vfs: &dyn Vfs) {
        self.browse_dir = dir.to_string();
        self.filter.clear();
        self.marked.clear();
        (self.lines, self.entries) = self.listing(vfs);
        self.tree_entries = build_tree_entries(dir, vfs);
        self.scroll = 0;
        self.cursor = 0;
    }

    /// Return the full path of the currently selected entry (if any).
    pub(crate) fn selected_path(&self) -> Option<String> {
        let entry = self.selected_entry()?;
        if entry.kind == EntryKind::ParentDir {
            return None;
        }
        Some(join_path(&self.browse_dir, &entry.name))
    }

    /// Whether the entry at display line `idx` is marked.
    pub(crate) fn is_marked(&self, idx: usize) -> bool {
        self.entry(idx)
            .is_some_and(|e| self.marked.contains(&e.name))
    }

    /// Mark or unmark the entry at display line `idx`.
    pub(crate) fn toggle_mark(&mut self, idx: usize) {
        let Some(name) = self
            .entry(idx)
            .filter(|e| e.kind != EntryKind::ParentDir)
            .map(|e| e.name.clone())
        else {
            return;
        };
        if !self.marked.remove(&name) {
            self.marked.insert(name);
        }
    }

    /// Mark exactly the entries at display lines `from..=to`.
    pub(crate) fn mark_range(&mut self, from: usize, to: usize) {
        self.marked = (from..=to)
            .filter_map(|idx| self.entry(idx))
            .filter(|e| e.kind != EntryKind::ParentDir)
            .map(|e| e.name.clone())
            .collect();
    }

    /// Mark every listed entry, or none when all are marked already.
    pub(crate) fn toggle_mark_all(&mut self) {
        let all: BTreeSet<String> = self
            .entries
            .iter()
            .flatten()
            .filter(|e| e.kind != EntryKind::ParentDir)
            .map(|e| e.name.clone())
            .collect();
        self.marked = if self.marked == all {
            BTreeSet::new()
        } else {
            all
        };
    }

    /// Paths a file operation acts on: the marked entries, else the
    /// selected one.
    pub(crate) fn target_paths(&self) -> Vec<String> {
        if self.marked.is_empty() {
            return self.selected_path().into_iter().collect();
        }
        let paths = self.marked.iter();
        paths.map(|n| join_path(&self.browse_dir, n)).collect()
    }

    /// Select absolute entry `idx`, scrolling (in multiples of `step`
    /// entries) so it lies within the `page` entries shown from `scroll`.
    pub(crate) fn reveal(&mut self, idx: usize, step: usize, page: usize) {
        let step = step.max(1);
        let page = page.max(step);
        // Align first (a dual-view scroll moves one line at a time).
        self.scroll = self.scroll / step * step;
        if idx < self.scroll {
            self.scroll = idx / step * step;
        } else if idx >= self.scroll + page {
            self.scroll = (idx / step + 1).saturating_sub(page / step) * step;
        }
        self.cursor = idx - self.scroll;
    }

    /// Refresh the panel listing from VFS.
    pub fn refresh(&mut self, vfs: &dyn Vfs) {
        (self.lines, self.entries) = self.listing(vfs);
        let entries = &self.entries;
        self.marked
            .retain(|name| entries.iter().flatten().any(|e| e.name == *name));
        self.tree_entries = build_tree_entries(&self.browse_dir, vfs);
        // Clamp scroll first so it never points past the new list end
        // (otherwise a shrink leaves the pane rendering empty), then the
        // cursor so `scroll + cursor` stays a valid index.
        let max = self.lines.len().saturating_sub(1);
        self.scroll = self.scroll.min(max);
        self.cursor = self.cursor.min(max - self.scroll);
    }
}

/// The real directory entry behind one display line of a [`FilePanel`].
pub(crate) use oasis_app_core::file_viewer::ListingEntry as PanelEntry;

/// Display lines plus, per line, the real entry it stands for.
pub(crate) type Listing = (Vec<String>, Vec<Option<PanelEntry>>);

/// List `dir` in the order every app lists folders.
pub(crate) fn list_panel(vfs: &dyn Vfs, dir: &str) -> Listing {
    let listing = oasis_app_core::file_viewer::list_directory_entries(vfs, dir);
    (listing.lines, listing.entries)
}

// ---------------------------------------------------------------
// Pending operations and view modes
// ---------------------------------------------------------------

/// A pending VFS operation for the file manager.
///
/// Queued by input handlers (which only see a shared `&dyn Vfs`) and
/// applied by `App::apply_vfs_ops` with mutable VFS access.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FileOp {
    /// Delete the file or directory (recursively) at this path.
    Delete(String),
    /// Create a directory at this path. If the name is taken, a unique
    /// `name (2)`-style sibling is created instead.
    Mkdir(String),
    /// Rename `from` to the absolute path `to` (fails if `to` exists).
    Rename {
        /// Existing path.
        from: String,
        /// New absolute path.
        to: String,
    },
    /// Copy `from` (recursively for directories) into directory `to_dir`,
    /// picking a unique name on collision.
    Copy {
        /// Source path.
        from: String,
        /// Destination directory.
        to_dir: String,
    },
    /// Move `from` into directory `to_dir`, picking a unique name on
    /// collision.
    Move {
        /// Source path.
        from: String,
        /// Destination directory.
        to_dir: String,
    },
}

/// What a name-entry dialog creates or changes on commit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NamePurpose {
    /// Create a new folder inside `dir`.
    NewFolder {
        /// Parent directory of the new folder.
        dir: String,
    },
    /// Rename the entry at `from`.
    Rename {
        /// Path being renamed.
        from: String,
    },
    /// Set the active panel's filter.
    Filter,
}

/// A modal prompt blocking normal browsing input.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Dialog {
    /// "Delete X?" / "Delete n marked items?" Yes / No confirmation.
    ConfirmDelete {
        /// Paths that will be deleted on confirmation.
        paths: Vec<String>,
    },
    /// Inline text entry for a new folder or rename.
    NameEntry {
        /// What the entered name is for.
        purpose: NamePurpose,
        /// Current text of the name field.
        text: String,
    },
}

/// Clipboard contents for Copy/Cut + Paste.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Clipboard {
    /// Absolute paths of the copied / cut entries.
    pub paths: Vec<String>,
    /// `true` for Cut (paste moves), `false` for Copy.
    pub cut: bool,
}

/// A target the user activated by clicking and that needs vfs to apply.
/// The click hit-test queues the action here and `App::handle_click`
/// applies it with its vfs right after.
#[derive(Debug, Clone)]
pub enum NavTarget {
    /// Navigate the active panel to this absolute path.
    Folder(String),
    /// Open this file in the embedded viewer.
    File(String),
}

/// Which presentation the file manager is using.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ViewMode {
    /// Twin text panels (TUI feel) -- the original layout.
    Dual,
    /// Single-pane Win2K Explorer-style icon grid with folder tree.
    Explorer,
}

// ---------------------------------------------------------------
// Folder-tree row + entry classification
// ---------------------------------------------------------------

/// A single row in the Explorer view's left-hand folder tree.
#[derive(Debug, Clone)]
pub struct TreeEntry {
    pub label: String,
    pub depth: usize,
    pub is_current: bool,
    /// Absolute path the row represents. Used directly by hit-testing.
    pub path: String,
}

/// Kind of entry shown in the Explorer view.
pub(crate) use oasis_app_core::file_viewer::ListingKind as EntryKind;

/// Build the folder-tree-pane entries for `current`. The tree shows the
/// "Desktop" alias, root, and at every ancestor level the full set of
/// child directories — the directory on the path-to-current is expanded
/// inline. This makes the left pane an actual navigable tree instead of
/// a path crumb.
pub(crate) fn build_tree_entries(current: &str, vfs: &dyn Vfs) -> Vec<TreeEntry> {
    let mut out = Vec::new();
    out.push(TreeEntry {
        label: "Desktop".to_string(),
        depth: 0,
        is_current: false,
        path: "/".to_string(),
    });

    let trimmed = current.trim_start_matches('/');
    out.push(TreeEntry {
        label: "/".to_string(),
        depth: 1,
        is_current: trimmed.is_empty(),
        path: "/".to_string(),
    });

    let parts: Vec<&str> = trimmed.split('/').filter(|p| !p.is_empty()).collect();
    expand_dir_into_tree("/", &parts, 2, &mut out, vfs);
    out
}

/// Recursively append child directories of `dir_path` to `out`, expanding
/// the entry that lies on the path-to-current (`remaining`) so the user
/// sees siblings at every ancestor level. Listings are sorted
/// case-insensitively for stable display.
fn expand_dir_into_tree(
    dir_path: &str,
    remaining: &[&str],
    depth: usize,
    out: &mut Vec<TreeEntry>,
    vfs: &dyn Vfs,
) {
    let Ok(entries) = vfs.readdir(dir_path) else {
        return;
    };
    let mut dirs: Vec<&oasis_vfs::VfsEntry> = entries
        .iter()
        .filter(|e| e.kind == oasis_vfs::EntryKind::Directory)
        .collect();
    dirs.sort_by(|a, b| {
        a.name
            .to_ascii_lowercase()
            .cmp(&b.name.to_ascii_lowercase())
    });

    let next_part = remaining.first().copied();
    for d in dirs {
        let child_path = if dir_path == "/" {
            format!("/{}", d.name)
        } else {
            format!("{}/{}", dir_path, d.name)
        };
        let on_path = next_part == Some(d.name.as_str());
        let is_current = on_path && remaining.len() == 1;
        out.push(TreeEntry {
            label: d.name.clone(),
            depth,
            is_current,
            path: child_path.clone(),
        });
        if on_path && remaining.len() > 1 {
            // Ancestor on the path: keep walking down.
            expand_dir_into_tree(&child_path, &remaining[1..], depth + 1, out, vfs);
        } else if is_current {
            // Reached the current directory: list its child folders so the
            // tree can be used to step further down without leaving it.
            expand_dir_into_tree(&child_path, &[], depth + 1, out, vfs);
        }
    }
}
