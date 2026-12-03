//! Multi-cursor and disjoint multi-selection support (`Ctrl+Click`, `Ctrl+Drag`,
//! `Ctrl+Double-Click`, `Ctrl+D`, `Ctrl+Alt+Up/Down`, and multi-caret keyboard editing).
//!
//! All coordinates are 0-based character indices (matching `egui::text::CCursor` and
//! `EditorState`), with UTF-8/CRLF-safe byte conversions and atomic `TextPatch` editing.

use egui::layers::ShapeIdx;
use egui::text::CCursor;
use egui::{Color32, CornerRadius, Key, Pos2, Rect, Shape, Stroke, pos2};

use crate::editor::rect_select::{
    GridPos, char_index_to_grid, grid_to_char_index, resolve_row_spans,
};
use crate::editor::undo::TextPatch;
use crate::model::{ThemePalette, byte_to_char, char_to_byte};

/// A single cursor or linear selection span (character indices).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SelectionSpan {
    /// Fixed selection anchor (character index).
    pub anchor: usize,
    /// Active moving caret / head (character index).
    pub head: usize,
    /// Remembered visual column for consecutive vertical (`Up`/`Down`) moves.
    pub preferred_col: Option<usize>,
}

impl SelectionSpan {
    pub const fn caret(pos: usize) -> Self {
        Self {
            anchor: pos,
            head: pos,
            preferred_col: None,
        }
    }

    pub const fn new(anchor: usize, head: usize) -> Self {
        Self {
            anchor,
            head,
            preferred_col: None,
        }
    }

    pub const fn min(self) -> usize {
        if self.anchor <= self.head {
            self.anchor
        } else {
            self.head
        }
    }

    pub const fn max(self) -> usize {
        if self.anchor >= self.head {
            self.anchor
        } else {
            self.head
        }
    }

    pub const fn is_empty(self) -> bool {
        self.anchor == self.head
    }

    pub const fn is_reversed(self) -> bool {
        self.head < self.anchor
    }

    pub const fn clamped(self, max_chars: usize) -> Self {
        Self {
            anchor: if self.anchor > max_chars {
                max_chars
            } else {
                self.anchor
            },
            head: if self.head > max_chars {
                max_chars
            } else {
                self.head
            },
            preferred_col: self.preferred_col,
        }
    }
}

/// Ordered collection of one or more independent cursors / selection ranges.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MultiSelection {
    spans: Vec<SelectionSpan>,
    primary_idx: usize,
}

impl MultiSelection {
    /// Build a normalized `MultiSelection` from a non-empty list of spans.
    pub fn from_spans(spans: Vec<SelectionSpan>, primary_idx: usize, max_chars: usize) -> Self {
        let spans = if spans.is_empty() {
            vec![SelectionSpan::caret(0)]
        } else {
            spans
        };
        let last_idx = spans.len().saturating_sub(1);
        let mut ms = Self {
            spans,
            primary_idx: primary_idx.min(last_idx),
        };
        ms.normalize(max_chars);
        ms
    }

    /// Build without merging (used while a `Ctrl+Drag` is actively sweeping the newest span).
    pub fn from_unmerged(mut spans: Vec<SelectionSpan>, primary_idx: usize, max_chars: usize) -> Self {
        if spans.is_empty() {
            spans.push(SelectionSpan::caret(0));
        }
        for s in &mut spans {
            *s = s.clamped(max_chars);
        }
        Self {
            primary_idx: primary_idx.min(spans.len() - 1),
            spans,
        }
    }

    pub fn spans(&self) -> &[SelectionSpan] {
        &self.spans
    }

    pub fn len(&self) -> usize {
        self.spans.len()
    }

    pub fn is_empty(&self) -> bool {
        self.spans.is_empty()
    }

    pub fn is_multi(&self) -> bool {
        self.spans.len() > 1
    }

    pub fn has_non_empty(&self) -> bool {
        self.spans.iter().any(|s| !s.is_empty())
    }

    pub fn primary_idx(&self) -> usize {
        self.primary_idx.min(self.spans.len().saturating_sub(1))
    }

    pub fn primary(&self) -> SelectionSpan {
        self.spans[self.primary_idx()]
    }

    /// Clamp all spans to `max_chars` without dropping unmerged drag state.
    pub fn clamp_in_place(&mut self, max_chars: usize) {
        for s in &mut self.spans {
            *s = s.clamped(max_chars);
        }
        if !self.spans.is_empty() {
            self.primary_idx = self.primary_idx.min(self.spans.len() - 1);
        }
    }

    /// Append a new span and make it primary (without merging yet — call `normalize` on release).
    pub fn push_unmerged(&mut self, span: SelectionSpan, max_chars: usize) -> usize {
        self.spans.push(span.clamped(max_chars));
        self.primary_idx = self.spans.len() - 1;
        self.primary_idx
    }

    /// Update the primary span's head (used live during `Ctrl+Drag` or `Ctrl+Shift+Click`).
    pub fn set_primary_head(&mut self, new_head: usize, max_chars: usize) {
        let idx = self.primary_idx();
        let clamped = new_head.min(max_chars);
        self.spans[idx].head = clamped;
        self.spans[idx].preferred_col = None;
    }

    /// Update the primary span directly (used during `Ctrl+Double-Click+Drag`).
    pub fn set_primary_span(&mut self, span: SelectionSpan, max_chars: usize) {
        let idx = self.primary_idx();
        self.spans[idx] = span.clamped(max_chars);
    }

    /// Replace a specific span and make it primary (e.g. upgrading a caret on `Ctrl+Double-Click`).
    pub fn set_span_and_make_primary(&mut self, idx: usize, span: SelectionSpan, max_chars: usize) {
        if idx < self.spans.len() {
            self.spans[idx] = span.clamped(max_chars);
            self.primary_idx = idx;
        }
    }

    /// Select an existing span as primary without modifying it.
    pub fn set_primary_idx(&mut self, idx: usize) {
        if idx < self.spans.len() {
            self.primary_idx = idx;
        }
    }

    /// Find an existing empty caret at `char_idx` (for VS Code `Ctrl+Click` toggle-off).
    pub fn find_caret_at(&self, char_idx: usize) -> Option<usize> {
        self.spans
            .iter()
            .position(|s| s.is_empty() && s.head == char_idx)
    }

    /// Remove span at `idx` if more than one span exists.
    pub fn remove_at(&mut self, idx: usize) -> bool {
        if self.spans.len() <= 1 || idx >= self.spans.len() {
            return false;
        }
        self.spans.remove(idx);
        if self.primary_idx == idx {
            self.primary_idx = self.spans.len() - 1;
        } else if self.primary_idx > idx {
            self.primary_idx -= 1;
        }
        true
    }

    /// Sort spans by document order and merge overlapping ranges / duplicate carets.
    pub fn normalize(&mut self, max_chars: usize) {
        if self.spans.is_empty() {
            self.spans.push(SelectionSpan::caret(0));
            self.primary_idx = 0;
            return;
        }

        let mut tagged: Vec<(SelectionSpan, bool)> = self
            .spans
            .iter()
            .enumerate()
            .map(|(i, s)| (s.clamped(max_chars), i == self.primary_idx))
            .collect();

        tagged.sort_by_key(|(s, _)| (s.min(), s.max()));

        let mut merged: Vec<(SelectionSpan, bool)> = Vec::with_capacity(tagged.len());
        for (span, is_primary) in tagged {
            if let Some((last, last_primary)) = merged.last_mut() {
                let overlaps = if last.is_empty() && span.is_empty() {
                    span.min() == last.min()
                } else if last.is_empty() {
                    span.min() == last.min()
                } else if span.is_empty() {
                    span.min() <= last.max()
                } else {
                    span.min() < last.max()
                };

                if overlaps {
                    let lo = last.min().min(span.min());
                    let hi = last.max().max(span.max());
                    let reversed = if is_primary {
                        span.is_reversed()
                    } else {
                        last.is_reversed()
                    };
                    *last = if reversed {
                        SelectionSpan::new(hi, lo)
                    } else {
                        SelectionSpan::new(lo, hi)
                    };
                    *last_primary = *last_primary || is_primary;
                    continue;
                }
            }
            merged.push((span, is_primary));
        }

        let new_primary = merged
            .iter()
            .rposition(|(_, p)| *p)
            .unwrap_or_else(|| merged.len().saturating_sub(1));
        self.spans = merged.into_iter().map(|(s, _)| s).collect();
        self.primary_idx = new_primary;
    }

    /// Return a sorted, merged copy without mutating `self` (useful when painting during a drag).
    pub fn normalized_copy(&self, max_chars: usize) -> Self {
        let mut copy = self.clone();
        copy.normalize(max_chars);
        copy
    }
}

// ---------------------------------------------------------------------------
// Character / Word / Line Boundary Helpers
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CharClass {
    Whitespace,
    Word,
    Punct,
}

fn classify_char(c: char) -> CharClass {
    if c.is_alphanumeric() || c == '_' {
        CharClass::Word
    } else if c.is_whitespace() {
        CharClass::Whitespace
    } else {
        CharClass::Punct
    }
}

/// Return the `(start_char, end_char)` word bounds around `char_idx` (for `Ctrl+Double-Click`
/// and `Ctrl+D`).
pub fn word_bounds_at(text: &str, char_idx: usize) -> (usize, usize) {
    let chars: Vec<char> = text.chars().collect();
    let n = chars.len();
    if n == 0 {
        return (0, 0);
    }

    let idx = char_idx.min(n);
    // Prefer a Word character at `idx`, or immediately before `idx` if cursor sits at word end.
    let pivot = if idx < n && classify_char(chars[idx]) == CharClass::Word {
        idx
    } else if idx > 0 && classify_char(chars[idx - 1]) == CharClass::Word {
        idx - 1
    } else if idx < n && chars[idx] != '\n' && chars[idx] != '\r' {
        idx
    } else if idx > 0 && chars[idx - 1] != '\n' && chars[idx - 1] != '\r' {
        idx - 1
    } else {
        return (idx, idx);
    };

    let target_class = classify_char(chars[pivot]);
    let mut start = pivot;
    while start > 0
        && chars[start - 1] != '\n'
        && chars[start - 1] != '\r'
        && classify_char(chars[start - 1]) == target_class
    {
        start -= 1;
    }
    let mut end = pivot + 1;
    while end < n
        && chars[end] != '\n'
        && chars[end] != '\r'
        && classify_char(chars[end]) == target_class
    {
        end += 1;
    }
    (start, end)
}

/// Move one character left, stepping cleanly across `\r\n` pairs.
pub fn prev_char_crlf_safe(text: &str, char_idx: usize) -> usize {
    if char_idx == 0 {
        return 0;
    }
    let byte = char_to_byte(text, char_idx);
    let prefix = &text[..byte];
    let mut chars = prefix.chars();
    let Some(last) = chars.next_back() else {
        return 0;
    };
    let mut new_idx = char_idx - 1;
    if last == '\n' && chars.next_back() == Some('\r') && new_idx > 0 {
        new_idx -= 1;
    }
    new_idx
}

/// Move one character right, stepping cleanly across `\r\n` pairs.
pub fn next_char_crlf_safe(text: &str, char_idx: usize) -> usize {
    let byte = char_to_byte(text, char_idx);
    if byte >= text.len() {
        return byte_to_char(text, text.len());
    }
    let mut chars = text[byte..].chars();
    let Some(first) = chars.next() else {
        return char_idx;
    };
    let mut new_idx = char_idx + 1;
    if first == '\r' && chars.next() == Some('\n') {
        new_idx += 1;
    }
    new_idx
}

/// Jump left to the previous word boundary (`Ctrl+Left` / `Ctrl+Backspace`).
pub fn prev_word_char(text: &str, char_idx: usize) -> usize {
    let byte = char_to_byte(text, char_idx);
    let chars: Vec<char> = text[..byte].chars().collect();
    let mut i = chars.len();
    if i == 0 {
        return 0;
    }
    // Skip any trailing whitespace/newlines first, stopping at one newline if crossing lines.
    if chars[i - 1] == '\n' {
        i -= 1;
        if i > 0 && chars[i - 1] == '\r' {
            i -= 1;
        }
        return i;
    }
    while i > 0 && chars[i - 1].is_whitespace() && chars[i - 1] != '\n' && chars[i - 1] != '\r' {
        i -= 1;
    }
    if i == 0 {
        return 0;
    }
    if chars[i - 1] == '\n' || chars[i - 1] == '\r' {
        return i;
    }
    let cls = classify_char(chars[i - 1]);
    while i > 0 && classify_char(chars[i - 1]) == cls && chars[i - 1] != '\n' && chars[i - 1] != '\r' {
        i -= 1;
    }
    i
}

/// Jump right to the next word boundary (`Ctrl+Right` / `Ctrl+Delete`).
pub fn next_word_char(text: &str, char_idx: usize) -> usize {
    let byte = char_to_byte(text, char_idx);
    let tail: Vec<char> = text[byte..].chars().collect();
    let n = tail.len();
    if n == 0 {
        return char_idx;
    }
    let mut i = 0usize;
    if tail[i] == '\r' && i + 1 < n && tail[i + 1] == '\n' {
        return char_idx + 2;
    }
    if tail[i] == '\n' {
        return char_idx + 1;
    }
    // Skip leading horizontal whitespace.
    while i < n && tail[i].is_whitespace() && tail[i] != '\n' && tail[i] != '\r' {
        i += 1;
    }
    if i == n || tail[i] == '\n' || tail[i] == '\r' {
        return char_idx + i;
    }
    let cls = classify_char(tail[i]);
    while i < n && classify_char(tail[i]) == cls && tail[i] != '\n' && tail[i] != '\r' {
        i += 1;
    }
    char_idx + i
}

fn line_start_char(text: &str, char_idx: usize) -> usize {
    let byte = char_to_byte(text, char_idx);
    match text[..byte].rfind('\n') {
        Some(nl) => byte_to_char(text, nl + 1),
        None => 0,
    }
}

fn line_end_char(text: &str, char_idx: usize) -> usize {
    let byte = char_to_byte(text, char_idx);
    let end_byte = match text[byte..].find('\n') {
        Some(rel) => {
            let nl = byte + rel;
            if nl > byte && text.as_bytes()[nl - 1] == b'\r' {
                nl - 1
            } else {
                nl
            }
        }
        None => text.len(),
    };
    byte_to_char(text, end_byte)
}

/// Map a screen coordinate inside `galley` to a 0-based character index.
pub fn screen_pos_to_char_index(
    galley: &egui::Galley,
    galley_pos: Pos2,
    screen_pos: Pos2,
) -> usize {
    let local = screen_pos - galley_pos;
    galley.cursor_from_pos(local).index.0
}

// ---------------------------------------------------------------------------
// Multi-Cursor Navigation, Vertical Cursor Addition, and Ctrl+D
// ---------------------------------------------------------------------------

/// Move or extend every cursor in `sel` for a keyboard navigation key.
pub fn move_multi_selection(
    text: &str,
    galley: Option<&egui::Galley>,
    sel: &MultiSelection,
    key: Key,
    shift: bool,
    word: bool,
) -> MultiSelection {
    let max_chars = text.chars().count();
    let row_count = galley
        .map(|g| g.rows.len().max(1))
        .unwrap_or_else(|| text.bytes().filter(|&b| b == b'\n').count() + 1);
    let last_row = row_count.saturating_sub(1);

    let mut next_spans = Vec::with_capacity(sel.len());
    for &span in sel.spans() {
        let mut s = span.clamped(max_chars);
        match key {
            Key::ArrowLeft => {
                if !shift && !word && !s.is_empty() {
                    let target = s.min();
                    s = SelectionSpan::caret(target);
                } else {
                    let target = if word {
                        prev_word_char(text, s.head)
                    } else {
                        prev_char_crlf_safe(text, s.head)
                    };
                    s.head = target;
                    if !shift {
                        s.anchor = target;
                    }
                    s.preferred_col = None;
                }
            }
            Key::ArrowRight => {
                if !shift && !word && !s.is_empty() {
                    let target = s.max();
                    s = SelectionSpan::caret(target);
                } else {
                    let target = if word {
                        next_word_char(text, s.head)
                    } else {
                        next_char_crlf_safe(text, s.head)
                    };
                    s.head = target;
                    if !shift {
                        s.anchor = target;
                    }
                    s.preferred_col = None;
                }
            }
            Key::ArrowUp => {
                let grid = char_index_to_grid(text, galley, s.head);
                let target_col = s.preferred_col.unwrap_or(grid.col);
                let new_head = if grid.row == 0 {
                    0
                } else {
                    grid_to_char_index(
                        text,
                        galley,
                        GridPos {
                            row: grid.row - 1,
                            col: target_col,
                        },
                    )
                };
                s.head = new_head;
                if !shift {
                    s.anchor = new_head;
                }
                s.preferred_col = Some(target_col);
            }
            Key::ArrowDown => {
                let grid = char_index_to_grid(text, galley, s.head);
                let target_col = s.preferred_col.unwrap_or(grid.col);
                let new_head = if grid.row >= last_row {
                    max_chars
                } else {
                    grid_to_char_index(
                        text,
                        galley,
                        GridPos {
                            row: grid.row + 1,
                            col: target_col,
                        },
                    )
                };
                s.head = new_head;
                if !shift {
                    s.anchor = new_head;
                }
                s.preferred_col = Some(target_col);
            }
            Key::Home => {
                let target = if word {
                    0
                } else if let Some(g) = galley {
                    let grid = char_index_to_grid(text, Some(g), s.head);
                    grid_to_char_index(
                        text,
                        Some(g),
                        GridPos {
                            row: grid.row,
                            col: 0,
                        },
                    )
                } else {
                    line_start_char(text, s.head)
                };
                s.head = target;
                if !shift {
                    s.anchor = target;
                }
                s.preferred_col = None;
            }
            Key::End => {
                let target = if word {
                    max_chars
                } else if let Some(g) = galley {
                    let grid = char_index_to_grid(text, Some(g), s.head);
                    let row_cols = g.rows.get(grid.row).map_or(0, |r| r.glyphs.len());
                    grid_to_char_index(
                        text,
                        Some(g),
                        GridPos {
                            row: grid.row,
                            col: row_cols,
                        },
                    )
                } else {
                    line_end_char(text, s.head)
                };
                s.head = target;
                if !shift {
                    s.anchor = target;
                }
                s.preferred_col = None;
            }
            _ => {}
        }
        next_spans.push(s);
    }

    MultiSelection::from_spans(next_spans, sel.primary_idx(), max_chars)
}

/// Add a new caret one visual row above (`down == false`) or below (`down == true`),
/// implementing VS Code's `Ctrl+Alt+Up` / `Ctrl+Alt+Down`.
pub fn add_cursor_vertically(
    text: &str,
    galley: Option<&egui::Galley>,
    current: Option<&MultiSelection>,
    cursor_char: usize,
    down: bool,
) -> MultiSelection {
    let max_chars = text.chars().count();
    let row_count = galley
        .map(|g| g.rows.len().max(1))
        .unwrap_or_else(|| text.bytes().filter(|&b| b == b'\n').count() + 1);
    let last_row = row_count.saturating_sub(1);

    let mut spans = current
        .map(|m| m.spans().to_vec())
        .unwrap_or_else(|| vec![SelectionSpan::caret(cursor_char.min(max_chars))]);

    // Pick the bottom-most span when going down, or top-most when going up, so repeated
    // presses cascade cleanly row by row.
    let base_span = if down {
        *spans.last().unwrap()
    } else {
        *spans.first().unwrap()
    };

    let base_grid = char_index_to_grid(text, galley, base_span.head);
    let col = base_span.preferred_col.unwrap_or(base_grid.col);
    let target_row = if down {
        (base_grid.row + 1).min(last_row)
    } else {
        base_grid.row.saturating_sub(1)
    };

    if target_row != base_grid.row {
        let new_char = grid_to_char_index(
            text,
            galley,
            GridPos {
                row: target_row,
                col,
            },
        );
        spans.push(SelectionSpan {
            anchor: new_char,
            head: new_char,
            preferred_col: Some(col),
        });
    }

    let primary_idx = spans.len().saturating_sub(1);
    MultiSelection::from_spans(spans, primary_idx, max_chars)
}

/// Result of `Ctrl+D` (select word under cursor or add next matching occurrence).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NextOccurrenceResult {
    /// No word/match found; keep state unchanged.
    NoChange,
    /// Single linear selection `(anchor, head)` — hand off to normal `TextEdit`.
    SingleSelection(usize, usize),
    /// Multiple occurrences selected.
    Multi(MultiSelection),
}

/// Implement VS Code / Sublime `Ctrl+D`:
/// - If there is no active selection, select the word at `cursor_char`.
/// - Otherwise, find the next occurrence of the primary selection (wrapping around) that
///   does not overlap any existing selection and add it as a new cursor/selection.
pub fn add_next_occurrence(
    text: &str,
    current: Option<&MultiSelection>,
    cursor_char: usize,
    selection_range: Option<(usize, usize)>,
) -> NextOccurrenceResult {
    let max_chars = text.chars().count();

    let (mut spans, primary_idx) = if let Some(ms) = current {
        let mut s = ms.spans().to_vec();
        let p = ms.primary_idx();
        if s[p].is_empty() {
            let (ws, we) = word_bounds_at(text, s[p].head);
            if ws == we {
                return NextOccurrenceResult::NoChange;
            }
            s[p] = SelectionSpan::new(ws, we);
            return NextOccurrenceResult::Multi(MultiSelection::from_spans(s, p, max_chars));
        }
        (s, p)
    } else if let Some((a, b)) = selection_range.filter(|&(a, b)| a != b) {
        let lo = a.min(b).min(max_chars);
        let hi = a.max(b).min(max_chars);
        (vec![SelectionSpan::new(lo, hi)], 0)
    } else {
        let (ws, we) = word_bounds_at(text, cursor_char.min(max_chars));
        if ws == we {
            return NextOccurrenceResult::NoChange;
        }
        return NextOccurrenceResult::SingleSelection(ws, we);
    };

    let primary = spans[primary_idx];
    let p_start_b = char_to_byte(text, primary.min());
    let p_end_b = char_to_byte(text, primary.max());
    let needle = &text[p_start_b..p_end_b];
    if needle.is_empty() {
        return NextOccurrenceResult::NoChange;
    }

    let occupied_bytes: Vec<(usize, usize)> = spans
        .iter()
        .map(|s| (char_to_byte(text, s.min()), char_to_byte(text, s.max())))
        .collect();

    let overlaps_existing = |start_b: usize, end_b: usize| -> bool {
        occupied_bytes
            .iter()
            .any(|&(oa, ob)| start_b < ob && oa < end_b)
    };

    let mut found_byte: Option<(usize, usize)> = None;
    // Search forward from end of primary selection, then wrap around from 0.
    let mut search_from = p_end_b;
    while search_from <= text.len() {
        let Some(rel) = text[search_from..].find(needle) else {
            break;
        };
        let abs = search_from + rel;
        let abs_end = abs + needle.len();
        if !overlaps_existing(abs, abs_end) {
            found_byte = Some((abs, abs_end));
            break;
        }
        search_from = abs + needle.chars().next().map_or(1, char::len_utf8);
    }

    if found_byte.is_none() {
        let mut wrap_from = 0usize;
        while wrap_from < p_start_b {
            let Some(rel) = text[wrap_from..p_start_b].find(needle) else {
                break;
            };
            let abs = wrap_from + rel;
            let abs_end = abs + needle.len();
            if !overlaps_existing(abs, abs_end) {
                found_byte = Some((abs, abs_end));
                break;
            }
            wrap_from = abs + needle.chars().next().map_or(1, char::len_utf8);
        }
    }

    let Some((fb_start, fb_end)) = found_byte else {
        return NextOccurrenceResult::NoChange;
    };

    let new_span = SelectionSpan::new(byte_to_char(text, fb_start), byte_to_char(text, fb_end));
    spans.push(new_span);
    let new_primary = spans.len() - 1;
    NextOccurrenceResult::Multi(MultiSelection::from_spans(spans, new_primary, max_chars))
}

// ---------------------------------------------------------------------------
// Atomic Multi-Span Text Extraction & Editing
// ---------------------------------------------------------------------------

/// Extract all non-empty selections in document order, joined by `\n`.
pub fn extract_multi_text(text: &str, sel: &MultiSelection) -> Option<String> {
    let max_chars = text.chars().count();
    let norm = sel.normalized_copy(max_chars);
    let mut parts: Vec<&str> = Vec::new();
    for s in norm.spans() {
        if !s.is_empty() {
            let b0 = char_to_byte(text, s.min());
            let b1 = char_to_byte(text, s.max());
            parts.push(&text[b0..b1]);
        }
    }
    if parts.is_empty() {
        None
    } else {
        Some(parts.join("\n"))
    }
}

/// Apply per-span `(start_char, end_char, replacement)` edits atomically in reverse byte order.
/// Returns `(patches, updated_multi_selection)`.
fn apply_span_edits(
    text: &mut String,
    edits: &[(usize, usize, String)],
    primary_idx: usize,
) -> (Vec<TextPatch>, MultiSelection) {
    let mut patches: Vec<TextPatch> = Vec::new();
    let mut byte_edits: Vec<(usize, usize, &str)> = edits
        .iter()
        .map(|(s, e, rep)| (char_to_byte(text, *s), char_to_byte(text, *e), rep.as_str()))
        .collect();

    // Apply in reverse document order so earlier byte offsets stay valid.
    for &(b0, b1, rep) in byte_edits.iter().rev() {
        if b0 == b1 && rep.is_empty() {
            continue;
        }
        let deleted = text[b0..b1].to_owned();
        text.replace_range(b0..b1, rep);
        patches.push(TextPatch::new(b0, deleted, rep.to_owned()));
    }
    let _ = &mut byte_edits;

    // Compute exact post-edit caret positions using cumulative char delta.
    let mut cumulative_delta: isize = 0;
    let mut new_spans: Vec<SelectionSpan> = Vec::with_capacity(edits.len());
    for (s, e, rep) in edits {
        let deleted_chars = e.saturating_sub(*s) as isize;
        let inserted_chars = rep.chars().count() as isize;
        let new_caret = ((*s as isize) + cumulative_delta + inserted_chars).max(0) as usize;
        new_spans.push(SelectionSpan::caret(new_caret));
        cumulative_delta += inserted_chars - deleted_chars;
    }

    let new_max = text.chars().count();
    let updated = MultiSelection::from_spans(new_spans, primary_idx, new_max);
    (patches, updated)
}

/// Replace every span in `sel` with `replacement` (for typing, Tab, Enter, Cut, Delete-selection).
pub fn replace_multi_text(
    text: &mut String,
    sel: &MultiSelection,
    replacement: &str,
) -> (Vec<TextPatch>, MultiSelection) {
    let max_chars = text.chars().count();
    let norm = sel.normalized_copy(max_chars);
    let edits: Vec<(usize, usize, String)> = norm
        .spans()
        .iter()
        .map(|s| (s.min(), s.max(), replacement.to_owned()))
        .collect();
    apply_span_edits(text, &edits, norm.primary_idx())
}

/// Paste `pasted` into `sel`:
/// - If `pasted` has the exact same number of lines as `sel.len()`, distribute line `i` to span `i`.
/// - Otherwise, insert the full `pasted` string into every span (matching VS Code / Notepad++).
pub fn paste_multi_text(
    text: &mut String,
    sel: &MultiSelection,
    pasted: &str,
) -> (Vec<TextPatch>, MultiSelection) {
    let max_chars = text.chars().count();
    let norm = sel.normalized_copy(max_chars);
    let normalized_nl = pasted.replace("\r\n", "\n");
    let lines: Vec<&str> = normalized_nl.split('\n').collect();
    let distribute = lines.len() == norm.len() && norm.len() > 1;

    let edits: Vec<(usize, usize, String)> = norm
        .spans()
        .iter()
        .enumerate()
        .map(|(i, s)| {
            let chunk = if distribute { lines[i] } else { pasted };
            (s.min(), s.max(), chunk.to_owned())
        })
        .collect();
    apply_span_edits(text, &edits, norm.primary_idx())
}

/// Backspace across every span in `sel` (supports `word == true` for `Ctrl+Backspace`).
pub fn backspace_multi(
    text: &mut String,
    sel: &MultiSelection,
    word: bool,
) -> (Vec<TextPatch>, MultiSelection) {
    let max_chars = text.chars().count();
    let norm = sel.normalized_copy(max_chars);
    let mut raw: Vec<(usize, usize)> = norm
        .spans()
        .iter()
        .map(|s| {
            if !s.is_empty() {
                (s.min(), s.max())
            } else if word {
                (prev_word_char(text, s.head), s.head)
            } else {
                (prev_char_crlf_safe(text, s.head), s.head)
            }
        })
        .collect();

    // Prevent overlapping delete ranges when two carets are 1 char apart.
    for i in 1..raw.len() {
        let prev_end = raw[i - 1].1;
        if raw[i].0 < prev_end {
            raw[i].0 = prev_end;
        }
    }

    let edits: Vec<(usize, usize, String)> = raw
        .into_iter()
        .map(|(a, b)| (a, b, String::new()))
        .collect();
    apply_span_edits(text, &edits, norm.primary_idx())
}

/// Forward-delete across every span in `sel` (supports `word == true` for `Ctrl+Delete`).
pub fn delete_forward_multi(
    text: &mut String,
    sel: &MultiSelection,
    word: bool,
) -> (Vec<TextPatch>, MultiSelection) {
    let max_chars = text.chars().count();
    let norm = sel.normalized_copy(max_chars);
    let mut raw: Vec<(usize, usize)> = norm
        .spans()
        .iter()
        .map(|s| {
            if !s.is_empty() {
                (s.min(), s.max())
            } else if word {
                (s.head, next_word_char(text, s.head))
            } else {
                (s.head, next_char_crlf_safe(text, s.head))
            }
        })
        .collect();

    // Clamp earlier delete range end if it would overlap the next span's start.
    for i in 0..raw.len().saturating_sub(1) {
        let next_start = raw[i + 1].0;
        if raw[i].1 > next_start {
            raw[i].1 = next_start;
        }
    }

    let edits: Vec<(usize, usize, String)> = raw
        .into_iter()
        .map(|(a, b)| (a, b, String::new()))
        .collect();
    apply_span_edits(text, &edits, norm.primary_idx())
}

// ---------------------------------------------------------------------------
// Painting Multi-Selection Highlights, Inline-Code Overlays & Carets
// ---------------------------------------------------------------------------

pub(super) fn row_x_for_col(row: &egui::epaint::text::PlacedRow, col_in_row: usize) -> f32 {
    let n = row.glyphs.len();
    if col_in_row == 0 {
        0.0
    } else if col_in_row < n {
        row.glyphs[col_in_row].pos.x
    } else {
        row.size.x
    }
}

fn slice_col_to_byte(s: &str, col: usize) -> usize {
    if col == 0 {
        return 0;
    }
    s.char_indices()
        .nth(col)
        .map_or(s.len(), |(byte_idx, _)| byte_idx)
}

/// Paint multi-selection highlights behind `TextEdit` text (`bg_shape_idx`), translucent
/// foreground overlays across sections with opaque backgrounds (such as inline code pills),
/// and vertical carets at every span's `head`.
#[allow(clippy::too_many_arguments)]
pub fn paint_multi_selection(
    ui: &egui::Ui,
    bg_shape_idx: ShapeIdx,
    galley: &egui::Galley,
    galley_pos: Pos2,
    sel: &MultiSelection,
    palette: &ThemePalette,
    show_carets: bool,
    caret_stroke: Stroke,
) {
    let rows = &galley.rows;
    if rows.is_empty() {
        return;
    }

    let clip = ui.clip_rect();
    let max_chars = galley.text().chars().count();
    let sel_fill = palette.ui.selection_bg.to_color32();
    let code_overlay_fill =
        Color32::from_rgba_unmultiplied(sel_fill.r(), sel_fill.g(), sel_fill.b(), 145);
    let effective_caret_stroke = if caret_stroke.width > 0.0 && caret_stroke.color != Color32::TRANSPARENT {
        caret_stroke
    } else {
        Stroke::new(2.0, palette.editor.caret.to_color32())
    };

    let bg_section_ranges: Vec<std::ops::Range<usize>> = galley
        .job
        .sections
        .iter()
        .filter(|s| s.format.background != Color32::TRANSPARENT && !s.byte_range.is_empty())
        .map(|s| s.byte_range.start.0..s.byte_range.end.0)
        .collect();
    let row_spans = if !bg_section_ranges.is_empty() && sel.has_non_empty() {
        Some(resolve_row_spans(galley.text(), Some(galley)))
    } else {
        None
    };

    let mut bg_shapes: Vec<Shape> = Vec::new();
    let painter = ui.painter();
    let paint_sel = sel.normalized_copy(max_chars);

    for span in paint_sel.spans() {
        if !span.is_empty() {
            let min_lc = galley.layout_from_cursor(CCursor::new(span.min()));
            let max_lc = galley.layout_from_cursor(CCursor::new(span.max()));

            for ri in min_lc.row..=max_lc.row.min(rows.len() - 1) {
                let row = &rows[ri];
                let r_top = galley_pos.y + row.pos.y;
                let r_bot = r_top + row.size.y;
                if r_top > clip.bottom() + 4.0 {
                    break;
                }
                if r_bot < clip.top() - 4.0 {
                    continue;
                }

                let row_base_x = galley_pos.x + row.pos.x;
                let n = row.glyphs.len();
                let start_col = if ri == min_lc.row {
                    min_lc.column.0.min(n)
                } else {
                    0
                };
                let end_col = if ri == max_lc.row {
                    max_lc.column.0.min(n)
                } else {
                    n
                };

                let x0 = row_base_x + row_x_for_col(row, start_col);
                let newline_overhang = if ri < max_lc.row && row.ends_with_newline {
                    row.size.y * 0.45
                } else {
                    0.0
                };
                let x1 = row_base_x + row_x_for_col(row, end_col) + newline_overhang;
                if x1 > x0 {
                    bg_shapes.push(Shape::rect_filled(
                        Rect::from_min_max(pos2(x0, r_top), pos2(x1, r_bot)),
                        CornerRadius::ZERO,
                        sel_fill,
                    ));
                }

                // Overlay translucent tint across inline-code / opaque-background sections
                // so multi-selection highlights never show gray cutouts.
                if start_col < end_col
                    && let Some(spans_ref) = row_spans.as_ref()
                    && let Some(rspan) = spans_ref.get(ri)
                {
                    let row_str = &galley.text()[rspan.start_byte..rspan.end_byte];
                    let sel_b0 = rspan.start_byte + slice_col_to_byte(row_str, start_col);
                    let sel_b1 = rspan.start_byte + slice_col_to_byte(row_str, end_col);
                    let first_sec = bg_section_ranges.partition_point(|r| r.end <= sel_b0);
                    for sec in &bg_section_ranges[first_sec..] {
                        if sec.start >= sel_b1 {
                            break;
                        }
                        let ov_start = sec.start.max(sel_b0);
                        let ov_end = sec.end.min(sel_b1);
                        if ov_start < ov_end {
                            let c0 = row_str[..ov_start - rspan.start_byte].chars().count();
                            let c1 = row_str[..ov_end - rspan.start_byte].chars().count();
                            let ox0 = row_base_x + row_x_for_col(row, c0);
                            let ox1 = row_base_x + row_x_for_col(row, c1);
                            if ox1 > ox0 {
                                painter.rect_filled(
                                    Rect::from_min_max(pos2(ox0, r_top), pos2(ox1, r_bot)),
                                    CornerRadius::ZERO,
                                    code_overlay_fill,
                                );
                            }
                        }
                    }
                }
            }
        }

        if show_carets {
            let local_caret = galley.pos_from_cursor(CCursor::new(span.head));
            let top = galley_pos.y + local_caret.top();
            let bot = galley_pos.y + local_caret.bottom();
            if bot >= clip.top() - 4.0 && top <= clip.bottom() + 4.0 {
                let x = (galley_pos.x + local_caret.left()).round() + 0.5;
                painter.line_segment(
                    [pos2(x, top + 1.0), pos2(x, (bot - 1.0).max(top + 2.0))],
                    effective_caret_stroke,
                );
            }
        }
    }

    if !bg_shapes.is_empty() {
        painter.set(bg_shape_idx, Shape::Vec(bg_shapes));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_sorts_merges_overlaps_and_preserves_primary() {
        let ms = MultiSelection::from_spans(
            vec![
                SelectionSpan::new(10, 15),
                SelectionSpan::new(2, 6),
                SelectionSpan::new(4, 8),   // overlaps [2..6]
                SelectionSpan::caret(12),   // inside [10..15]
                SelectionSpan::caret(20),
                SelectionSpan::caret(20),   // duplicate caret
            ],
            2,
            30,
        );
        assert_eq!(
            ms.spans(),
            &[
                SelectionSpan::new(2, 8),
                SelectionSpan::new(10, 15),
                SelectionSpan::caret(20),
            ]
        );
        assert_eq!(ms.primary_idx(), 0);
    }

    #[test]
    fn multi_replace_backspace_delete_and_paste_produce_exact_undo_patches() {
        let mut text = "alpha beta gamma".to_owned();
        let original = text.clone();
        // Select "alpha" [0..5] and "gamma" [11..16]
        let sel = MultiSelection::from_spans(
            vec![SelectionSpan::new(0, 5), SelectionSpan::new(11, 16)],
            1,
            text.chars().count(),
        );
        assert_eq!(extract_multi_text(&text, &sel).as_deref(), Some("alpha\ngamma"));

        // Distribute 2-line paste into 2 spans.
        let (patches, after_paste) = paste_multi_text(&mut text, &sel, "ONE\nTWO");
        assert_eq!(text, "ONE beta TWO");
        assert_eq!(
            after_paste.spans(),
            &[SelectionSpan::caret(3), SelectionSpan::caret(12)]
        );

        // Undo patches in reverse restores original text verbatim.
        for p in patches.iter().rev() {
            assert!(p.apply_backward(&mut text));
        }
        assert_eq!(text, original);

        // Broadcast single-line paste into both spans.
        let (_, after_broadcast) = paste_multi_text(&mut text, &sel, "X");
        assert_eq!(text, "X beta X");
        assert_eq!(
            after_broadcast.spans(),
            &[SelectionSpan::caret(1), SelectionSpan::caret(8)]
        );

        // Backspace at both carets.
        let (_, after_bs) = backspace_multi(&mut text, &after_broadcast, false);
        assert_eq!(text, " beta ");
        assert_eq!(
            after_bs.spans(),
            &[SelectionSpan::caret(0), SelectionSpan::caret(6)]
        );

        // Delete forward at both carets (second is at EOF -> no-op).
        let (_, after_del) = delete_forward_multi(&mut text, &after_bs, false);
        assert_eq!(text, "beta ");
        assert_eq!(
            after_del.spans(),
            &[SelectionSpan::caret(0), SelectionSpan::caret(5)]
        );
    }

    #[test]
    fn ctrl_d_selects_word_then_adds_wrapping_occurrences() {
        let text = "foo bar foo baz foo";
        // First Ctrl+D with empty cursor inside first "foo" -> single selection.
        let r1 = add_next_occurrence(text, None, 1, None);
        assert_eq!(r1, NextOccurrenceResult::SingleSelection(0, 3));

        // Second Ctrl+D -> Multi with first two "foo"s.
        let r2 = add_next_occurrence(text, None, 3, Some((0, 3)));
        let NextOccurrenceResult::Multi(ms2) = r2 else {
            panic!("expected Multi");
        };
        assert_eq!(
            ms2.spans(),
            &[SelectionSpan::new(0, 3), SelectionSpan::new(8, 11)]
        );

        // Third Ctrl+D -> adds third "foo".
        let NextOccurrenceResult::Multi(ms3) = add_next_occurrence(text, Some(&ms2), 11, None)
        else {
            panic!("expected Multi");
        };
        assert_eq!(ms3.len(), 3);
        assert_eq!(ms3.spans()[2], SelectionSpan::new(16, 19));

        // Fourth Ctrl+D -> no more occurrences.
        assert_eq!(
            add_next_occurrence(text, Some(&ms3), 19, None),
            NextOccurrenceResult::NoChange
        );
    }

    #[test]
    fn multi_keyboard_word_and_vertical_movement_utf8_safe() {
        let text = "hello 世界\nfoo bar\nqux";
        let sel = MultiSelection::from_spans(
            vec![SelectionSpan::caret(0), SelectionSpan::caret(9)],
            1,
            text.chars().count(),
        );
        // Ctrl+Shift+Right selects first word on both lines.
        let sel_words = move_multi_selection(text, None, &sel, Key::ArrowRight, true, true);
        assert_eq!(
            sel_words.spans(),
            &[SelectionSpan::new(0, 5), SelectionSpan::new(9, 12)]
        );
        assert_eq!(
            extract_multi_text(text, &sel_words).as_deref(),
            Some("hello\nfoo")
        );

        // Add cursor below from line 0 -> line 1 (retains preferred_col = Some(2)).
        let added = add_cursor_vertically(text, None, None, 2, true);
        let pairs: Vec<(usize, usize)> = added.spans().iter().map(|s| (s.anchor, s.head)).collect();
        assert_eq!(pairs, vec![(2, 2), (11, 11)]);
        assert_eq!(added.spans()[1].preferred_col, Some(2));
    }
}
