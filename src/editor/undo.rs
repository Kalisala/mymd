use std::any::TypeId;
use std::collections::VecDeque;
use std::ops::Range;

use egui::text::CharIndex;

use crate::model::char_to_byte;

const MAX_UNDO_ENTRIES: usize = 500;
const MAX_UNDO_BYTES: usize = 16 * 1024 * 1024;
const COALESCE_WINDOW_SECS: f64 = 0.75;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EditKind {
    /// Interactive single-character insertion (eligible for burst coalescing).
    Typing,
    /// Interactive single-character backspace or forward delete (eligible for coalescing).
    Deleting,
    /// Discrete edit (paste, cut, selection replace, format action, completion, task toggle).
    Discrete,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TextPatch {
    pub byte_offset: usize,
    pub deleted: String,
    pub inserted: String,
}

impl TextPatch {
    pub fn new(byte_offset: usize, deleted: String, inserted: String) -> Self {
        Self {
            byte_offset,
            deleted,
            inserted,
        }
    }

    /// Compute the minimal single-hunk UTF-8-safe patch transforming `old` into `new`.
    pub fn from_diff(old: &str, new: &str) -> Option<Self> {
        if old == new {
            return None;
        }
        let old_b = old.as_bytes();
        let new_b = new.as_bytes();

        let mut prefix = 0usize;
        let min_len = old_b.len().min(new_b.len());
        while prefix < min_len && old_b[prefix] == new_b[prefix] {
            prefix += 1;
        }
        while prefix > 0 && (!old.is_char_boundary(prefix) || !new.is_char_boundary(prefix)) {
            prefix -= 1;
        }

        let old_rem = &old_b[prefix..];
        let new_rem = &new_b[prefix..];
        let max_suffix = old_rem.len().min(new_rem.len());
        let mut suffix = 0usize;
        while suffix < max_suffix
            && old_rem[old_rem.len() - 1 - suffix] == new_rem[new_rem.len() - 1 - suffix]
        {
            suffix += 1;
        }
        while suffix > 0
            && (!old.is_char_boundary(old.len() - suffix)
                || !new.is_char_boundary(new.len() - suffix))
        {
            suffix -= 1;
        }

        let deleted = old[prefix..old.len() - suffix].to_owned();
        let inserted = new[prefix..new.len() - suffix].to_owned();
        if deleted == inserted {
            None
        } else {
            Some(Self {
                byte_offset: prefix,
                deleted,
                inserted,
            })
        }
    }

    pub fn is_noop(&self) -> bool {
        self.deleted == self.inserted
    }

    pub fn byte_cost(&self) -> usize {
        self.deleted.len() + self.inserted.len() + 64
    }

    pub fn apply_forward(&self, text: &mut String) -> bool {
        let end = self.byte_offset.saturating_add(self.deleted.len());
        if end > text.len()
            || !text.is_char_boundary(self.byte_offset)
            || !text.is_char_boundary(end)
        {
            return false;
        }
        if &text[self.byte_offset..end] != self.deleted.as_str() {
            return false;
        }
        text.replace_range(self.byte_offset..end, &self.inserted);
        true
    }

    pub fn apply_backward(&self, text: &mut String) -> bool {
        let end = self.byte_offset.saturating_add(self.inserted.len());
        if end > text.len()
            || !text.is_char_boundary(self.byte_offset)
            || !text.is_char_boundary(end)
        {
            return false;
        }
        if &text[self.byte_offset..end] != self.inserted.as_str() {
            return false;
        }
        text.replace_range(self.byte_offset..end, &self.deleted);
        true
    }
}

#[derive(Debug, Clone)]
struct UndoEntry {
    patches: Vec<TextPatch>,
    /// `(secondary_char, primary_char)` before the edit.
    before_cursor: (usize, usize),
    /// `(secondary_char, primary_char)` after the edit.
    after_cursor: (usize, usize),
    kind: EditKind,
    last_time: f64,
}

impl UndoEntry {
    fn byte_cost(&self) -> usize {
        self.patches.iter().map(TextPatch::byte_cost).sum()
    }
}

#[derive(Debug, Default)]
pub struct UndoStack {
    undos: VecDeque<UndoEntry>,
    redos: Vec<UndoEntry>,
    total_undo_bytes: usize,
}

impl UndoStack {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn can_undo(&self) -> bool {
        !self.undos.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redos.is_empty()
    }

    pub fn clear(&mut self) {
        self.undos.clear();
        self.redos.clear();
        self.total_undo_bytes = 0;
    }

    #[cfg(test)]
    pub fn undo_len(&self) -> usize {
        self.undos.len()
    }

    #[cfg(test)]
    pub fn redo_len(&self) -> usize {
        self.redos.len()
    }

    pub fn total_bytes(&self) -> usize {
        self.total_undo_bytes
    }

    /// Evict oldest undo entries until `total_undo_bytes <= max_bytes` (or the stack is empty).
    /// Returns the number of bytes freed.
    pub fn trim_oldest_to(&mut self, max_bytes: usize) -> usize {
        let before = self.total_undo_bytes;
        while self.total_undo_bytes > max_bytes {
            if let Some(evicted) = self.undos.pop_front() {
                self.total_undo_bytes = self.total_undo_bytes.saturating_sub(evicted.byte_cost());
            } else {
                break;
            }
        }
        if self.undos.is_empty() && max_bytes == 0 {
            self.redos.clear();
        }
        before.saturating_sub(self.total_undo_bytes)
    }

    pub fn push_patches(
        &mut self,
        patches: Vec<TextPatch>,
        before_cursor: (usize, usize),
        after_cursor: (usize, usize),
        kind: EditKind,
        time: f64,
    ) {
        let patches = compact_patches(patches);
        if patches.is_empty() {
            return;
        }
        self.redos.clear();

        if patches.len() == 1
            && let Some(top) = self.undos.back_mut()
            && Self::can_coalesce_check(top, &patches[0], kind, time)
        {
            let patch = &patches[0];
            let last = &mut top.patches[0];
            match kind {
                EditKind::Typing => {
                    self.total_undo_bytes += patch.inserted.len();
                    last.inserted.push_str(&patch.inserted);
                }
                EditKind::Deleting => {
                    self.total_undo_bytes += patch.deleted.len();
                    if patch.byte_offset + patch.deleted.len() == last.byte_offset {
                        // Contiguous backspace
                        let mut merged = patch.deleted.clone();
                        merged.push_str(&last.deleted);
                        last.deleted = merged;
                        last.byte_offset = patch.byte_offset;
                    } else {
                        // Contiguous forward delete
                        last.deleted.push_str(&patch.deleted);
                    }
                }
                EditKind::Discrete => unreachable!(),
            }
            top.after_cursor = after_cursor;
            top.last_time = time;
            self.trim_to_limits();
            return;
        }

        let entry = UndoEntry {
            patches,
            before_cursor,
            after_cursor,
            kind,
            last_time: time,
        };
        self.total_undo_bytes += entry.byte_cost();
        self.undos.push_back(entry);
        self.trim_to_limits();
    }

    fn can_coalesce_check(
        top: &UndoEntry,
        patch: &TextPatch,
        kind: EditKind,
        time: f64,
    ) -> bool {
        if kind == EditKind::Discrete || top.kind != kind || top.patches.len() != 1 {
            return false;
        }
        let dt = time - top.last_time;
        if dt < 0.0 || dt > COALESCE_WINDOW_SECS {
            return false;
        }
        let last = &top.patches[0];
        match kind {
            EditKind::Typing => {
                if !last.deleted.is_empty() || !patch.deleted.is_empty() {
                    return false;
                }
                if patch.inserted.contains('\n') || patch.inserted.contains('\r') {
                    return false;
                }
                if patch.byte_offset != last.byte_offset + last.inserted.len() {
                    return false;
                }
                // Break coalescing when starting a new word after trailing whitespace.
                let last_ended_ws = last
                    .inserted
                    .chars()
                    .next_back()
                    .is_some_and(char::is_whitespace);
                let new_starts_ws = patch
                    .inserted
                    .chars()
                    .next()
                    .is_some_and(char::is_whitespace);
                !(last_ended_ws && !new_starts_ws)
            }
            EditKind::Deleting => {
                if !last.inserted.is_empty() || !patch.inserted.is_empty() {
                    return false;
                }
                if patch.deleted.contains('\n') || patch.deleted.contains('\r') {
                    return false;
                }
                let contiguous_backspace =
                    patch.byte_offset + patch.deleted.len() == last.byte_offset;
                let contiguous_forward_del = patch.byte_offset == last.byte_offset;
                contiguous_backspace || contiguous_forward_del
            }
            EditKind::Discrete => false,
        }
    }

    fn trim_to_limits(&mut self) {
        while self.undos.len() > MAX_UNDO_ENTRIES
            || (self.undos.len() > 1 && self.total_undo_bytes > MAX_UNDO_BYTES)
        {
            if let Some(evicted) = self.undos.pop_front() {
                self.total_undo_bytes = self.total_undo_bytes.saturating_sub(evicted.byte_cost());
            } else {
                break;
            }
        }
    }

    pub fn undo(&mut self, text: &mut String) -> Option<(usize, usize)> {
        let entry = self.undos.pop_back()?;
        self.total_undo_bytes = self.total_undo_bytes.saturating_sub(entry.byte_cost());
        for patch in entry.patches.iter().rev() {
            if !patch.apply_backward(text) {
                // Out-of-sync buffer; discard corrupted history cleanly without panicking.
                self.clear();
                return None;
            }
        }
        let cursor = entry.before_cursor;
        self.redos.push(entry);
        Some(cursor)
    }

    pub fn redo(&mut self, text: &mut String) -> Option<(usize, usize)> {
        let entry = self.redos.pop()?;
        for patch in &entry.patches {
            if !patch.apply_forward(text) {
                self.clear();
                return None;
            }
        }
        let cursor = entry.after_cursor;
        self.total_undo_bytes += entry.byte_cost();
        self.undos.push_back(entry);
        self.trim_to_limits();
        Some(cursor)
    }
}

fn compact_patches(raw: Vec<TextPatch>) -> Vec<TextPatch> {
    let mut out: Vec<TextPatch> = Vec::with_capacity(raw.len());
    for patch in raw {
        if patch.is_noop() {
            continue;
        }
        if let Some(prev) = out.last_mut()
            && prev.inserted.is_empty()
            && patch.deleted.is_empty()
            && prev.byte_offset == patch.byte_offset
        {
            // Delete followed immediately by insert at the same byte offset (replace selection).
            prev.inserted = patch.inserted;
            if prev.is_noop() {
                out.pop();
            }
            continue;
        }
        out.push(patch);
    }
    out
}

/// Classify a batch of patches captured from one `TextEdit` frame.
pub fn classify_interactive_patches(patches: &[TextPatch]) -> EditKind {
    if patches.len() != 1 {
        return EditKind::Discrete;
    }
    let p = &patches[0];
    if p.deleted.is_empty()
        && p.inserted.chars().count() == 1
        && !p.inserted.contains('\n')
        && !p.inserted.contains('\r')
    {
        EditKind::Typing
    } else if p.inserted.is_empty()
        && p.deleted.chars().count() == 1
        && !p.deleted.contains('\n')
        && !p.deleted.contains('\r')
    {
        EditKind::Deleting
    } else {
        EditKind::Discrete
    }
}

struct DiffBufferTag;

/// Thin `egui::TextBuffer` wrapper around `&mut String` that records exact diff patches
/// directly as `TextEdit` mutates the buffer.
pub struct DiffBuffer<'a> {
    text: &'a mut String,
    patches: Vec<TextPatch>,
}

impl<'a> DiffBuffer<'a> {
    pub fn new(text: &'a mut String) -> Self {
        Self {
            text,
            patches: Vec::new(),
        }
    }

    pub fn into_patches(self) -> Vec<TextPatch> {
        self.patches
    }
}

impl egui::TextBuffer for DiffBuffer<'_> {
    fn is_mutable(&self) -> bool {
        true
    }

    fn as_str(&self) -> &str {
        self.text.as_str()
    }

    fn insert_text(&mut self, text: &str, char_index: CharIndex) -> usize {
        let byte_idx = char_to_byte(self.text, char_index.0);
        self.text.insert_str(byte_idx, text);
        if !text.is_empty() {
            self.patches
                .push(TextPatch::new(byte_idx, String::new(), text.to_owned()));
        }
        text.chars().count()
    }

    fn delete_char_range(&mut self, char_range: Range<CharIndex>) {
        let start_byte = char_to_byte(self.text, char_range.start.0);
        let end_byte = char_to_byte(self.text, char_range.end.0);
        if start_byte < end_byte {
            let deleted: String = self.text.drain(start_byte..end_byte).collect();
            self.patches
                .push(TextPatch::new(start_byte, deleted, String::new()));
        }
    }

    fn clear(&mut self) {
        if !self.text.is_empty() {
            let deleted = std::mem::take(self.text);
            self.patches
                .push(TextPatch::new(0, deleted, String::new()));
        }
    }

    fn replace_with(&mut self, new_text: &str) {
        if let Some(patch) = TextPatch::from_diff(self.text, new_text) {
            self.patches.push(patch);
        }
        new_text.clone_into(self.text);
    }

    fn take(&mut self) -> String {
        let taken = std::mem::take(self.text);
        if !taken.is_empty() {
            self.patches
                .push(TextPatch::new(0, taken.clone(), String::new()));
        }
        taken
    }

    fn type_id(&self) -> TypeId {
        TypeId::of::<DiffBufferTag>()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::TextBuffer as _;

    #[test]
    fn text_patch_from_diff_handles_multibyte_utf8_and_roundtrips() {
        // Two 4-byte emojis that share the same leading UTF-8 bytes (0xF0, 0x9F)
        let old = "Hello 🚀 世界!";
        let new = "Hello 🚗 世界!";
        let patch = TextPatch::from_diff(old, new).expect("diff should exist");
        assert_eq!(patch.byte_offset, "Hello ".len());
        assert_eq!(patch.deleted, "🚀");
        assert_eq!(patch.inserted, "🚗");

        let mut buf = old.to_owned();
        assert!(patch.apply_forward(&mut buf));
        assert_eq!(buf, new);
        assert!(patch.apply_backward(&mut buf));
        assert_eq!(buf, old);
    }

    #[test]
    fn undo_stack_coalesces_typing_by_word_and_time_and_handles_backspaces() {
        let mut stack = UndoStack::new();
        let mut text = String::new();

        // Type "hello" rapidly -> coalesces into 1 undo entry
        for (i, ch) in "hello".chars().enumerate() {
            let s = ch.to_string();
            let p = TextPatch::new(text.len(), String::new(), s.clone());
            text.push_str(&s);
            stack.push_patches(vec![p], (i, i), (i + 1, i + 1), EditKind::Typing, 1.0 + i as f64 * 0.05);
        }
        assert_eq!(stack.undo_len(), 1);
        assert_eq!(text, "hello");

        // Space stays in same burst; starting "world" breaks into a second undo entry
        let sp = TextPatch::new(text.len(), String::new(), " ".to_owned());
        text.push(' ');
        stack.push_patches(vec![sp], (5, 5), (6, 6), EditKind::Typing, 1.3);
        assert_eq!(stack.undo_len(), 1);

        for (i, ch) in "world".chars().enumerate() {
            let s = ch.to_string();
            let p = TextPatch::new(text.len(), String::new(), s.clone());
            text.push_str(&s);
            stack.push_patches(
                vec![p],
                (6 + i, 6 + i),
                (7 + i, 7 + i),
                EditKind::Typing,
                1.35 + i as f64 * 0.05,
            );
        }
        assert_eq!(stack.undo_len(), 2);
        assert_eq!(text, "hello world");

        // Undo removes "world", second undo removes "hello "
        assert_eq!(stack.undo(&mut text), Some((6, 6)));
        assert_eq!(text, "hello ");
        assert_eq!(stack.undo(&mut text), Some((0, 0)));
        assert_eq!(text, "");

        // Redo restores both
        assert_eq!(stack.redo(&mut text), Some((6, 6)));
        assert_eq!(text, "hello ");
        assert_eq!(stack.redo(&mut text), Some((11, 11)));
        assert_eq!(text, "hello world");

        // Backspace 3 chars rapidly -> coalesces into 1 delete entry
        for step in 0..3 {
            let del_off = text.len() - 1;
            let del_ch = text.pop().unwrap().to_string();
            let c = text.chars().count();
            stack.push_patches(
                vec![TextPatch::new(del_off, del_ch, String::new())],
                (c + 1, c + 1),
                (c, c),
                EditKind::Deleting,
                5.0 + step as f64 * 0.05,
            );
        }
        assert_eq!(text, "hello wo");
        assert_eq!(stack.undo_len(), 3);
        assert_eq!(stack.undo(&mut text), Some((11, 11)));
        assert_eq!(text, "hello world");
    }

    #[test]
    fn diff_buffer_records_exact_insert_and_delete_patches_with_tiny_memory() {
        let mut text = "a".repeat(200_000);
        let mut stack = UndoStack::new();

        {
            let mut buf = DiffBuffer::new(&mut text);
            buf.delete_char_range(CharIndex(100)..CharIndex(105));
            buf.insert_text("XYZ", CharIndex(100));
            let patches = buf.into_patches();
            let kind = classify_interactive_patches(&patches);
            stack.push_patches(patches, (100, 105), (103, 103), kind, 1.0);
        }

        // Memory used is tiny (~70 bytes), NOT 200 KB!
        assert!(stack.total_bytes() < 512);
        assert_eq!(&text[99..104], "aXYZa");

        assert_eq!(stack.undo(&mut text), Some((100, 105)));
        assert_eq!(text.len(), 200_000);
        assert_eq!(&text[99..106], "aaaaaaa");

        assert_eq!(stack.redo(&mut text), Some((103, 103)));
        assert_eq!(&text[99..104], "aXYZa");
    }
}
