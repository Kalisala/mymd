//! Per-tab document, editor, scroll, and evictable render-cache state.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

use crate::config;
use crate::document::Document;
use crate::editor::EditorState;
use crate::editor::code_edit::IndentStyle;
use crate::editor::diff::SourceDiffIndex;
use crate::fonts::AppliedFonts;
use crate::launch::byte_offset_of;
use crate::model::{CsvDelimiter, FileType, StructuredViewMode};
use crate::preview::PreviewCache;
use crate::preview::mermaid::StandaloneMermaidPreview;
use crate::session::{self, BackupMeta, SessionTabEntry};
use crate::structured::StructuredPreviewCache;

/// Shared undo memory budget across all open tabs (64 MB).
pub const MAX_TOTAL_UNDO_BYTES: usize = 64 * 1024 * 1024;
/// Number of most-recently-used tabs (including the active tab) that retain heavy render caches.
pub const MAX_HOT_RENDER_TABS: usize = 3;

static NEXT_TAB_ID: AtomicU64 = AtomicU64::new(1);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct TabId(pub u64);

pub fn next_tab_id() -> TabId {
    TabId(NEXT_TAB_ID.fetch_add(1, Ordering::Relaxed))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScrollSyncSource {
    Editor,
    Preview,
}

/// Heavy per-tab preview caches that can be dropped for hidden tabs and rebuilt on demand.
pub struct TabRenderCaches {
    pub preview: PreviewCache,
    pub structured_preview: StructuredPreviewCache,
    pub mermaid_preview: StandaloneMermaidPreview,
}

impl TabRenderCaches {
    pub fn new(fonts: &AppliedFonts) -> Self {
        let mut preview = PreviewCache::new();
        preview.set_fonts(
            fonts.preview_family.clone(),
            fonts.preview_bold_family.clone(),
            fonts.preview_inline_code_scale,
            fonts.generation,
        );
        Self {
            preview,
            structured_preview: StructuredPreviewCache::new(),
            mermaid_preview: StandaloneMermaidPreview::new(),
        }
    }

    pub fn apply_fonts(&mut self, fonts: &AppliedFonts) {
        self.preview.set_fonts(
            fonts.preview_family.clone(),
            fonts.preview_bold_family.clone(),
            fonts.preview_inline_code_scale,
            fonts.generation,
        );
        self.structured_preview.invalidate_font_cache();
    }
}

/// Metadata for a restored session tab whose text has not been read from disk yet.
#[derive(Debug, Clone)]
pub struct UnloadedTab {
    pub path: Option<PathBuf>,
    pub backup: Option<BackupMeta>,
    pub file_type_override: Option<FileType>,
    pub title_hint: String,
}

pub enum TabContent {
    Loaded(Document),
    Unloaded(UnloadedTab),
}

impl TabContent {
    pub fn doc(&self) -> Option<&Document> {
        match self {
            Self::Loaded(doc) => Some(doc),
            Self::Unloaded(_) => None,
        }
    }

    pub fn doc_mut(&mut self) -> Option<&mut Document> {
        match self {
            Self::Loaded(doc) => Some(doc),
            Self::Unloaded(_) => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HydrateOutcome {
    AlreadyLoaded,
    LoadedFromDisk,
    RestoredFromBackup { disk_conflict: bool },
}

pub struct Tab {
    pub id: TabId,
    pub session_id: String,
    pub content: TabContent,
    pub editor: EditorState,
    pub caches: Option<TabRenderCaches>,
    pub json_view_mode: StructuredViewMode,
    pub xml_view_mode: StructuredViewMode,
    pub csv_view_mode: StructuredViewMode,
    pub csv_delimiter: CsvDelimiter,
    pub csv_has_header: bool,
    pub content_direction: crate::bidi::DirHint,
    pub line_col: (usize, usize),
    pub last_editor_scroll_y: f32,
    pub last_preview_scroll_y: f32,
    pub last_preview_content_h: f32,
    pub last_preview_viewport_h: f32,
    pub pending_preview_scroll_y: Option<f32>,
    pub applied_editor_sync: bool,
    pub suppress_sync_for_jump: bool,
    pub scroll_sync_source: Option<ScrollSyncSource>,
    pub cached_preview_selection: Option<String>,
    pub cached_preview_diff: Option<(u64, u64, Arc<SourceDiffIndex>)>,
    pub cached_indent: Option<(u64, u64, FileType, IndentStyle)>,
    pub pending_clear_undo: bool,
    /// Set when Hot Exit restored unsaved edits onto a file that also changed externally on disk.
    pub disk_conflict_warning: bool,
    pub is_welcome: bool,
    pub last_accessed_seq: u64,
    /// Last `Document::revision` flushed to a Hot Exit `.bak` file.
    pub last_backed_up_revision: Option<u64>,
    /// Active `.bak` filename inside `backups/` when this tab currently has a backup on disk.
    pub backup_filename: Option<String>,
    /// When the tab first became dirty since its last Hot Exit flush.
    pub backup_dirty_since: Option<Instant>,
    /// Saved `(line, col, editor_scroll_y, preview_scroll_y)` to apply once hydrated.
    pub pending_restore_pos: Option<(usize, usize, f32, f32)>,
}

impl Tab {
    pub fn from_document(doc: Document, is_welcome: bool, fonts: &AppliedFonts) -> Self {
        let id = next_tab_id();
        let mut editor = EditorState::new_for_tab(id.0);
        editor.set_font(fonts.editor_family.clone(), fonts.generation);
        Self {
            id,
            session_id: session::generate_session_tab_id(),
            content: TabContent::Loaded(doc),
            editor,
            caches: Some(TabRenderCaches::new(fonts)),
            json_view_mode: StructuredViewMode::Tree,
            xml_view_mode: StructuredViewMode::Tree,
            csv_view_mode: StructuredViewMode::Table,
            csv_delimiter: CsvDelimiter::Auto,
            csv_has_header: true,
            content_direction: crate::bidi::DirHint::Auto,
            line_col: (1, 1),
            last_editor_scroll_y: 0.0,
            last_preview_scroll_y: 0.0,
            last_preview_content_h: 0.0,
            last_preview_viewport_h: 0.0,
            pending_preview_scroll_y: None,
            applied_editor_sync: false,
            suppress_sync_for_jump: false,
            scroll_sync_source: None,
            cached_preview_selection: None,
            cached_preview_diff: None,
            cached_indent: None,
            pending_clear_undo: false,
            disk_conflict_warning: false,
            is_welcome,
            last_accessed_seq: 0,
            last_backed_up_revision: None,
            backup_filename: None,
            backup_dirty_since: None,
            pending_restore_pos: None,
        }
    }

    pub fn from_session_entry(entry: SessionTabEntry, fonts: &AppliedFonts) -> Self {
        let id = next_tab_id();
        let mut editor = EditorState::new_for_tab(id.0);
        editor.set_font(fonts.editor_family.clone(), fonts.generation);
        let title_hint = entry.display_title();
        let backup_filename = entry.backup.as_ref().map(|b| b.file.clone());
        Self {
            id,
            session_id: entry.id,
            content: TabContent::Unloaded(UnloadedTab {
                path: entry.path,
                backup: entry.backup,
                file_type_override: entry.file_type_override,
                title_hint,
            }),
            editor,
            caches: None,
            json_view_mode: entry.json_view_mode,
            xml_view_mode: entry.xml_view_mode,
            csv_view_mode: entry.csv_view_mode,
            csv_delimiter: entry.csv_delimiter,
            csv_has_header: entry.csv_has_header,
            content_direction: crate::bidi::DirHint::Auto,
            line_col: (entry.cursor_line.max(1), entry.cursor_col.max(1)),
            last_editor_scroll_y: entry.editor_scroll_y.max(0.0),
            last_preview_scroll_y: entry.preview_scroll_y.max(0.0),
            last_preview_content_h: 0.0,
            last_preview_viewport_h: 0.0,
            pending_preview_scroll_y: Some(entry.preview_scroll_y.max(0.0)),
            applied_editor_sync: false,
            suppress_sync_for_jump: false,
            scroll_sync_source: None,
            cached_preview_selection: None,
            cached_preview_diff: None,
            cached_indent: None,
            pending_clear_undo: false,
            disk_conflict_warning: false,
            is_welcome: false,
            last_accessed_seq: 0,
            last_backed_up_revision: None,
            backup_filename,
            backup_dirty_since: None,
            pending_restore_pos: Some((
                entry.cursor_line.max(1),
                entry.cursor_col.max(1),
                entry.editor_scroll_y.max(0.0),
                entry.preview_scroll_y.max(0.0),
            )),
        }
    }

    pub fn is_loaded(&self) -> bool {
        matches!(self.content, TabContent::Loaded(_))
    }

    pub fn doc(&self) -> Option<&Document> {
        match &self.content {
            TabContent::Loaded(doc) => Some(doc),
            TabContent::Unloaded(_) => None,
        }
    }

    pub fn doc_mut(&mut self) -> Option<&mut Document> {
        match &mut self.content {
            TabContent::Loaded(doc) => Some(doc),
            TabContent::Unloaded(_) => None,
        }
    }

    pub fn path(&self) -> Option<&Path> {
        match &self.content {
            TabContent::Loaded(doc) => doc.path.as_deref(),
            TabContent::Unloaded(meta) => meta.path.as_deref(),
        }
    }

    pub fn file_type(&self) -> FileType {
        match &self.content {
            TabContent::Loaded(doc) => doc.file_type(),
            TabContent::Unloaded(meta) => meta
                .file_type_override
                .unwrap_or_else(|| FileType::from_path(meta.path.as_deref())),
        }
    }

    pub fn display_title(&self) -> String {
        match &self.content {
            TabContent::Loaded(doc) => doc.display_title(),
            TabContent::Unloaded(meta) => meta
                .path
                .as_ref()
                .and_then(|p| p.file_name())
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| meta.title_hint.clone()),
        }
    }

    pub fn is_dirty(&self) -> bool {
        match &self.content {
            TabContent::Loaded(doc) => doc.is_dirty(),
            TabContent::Unloaded(meta) => meta.backup.is_some(),
        }
    }

    /// True if this tab is a pristine Welcome or blank untitled tab that opening a file should replace.
    pub fn is_replaceable_initial(&self) -> bool {
        match &self.content {
            TabContent::Loaded(doc) => {
                !doc.is_dirty()
                    && doc.path.is_none()
                    && (self.is_welcome || doc.content.is_empty())
            }
            TabContent::Unloaded(_) => false,
        }
    }

    pub fn ensure_caches(&mut self, fonts: &AppliedFonts) -> &mut TabRenderCaches {
        self.caches.get_or_insert_with(|| TabRenderCaches::new(fonts))
    }

    pub fn apply_fonts(&mut self, fonts: &AppliedFonts) {
        self.editor
            .set_font(fonts.editor_family.clone(), fonts.generation);
        if let Some(caches) = self.caches.as_mut() {
            caches.apply_fonts(fonts);
        }
    }

    pub fn reset_view_caches(&mut self, fonts: &AppliedFonts) {
        self.caches = Some(TabRenderCaches::new(fonts));
        self.cached_preview_selection = None;
        self.cached_preview_diff = None;
        self.cached_indent = None;
    }

    /// Drop heavy layout, syntax, and preview caches for a background tab while keeping text & undo.
    pub fn evict_caches(&mut self) {
        self.caches = None;
        self.cached_preview_diff = None;
        self.cached_indent = None;
        self.cached_preview_selection = None;
        self.editor.evict_render_caches();
    }

    /// Hydrate an `Unloaded` tab from its Hot Exit backup or disk file.
    pub fn hydrate(&mut self, backups_dir: Option<&Path>) -> Result<HydrateOutcome, String> {
        let meta = match &self.content {
            TabContent::Loaded(_) => return Ok(HydrateOutcome::AlreadyLoaded),
            TabContent::Unloaded(meta) => meta.clone(),
        };

        let (doc, outcome) = if let Some(backup_meta) = &meta.backup {
            let dir = backups_dir
                .ok_or_else(|| "Backups directory unavailable for Hot Exit restore.".to_owned())?;
            match session::read_backup(dir, &backup_meta.file) {
                Ok(backup_content) => {
                    let (doc, disk_conflict) = Document::restore_from_backup(
                        meta.path.clone(),
                        meta.file_type_override,
                        backup_content,
                        backup_meta.baseline_hash,
                    );
                    self.disk_conflict_warning = disk_conflict;
                    self.last_backed_up_revision = Some(doc.revision);
                    (doc, HydrateOutcome::RestoredFromBackup { disk_conflict })
                }
                Err(backup_err) => {
                    // Backup missing/unreadable; fall back to disk file if possible.
                    if let Some(path) = meta.path.clone() {
                        let mut doc = Document::open(path)?;
                        if let Some(ft) = meta.file_type_override {
                            doc.set_file_type_override(ft);
                        }
                        self.backup_filename = None;
                        (doc, HydrateOutcome::LoadedFromDisk)
                    } else {
                        return Err(backup_err);
                    }
                }
            }
        } else if let Some(path) = meta.path.clone() {
            let mut doc = Document::open(path)?;
            if let Some(ft) = meta.file_type_override {
                doc.set_file_type_override(ft);
            }
            (doc, HydrateOutcome::LoadedFromDisk)
        } else {
            let doc = match meta.file_type_override {
                Some(ft) => Document::new_empty_with_type(ft),
                None => Document::new_empty(),
            };
            (doc, HydrateOutcome::LoadedFromDisk)
        };

        if let Some((line, col, ed_scroll, prev_scroll)) = self.pending_restore_pos.take() {
            let offset = byte_offset_of(&doc.content, line, Some(col));
            self.editor.restore_cursor_at_byte(&doc.content, offset);
            self.editor.set_scroll_y(ed_scroll);
            self.last_editor_scroll_y = ed_scroll;
            self.last_preview_scroll_y = prev_scroll;
            self.pending_preview_scroll_y = Some(prev_scroll);
            self.line_col = (line, col);
        }

        self.content = TabContent::Loaded(doc);
        Ok(outcome)
    }

    pub fn active_structured_mode(&self, file_type: FileType) -> StructuredViewMode {
        match file_type {
            FileType::Json => self.json_view_mode,
            FileType::Xml => self.xml_view_mode,
            FileType::Csv => self.csv_view_mode,
            _ => file_type.default_structured_mode(),
        }
    }

    pub fn set_active_structured_mode(&mut self, file_type: FileType, mode: StructuredViewMode) {
        match file_type {
            FileType::Json => self.json_view_mode = mode,
            FileType::Xml => self.xml_view_mode = mode,
            FileType::Csv => self.csv_view_mode = mode,
            _ => {}
        }
    }

    pub fn to_session_entry(&self) -> SessionTabEntry {
        match &self.content {
            TabContent::Loaded(doc) => {
                let backup = if doc.is_dirty() {
                    self.backup_filename.as_ref().map(|file| BackupMeta {
                        file: file.clone(),
                        baseline_hash: doc.path.is_some().then_some(doc.saved_hash()),
                        baseline_len: doc.path.is_some().then_some(doc.saved_len()),
                        title_hint: doc.display_title(),
                    })
                } else {
                    None
                };
                SessionTabEntry {
                    id: self.session_id.clone(),
                    path: doc.path.clone(),
                    backup,
                    file_type_override: doc.file_type_override,
                    cursor_line: self.line_col.0.max(1),
                    cursor_col: self.line_col.1.max(1),
                    editor_scroll_y: self.last_editor_scroll_y.max(0.0),
                    preview_scroll_y: self.last_preview_scroll_y.max(0.0),
                    json_view_mode: self.json_view_mode,
                    xml_view_mode: self.xml_view_mode,
                    csv_view_mode: self.csv_view_mode,
                    csv_delimiter: self.csv_delimiter,
                    csv_has_header: self.csv_has_header,
                }
            }
            TabContent::Unloaded(meta) => SessionTabEntry {
                id: self.session_id.clone(),
                path: meta.path.clone(),
                backup: meta.backup.clone(),
                file_type_override: meta.file_type_override,
                cursor_line: self.line_col.0.max(1),
                cursor_col: self.line_col.1.max(1),
                editor_scroll_y: self.last_editor_scroll_y.max(0.0),
                preview_scroll_y: self.last_preview_scroll_y.max(0.0),
                json_view_mode: self.json_view_mode,
                xml_view_mode: self.xml_view_mode,
                csv_view_mode: self.csv_view_mode,
                csv_delimiter: self.csv_delimiter,
                csv_has_header: self.csv_has_header,
            },
        }
    }

    /// Rebase this tab's path if it lives under `old`; returns true if the file type changed.
    pub fn rebase_path(&mut self, old: &Path, new: &Path) -> bool {
        let rebase = |p: &Path| crate::file_tree::ops::rebase_path(p, old, new);
        match &mut self.content {
            TabContent::Loaded(doc) => {
                if let Some(moved) = doc.path.as_deref().and_then(rebase) {
                    let type_before = doc.file_type();
                    doc.path = Some(moved);
                    let changed = doc.file_type() != type_before;
                    if changed {
                        self.caches = None;
                        self.cached_indent = None;
                    }
                    return changed;
                }
            }
            TabContent::Unloaded(meta) => {
                if let Some(moved) = meta.path.as_deref().and_then(rebase) {
                    if let Some(name) = moved.file_name() {
                        meta.title_hint = name.to_string_lossy().into_owned();
                    }
                    meta.path = Some(moved);
                }
            }
        }
        false
    }

    /// Detach this tab from disk if its file (or parent folder) was deleted. Returns true if affected.
    pub fn detach_if_deleted(&mut self, deleted_path: &Path) -> bool {
        match &mut self.content {
            TabContent::Loaded(doc) => {
                if doc.path.as_deref().is_some_and(|p| p.starts_with(deleted_path)) {
                    doc.detach_from_disk();
                    return true;
                }
            }
            TabContent::Unloaded(meta) => {
                if meta.path.as_deref().is_some_and(|p| p.starts_with(deleted_path)) {
                    let ft = meta
                        .file_type_override
                        .unwrap_or_else(|| FileType::from_path(meta.path.as_deref()));
                    meta.path = None;
                    meta.file_type_override = Some(ft);
                    return true;
                }
            }
        }
        false
    }
}

/// Find an already-open tab matching `path` (case-insensitive on Windows, canonical-aware).
pub fn find_tab_by_path(tabs: &[Tab], path: &Path) -> Option<usize> {
    tabs.iter()
        .position(|tab| tab.path().is_some_and(|p| config::paths_match(p, path)))
}

/// Compute tab labels, adding shortest parent directory segments whenever two open tabs share
/// the same base filename (e.g. `docs/README.md` vs `api/README.md`).
pub fn disambiguated_titles(tabs: &[Tab]) -> Vec<String> {
    let base_names: Vec<String> = tabs.iter().map(Tab::display_title).collect();
    let mut counts: HashMap<String, usize> = HashMap::new();
    for name in &base_names {
        *counts.entry(name.to_ascii_lowercase()).or_insert(0) += 1;
    }

    let mut out = base_names.clone();
    for (i, tab) in tabs.iter().enumerate() {
        if counts
            .get(&base_names[i].to_ascii_lowercase())
            .copied()
            .unwrap_or(0)
            <= 1
        {
            continue;
        }
        let Some(path) = tab.path() else {
            continue;
        };
        let parent_components: Vec<String> = path
            .parent()
            .map(|p| {
                p.components()
                    .filter_map(|c| match c {
                        std::path::Component::Normal(s) => Some(s.to_string_lossy().into_owned()),
                        _ => None,
                    })
                    .collect()
            })
            .unwrap_or_default();

        // Try adding 1, 2, ... trailing parent segments until distinct from other colliding tabs.
        let mut chosen = base_names[i].clone();
        for depth in 1..=parent_components.len().min(3) {
            let prefix = parent_components[parent_components.len() - depth..].join("/");
            let candidate = format!("{prefix}/{}", base_names[i]);
            let collides = tabs.iter().enumerate().any(|(j, other)| {
                if j == i || !base_names[j].eq_ignore_ascii_case(&base_names[i]) {
                    return false;
                }
                let Some(other_path) = other.path() else {
                    return false;
                };
                let other_parents: Vec<String> = other_path
                    .parent()
                    .map(|p| {
                        p.components()
                            .filter_map(|c| match c {
                                std::path::Component::Normal(s) => {
                                    Some(s.to_string_lossy().into_owned())
                                }
                                _ => None,
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                if other_parents.len() < depth {
                    return false;
                }
                let other_prefix = other_parents[other_parents.len() - depth..].join("/");
                other_prefix.eq_ignore_ascii_case(&prefix)
            });
            chosen = candidate;
            if !collides {
                break;
            }
        }
        out[i] = chosen;
    }
    out
}

/// Drop heavy render caches from all tabs except the active tab and the `keep_count - 1` most
/// recently accessed tabs.
pub fn evict_cold_tab_caches(tabs: &mut [Tab], active_idx: usize, keep_count: usize) {
    if tabs.len() <= keep_count {
        return;
    }
    let mut order: Vec<(usize, u64)> = tabs
        .iter()
        .enumerate()
        .map(|(i, t)| (i, if i == active_idx { u64::MAX } else { t.last_accessed_seq }))
        .collect();
    order.sort_by(|a, b| b.1.cmp(&a.1));

    for (idx, _) in order.into_iter().skip(keep_count.max(1)) {
        tabs[idx].evict_caches();
    }
}

/// Enforce the shared undo memory budget across all open tabs, trimming oldest undo entries from
/// least-recently-used hidden tabs first. Never trims the active tab unless hidden tabs are empty.
pub fn enforce_shared_undo_budget(tabs: &mut [Tab], active_idx: usize, budget: usize) -> usize {
    let total: usize = tabs.iter().map(|t| t.editor.undo_bytes()).sum();
    if total <= budget {
        return 0;
    }
    let mut overage = total - budget;
    let mut freed_total = 0usize;

    // Sort hidden tabs oldest-accessed first.
    let mut hidden: Vec<(usize, u64)> = tabs
        .iter()
        .enumerate()
        .filter(|(i, _)| *i != active_idx)
        .map(|(i, t)| (i, t.last_accessed_seq))
        .collect();
    hidden.sort_by_key(|(_, seq)| *seq);

    for (idx, _) in hidden {
        if overage == 0 {
            break;
        }
        let cur = tabs[idx].editor.undo_bytes();
        if cur == 0 {
            continue;
        }
        let target = cur.saturating_sub(overage);
        let freed = tabs[idx].editor.trim_undo_to(target);
        freed_total += freed;
        overage = overage.saturating_sub(freed);
    }
    freed_total
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fonts::FontManager;
    use tempfile::tempdir;

    fn test_fonts() -> AppliedFonts {
        FontManager::new().applied().clone()
    }

    #[test]
    fn disambiguates_colliding_filenames_only() {
        let fonts = test_fonts();
        let mut d1 = Document::new_empty();
        d1.path = Some(PathBuf::from("/repo/docs/README.md"));
        let mut d2 = Document::new_empty();
        d2.path = Some(PathBuf::from("/repo/api/README.md"));
        let mut d3 = Document::new_empty();
        d3.path = Some(PathBuf::from("/repo/notes.md"));

        let tabs = vec![
            Tab::from_document(d1, false, &fonts),
            Tab::from_document(d2, false, &fonts),
            Tab::from_document(d3, false, &fonts),
        ];

        let titles = disambiguated_titles(&tabs);
        assert_eq!(titles, vec!["docs/README.md", "api/README.md", "notes.md"]);
    }

    #[test]
    fn lazy_hydrate_detects_external_disk_conflict() {
        let dir = tempdir().unwrap();
        let file = dir.path().join("note.md");
        let backups = dir.path().join("backups");
        std::fs::write(&file, "original on disk").unwrap();

        let fonts = test_fonts();
        let mut doc = Document::open(file.clone()).unwrap();
        let baseline_hash = doc.saved_hash();
        let baseline_len = doc.saved_len();
        doc.set_content("unsaved edit in mymd".to_owned());

        let bak_name = session::backup_filename_for("t1");
        session::write_backup(&backups, &bak_name, &doc.content).unwrap();

        // Simulate external modification while MyMD was closed.
        std::fs::write(&file, "changed by git pull").unwrap();

        let entry = SessionTabEntry {
            id: "t1".to_owned(),
            path: Some(file.clone()),
            backup: Some(BackupMeta {
                file: bak_name,
                baseline_hash: Some(baseline_hash),
                baseline_len: Some(baseline_len),
                title_hint: "note.md".to_owned(),
            }),
            file_type_override: None,
            cursor_line: 1,
            cursor_col: 5,
            editor_scroll_y: 42.0,
            preview_scroll_y: 84.0,
            json_view_mode: StructuredViewMode::Tree,
            xml_view_mode: StructuredViewMode::Tree,
            csv_view_mode: StructuredViewMode::Table,
            csv_delimiter: CsvDelimiter::Auto,
            csv_has_header: true,
        };

        let mut tab = Tab::from_session_entry(entry, &fonts);
        assert!(!tab.is_loaded());
        assert!(tab.is_dirty());

        let outcome = tab.hydrate(Some(&backups)).unwrap();
        assert_eq!(
            outcome,
            HydrateOutcome::RestoredFromBackup {
                disk_conflict: true
            }
        );
        assert!(tab.disk_conflict_warning);
        let restored = tab.doc().unwrap();
        assert_eq!(restored.content, "unsaved edit in mymd");
        assert_eq!(restored.saved_content(), "changed by git pull");
        assert!(restored.is_dirty());
    }

    #[test]
    fn evict_cold_tab_caches_keeps_active_and_mru() {
        let fonts = test_fonts();
        let mut tabs: Vec<Tab> = (0..5)
            .map(|i| {
                let mut t = Tab::from_document(Document::new_empty(), false, &fonts);
                t.last_accessed_seq = i as u64;
                t
            })
            .collect();

        // Active is index 0 (seq 0), MRU others are 4 (seq 4) and 3 (seq 3).
        evict_cold_tab_caches(&mut tabs, 0, 3);
        assert!(tabs[0].caches.is_some());
        assert!(tabs[1].caches.is_none());
        assert!(tabs[2].caches.is_none());
        assert!(tabs[3].caches.is_some());
        assert!(tabs[4].caches.is_some());
    }

    #[test]
    fn shared_undo_budget_trims_lru_hidden_tabs_first() {
        let fonts = test_fonts();
        let ctx = egui::Context::default();
        let mut tabs: Vec<Tab> = (0..3)
            .map(|i| {
                let mut t = Tab::from_document(Document::new_empty(), false, &fonts);
                t.last_accessed_seq = i as u64;
                // Record two discrete 500-byte edits in each tab.
                let s1 = "a".repeat(500);
                let s2 = "b".repeat(500);
                t.editor.record_external_diff(&ctx, "", &s1);
                t.editor.record_external_diff(&ctx, &s1, &s2);
                t
            })
            .collect();

        let active_idx = 2;
        let active_before = tabs[active_idx].editor.undo_bytes();
        assert!(active_before > 1000);

        // Budget slightly above active tab's own bytes -> hidden tabs trimmed, active untouched.
        let freed = enforce_shared_undo_budget(&mut tabs, active_idx, active_before + 100);
        assert!(freed > 0);
        assert_eq!(tabs[active_idx].editor.undo_bytes(), active_before);
        assert_eq!(tabs[0].editor.undo_bytes(), 0);
    }

    #[test]
    fn rebase_and_detach_work_for_loaded_and_unloaded_tabs() {
        let fonts = test_fonts();
        let dir = tempdir().unwrap();
        let old_dir = dir.path().join("old");
        let new_dir = dir.path().join("new");
        let old_file = old_dir.join("note.md");
        let new_file = new_dir.join("note.md");

        let mut loaded_doc = Document::new_empty();
        loaded_doc.path = Some(old_file.clone());
        let mut loaded_tab = Tab::from_document(loaded_doc, false, &fonts);

        let unloaded_entry = SessionTabEntry {
            id: "u1".to_owned(),
            path: Some(old_file.clone()),
            backup: None,
            file_type_override: None,
            cursor_line: 1,
            cursor_col: 1,
            editor_scroll_y: 0.0,
            preview_scroll_y: 0.0,
            json_view_mode: StructuredViewMode::Tree,
            xml_view_mode: StructuredViewMode::Tree,
            csv_view_mode: StructuredViewMode::Table,
            csv_delimiter: CsvDelimiter::Auto,
            csv_has_header: true,
        };
        let mut unloaded_tab = Tab::from_session_entry(unloaded_entry, &fonts);

        loaded_tab.rebase_path(&old_dir, &new_dir);
        unloaded_tab.rebase_path(&old_dir, &new_dir);
        assert_eq!(loaded_tab.path(), Some(new_file.as_path()));
        assert_eq!(unloaded_tab.path(), Some(new_file.as_path()));

        assert!(loaded_tab.detach_if_deleted(&new_dir));
        assert!(unloaded_tab.detach_if_deleted(&new_dir));
        assert_eq!(loaded_tab.path(), None);
        assert_eq!(unloaded_tab.path(), None);
        assert!(loaded_tab.is_dirty());
    }

    #[test]
    fn hot_exit_preserves_backup_when_original_file_deleted() {
        let dir = tempdir().unwrap();
        let missing = dir.path().join("deleted.md");
        let backups = dir.path().join("backups");
        let bak_name = session::backup_filename_for("del1");
        session::write_backup(&backups, &bak_name, "unsaved draft").unwrap();

        let fonts = test_fonts();
        let entry = SessionTabEntry {
            id: "del1".to_owned(),
            path: Some(missing),
            backup: Some(BackupMeta {
                file: bak_name,
                baseline_hash: Some(123),
                baseline_len: Some(5),
                title_hint: "deleted.md".to_owned(),
            }),
            file_type_override: None,
            cursor_line: 1,
            cursor_col: 1,
            editor_scroll_y: 0.0,
            preview_scroll_y: 0.0,
            json_view_mode: StructuredViewMode::Tree,
            xml_view_mode: StructuredViewMode::Tree,
            csv_view_mode: StructuredViewMode::Table,
            csv_delimiter: CsvDelimiter::Auto,
            csv_has_header: true,
        };

        let mut tab = Tab::from_session_entry(entry, &fonts);
        let outcome = tab.hydrate(Some(&backups)).unwrap();
        assert_eq!(
            outcome,
            HydrateOutcome::RestoredFromBackup {
                disk_conflict: false
            }
        );
        let doc = tab.doc().unwrap();
        assert_eq!(doc.content, "unsaved draft");
        assert_eq!(doc.path, None);
        assert!(doc.is_dirty());
    }
}
