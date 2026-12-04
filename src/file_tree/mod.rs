//! Sidebar file tree with live updates.
//!
//! Folders are listed only when expanded, and the rows shown on screen are rebuilt only when a
//! listing or the expanded set changes. A native watcher (see [`watcher`]) re-lists just the
//! folders that changed, and is dropped whenever the Files view is hidden, so the tree costs
//! nothing while you are not looking at it.

mod icons;
pub mod ops;
mod view;
mod watcher;

pub use view::{FileTreeAction, render_file_tree, render_file_tree_header};

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use watcher::{DirWatcher, Poll};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub name: String,
    pub path: PathBuf,
    pub is_dir: bool,
}

/// One visible line of the tree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Row {
    pub depth: usize,
    pub name: String,
    pub path: PathBuf,
    pub is_dir: bool,
    pub expanded: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EditKind {
    Rename(PathBuf),
    NewFile { parent: PathBuf },
    NewFolder { parent: PathBuf },
}

/// An in-place name editor for rename, new file, or new folder.
#[derive(Debug, Clone)]
pub struct InlineEdit {
    pub kind: EditKind,
    pub buffer: String,
    pub error: Option<String>,
    pub needs_focus: bool,
    pub focus_attempts: u8,
}

#[derive(Default)]
pub struct FileTree {
    root: Option<PathBuf>,
    root_error: Option<String>,
    listings: HashMap<PathBuf, Vec<Entry>>,
    expanded: HashSet<PathBuf>,
    rows: Vec<Row>,
    rows_dirty: bool,
    pub(crate) selected: Option<PathBuf>,
    pub(crate) path_input: String,
    pub(crate) path_input_error: bool,
    pub(crate) edit: Option<InlineEdit>,
    pub(crate) confirm_delete: Option<PathBuf>,
    /// The open document's path; the tree highlights it.
    pub(crate) open_doc: Option<PathBuf>,
    followed_doc: Option<Option<PathBuf>>,
    active: bool,
    watcher: Option<DirWatcher>,
    was_focused: bool,
}

impl FileTree {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn root(&self) -> Option<&Path> {
        self.root.as_deref()
    }

    pub fn root_error(&self) -> Option<&str> {
        self.root_error.as_deref()
    }

    pub fn is_expanded(&self, dir: &Path) -> bool {
        self.expanded.contains(dir)
    }

    /// Show `dir` at the top of the tree. Returns false if it is not a folder.
    pub fn set_root(&mut self, ctx: &egui::Context, dir: PathBuf) -> bool {
        let dir = std::path::absolute(&dir).unwrap_or(dir);
        if !dir.is_dir() {
            return false;
        }
        self.watcher = None;
        self.listings.clear();
        self.expanded.clear();
        self.path_input = dir.display().to_string();
        self.path_input_error = false;
        self.edit = None;
        self.root = Some(dir.clone());
        self.load(&dir);
        self.expanded.insert(dir);
        if let Some(doc) = self.open_doc.clone() {
            self.reveal(&doc);
        }
        self.rows_dirty = true;
        if self.active {
            self.start_watching(ctx);
        }
        true
    }

    /// Keep the tree on the open document: when a file outside the current root is opened, the
    /// root moves to that file's folder; a file inside it is revealed and selected.
    pub fn follow_document(&mut self, ctx: &egui::Context, doc_path: Option<&Path>) {
        if self.followed_doc.as_ref().map(|p| p.as_deref()) == Some(doc_path) {
            return;
        }
        self.followed_doc = Some(doc_path.map(Path::to_path_buf));
        self.open_doc = doc_path.map(|p| std::path::absolute(p).unwrap_or(p.to_path_buf()));
        match self.open_doc.clone() {
            Some(doc) => {
                let inside = self.root.as_ref().is_some_and(|r| doc.starts_with(r));
                if !inside {
                    if let Some(parent) = doc.parent() {
                        self.set_root(ctx, parent.to_path_buf());
                    }
                } else {
                    self.reveal(&doc);
                }
                self.selected = Some(doc);
            }
            None if self.root.is_none() => {
                if let Some(home) = home_dir() {
                    self.set_root(ctx, home);
                }
            }
            None => {}
        }
    }

    /// Expand every folder between the root and `path`.
    fn reveal(&mut self, path: &Path) {
        let Some(root) = self.root.clone() else {
            return;
        };
        let Ok(rel) = path.strip_prefix(&root) else {
            return;
        };
        let mut dir = root;
        let parts: Vec<_> = rel.components().collect();
        for part in parts.iter().take(parts.len().saturating_sub(1)) {
            dir.push(part);
            self.load(&dir);
            self.expanded.insert(dir.clone());
        }
        self.rows_dirty = true;
    }

    /// The Files view became visible or hidden. Watching only runs while it is visible; on
    /// return, everything listed is refreshed to catch what happened meanwhile.
    pub fn set_active(&mut self, ctx: &egui::Context, active: bool) {
        if active == self.active {
            return;
        }
        self.active = active;
        if active {
            self.refresh_all();
            self.start_watching(ctx);
        } else {
            self.watcher = None;
        }
    }

    fn start_watching(&mut self, ctx: &egui::Context) {
        self.watcher = self
            .root
            .as_deref()
            .and_then(|root| DirWatcher::start(root, ctx.clone()));
    }

    /// Apply settled watcher changes. Without a working watcher, refresh when the window
    /// regains focus instead.
    pub fn poll(&mut self, ctx: &egui::Context) {
        if !self.active {
            return;
        }
        let focused = ctx.input(|i| i.viewport().focused.unwrap_or(true));
        let regained_focus = focused && !self.was_focused;
        self.was_focused = focused;

        let (polled, alive) = match &self.watcher {
            Some(w) => (w.poll(), w.is_alive()),
            None => (Poll::Idle, true),
        };
        match polled {
            Poll::Idle => {}
            Poll::Settling(wait) => ctx.request_repaint_after(wait),
            Poll::Ready(changes) if changes.everything => self.refresh_all(),
            Poll::Ready(changes) => self.refresh_dirs(changes.dirs),
        }
        if !alive {
            self.watcher = None;
        }
        if self.watcher.is_none() && regained_focus {
            self.refresh_all();
        }
    }

    pub fn toggle_expanded(&mut self, dir: &Path) {
        if !self.expanded.remove(dir) {
            self.load(dir);
            self.expanded.insert(dir.to_path_buf());
        }
        self.rows_dirty = true;
    }

    pub fn expand(&mut self, dir: &Path) {
        if !self.expanded.contains(dir) {
            self.toggle_expanded(dir);
        }
    }

    /// Collapse everything below the root.
    pub fn collapse_all(&mut self) {
        self.expanded.retain(|p| Some(p) == self.root.as_ref());
        self.listings.retain(|p, _| Some(p) == self.root.as_ref());
        self.rows_dirty = true;
    }

    pub fn refresh_all(&mut self) {
        let dirs: Vec<PathBuf> = self.listings.keys().cloned().collect();
        self.refresh_dirs(dirs);
        if let Some(root) = self.root.clone()
            && !self.listings.contains_key(&root)
        {
            self.load(&root);
        }
    }

    /// Re-list the given folders if they are currently listed, and forget any folder that
    /// disappeared along with everything below it.
    pub fn refresh_dirs(&mut self, dirs: impl IntoIterator<Item = PathBuf>) {
        for dir in dirs {
            if !self.listings.contains_key(&dir) {
                continue;
            }
            let before: Vec<PathBuf> = self.listings[&dir]
                .iter()
                .filter(|e| e.is_dir)
                .map(|e| e.path.clone())
                .collect();
            self.load(&dir);
            let now: HashSet<&PathBuf> = self
                .listings
                .get(&dir)
                .map(|l| l.iter().filter(|e| e.is_dir).map(|e| &e.path).collect())
                .unwrap_or_default();
            let gone: Vec<PathBuf> = before.into_iter().filter(|p| !now.contains(p)).collect();
            for g in gone {
                self.forget_subtree(&g);
            }
        }
        self.rows_dirty = true;
    }

    fn forget_subtree(&mut self, dir: &Path) {
        self.listings.retain(|p, _| !p.starts_with(dir));
        self.expanded.retain(|p| !p.starts_with(dir));
    }

    fn load(&mut self, dir: &Path) {
        match list_dir(dir) {
            Ok(entries) => {
                self.listings.insert(dir.to_path_buf(), entries);
                if Some(dir) == self.root.as_deref() {
                    self.root_error = None;
                }
            }
            Err(err) => {
                self.listings.remove(dir);
                if Some(dir) == self.root.as_deref() {
                    self.root_error = Some(err.to_string());
                } else {
                    self.forget_subtree(dir);
                }
            }
        }
        self.rows_dirty = true;
    }

    /// The visible rows, rebuilt only after something changed.
    pub fn rows(&mut self) -> &[Row] {
        if self.rows_dirty {
            self.rows_dirty = false;
            self.rows.clear();
            if let Some(root) = self.root.clone() {
                self.push_rows(&root, 0);
            }
        }
        &self.rows
    }

    fn push_rows(&mut self, dir: &Path, depth: usize) {
        let Some(entries) = self.listings.get(dir) else {
            return;
        };
        let entries = entries.clone();
        for e in entries {
            let expanded = e.is_dir && self.expanded.contains(&e.path);
            self.rows.push(Row {
                depth,
                name: e.name.clone(),
                path: e.path.clone(),
                is_dir: e.is_dir,
                expanded,
            });
            if expanded {
                self.push_rows(&e.path, depth + 1);
            }
        }
    }

    /// Update everything keyed by path after `old` was renamed to `new`.
    pub fn apply_rename(&mut self, old: &Path, new: &Path) {
        let rebase = |p: &PathBuf| ops::rebase_path(p, old, new).unwrap_or_else(|| p.clone());
        self.listings = std::mem::take(&mut self.listings)
            .into_iter()
            .map(|(k, v)| (rebase(&k), v))
            .collect();
        self.expanded = std::mem::take(&mut self.expanded).iter().map(rebase).collect();
        self.selected = self.selected.as_ref().map(rebase);
        let parents: Vec<PathBuf> = [old.parent(), new.parent()]
            .into_iter()
            .flatten()
            .map(Path::to_path_buf)
            .collect();
        self.refresh_dirs(parents);
        // Listings under the renamed folder still hold old child paths.
        let moved: Vec<PathBuf> = self
            .listings
            .keys()
            .filter(|p| p.starts_with(new))
            .cloned()
            .collect();
        self.refresh_dirs(moved);
    }

    /// Re-list the folder that held `path` after it was created or removed.
    pub fn refresh_parent_of(&mut self, path: &Path) {
        if let Some(parent) = path.parent() {
            self.refresh_dirs([parent.to_path_buf()]);
        }
    }

    /// The folder new items go into when started from `target`: the folder itself, or the
    /// folder holding a file.
    pub fn folder_for(&self, target: Option<&Path>) -> Option<PathBuf> {
        match target {
            Some(p) if self.is_listed_dir(p) || p.is_dir() => Some(p.to_path_buf()),
            Some(p) => p.parent().map(Path::to_path_buf),
            None => self.root.clone(),
        }
    }

    fn is_listed_dir(&self, p: &Path) -> bool {
        self.listings.contains_key(p)
    }

    pub fn start_edit(&mut self, kind: EditKind) {
        let buffer = match &kind {
            EditKind::Rename(p) => p
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default(),
            EditKind::NewFile { .. } | EditKind::NewFolder { .. } => String::new(),
        };
        if let EditKind::NewFile { parent } | EditKind::NewFolder { parent } = &kind {
            let parent = parent.clone();
            if Some(&parent) != self.root.as_ref() {
                self.expand(&parent);
            }
        }
        self.edit = Some(InlineEdit {
            kind,
            buffer,
            error: None,
            needs_focus: true,
            focus_attempts: 0,
        });
    }

    #[cfg(test)]
    fn watching(&self) -> bool {
        self.watcher.is_some()
    }
}

/// List one folder: folders first, then files, each sorted case-insensitively. Hidden and system
/// items (and `.git`) are left out.
pub fn list_dir(dir: &Path) -> std::io::Result<Vec<Entry>> {
    let mut out = Vec::new();
    for item in std::fs::read_dir(dir)? {
        let Ok(item) = item else { continue };
        let name = item.file_name().to_string_lossy().into_owned();
        if name == ".git" || is_hidden(&item) {
            continue;
        }
        let Ok(ft) = item.file_type() else { continue };
        let is_dir = ft.is_dir() || (ft.is_symlink() && item.path().is_dir());
        out.push(Entry {
            name,
            path: item.path(),
            is_dir,
        });
    }
    out.sort_by(|a, b| {
        b.is_dir
            .cmp(&a.is_dir)
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
            .then_with(|| a.name.cmp(&b.name))
    });
    Ok(out)
}

#[cfg(windows)]
fn is_hidden(item: &std::fs::DirEntry) -> bool {
    use std::os::windows::fs::MetadataExt;
    const HIDDEN: u32 = 0x2;
    const SYSTEM: u32 = 0x4;
    item.metadata()
        .is_ok_and(|m| m.file_attributes() & (HIDDEN | SYSTEM) != 0)
}

#[cfg(not(windows))]
fn is_hidden(item: &std::fs::DirEntry) -> bool {
    item.file_name().to_string_lossy().starts_with('.')
}

fn home_dir() -> Option<PathBuf> {
    std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" })
        .map(PathBuf::from)
        .filter(|p| p.is_dir())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn names(tree: &mut FileTree) -> Vec<String> {
        tree.rows()
            .iter()
            .map(|r| format!("{}{}", "  ".repeat(r.depth), r.name))
            .collect()
    }

    fn sample() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path();
        fs::create_dir_all(p.join("docs/deep")).unwrap();
        fs::create_dir(p.join(".git")).unwrap();
        fs::write(p.join("b.md"), "").unwrap();
        fs::write(p.join("A.md"), "").unwrap();
        fs::write(p.join("docs/guide.md"), "").unwrap();
        fs::write(p.join("docs/deep/x.md"), "").unwrap();
        dir
    }

    #[test]
    fn lists_folders_first_and_skips_git() {
        let dir = sample();
        let entries = list_dir(dir.path()).unwrap();
        let got: Vec<_> = entries.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(got, ["docs", "A.md", "b.md"]);
    }

    #[test]
    fn following_a_document_roots_at_its_folder_and_reveals_it() {
        let dir = sample();
        let ctx = egui::Context::default();
        let mut tree = FileTree::new();
        tree.follow_document(&ctx, Some(&dir.path().join("b.md")));
        assert_eq!(tree.root(), Some(dir.path()));
        assert_eq!(names(&mut tree), ["docs", "A.md", "b.md"]);

        // A file deeper inside the root keeps the root and expands the way down.
        tree.follow_document(&ctx, Some(&dir.path().join("docs/deep/x.md")));
        assert_eq!(tree.root(), Some(dir.path()));
        assert_eq!(
            names(&mut tree),
            ["docs", "  deep", "    x.md", "  guide.md", "A.md", "b.md"]
        );

        // A file outside the root moves the root.
        let other = tempfile::tempdir().unwrap();
        fs::write(other.path().join("o.md"), "").unwrap();
        tree.follow_document(&ctx, Some(&other.path().join("o.md")));
        assert_eq!(tree.root(), Some(other.path()));
        assert_eq!(names(&mut tree), ["o.md"]);
    }

    #[test]
    fn refresh_picks_up_changes_and_forgets_removed_folders() {
        let dir = sample();
        let ctx = egui::Context::default();
        let mut tree = FileTree::new();
        tree.set_root(&ctx, dir.path().to_path_buf());
        tree.toggle_expanded(&dir.path().join("docs"));
        tree.toggle_expanded(&dir.path().join("docs/deep"));
        fs::remove_dir_all(dir.path().join("docs/deep")).unwrap();
        fs::write(dir.path().join("c.md"), "").unwrap();
        tree.refresh_all();
        assert_eq!(names(&mut tree), ["docs", "  guide.md", "A.md", "b.md", "c.md"]);
        assert!(!tree.is_expanded(&dir.path().join("docs/deep")));
    }

    #[test]
    fn rename_keeps_folder_expanded_under_new_name() {
        let dir = sample();
        let ctx = egui::Context::default();
        let mut tree = FileTree::new();
        tree.set_root(&ctx, dir.path().to_path_buf());
        let docs = dir.path().join("docs");
        tree.toggle_expanded(&docs);
        let renamed = ops::rename(&docs, "notes").unwrap();
        tree.apply_rename(&docs, &renamed);
        assert!(tree.is_expanded(&renamed));
        assert_eq!(names(&mut tree), ["notes", "  deep", "  guide.md", "A.md", "b.md"]);
        let guide = tree.rows().iter().find(|r| r.name == "guide.md").unwrap().path.clone();
        assert_eq!(guide, renamed.join("guide.md"));
    }

    #[test]
    fn watcher_runs_only_while_active() {
        let dir = sample();
        let ctx = egui::Context::default();
        let mut tree = FileTree::new();
        tree.set_root(&ctx, dir.path().to_path_buf());
        assert!(!tree.watching());
        tree.set_active(&ctx, true);
        assert_eq!(tree.watching(), cfg!(windows));
        tree.set_active(&ctx, false);
        assert!(!tree.watching());
    }

    #[cfg(windows)]
    #[test]
    fn live_watch_updates_rows() {
        let dir = sample();
        let ctx = egui::Context::default();
        let mut tree = FileTree::new();
        tree.set_root(&ctx, dir.path().to_path_buf());
        tree.set_active(&ctx, true);
        fs::write(dir.path().join("new.md"), "").unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while !names(&mut tree).contains(&"new.md".to_owned()) {
            assert!(std::time::Instant::now() < deadline, "tree never saw new.md");
            std::thread::sleep(std::time::Duration::from_millis(25));
            tree.poll(&ctx);
        }
    }
}
