//! Session persistence (`session.json`) and Hot Exit unsaved-buffer backups (`backups/*.bak`).
//!
//! All writes go through [`crate::safe_save::write`] so an interrupted write or crash never
//! truncates the session manifest or a backup file.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::config;
use crate::model::{CsvDelimiter, FileType, StructuredViewMode};

pub const SESSION_VERSION: u32 = 1;
pub const MAX_RECENTLY_CLOSED: usize = 10;
/// Skip periodic background backup writes for buffers larger than 20 MB; they are still flushed on exit.
pub const HOT_EXIT_BG_MAX_BYTES: usize = 20 * 1024 * 1024;

static NEXT_SESSION_TAB_SEQ: AtomicU64 = AtomicU64::new(1);

/// Generate a collision-resistant, filename-safe ID for correlating a tab with its Hot Exit backup.
pub fn generate_session_tab_id() -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0);
    let seq = NEXT_SESSION_TAB_SEQ.fetch_add(1, Ordering::Relaxed);
    format!("{nanos:016x}-{seq:04x}")
}

/// Metadata linking a session tab entry to an on-disk Hot Exit backup file in `backups/`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BackupMeta {
    /// Relative filename inside `backups/` (e.g. `"0123abcd-0001.bak"`).
    pub file: String,
    /// `Document::saved_hash()` at the time the backup was taken (for detecting external disk edits).
    #[serde(default)]
    pub baseline_hash: Option<u64>,
    /// `Document::saved_len()` at the time the backup was taken.
    #[serde(default)]
    pub baseline_len: Option<usize>,
    /// Human-readable fallback title shown before the tab is hydrated.
    #[serde(default)]
    pub title_hint: String,
}

fn default_one() -> usize {
    1
}

fn default_true() -> bool {
    true
}

fn default_csv_view_mode() -> StructuredViewMode {
    StructuredViewMode::Table
}

/// Persisted state of a single tab in `session.json`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionTabEntry {
    #[serde(default = "generate_session_tab_id")]
    pub id: String,
    #[serde(default)]
    pub path: Option<PathBuf>,
    #[serde(default)]
    pub backup: Option<BackupMeta>,
    #[serde(default)]
    pub file_type_override: Option<FileType>,
    #[serde(default = "default_one")]
    pub cursor_line: usize,
    #[serde(default = "default_one")]
    pub cursor_col: usize,
    #[serde(default)]
    pub editor_scroll_y: f32,
    #[serde(default)]
    pub preview_scroll_y: f32,
    #[serde(default)]
    pub json_view_mode: StructuredViewMode,
    #[serde(default)]
    pub xml_view_mode: StructuredViewMode,
    #[serde(default = "default_csv_view_mode")]
    pub csv_view_mode: StructuredViewMode,
    #[serde(default)]
    pub csv_delimiter: CsvDelimiter,
    #[serde(default = "default_true")]
    pub csv_has_header: bool,
}

impl SessionTabEntry {
    pub fn display_title(&self) -> String {
        if let Some(path) = &self.path
            && let Some(name) = path.file_name()
        {
            return name.to_string_lossy().into_owned();
        }
        if let Some(backup) = &self.backup
            && !backup.title_hint.is_empty()
        {
            return backup.title_hint.clone();
        }
        self.file_type_override
            .unwrap_or(FileType::Markdown)
            .default_filename()
            .to_owned()
    }
}

/// Top-level `session.json` schema.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SessionState {
    pub version: u32,
    pub active_tab: usize,
    pub tabs: Vec<SessionTabEntry>,
    pub recently_closed: Vec<PathBuf>,
}

impl Default for SessionState {
    fn default() -> Self {
        Self {
            version: SESSION_VERSION,
            active_tab: 0,
            tabs: Vec::new(),
            recently_closed: Vec::new(),
        }
    }
}

pub fn load_session() -> Option<SessionState> {
    config::session_file_path().and_then(|path| load_session_from(&path))
}

pub fn load_session_from(path: &Path) -> Option<SessionState> {
    let raw = std::fs::read_to_string(path).ok()?;
    let mut session = serde_json::from_str::<SessionState>(&raw).ok()?;
    if session.tabs.is_empty() {
        return None;
    }
    if session.active_tab >= session.tabs.len() {
        session.active_tab = session.tabs.len().saturating_sub(1);
    }
    session.recently_closed.truncate(MAX_RECENTLY_CLOSED);
    Some(session)
}

pub fn save_session(session: &SessionState) -> Result<(), String> {
    let path = config::session_file_path()
        .ok_or_else(|| "Unable to determine session file path.".to_owned())?;
    save_session_to(session, &path)
}

pub fn save_session_to(session: &SessionState, path: &Path) -> Result<(), String> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent).map_err(|err| {
            format!(
                "Failed to create session directory '{}': {err}",
                parent.display()
            )
        })?;
    }
    let json = serde_json::to_string_pretty(session)
        .map_err(|err| format!("Failed to serialize session: {err}"))?;
    crate::safe_save::write(path, json.as_bytes())
        .map_err(|err| format!("Failed to write session '{}': {err}", path.display()))
}

/// Ensure a backup filename is strictly a single safe filename inside `backups_dir`.
fn safe_backup_path(backups_dir: &Path, filename: &str) -> Result<PathBuf, String> {
    if filename.is_empty()
        || filename.contains('/')
        || filename.contains('\\')
        || filename.contains("..")
        || !filename.ends_with(".bak")
    {
        return Err(format!("Invalid backup filename '{filename}'"));
    }
    Ok(backups_dir.join(filename))
}

pub fn backup_filename_for(session_tab_id: &str) -> String {
    let sanitized: String = session_tab_id
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .collect();
    let stem = if sanitized.is_empty() {
        generate_session_tab_id()
    } else {
        sanitized
    };
    format!("{stem}.bak")
}

pub fn write_backup(backups_dir: &Path, filename: &str, content: &str) -> Result<(), String> {
    let target = safe_backup_path(backups_dir, filename)?;
    std::fs::create_dir_all(backups_dir).map_err(|err| {
        format!(
            "Failed to create backups directory '{}': {err}",
            backups_dir.display()
        )
    })?;
    crate::safe_save::write(&target, content.as_bytes())
        .map_err(|err| format!("Failed to write backup '{}': {err}", target.display()))
}

pub fn read_backup(backups_dir: &Path, filename: &str) -> Result<String, String> {
    let target = safe_backup_path(backups_dir, filename)?;
    let bytes = std::fs::read(&target)
        .map_err(|err| format!("Failed to read backup '{}': {err}", target.display()))?;
    String::from_utf8(bytes)
        .map_err(|err| format!("Backup '{}' is not valid UTF-8: {err}", target.display()))
}

pub fn delete_backup(backups_dir: &Path, filename: &str) {
    if let Ok(target) = safe_backup_path(backups_dir, filename) {
        let _ = std::fs::remove_file(target);
    }
}

/// Remove any `.bak` files in `backups_dir` that are not referenced by `active_files`.
pub fn prune_orphaned_backups(backups_dir: &Path, active_files: &HashSet<String>) {
    let Ok(entries) = std::fs::read_dir(backups_dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if name.ends_with(".bak") && !active_files.contains(name) {
            let _ = std::fs::remove_file(path);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn session_roundtrip_and_corrupt_fallback() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("session.json");

        assert_eq!(load_session_from(&path), None);

        let session = SessionState {
            version: SESSION_VERSION,
            active_tab: 1,
            tabs: vec![
                SessionTabEntry {
                    id: "tab-a".to_owned(),
                    path: Some(PathBuf::from("/notes/a.md")),
                    backup: None,
                    file_type_override: None,
                    cursor_line: 12,
                    cursor_col: 4,
                    editor_scroll_y: 120.5,
                    preview_scroll_y: 240.0,
                    json_view_mode: StructuredViewMode::Tree,
                    xml_view_mode: StructuredViewMode::Tree,
                    csv_view_mode: StructuredViewMode::Table,
                    csv_delimiter: CsvDelimiter::Auto,
                    csv_has_header: true,
                },
                SessionTabEntry {
                    id: "tab-b".to_owned(),
                    path: None,
                    backup: Some(BackupMeta {
                        file: "tab-b.bak".to_owned(),
                        baseline_hash: Some(42),
                        baseline_len: Some(10),
                        title_hint: "untitled.md".to_owned(),
                    }),
                    file_type_override: Some(FileType::Markdown),
                    cursor_line: 1,
                    cursor_col: 1,
                    editor_scroll_y: 0.0,
                    preview_scroll_y: 0.0,
                    json_view_mode: StructuredViewMode::Diagram,
                    xml_view_mode: StructuredViewMode::Tree,
                    csv_view_mode: StructuredViewMode::Table,
                    csv_delimiter: CsvDelimiter::Semicolon,
                    csv_has_header: false,
                },
            ],
            recently_closed: vec![PathBuf::from("/notes/old.md")],
        };

        save_session_to(&session, &path).unwrap();
        let loaded = load_session_from(&path).unwrap();
        assert_eq!(loaded, session);

        // Corrupt JSON returns None cleanly.
        std::fs::write(&path, "{broken").unwrap();
        assert_eq!(load_session_from(&path), None);

        // Out-of-bounds active_tab is clamped.
        let mut oob = session.clone();
        oob.active_tab = 99;
        save_session_to(&oob, &path).unwrap();
        assert_eq!(load_session_from(&path).unwrap().active_tab, 1);
    }

    #[test]
    fn backup_write_read_delete_and_prune() {
        let dir = tempdir().unwrap();
        let backups = dir.path().join("backups");

        write_backup(&backups, "a.bak", "hello world").unwrap();
        write_backup(&backups, "orphan.bak", "stale").unwrap();
        assert_eq!(read_backup(&backups, "a.bak").unwrap(), "hello world");

        // Path traversal is rejected.
        assert!(write_backup(&backups, "../evil.bak", "nope").is_err());
        assert!(read_backup(&backups, "sub/a.bak").is_err());

        let active: HashSet<String> = ["a.bak".to_owned()].into_iter().collect();
        prune_orphaned_backups(&backups, &active);
        assert!(backups.join("a.bak").exists());
        assert!(!backups.join("orphan.bak").exists());

        delete_backup(&backups, "a.bak");
        assert!(!backups.join("a.bak").exists());
    }
}
