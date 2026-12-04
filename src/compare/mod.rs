pub mod engine;
pub mod view;

use std::collections::HashSet;
use std::path::PathBuf;

use crate::document::Document;
use crate::i18n::I18n;
use engine::{
    CompareDiff, CompareOptions, DEFAULT_CONTEXT_LINES, SideBySideItem, UnifiedItem,
    apply_hunk_to_right, build_side_by_side_items, build_unified_items, compute_compare_diff,
    format_unified_patch,
};

pub use view::{CompareAction, render_compare_view};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CompareLayout {
    SideBySide,
    Unified,
}

#[derive(Debug, Clone)]
pub enum CompareSource {
    File {
        path: PathBuf,
        content: String,
        revision: u64,
    },
    SavedBaseline,
    Clipboard {
        content: String,
        revision: u64,
    },
}

impl CompareSource {
    pub fn revision(&self, doc: &Document) -> u64 {
        match self {
            Self::File { revision, .. } | Self::Clipboard { revision, .. } => *revision,
            Self::SavedBaseline => doc.saved_generation(),
        }
    }

    pub fn text<'a>(&'a self, doc: &'a Document) -> &'a str {
        match self {
            Self::File { content, .. } | Self::Clipboard { content, .. } => content,
            Self::SavedBaseline => doc.saved_content(),
        }
    }

    pub fn label(&self, doc: &Document, i18n: &I18n) -> String {
        match self {
            Self::File { path, .. } => path
                .file_name()
                .and_then(|n| n.to_str())
                .map(str::to_owned)
                .unwrap_or_else(|| path.display().to_string()),
            Self::SavedBaseline => {
                format!("{} ({})", doc.display_title(), i18n.t("compare.saved_badge"))
            }
            Self::Clipboard { .. } => i18n.t("compare.clipboard").to_owned(),
        }
    }

    pub fn tooltip(&self, doc: &Document, i18n: &I18n) -> String {
        match self {
            Self::File { path, .. } => path.display().to_string(),
            Self::SavedBaseline => doc
                .path
                .as_ref()
                .map(|p| format!("{} ({})", p.display(), i18n.t("compare.saved_badge")))
                .unwrap_or_else(|| self.label(doc, i18n)),
            Self::Clipboard { .. } => i18n.t("compare.clipboard").to_owned(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct DiffCacheKey {
    doc_rev: u64,
    source_rev: u64,
    swapped: bool,
    options: CompareOptions,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct DisplayCacheKey {
    layout: CompareLayout,
    only_changes: bool,
    expanded_gen: u64,
}

fn compute_line_ranges(text: &str) -> Vec<(usize, usize)> {
    if text.is_empty() {
        return Vec::new();
    }
    let mut ranges = Vec::new();
    let bytes = text.as_bytes();
    let mut start = 0usize;
    for (i, &b) in bytes.iter().enumerate() {
        if b == b'\n' {
            let end = if i > start && bytes[i - 1] == b'\r' {
                i - 1
            } else {
                i
            };
            ranges.push((start, end));
            start = i + 1;
        }
    }
    let end = if bytes.len() > start && bytes[bytes.len() - 1] == b'\r' {
        bytes.len() - 1
    } else {
        bytes.len()
    };
    ranges.push((start, end));
    ranges
}

pub struct CompareSession {
    pub source: CompareSource,
    pub swapped: bool,
    pub layout: CompareLayout,
    pub options: CompareOptions,
    pub only_changes: bool,
    pub expanded_ranges: HashSet<(usize, usize)>,
    expanded_gen: u64,
    pub active_hunk: usize,
    pub pending_scroll_to_hunk: Option<usize>,
    pub scroll_x: f32,
    diff_key: Option<DiffCacheKey>,
    display_key: Option<DisplayCacheKey>,
    pub diff: CompareDiff,
    pub left_ranges: Vec<(usize, usize)>,
    pub right_ranges: Vec<(usize, usize)>,
    pub sbs_items: Vec<SideBySideItem>,
    pub unified_items: Vec<UnifiedItem>,
}

impl CompareSession {
    pub fn with_file(path: PathBuf, content: String) -> Self {
        Self::new(CompareSource::File {
            path,
            content,
            revision: 1,
        })
    }

    pub fn with_saved_baseline() -> Self {
        Self::new(CompareSource::SavedBaseline)
    }

    pub fn with_clipboard(content: String) -> Self {
        Self::new(CompareSource::Clipboard {
            content,
            revision: 1,
        })
    }

    fn new(source: CompareSource) -> Self {
        Self {
            source,
            swapped: false,
            layout: CompareLayout::SideBySide,
            options: CompareOptions::default(),
            only_changes: false,
            expanded_ranges: HashSet::new(),
            expanded_gen: 0,
            active_hunk: 0,
            pending_scroll_to_hunk: Some(0),
            scroll_x: 0.0,
            diff_key: None,
            display_key: None,
            diff: CompareDiff::default(),
            left_ranges: Vec::new(),
            right_ranges: Vec::new(),
            sbs_items: Vec::new(),
            unified_items: Vec::new(),
        }
    }

    pub fn set_file(&mut self, path: PathBuf, content: String) {
        let next_rev = match &self.source {
            CompareSource::File { revision, .. } | CompareSource::Clipboard { revision, .. } => {
                revision.saturating_add(1)
            }
            CompareSource::SavedBaseline => 1,
        };
        self.source = CompareSource::File {
            path,
            content,
            revision: next_rev,
        };
        self.reset_navigation();
    }

    pub fn reset_navigation(&mut self) {
        self.expanded_ranges.clear();
        self.expanded_gen = self.expanded_gen.wrapping_add(1);
        self.active_hunk = 0;
        self.pending_scroll_to_hunk = Some(0);
        self.diff_key = None;
        self.display_key = None;
    }

    pub fn expand_range(&mut self, start_row: usize, end_row: usize) {
        if self.expanded_ranges.insert((start_row, end_row)) {
            self.expanded_gen = self.expanded_gen.wrapping_add(1);
            self.display_key = None;
        }
    }

    pub fn next_hunk(&mut self) {
        let count = self.diff.hunks.len();
        if count == 0 {
            return;
        }
        self.active_hunk = (self.active_hunk + 1) % count;
        self.pending_scroll_to_hunk = Some(self.active_hunk);
    }

    pub fn prev_hunk(&mut self) {
        let count = self.diff.hunks.len();
        if count == 0 {
            return;
        }
        self.active_hunk = if self.active_hunk == 0 {
            count - 1
        } else {
            self.active_hunk - 1
        };
        self.pending_scroll_to_hunk = Some(self.active_hunk);
    }

    pub fn left_and_right_text<'a>(&'a self, doc: &'a Document) -> (&'a str, &'a str) {
        let other = self.source.text(doc);
        let current = doc.content.as_str();
        if self.swapped {
            (current, other)
        } else {
            (other, current)
        }
    }

    pub fn left_and_right_labels(&self, doc: &Document, i18n: &I18n) -> (String, String) {
        let other = self.source.label(doc, i18n);
        let current = format!(
            "{} ({})",
            doc.display_title(),
            i18n.t("compare.current_badge")
        );
        if self.swapped {
            (current, other)
        } else {
            (other, current)
        }
    }

    pub fn left_and_right_tooltips(&self, doc: &Document, i18n: &I18n) -> (String, String) {
        let other = self.source.tooltip(doc, i18n);
        let current = doc
            .path
            .as_ref()
            .map(|p| p.display().to_string())
            .unwrap_or_else(|| doc.display_title());
        if self.swapped {
            (current, other)
        } else {
            (other, current)
        }
    }

    /// Ensure cached diff and display items match the current document and options.
    pub fn ensure_up_to_date(&mut self, doc: &Document) {
        let d_key = DiffCacheKey {
            doc_rev: doc.revision,
            source_rev: self.source.revision(doc),
            swapped: self.swapped,
            options: self.options,
        };
        let mut diff_rebuilt = false;
        if self.diff_key.as_ref() != Some(&d_key) {
            let (diff, left_ranges, right_ranges) = {
                let (left_text, right_text) = self.left_and_right_text(doc);
                (
                    compute_compare_diff(left_text, right_text, self.options),
                    compute_line_ranges(left_text),
                    compute_line_ranges(right_text),
                )
            };
            self.diff = diff;
            self.left_ranges = left_ranges;
            self.right_ranges = right_ranges;
            self.expanded_ranges.clear();
            self.expanded_gen = self.expanded_gen.wrapping_add(1);
            if self.diff.hunks.is_empty() {
                self.active_hunk = 0;
            } else {
                self.active_hunk = self.active_hunk.min(self.diff.hunks.len() - 1);
            }
            self.diff_key = Some(d_key);
            self.display_key = None;
            diff_rebuilt = true;
        }

        let disp_key = DisplayCacheKey {
            layout: self.layout,
            only_changes: self.only_changes,
            expanded_gen: self.expanded_gen,
        };
        if diff_rebuilt || self.display_key.as_ref() != Some(&disp_key) {
            match self.layout {
                CompareLayout::SideBySide => {
                    self.sbs_items = build_side_by_side_items(
                        &self.diff,
                        self.only_changes,
                        DEFAULT_CONTEXT_LINES,
                        &self.expanded_ranges,
                    );
                }
                CompareLayout::Unified => {
                    self.unified_items = build_unified_items(
                        &self.diff,
                        self.only_changes,
                        DEFAULT_CONTEXT_LINES,
                        &self.expanded_ranges,
                    );
                }
            }
            self.display_key = Some(disp_key);
        }
    }

    /// Apply hunk `hunk_idx` from the comparison source onto the active document, returning
    /// the updated content for `doc.content`.
    pub fn apply_hunk_to_current(&self, doc: &Document, hunk_idx: usize) -> Option<String> {
        let hunk = *self.diff.hunks.get(hunk_idx)?;
        if !self.swapped {
            // Left = source, Right = current doc
            Some(apply_hunk_to_right(
                self.source.text(doc),
                &doc.content,
                &hunk,
            ))
        } else {
            // Left = current doc, Right = source -> swap hunk sides so we patch current doc
            let flipped = engine::DiffHunk {
                row_start: hunk.row_start,
                row_end: hunk.row_end,
                left_start: hunk.right_start,
                left_count: hunk.right_count,
                right_start: hunk.left_start,
                right_count: hunk.left_count,
            };
            Some(apply_hunk_to_right(
                self.source.text(doc),
                &doc.content,
                &flipped,
            ))
        }
    }

    pub fn build_patch(&self, doc: &Document, i18n: &I18n) -> String {
        let (left_label, right_label) = self.left_and_right_labels(doc, i18n);
        let (left_text, right_text) = self.left_and_right_text(doc);
        format_unified_patch(
            &left_label,
            &right_label,
            left_text,
            right_text,
            &self.diff,
            DEFAULT_CONTEXT_LINES,
        )
    }

    pub(crate) fn display_index_for_hunk(&self, hunk_idx: usize) -> Option<usize> {
        let hunk = self.diff.hunks.get(hunk_idx)?;
        match self.layout {
            CompareLayout::SideBySide => self.sbs_items.iter().position(|item| match *item {
                SideBySideItem::Row(r) => r >= hunk.row_start && r < hunk.row_end,
                SideBySideItem::Collapsed { .. } => false,
            }),
            CompareLayout::Unified => self.unified_items.iter().position(|item| match *item {
                UnifiedItem::Deleted { row_idx, .. } | UnifiedItem::Added { row_idx, .. } => {
                    row_idx >= hunk.row_start && row_idx < hunk.row_end
                }
                _ => false,
            }),
        }
    }
}
