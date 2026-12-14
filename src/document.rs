use std::collections::hash_map::DefaultHasher;
use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use crate::model::{slugify_heading, DocumentStats, FileType, HeadingAnchor};
use crate::text_encoding::{self, Decoded, TextEncoding};

static NEXT_SAVED_GENERATION: AtomicU64 = AtomicU64::new(1);

fn next_saved_generation() -> u64 {
    NEXT_SAVED_GENERATION.fetch_add(1, Ordering::Relaxed)
}

fn hash_content(text: &str) -> u64 {
    let mut hasher = DefaultHasher::new();
    text.hash(&mut hasher);
    hasher.finish()
}

/// On-disk details that the LF-normalized editor buffer does not carry.
#[derive(Debug, Clone, Default)]
struct DiskFormat {
    /// Character encoding the file is stored in; saving writes it back the same way.
    encoding: TextEncoding,
    has_bom: bool,
    /// Line ending used for new or edited lines: the file's dominant one.
    crlf: bool,
    /// Whether each newline in `saved_content` is stored as CRLF, in order.
    endings: Vec<bool>,
}

impl DiskFormat {
    /// Detects the encoding of a file's bytes and decodes them.
    fn from_bytes(bytes: &[u8]) -> (String, Self) {
        Self::from_decoded(text_encoding::detect_and_decode(bytes))
    }

    fn from_decoded(decoded: Decoded) -> (String, Self) {
        let Decoded {
            text,
            encoding,
            bom,
        } = decoded;
        Self::decode_text(&text, encoding, bom)
    }

    fn decode_text(body: &str, encoding: TextEncoding, has_bom: bool) -> (String, Self) {
        let endings: Vec<bool> = body
            .match_indices('\n')
            .map(|(i, _)| i > 0 && body.as_bytes()[i - 1] == b'\r')
            .collect();
        let crlf_count = endings.iter().filter(|&&is_crlf| is_crlf).count();
        let format = Self {
            encoding,
            has_bom,
            crlf: crlf_count * 2 > endings.len(),
            endings,
        };
        (body.replace("\r\n", "\n"), format)
    }

    /// Serialize `content` in the file's encoding, keeping the stored ending of every line
    /// before and after the edited region. Returns the bytes and the ending written for each
    /// newline, or the first character the encoding can't store.
    fn encode(&self, saved: &str, content: &str) -> Result<(Vec<u8>, Vec<bool>), char> {
        let old: Vec<&str> = saved.split('\n').collect();
        let new: Vec<&str> = content.split('\n').collect();
        let prefix = old.iter().zip(&new).take_while(|(a, b)| a == b).count();
        let suffix = old[prefix..]
            .iter()
            .rev()
            .zip(new[prefix..].iter().rev())
            .take_while(|(a, b)| a == b)
            .count();

        let mut out = String::with_capacity(content.len() + new.len());
        let mut endings = Vec::with_capacity(new.len());
        for (i, line) in new.iter().enumerate() {
            out.push_str(line);
            if i + 1 == new.len() {
                break;
            }
            let stored = if i < prefix {
                self.endings.get(i)
            } else if i + suffix >= new.len() {
                self.endings.get(i + old.len() - new.len())
            } else {
                None
            };
            // A buffer line already ending in `\r` must not become `\r\r\n`.
            let is_crlf = stored
                .copied()
                .unwrap_or(self.crlf && !line.ends_with('\r'));
            out.push_str(if is_crlf { "\r\n" } else { "\n" });
            endings.push(is_crlf);
        }
        let bytes = text_encoding::encode(&out, self.encoding, self.has_bom)?;
        Ok((bytes, endings))
    }
}

#[derive(Debug, Clone)]
pub struct Document {
    pub path: Option<PathBuf>,
    pub file_type_override: Option<FileType>,
    pub content: String,
    saved_content: String,
    saved_generation: u64,
    saved_len: usize,
    saved_hash: u64,
    content_hash: u64,
    disk_format: DiskFormat,
    pub revision: u64,
    pub headings: Vec<HeadingAnchor>,
    pub stats: DocumentStats,
}

impl Document {
    pub fn new_empty() -> Self {
        let empty_hash = hash_content("");
        Self {
            path: None,
            file_type_override: None,
            content: String::new(),
            saved_content: String::new(),
            saved_generation: next_saved_generation(),
            saved_len: 0,
            saved_hash: empty_hash,
            content_hash: empty_hash,
            disk_format: DiskFormat::default(),
            revision: 1,
            headings: Vec::new(),
            stats: DocumentStats::default(),
        }
    }

    pub fn new_empty_with_type(file_type: FileType) -> Self {
        let empty_hash = hash_content("");
        Self {
            path: None,
            file_type_override: Some(file_type),
            content: String::new(),
            saved_content: String::new(),
            saved_generation: next_saved_generation(),
            saved_len: 0,
            saved_hash: empty_hash,
            content_hash: empty_hash,
            disk_format: DiskFormat::default(),
            revision: 1,
            headings: Vec::new(),
            stats: DocumentStats::default(),
        }
    }

    /// Create an untitled, clean (non-dirty) starter document of a given file type.
    pub fn new_starter_with_type(file_type: FileType, content: String) -> Self {
        let headings = if file_type == FileType::Markdown {
            extract_headings(&content)
        } else {
            Vec::new()
        };
        let stats = compute_stats(&content);
        let h = hash_content(&content);
        let len = content.len();
        let saved_content = content.clone();
        Self {
            path: None,
            file_type_override: Some(file_type),
            content,
            saved_content,
            saved_generation: next_saved_generation(),
            saved_len: len,
            saved_hash: h,
            content_hash: h,
            disk_format: DiskFormat::default(),
            revision: 1,
            headings,
            stats,
        }
    }

    pub fn new_welcome() -> Self {
        let content = WELCOME_MARKDOWN.to_owned();
        let headings = extract_headings(&content);
        let stats = compute_stats(&content);
        let h = hash_content(&content);
        let len = content.len();
        let saved_content = content.clone();
        Self {
            path: None,
            file_type_override: None,
            content,
            saved_content,
            saved_generation: next_saved_generation(),
            saved_len: len,
            saved_hash: h,
            content_hash: h,
            disk_format: DiskFormat::default(),
            revision: 1,
            headings,
            stats,
        }
    }

    /// Threshold above which opening a file triggers a large-file confirmation warning.
    pub const LARGE_FILE_WARNING_BYTES: u64 = 10 * 1024 * 1024;

    pub fn open(path: PathBuf) -> Result<Self, String> {
        Self::open_with_encoding(path, None)
    }

    /// Opens a file, detecting its encoding, or decoding it as `encoding` when given
    /// ("Reopen with Encoding"). A forced encoding fails if the bytes are not valid in it.
    pub fn open_with_encoding(
        path: PathBuf,
        encoding: Option<TextEncoding>,
    ) -> Result<Self, String> {
        let bytes = std::fs::read(&path)
            .map_err(|err| format!("Failed to read '{}': {err}", path.display()))?;
        let (content, disk_format) = match encoding {
            None => DiskFormat::from_bytes(&bytes),
            Some(enc) => DiskFormat::from_decoded(
                text_encoding::decode_with(&bytes, enc)
                    .map_err(|err| format!("'{}': {err}", path.display()))?,
            ),
        };
        let headings = if FileType::from_path(Some(&path)) == FileType::Markdown {
            extract_headings(&content)
        } else {
            Vec::new()
        };
        let stats = compute_stats(&content);
        let h = hash_content(&content);
        let len = content.len();
        let saved_content = content.clone();
        Ok(Self {
            path: Some(path),
            file_type_override: None,
            content,
            saved_content,
            saved_generation: next_saved_generation(),
            saved_len: len,
            saved_hash: h,
            content_hash: h,
            disk_format,
            revision: 1,
            headings,
            stats,
        })
    }

    pub fn save(&mut self) -> Result<(), String> {
        let path = self
            .path
            .clone()
            .ok_or_else(|| "Document has no file path; use Save As instead.".to_owned())?;
        self.save_as(path)
    }

    pub fn save_as(&mut self, path: PathBuf) -> Result<(), String> {
        let (bytes, endings) = self
            .disk_format
            .encode(&self.saved_content, &self.content)
            .map_err(|ch| {
                format!(
                    "'{}' can't be saved as {}: it contains '{ch}', which that encoding can't store.",
                    path.display(),
                    self.disk_format.encoding.label()
                )
            })?;
        crate::safe_save::write(&path, &bytes)
            .map_err(|err| format!("Failed to write '{}': {err}", path.display()))?;
        self.disk_format.endings = endings;
        self.path = Some(path);
        self.file_type_override = None;
        self.saved_content.clear();
        self.saved_content.push_str(&self.content);
        self.saved_generation = next_saved_generation();
        self.saved_len = self.content.len();
        self.content_hash = hash_content(&self.content);
        self.saved_hash = self.content_hash;
        Ok(())
    }

    /// Restore a Hot Exit backed-up document.
    ///
    /// If `path` is present and readable on disk, the disk file becomes the saved baseline; if the
    /// disk file's content hash differs from `expected_baseline_hash`, `disk_conflict` is `true`
    /// so the UI can warn the user before overwriting external changes.
    /// If `path` is missing on disk, the document is detached as an unsaved untitled buffer so the
    /// user's unsaved text is preserved.
    pub fn restore_from_backup(
        path: Option<PathBuf>,
        file_type_override: Option<FileType>,
        backup_content: String,
        expected_baseline_hash: Option<u64>,
    ) -> (Self, bool) {
        let mut disk_conflict = false;
        let (final_path, final_override, saved_content, saved_len, saved_hash, disk_format) =
            if let Some(p) = path {
                match std::fs::read(&p).ok() {
                    Some(raw) => {
                        let (decoded, fmt) = DiskFormat::from_bytes(&raw);
                        let dh = hash_content(&decoded);
                        let dlen = decoded.len();
                        if let Some(expected) = expected_baseline_hash
                            && dh != expected
                        {
                            disk_conflict = true;
                        }
                        (Some(p), file_type_override, decoded, dlen, dh, fmt)
                    }
                    None => {
                        // Original file deleted/unavailable: preserve text as a detached unsaved tab.
                        let ft = file_type_override.unwrap_or_else(|| FileType::from_path(Some(&p)));
                        (None, Some(ft), String::new(), usize::MAX, 0, DiskFormat::default())
                    }
                }
            } else {
                // Untitled dirty tab: keep saved_len = usize::MAX if empty or empty baseline if non-empty.
                let empty_hash = hash_content("");
                let saved_len = if backup_content.is_empty() { usize::MAX } else { 0 };
                (None, file_type_override, String::new(), saved_len, empty_hash, DiskFormat::default())
            };

        let ft = final_override.unwrap_or_else(|| FileType::from_path(final_path.as_deref()));
        let headings = if ft == FileType::Markdown {
            extract_headings(&backup_content)
        } else {
            Vec::new()
        };
        let stats = compute_stats(&backup_content);
        let content_hash = hash_content(&backup_content);
        (
            Self {
                path: final_path,
                file_type_override: final_override,
                content: backup_content,
                saved_content,
                saved_generation: next_saved_generation(),
                saved_len,
                saved_hash,
                content_hash,
                disk_format,
                revision: 1,
                headings,
                stats,
            },
            disk_conflict,
        )
    }

    pub fn saved_content(&self) -> &str {
        &self.saved_content
    }

    /// The encoding the file is stored in (UTF-8 for new documents).
    pub fn encoding(&self) -> TextEncoding {
        self.disk_format.encoding
    }

    /// Whether the file starts with a byte-order mark.
    pub fn has_bom(&self) -> bool {
        self.disk_format.has_bom
    }

    /// Changes the encoding used by the next save (e.g. "Save as UTF-8").
    pub fn set_encoding(&mut self, encoding: TextEncoding, bom: bool) {
        self.disk_format.encoding = encoding;
        self.disk_format.has_bom = bom && encoding.is_unicode();
    }

    /// The first character of the current text that the file's encoding can't store.
    pub fn unrepresentable_char(&self) -> Option<char> {
        text_encoding::first_unrepresentable(&self.content, self.disk_format.encoding)
    }

    pub fn saved_generation(&self) -> u64 {
        self.saved_generation
    }

    pub fn saved_hash(&self) -> u64 {
        self.saved_hash
    }

    pub fn saved_len(&self) -> usize {
        self.saved_len
    }

    pub fn content_hash(&self) -> u64 {
        self.content_hash
    }

    pub fn is_welcome_content(&self) -> bool {
        self.path.is_none() && self.file_type_override.is_none() && self.content == WELCOME_MARKDOWN
    }

    pub fn set_content(&mut self, content: String) {
        self.content = content;
        self.mark_modified();
    }

    pub fn set_file_type_override(&mut self, file_type: FileType) {
        self.file_type_override = Some(file_type);
        self.headings = if file_type == FileType::Markdown {
            extract_headings(&self.content)
        } else {
            Vec::new()
        };
        self.revision = self.revision.saturating_add(1);
    }

    pub fn mark_modified(&mut self) {
        self.headings = if self.file_type() == FileType::Markdown {
            extract_headings(&self.content)
        } else {
            Vec::new()
        };
        self.stats = compute_stats(&self.content);
        self.content_hash = hash_content(&self.content);
        self.revision = self.revision.saturating_add(1);
    }

    pub fn is_dirty(&self) -> bool {
        self.content.len() != self.saved_len || self.content_hash != self.saved_hash
    }

    /// The file was removed from disk: keep the text and its file type, drop the path, and mark
    /// it unsaved so closing asks before the text is lost.
    pub fn detach_from_disk(&mut self) {
        let file_type = self.file_type();
        self.path = None;
        self.file_type_override = Some(file_type);
        self.saved_len = usize::MAX;
    }

    pub fn display_title(&self) -> String {
        self.path
            .as_ref()
            .and_then(|p| p.file_name())
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| self.file_type().default_filename().to_owned())
    }

    pub fn base_dir(&self) -> Option<&Path> {
        self.path.as_deref().and_then(Path::parent)
    }

    pub fn file_type(&self) -> FileType {
        self.file_type_override
            .unwrap_or_else(|| FileType::from_path(self.path.as_deref()))
    }

    /// Toggle a Markdown task list checkbox (`[ ]` <-> `[x]`/`[X]`) on the line containing `byte_offset`.
    pub fn toggle_task_at_byte(&mut self, byte_offset: usize) -> bool {
        if self.content.is_empty() {
            return false;
        }

        let mut offset = byte_offset.min(self.content.len());
        while offset > 0 && !self.content.is_char_boundary(offset) {
            offset -= 1;
        }

        let line_start = self.content[..offset]
            .rfind('\n')
            .map_or(0, |idx| idx + 1);
        let line_end = self.content[offset..]
            .find('\n')
            .map_or(self.content.len(), |idx| offset + idx);
        let line = &self.content[line_start..line_end];

        let marker_rel = find_direct_marker_around(line, offset - line_start)
            .or_else(|| find_task_marker_in_line(line));

        let Some(rel_idx) = marker_rel else {
            return false;
        };

        let abs_idx = line_start + rel_idx;
        let replacement = match &self.content[abs_idx..abs_idx + 3] {
            "[ ]" => "x",
            "[x]" | "[X]" => " ",
            _ => return false,
        };

        self.content
            .replace_range(abs_idx + 1..abs_idx + 2, replacement);
        self.mark_modified();
        true
    }
}

fn find_direct_marker_around(line: &str, rel_offset: usize) -> Option<usize> {
    for delta in 0..=2usize {
        if let Some(start) = rel_offset.checked_sub(delta) {
            if start + 3 <= line.len() && line.is_char_boundary(start) && line.is_char_boundary(start + 3) {
                let slice = &line[start..start + 3];
                if matches!(slice, "[ ]" | "[x]" | "[X]") {
                    return Some(start);
                }
            }
        }
    }
    None
}

fn find_task_marker_in_line(line: &str) -> Option<usize> {
    let bytes = line.as_bytes();
    let len = bytes.len();
    let mut i = 0usize;

    // Skip optional indentation and blockquote `>` prefixes.
    loop {
        while i < len && matches!(bytes[i], b' ' | b'\t') {
            i += 1;
        }
        if i < len && bytes[i] == b'>' {
            i += 1;
            if i < len && matches!(bytes[i], b' ' | b'\t') {
                i += 1;
            }
        } else {
            break;
        }
    }

    // Match list item marker: `-`, `*`, `+`, or `<digits>.` / `<digits>)`.
    if i >= len {
        return None;
    }
    if matches!(bytes[i], b'-' | b'*' | b'+') {
        i += 1;
    } else if bytes[i].is_ascii_digit() {
        while i < len && bytes[i].is_ascii_digit() {
            i += 1;
        }
        if i < len && matches!(bytes[i], b'.' | b')') {
            i += 1;
        } else {
            return None;
        }
    } else {
        return None;
    }

    // Require at least one space or tab after the list marker.
    let ws_start = i;
    while i < len && matches!(bytes[i], b' ' | b'\t') {
        i += 1;
    }
    if i == ws_start {
        return None;
    }

    if i + 3 <= len {
        let marker = &line[i..i + 3];
        if matches!(marker, "[ ]" | "[x]" | "[X]") {
            let after = i + 3;
            if after == len || matches!(bytes[after], b' ' | b'\t' | b'\r') {
                return Some(i);
            }
        }
    }

    None
}

/// Parse ATX headings (`#`..`######`), ignoring fenced code blocks, and deduplicate GitHub-style slugs.
pub fn extract_headings(text: &str) -> Vec<HeadingAnchor> {
    let mut headings = Vec::new();
    let mut used_slugs: HashSet<String> = HashSet::new();
    let mut slug_counts: HashMap<String, usize> = HashMap::new();
    let mut active_fence: Option<(u8, usize)> = None;

    let mut line_num = 1usize;
    let mut pos = 0usize;

    while pos < text.len() {
        let line_end = text[pos..].find('\n').map_or(text.len(), |i| pos + i);
        let raw_line = &text[pos..line_end];
        let line = raw_line.strip_suffix('\r').unwrap_or(raw_line);

        if let Some((fence_char, fence_len)) = active_fence {
            if is_closing_fence(line, fence_char, fence_len) {
                active_fence = None;
            }
        } else if let Some(fence) = parse_opening_fence(line) {
            active_fence = Some(fence);
        } else if let Some((level, title)) = parse_atx_heading(line) {
            let base = slugify_heading(&title);
            let slug = if !used_slugs.contains(&base) {
                used_slugs.insert(base.clone());
                base
            } else {
                let mut idx = *slug_counts.get(&base).unwrap_or(&0) + 1;
                loop {
                    let candidate = format!("{base}-{idx}");
                    if !used_slugs.contains(&candidate) {
                        slug_counts.insert(base, idx);
                        used_slugs.insert(candidate.clone());
                        break candidate;
                    }
                    idx += 1;
                }
            };

            headings.push(HeadingAnchor {
                level,
                title,
                slug,
                line: line_num,
                byte_offset: pos,
            });
        }

        if line_end == text.len() {
            break;
        }
        pos = line_end + 1;
        line_num += 1;
    }

    headings
}

fn strip_up_to_three_spaces(line: &str) -> Option<&str> {
    let leading_spaces = line.bytes().take_while(|&b| b == b' ').count();
    if leading_spaces > 3 {
        None
    } else {
        Some(&line[leading_spaces..])
    }
}

fn parse_opening_fence(line: &str) -> Option<(u8, usize)> {
    let trimmed = strip_up_to_three_spaces(line)?;
    let first = *trimmed.as_bytes().first()?;
    if first != b'`' && first != b'~' {
        return None;
    }
    let count = trimmed.bytes().take_while(|&b| b == first).count();
    if count < 3 {
        return None;
    }
    let info = &trimmed[count..];
    if first == b'`' && info.contains('`') {
        return None;
    }
    Some((first, count))
}

fn is_closing_fence(line: &str, fence_char: u8, min_len: usize) -> bool {
    let Some(trimmed) = strip_up_to_three_spaces(line) else {
        return false;
    };
    let count = trimmed.bytes().take_while(|&b| b == fence_char).count();
    if count < min_len {
        return false;
    }
    trimmed[count..]
        .bytes()
        .all(|b| b == b' ' || b == b'\t')
}

fn parse_atx_heading(line: &str) -> Option<(u8, String)> {
    let trimmed = strip_up_to_three_spaces(line)?;
    let hashes = trimmed.bytes().take_while(|&b| b == b'#').count();
    if !(1..=6).contains(&hashes) {
        return None;
    }

    let rest = &trimmed[hashes..];
    if !rest.is_empty() && !rest.starts_with(' ') && !rest.starts_with('\t') {
        return None;
    }

    let content = rest.trim_matches(|c| c == ' ' || c == '\t');
    let title = if content.ends_with('#') {
        let without_closing = content.trim_end_matches('#');
        if without_closing.is_empty()
            || without_closing.ends_with(' ')
            || without_closing.ends_with('\t')
        {
            without_closing.trim_end_matches(|c| c == ' ' || c == '\t')
        } else {
            content
        }
    } else {
        content
    };

    Some((hashes as u8, title.to_owned()))
}

pub fn compute_stats(text: &str) -> DocumentStats {
    if text.is_empty() {
        return DocumentStats::default();
    }

    DocumentStats {
        lines: text.lines().count(),
        words: text.split_whitespace().count(),
        chars: text.chars().count(),
        bytes: text.len(),
    }
}

const WELCOME_MARKDOWN: &str = r#"# Welcome to MyMD

MyMD is a fast, pure-Rust **Markdown viewer & editor** with live side-by-side preview, interactive task lists, syntax-highlighted code blocks, and smart editing assistance.

> [!NOTE]
> Use the **Split**, **Editor**, or **Preview** view toggles in the toolbar to switch layouts at any time.

## Quick Tips & Shortcuts

- **Drag & Drop**: Drop `.md` / text files anywhere to open them, or drop images (`.png`, `.jpg`, `.svg`, `.webp`) into the editor to insert relative Markdown image links.
- **Slash Commands**: Type `/` at the start of a line to insert headings, tables, callouts, task lists, or fenced code blocks.
- **IntelliSense Hints**: Press `Ctrl+Space` (or type `[`, `#`, `:`, or `` ``` ``) for link, heading, emoji, path, and language completions.
- **Zoom**: Adjust editor and preview scale with `Ctrl++`, `Ctrl+-`, and `Ctrl+0` to reset.
- **Themes**: Switch between built-in or custom JSON themes from the theme selector in the toolbar.

> [!TIP]
> Click any checkbox in the preview pane to toggle `- [ ]` and `- [x]` directly in the source document!

## Interactive Task List

- [x] Explore the live side-by-side Markdown preview
- [ ] Try toggling this task directly from the preview pane
- [ ] Press `Ctrl+Space` or type `/` in the editor to trigger completions
- [ ] Drop an image or `.md` file onto the window

## Feature Overview Table

| Feature | Shortcut / Trigger | Description |
| :--- | :--- | :--- |
| Save / Save As | `Ctrl+S` / `Ctrl+Shift+S` | Write UTF-8 Markdown to disk |
| Open File | `Ctrl+O` | Open any Markdown or UTF-8 text file |
| IntelliSense | `Ctrl+Space` or `/` | Snippets, headings, languages, paths |
| Zoom In / Out / Reset | `Ctrl+=` / `Ctrl+-` / `Ctrl+0` | Scale UI from 50% to 250% |

### Rust Code Example

```rust
use mymd::document::Document;

fn main() {
    let mut doc = Document::new_welcome();
    println!(
        "{} ({} words, {} headings)",
        doc.display_title(),
        doc.stats.words,
        doc.headings.len()
    );
}
```
"#;

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn new_empty_and_welcome_defaults() {
        let empty = Document::new_empty();
        assert_eq!(empty.path, None);
        assert!(empty.content.is_empty());
        assert!(!empty.is_dirty());
        assert_eq!(empty.display_title(), "Untitled.md");
        assert_eq!(empty.base_dir(), None);
        assert_eq!(empty.revision, 1);
        assert_eq!(empty.stats, DocumentStats::default());
        assert!(empty.headings.is_empty());

        let welcome = Document::new_welcome();
        assert!(!welcome.is_dirty());
        assert_eq!(welcome.revision, 1);
        assert!(!welcome.content.is_empty());
        assert!(welcome.headings.len() >= 4);
        assert!(welcome.stats.lines > 10);
        assert!(welcome.stats.words > 50);
        assert!(welcome.content.contains("> [!NOTE]"));
        assert!(welcome.content.contains("> [!TIP]"));
        assert!(welcome.content.contains("- [ ]"));
        assert!(welcome.content.contains("- [x]"));
        assert!(welcome.content.contains("```rust"));
    }

    #[test]
    fn open_normalizes_crlf_and_save_roundtrips() {
        let dir = tempdir().unwrap();
        let file_path = dir.path().join("sample.md");
        std::fs::write(&file_path, b"# Title\r\n\r\nHello world\r\n").unwrap();

        let mut doc = Document::open(file_path.clone()).unwrap();
        assert_eq!(doc.content, "# Title\n\nHello world\n");
        assert!(!doc.is_dirty());
        assert_eq!(doc.display_title(), "sample.md");
        assert_eq!(doc.base_dir(), Some(dir.path()));
        assert_eq!(doc.headings.len(), 1);
        assert_eq!(doc.headings[0].title, "Title");

        doc.set_content("# Updated\n\nBody text".to_owned());
        assert!(doc.is_dirty());
        assert_eq!(doc.revision, 2);
        assert_eq!(doc.headings[0].title, "Updated");

        doc.save().unwrap();
        assert!(!doc.is_dirty());
        assert_eq!(
            std::fs::read_to_string(&file_path).unwrap(),
            "# Updated\r\n\r\nBody text"
        );

        let second_path = dir.path().join("copy.md");
        doc.save_as(second_path.clone()).unwrap();
        assert_eq!(doc.path.as_deref(), Some(second_path.as_path()));
        assert!(!doc.is_dirty());
        assert_eq!(
            std::fs::read_to_string(&second_path).unwrap(),
            "# Updated\r\n\r\nBody text"
        );
    }

    #[test]
    fn save_preserves_line_endings_and_bom_byte_for_byte() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("a.bat");
        for raw in [
            "", "\n", "\r\n", "one", "a\nb\n", "a\r\nb\r\n", "a\r\nb", "a\nb\r\nc\n",
            "a\r\r\nb\r\n", "a\rb\n", "\u{feff}a\r\nb\r\n", "\u{feff}", "\u{feff}\u{feff}x",
        ] {
            std::fs::write(&path, raw).unwrap();
            let mut doc = Document::open(path.clone()).unwrap();
            for _ in 0..2 {
                doc.save().unwrap();
                assert_eq!(std::fs::read(&path).unwrap(), raw.as_bytes(), "{raw:?}");
            }
        }
    }

    #[test]
    fn save_after_edit_changes_only_edited_lines() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("a.rs");
        for (raw, edited, expected) in [
            ("a\r\nb\r\nc\r\n", "a\nX\nY\nc\n", "a\r\nX\r\nY\r\nc\r\n"),
            ("a\nb\nc\n", "a\nX\nY\nc\n", "a\nX\nY\nc\n"),
            // Mixed: untouched lines keep their own ending; a tie falls back to LF.
            ("a\nb\r\nc\r\nd\n", "a\nb\nX\nY\nd\n", "a\nb\r\nX\nY\nd\n"),
            ("a\nb\r\nc\r\nd\r\n", "a\nb\nX\nY\nd\n", "a\nb\r\nX\r\nY\r\nd\r\n"),
            ("a\nb\r\nc\r\nd\n", "a\nd\n", "a\nd\n"),
            ("a\r\nb", "a\nb\nc\n", "a\r\nb\r\nc\r\n"),
            // Raw CRLF in the buffer is not doubled.
            ("a\r\nb\r\n", "a\nX\r\nb\n", "a\r\nX\r\nb\r\n"),
        ] {
            std::fs::write(&path, raw).unwrap();
            let mut doc = Document::open(path.clone()).unwrap();
            doc.set_content(edited.to_owned());
            for _ in 0..2 {
                doc.save().unwrap();
                assert!(!doc.is_dirty());
                assert_eq!(std::fs::read_to_string(&path).unwrap(), expected, "{raw:?}");
            }
        }

        // Emptying a CRLF file and retyping keeps CRLF.
        std::fs::write(&path, "a\r\nb\r\n").unwrap();
        let mut doc = Document::open(path.clone()).unwrap();
        doc.set_content(String::new());
        doc.save().unwrap();
        doc.set_content("x\ny\n".to_owned());
        doc.save().unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "x\r\ny\r\n");
    }

    #[test]
    fn missing_file_fails_and_save_without_path_fails() {
        let dir = tempdir().unwrap();
        assert!(Document::open(dir.path().join("missing.md")).is_err());

        let mut empty = Document::new_empty();
        assert!(empty.save().is_err());
    }

    #[test]
    fn non_utf8_files_open_and_save_back_byte_for_byte() {
        use crate::text_encoding::{encode, TextEncoding};
        let dir = tempdir().unwrap();
        let path = dir.path().join("data.csv");
        let text = "id,name\r\n1,caf\u{e9}\r\n2,\u{20ac}5\r\n";
        let cases = [
            (encode(text, TextEncoding::Utf16Le, true).unwrap(), TextEncoding::Utf16Le, true),
            (encode(text, TextEncoding::Utf16Be, false).unwrap(), TextEncoding::Utf16Be, false),
            (
                encode(text, TextEncoding::CodePage(1252), false).unwrap(),
                TextEncoding::CodePage(1252),
                false,
            ),
        ];
        for (bytes, encoding, bom) in cases {
            std::fs::write(&path, &bytes).unwrap();
            // Windows-1252 bytes may also decode in the machine's own legacy code page, so
            // force it there; UTF-16 must be detected on its own.
            let forced = matches!(encoding, TextEncoding::CodePage(_)).then_some(encoding);
            let mut doc = Document::open_with_encoding(path.clone(), forced).unwrap();
            assert_eq!(doc.content, text.replace("\r\n", "\n"), "{encoding:?}");
            assert_eq!((doc.encoding(), doc.has_bom()), (encoding, bom));
            doc.save().unwrap();
            assert_eq!(std::fs::read(&path).unwrap(), bytes, "{encoding:?}");

            doc.set_content(doc.content.replace("caf\u{e9}", "tea"));
            doc.save().unwrap();
            let expected = encode(&text.replace("caf\u{e9}", "tea"), encoding, bom).unwrap();
            assert_eq!(std::fs::read(&path).unwrap(), expected, "{encoding:?} after edit");
        }
    }

    #[test]
    fn unstorable_characters_block_a_legacy_save_until_converted_to_utf8() {
        use crate::text_encoding::TextEncoding;
        let dir = tempdir().unwrap();
        let path = dir.path().join("notes.txt");
        std::fs::write(&path, b"caf\xe9\n").unwrap();
        let mut doc =
            Document::open_with_encoding(path.clone(), Some(TextEncoding::CodePage(1252))).unwrap();
        doc.set_content("caf\u{e9} \u{4e2d}\n".to_owned());
        assert_eq!(doc.unrepresentable_char(), Some('\u{4e2d}'));
        assert!(doc.save().is_err());
        assert_eq!(std::fs::read(&path).unwrap(), b"caf\xe9\n", "file untouched");

        doc.set_encoding(TextEncoding::Utf8, false);
        assert_eq!(doc.unrepresentable_char(), None);
        doc.save().unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "caf\u{e9} \u{4e2d}\n");
    }

    #[test]
    fn extract_headings_ignores_fences_strips_closing_hashes_and_dedups_slugs() {
        let md = "\
# Intro ###
Some text
```rust
# Not a heading inside backticks
```
~~~markdown
## Not a heading inside tildes
~~~
## Intro
### Intro
#### Intro 1
## C++ & Rust #
#####   Trailing No Space#
####### Seven hashes is not a heading
#NoSpace
    # Four spaces is indented code
   ### Three spaces is valid
#
";
        let headings = extract_headings(md);
        let summary: Vec<(u8, &str, &str, usize)> = headings
            .iter()
            .map(|h| (h.level, h.title.as_str(), h.slug.as_str(), h.line))
            .collect();

        assert_eq!(
            summary,
            vec![
                (1, "Intro", "intro", 1),
                (2, "Intro", "intro-1", 9),
                (3, "Intro", "intro-2", 10),
                (4, "Intro 1", "intro-1-1", 11),
                (2, "C++ & Rust", "c-rust", 12),
                (5, "Trailing No Space#", "trailing-no-space", 13),
                (3, "Three spaces is valid", "three-spaces-is-valid", 17),
                (1, "", "", 18),
            ]
        );

        for h in &headings {
            let line_slice = &md[h.byte_offset..];
            let expected_line_text = md.lines().nth(h.line - 1).unwrap();
            assert!(line_slice.starts_with(expected_line_text));
        }
    }

    #[test]
    fn compute_stats_counts_lines_words_chars_bytes() {
        assert_eq!(compute_stats(""), DocumentStats::default());

        let text = "Hi 🚀\n世界 test\n";
        let stats = compute_stats(text);
        assert_eq!(stats.lines, 2);
        assert_eq!(stats.words, 4);
        assert_eq!(stats.chars, text.chars().count());
        assert_eq!(stats.bytes, text.len());
    }

    #[test]
    fn toggle_task_at_byte_handles_utf8_and_formats() {
        let mut doc = Document::new_empty();
        doc.set_content(
            "Title 🚀\n- [ ] First task 世界\n  * [X] Second task\n1. [ ] Ordered\nPlain [ ] text\n"
                .to_owned(),
        );
        let rev_before = doc.revision;

        // Point inside the emoji on line 1 (no task) -> false
        assert!(!doc.toggle_task_at_byte(7));
        assert_eq!(doc.revision, rev_before);

        // Point mid-UTF-8 char on line 2 ("世界") -> toggles line 2 `[ ]` -> `[x]`
        let line2_start = doc.content.find("- [ ] First").unwrap();
        let cjk_byte = doc.content.find('世').unwrap() + 1;
        assert!(doc.toggle_task_at_byte(cjk_byte));
        assert!(doc.content.contains("- [x] First task 世界"));
        assert_eq!(doc.revision, rev_before + 1);

        // Toggle back using line start offset
        assert!(doc.toggle_task_at_byte(line2_start));
        assert!(doc.content.contains("- [ ] First task 世界"));

        // Toggle `[X]` -> `[ ]` on line 3 using exact `[X]` offset
        let x_offset = doc.content.find("[X]").unwrap();
        assert!(doc.toggle_task_at_byte(x_offset));
        assert!(doc.content.contains("  * [ ] Second task"));

        // Toggle ordered task list item
        let ordered_offset = doc.content.find("1. [ ]").unwrap();
        assert!(doc.toggle_task_at_byte(ordered_offset));
        assert!(doc.content.contains("1. [x] Ordered"));

        // Non-list `[ ]` in plain prose should not toggle
        let plain_offset = doc.content.find("Plain [ ]").unwrap();
        assert!(!doc.toggle_task_at_byte(plain_offset));
    }

    #[test]
    fn new_empty_with_type_and_save_as_clearing_override() {
        let dir = tempdir().unwrap();

        for (ft, expected_title) in [
            (FileType::Markdown, "Untitled.md"),
            (FileType::Json, "Untitled.json"),
            (FileType::Xml, "Untitled.xml"),
            (FileType::Csv, "Untitled.csv"),
            (FileType::PlainText, "Untitled.txt"),
        ] {
            let doc = Document::new_empty_with_type(ft);
            assert_eq!(doc.file_type_override, Some(ft));
            assert_eq!(doc.file_type(), ft);
            assert_eq!(doc.display_title(), expected_title);
            assert!(!doc.is_dirty());
        }

        let mut doc = Document::new_empty_with_type(FileType::Json);
        doc.set_content("<root/>".to_owned());
        let xml_path = dir.path().join("converted.xml");
        doc.save_as(xml_path).unwrap();
        assert_eq!(doc.file_type_override, None);
        assert_eq!(doc.file_type(), FileType::Xml);
        assert_eq!(doc.display_title(), "converted.xml");
    }

    #[test]
    fn set_file_type_override_updates_headings_and_revision() {
        let mut doc = Document::new_empty();
        doc.set_content("# Heading One\n\n## Heading Two\n".to_owned());
        assert_eq!(doc.file_type(), FileType::Markdown);
        assert_eq!(doc.headings.len(), 2);
        let rev_after_md = doc.revision;

        doc.set_file_type_override(FileType::PlainText);
        assert_eq!(doc.file_type(), FileType::PlainText);
        assert!(doc.headings.is_empty());
        assert_eq!(doc.revision, rev_after_md + 1);

        // Editing while non-Markdown keeps headings empty.
        doc.set_content("# Still Not Markdown\n".to_owned());
        assert!(doc.headings.is_empty());
        let rev_before_restore = doc.revision;

        // Switching back to Markdown re-extracts headings and bumps revision.
        doc.set_file_type_override(FileType::Markdown);
        assert_eq!(doc.file_type(), FileType::Markdown);
        assert_eq!(doc.headings.len(), 1);
        assert_eq!(doc.headings[0].title, "Still Not Markdown");
        assert_eq!(doc.revision, rev_before_restore + 1);
    }

    #[test]
    fn open_non_markdown_skips_heading_extraction() {
        let dir = tempdir().unwrap();

        let txt_path = dir.path().join("notes.txt");
        std::fs::write(&txt_path, b"# Looks Like Heading\n## Another\n").unwrap();
        let txt_doc = Document::open(txt_path).unwrap();
        assert_eq!(txt_doc.file_type(), FileType::PlainText);
        assert_eq!(txt_doc.file_type_override, None);
        assert!(txt_doc.headings.is_empty());

        let csv_path = dir.path().join("data.csv");
        std::fs::write(&csv_path, b"col1,col2\n# not a heading,val\n").unwrap();
        let csv_doc = Document::open(csv_path).unwrap();
        assert_eq!(csv_doc.file_type(), FileType::Csv);
        assert!(csv_doc.headings.is_empty());
    }
}
