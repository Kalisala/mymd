pub mod brackets;
pub mod code_edit;
pub mod diff;
pub mod find;
mod find_icons;
pub mod highlighter;
pub mod multi_select;
pub mod popup;
pub mod rect_select;
pub mod undo;

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::path::Path;
use std::sync::Arc;
use std::time::Instant;

use egui::text::{CCursor, CCursorRange, LayoutJob};
use egui::{
    Button, CornerRadius, Event, EventFilter, FontFamily, FontId, Key, KeyboardShortcut,
    Modifiers, Pos2, Rect, ScrollArea, SurrenderFocusOn, pos2, vec2,
};

use crate::editor::diff::{
    LineDiffMap, compute_line_diff, diff_bg_pattern_shape, paint_diff_bar,
    paint_diff_deletion_ribbon,
};
use crate::editor::multi_select::{
    MultiSelection, NextOccurrenceResult, SelectionSpan, add_cursor_vertically,
    add_next_occurrence, backspace_multi, delete_forward_multi, extract_multi_text,
    move_multi_selection, paint_multi_selection, paste_multi_text, replace_multi_text,
    screen_pos_to_char_index, word_bounds_at,
};
use crate::editor::rect_select::{
    RectSelection, backspace_rect, char_index_to_grid, delete_forward_rect, extract_rect_text,
    grid_to_char_index, measure_mono_char_width_in_family, move_rect_head,
    multi_caret_blink_visible, paint_rect_selection, rect_to_row_char_spans, replace_rect_text,
    resolve_row_spans, screen_pos_to_grid,
};
use crate::editor::undo::{
    DiffBuffer, EditKind, TextPatch, UndoStack, classify_interactive_patches,
};

use crate::i18n::I18n;
use crate::intellisense::{apply_completion, compute_completions};
use crate::model::{
    CompletionItem, CompletionRequest, CompletionResult, CsvDelimiter, DataToolAction, EditAction,
    FileType, FormatAction, HeadingAnchor, StructuredViewMode, ThemePalette, ZoomState,
    byte_to_char, char_to_byte, cursor_line_col,
};

const EDITOR_WIDGET_ID: &str = "mymd_editor_text_edit";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EditorContextAction {
    Edit(EditAction),
    Format(FormatAction),
    DataTool(DataToolAction),
}

/// Build a fenced ```` ```mermaid ```` block for insertion at `start_byte..end_byte` in `text`,
/// returning `(insertion_text, caret_offset_chars)` where `caret_offset_chars` places the caret
/// at the start of the inserted diagram body so the user can edit immediately.
pub fn build_fenced_mermaid_insertion(
    text: &str,
    start_byte: usize,
    end_byte: usize,
    template_body: &str,
) -> (String, usize) {
    let start_byte = start_byte.min(text.len());
    let end_byte = end_byte.clamp(start_byte, text.len());
    let needs_leading_nl = start_byte > 0 && !text[..start_byte].ends_with('\n');
    let leading = if needs_leading_nl { "\n" } else { "" };
    let trailing = if text[end_byte..].starts_with('\n') {
        ""
    } else {
        "\n"
    };
    let body = template_body.trim_matches(['\r', '\n']);
    let snippet = format!("{leading}```mermaid\n{body}\n```{trailing}");
    let caret_offset_chars = leading.chars().count() + "```mermaid\n".chars().count();
    (snippet, caret_offset_chars)
}

pub fn reveal_in_preview_label<'a>(
    file_type: FileType,
    structured_mode: StructuredViewMode,
    i18n: &'a I18n,
) -> &'a str {
    match file_type {
        FileType::Markdown | FileType::Mermaid => i18n.t("edit_menu.reveal_in_preview"),
        FileType::Json | FileType::Xml | FileType::Csv => match structured_mode {
            StructuredViewMode::Tree => i18n.t("edit_menu.reveal_in_tree"),
            StructuredViewMode::Diagram => i18n.t("edit_menu.reveal_in_diagram"),
            StructuredViewMode::Table => i18n.t("edit_menu.reveal_in_table"),
        },
        FileType::Code(_) | FileType::PlainText => i18n.t("edit_menu.reveal_in_preview"),
    }
}

#[derive(Debug, Clone, Default)]
pub struct EditorOutput {
    pub changed: bool,
    pub cursor_char: usize,
    pub line_col: (usize, usize),
    pub scroll_offset_y: f32,
    pub content_height: f32,
    pub viewport_height: f32,
    pub scroll_jumped: bool,
    pub context_actions: Vec<EditorContextAction>,
}

#[derive(Debug, Clone)]
struct CachedEditorGalley {
    font_options: egui::epaint::text::TextOptions,
    atlas_size: [usize; 2],
    atlas_fill_ratio: f32,
    galley: Arc<egui::Galley>,
}

impl CachedEditorGalley {
    fn is_valid_for(
        &self,
        font_options: &egui::epaint::text::TextOptions,
        atlas_size: [usize; 2],
        atlas_fill_ratio: f32,
    ) -> bool {
        self.font_options == *font_options
            && self.atlas_size == atlas_size
            && atlas_fill_ratio + 1e-6 >= self.atlas_fill_ratio
    }
}

#[derive(Debug, Clone)]
struct CachedEditorLayoutJob {
    text_len: usize,
    text_hash: u64,
    wrap_width_px: u32,
    zoom_percent: u32,
    theme_id: String,
    file_type: FileType,
    csv_delimiter: CsvDelimiter,
    csv_has_header: bool,
    font_generation: u64,
    job: Arc<LayoutJob>,
    galley: Option<CachedEditorGalley>,
}

impl CachedEditorLayoutJob {
    #[allow(clippy::too_many_arguments)]
    fn matches(
        &self,
        text: &str,
        text_hash: u64,
        wrap_width_px: u32,
        zoom_percent: u32,
        theme_id: &str,
        file_type: FileType,
        csv_delimiter: CsvDelimiter,
        csv_has_header: bool,
        font_generation: u64,
    ) -> bool {
        self.text_len == text.len()
            && self.text_hash == text_hash
            && self.wrap_width_px == wrap_width_px
            && self.zoom_percent == zoom_percent
            && self.theme_id == theme_id
            && self.file_type == file_type
            && self.csv_delimiter == csv_delimiter
            && self.csv_has_header == csv_has_header
            && self.font_generation == font_generation
            && self.job.text == text
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct CachedTextMeta {
    text_hash: u64,
    text_len: usize,
    line_count: usize,
    char_count: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct CachedCursorPos {
    text_hash: u64,
    text_len: usize,
    cursor_char: usize,
    line_col: (usize, usize),
}

fn hash_str(s: &str) -> u64 {
    let mut hasher = DefaultHasher::new();
    s.hash(&mut hasher);
    hasher.finish()
}

#[derive(Debug, Clone)]
struct CachedLineDiff {
    baseline_gen: u64,
    text_hash: u64,
    text_len: usize,
    map: LineDiffMap,
}

#[derive(Debug, Default)]
pub struct EditorState {
    /// Per-tab runtime ID so each tab gets isolated egui `TextEdit` and `ScrollArea` state.
    tab_id: u64,
    /// `[[` wikilink candidates, kept current by the app (see `crate::knowledge`).
    wiki_notes: Arc<Vec<crate::knowledge::WikiNote>>,
    wiki_notes_revision: u64,
    cursor_char: usize,
    selection_range: Option<(usize, usize)>,
    rect_selection: Option<RectSelection>,
    rect_drag_active: bool,
    rect_drag_anchor_x: Option<f32>,
    caret_blink_time: f64,
    multi_selection: Option<MultiSelection>,
    multi_drag_active: bool,
    multi_drag_toggle_idx: Option<usize>,
    multi_drag_word_anchor: Option<(usize, usize)>,
    last_ctrl_click: Option<(f64, usize)>,
    last_editor_rect: Option<Rect>,
    last_galley_pos: Option<Pos2>,
    pending_cursor: Option<(usize, usize)>,
    pending_scroll_y: Option<f32>,
    last_scroll_y: f32,
    last_content_height: f32,
    last_viewport_height: f32,
    popup_open: bool,
    popup_dismissed_at_cursor: Option<usize>,
    selected_idx: usize,
    cached_completions: Option<CompletionResult>,
    last_text_len: usize,
    pending_focus: bool,
    pending_scroll_to_cursor: bool,
    pending_explicit_completion: bool,
    active_structured_mode: StructuredViewMode,
    context_menu_open: bool,
    jump_flash: Option<(usize, Instant)>,
    scroll_popup_to_selected: bool,
    cached_layout_job: Option<CachedEditorLayoutJob>,
    highlighter: highlighter::IncrementalHighlighter,
    bracket_cache: brackets::BracketPaintCache,
    diff_baseline: String,
    diff_baseline_gen: Option<u64>,
    cached_line_diff: Option<CachedLineDiff>,
    cached_text_meta: Option<CachedTextMeta>,
    cached_cursor_pos: Option<CachedCursorPos>,
    undo_stack: UndoStack,
    builtin_undoer_disabled: bool,
    find: find::FindState,
    code_input: code_edit::CodeInputState,
    custom_font_family: Option<FontFamily>,
    font_generation: u64,
    /// Typing an opening bracket or quote also inserts its partner.
    pub auto_close: bool,
    /// Long lines run on and the editor scrolls sideways instead of soft-wrapping. Stored
    /// inverted so the derived `Default` keeps wrapping on.
    no_wrap: bool,
}

impl EditorState {
    pub fn new() -> Self {
        Self {
            auto_close: true,
            ..Self::default()
        }
    }

    pub fn new_for_tab(tab_id: u64) -> Self {
        Self {
            tab_id,
            auto_close: true,
            ..Self::default()
        }
    }

    pub fn editor_id() -> egui::Id {
        egui::Id::unique(EDITOR_WIDGET_ID)
    }

    pub fn widget_id(&self) -> egui::Id {
        if self.tab_id == 0 {
            Self::editor_id()
        } else {
            Self::editor_id().with(self.tab_id)
        }
    }

    /// Drop heavy per-frame/per-line render caches while keeping cursor, scroll, selection, and undo.
    pub fn evict_render_caches(&mut self) {
        self.cached_layout_job = None;
        self.highlighter = highlighter::IncrementalHighlighter::default();
        self.highlighter.set_font_family(self.active_font_family());
        self.bracket_cache = brackets::BracketPaintCache::default();
        self.cached_line_diff = None;
        self.cached_completions = None;
        self.cached_text_meta = None;
        self.cached_cursor_pos = None;
    }

    pub fn undo_bytes(&self) -> usize {
        self.undo_stack.total_bytes()
    }

    pub fn trim_undo_to(&mut self, max_bytes: usize) -> usize {
        self.undo_stack.trim_oldest_to(max_bytes)
    }

    /// Restore cursor position from session without triggering the jump-flash animation.
    pub fn restore_cursor_at_byte(&mut self, text: &str, byte_offset: usize) {
        let char_idx = byte_to_char(text, byte_offset);
        self.cursor_char = char_idx;
        self.rect_selection = None;
        self.rect_drag_active = false;
        self.rect_drag_anchor_x = None;
        self.clear_multi_selection();
        self.selection_range = None;
        self.pending_cursor = Some((char_idx, char_idx));
    }

    pub fn set_font(&mut self, font_family: FontFamily, generation: u64) {
        let custom = (font_family != FontFamily::Monospace).then_some(font_family.clone());
        if self.custom_font_family != custom || self.font_generation != generation {
            self.custom_font_family = custom;
            self.font_generation = generation;
            self.highlighter.set_font_family(font_family);
            self.cached_layout_job = None;
        }
    }

    pub fn active_font_family(&self) -> FontFamily {
        self.custom_font_family
            .clone()
            .unwrap_or(FontFamily::Monospace)
    }

    pub fn set_active_structured_mode(&mut self, mode: StructuredViewMode) {
        self.active_structured_mode = mode;
    }

    pub fn rect_selection(&self) -> Option<RectSelection> {
        self.rect_selection
    }

    pub fn multi_selection(&self) -> Option<&MultiSelection> {
        self.multi_selection.as_ref()
    }

    pub fn is_popup_open(&self) -> bool {
        self.popup_open
    }

    pub fn has_selection_overlay(&self) -> bool {
        self.rect_selection.is_some() || self.multi_selection.is_some()
    }

    fn clear_multi_selection(&mut self) {
        self.multi_selection = None;
        self.multi_drag_active = false;
        self.multi_drag_toggle_idx = None;
        self.multi_drag_word_anchor = None;
    }

    fn cached_galley_for(&self, text: &str) -> Option<Arc<egui::Galley>> {
        self.cached_layout_job
            .as_ref()
            .and_then(|c| c.galley.as_ref())
            .map(|g| Arc::clone(&g.galley))
            .filter(|g| g.text() == text)
    }

    /// Synchronize the last-saved document baseline used for visual diff highlighting
    /// (green = added, amber = modified, red = deleted). `O(1)` when `generation` is unchanged.
    pub fn sync_diff_baseline(&mut self, saved_content: &str, generation: u64) {
        if self.diff_baseline_gen == Some(generation) {
            return;
        }
        self.diff_baseline.clear();
        self.diff_baseline.push_str(saved_content);
        self.diff_baseline_gen = Some(generation);
        self.cached_line_diff = None;
    }

    fn disable_builtin_text_edit_undoer(&mut self, ctx: &egui::Context) {
        if self.builtin_undoer_disabled {
            return;
        }
        let id = self.widget_id();
        let mut state = egui::TextEdit::load_state(ctx, id).unwrap_or_default();
        // Keep `max_undos: 1` (not 0) with infinite timers so egui's Undoer::feed_state
        // retains one matching entry and skips cloning the whole document every frame.
        state.set_undoer(egui::util::undoer::Undoer::with_settings(
            egui::util::undoer::Settings {
                max_undos: 1,
                stable_time: f32::INFINITY,
                auto_save_interval: f32::INFINITY,
            },
        ));
        state.store(ctx, id);
        self.builtin_undoer_disabled = true;
    }

    pub fn clear_undo_history(&mut self, ctx: &egui::Context) {
        self.undo_stack.clear();
        self.rect_selection = None;
        self.rect_drag_active = false;
        self.rect_drag_anchor_x = None;
        self.clear_multi_selection();
        self.builtin_undoer_disabled = false;
        self.disable_builtin_text_edit_undoer(ctx);
    }

    /// Give the editor keyboard focus on the next frame.
    pub fn focus(&mut self) {
        self.pending_focus = true;
        self.context_menu_open = false;
    }

    pub fn has_selection(&self) -> bool {
        self.selection_range.is_some_and(|(a, b)| a != b)
            || self.rect_selection.is_some_and(|r| !r.is_zero_width())
            || self
                .multi_selection
                .as_ref()
                .is_some_and(MultiSelection::has_non_empty)
    }

    pub fn cursor_byte_offset(&self, text: &str) -> usize {
        char_to_byte(text, self.cursor_char)
    }

    fn current_cursor_pair(&self, text: &str) -> (usize, usize) {
        let max_chars = text.chars().count();
        if let Some((a, b)) = self.selection_range {
            (a.min(max_chars), b.min(max_chars))
        } else {
            let c = self.cursor_char.min(max_chars);
            (c, c)
        }
    }

    fn current_ccursor_range(&self, text: &str) -> CCursorRange {
        let (a, b) = self.current_cursor_pair(text);
        if a != b {
            CCursorRange::two(CCursor::new(a), CCursor::new(b))
        } else {
            CCursorRange::one(CCursor::new(b))
        }
    }

    pub fn can_undo(&self, _ctx: &egui::Context, _text: &str) -> bool {
        self.undo_stack.can_undo()
    }

    pub fn can_redo(&self, _ctx: &egui::Context, _text: &str) -> bool {
        self.undo_stack.can_redo()
    }

    /// Record a diff patch for an edit applied outside `EditorState` (e.g. task toggle, JSON/XML format).
    pub fn record_external_diff(&mut self, ctx: &egui::Context, old_text: &str, new_text: &str) {
        let Some(patch) = TextPatch::from_diff(old_text, new_text) else {
            return;
        };
        let before = self.current_cursor_pair(old_text);
        let after = self.current_cursor_pair(new_text);
        let now = ctx.input(|i| i.time);
        self.undo_stack
            .push_patches(vec![patch], before, after, EditKind::Discrete, now);
    }

    fn apply_restored_cursor(
        &mut self,
        ctx: &egui::Context,
        text: &str,
        (secondary, primary): (usize, usize),
    ) {
        let max_chars = text.chars().count();
        let primary = primary.min(max_chars);
        let secondary = secondary.min(max_chars);
        self.cursor_char = primary;
        self.rect_selection = None;
        self.rect_drag_active = false;
        self.rect_drag_anchor_x = None;
        self.clear_multi_selection();
        self.selection_range = if primary != secondary {
            Some((primary.min(secondary), primary.max(secondary)))
        } else {
            None
        };
        self.pending_cursor = Some((secondary, primary));
        self.pending_focus = true;
        self.popup_open = false;

        let id = self.widget_id();
        let mut state = egui::TextEdit::load_state(ctx, id).unwrap_or_default();
        let range = if primary != secondary {
            CCursorRange::two(CCursor::new(secondary), CCursor::new(primary))
        } else {
            CCursorRange::one(CCursor::new(primary))
        };
        state.cursor.set_char_range(Some(range));
        state.store(ctx, id);
    }

    pub fn undo(&mut self, ctx: &egui::Context, text: &mut String) -> bool {
        let Some(restored_cursor) = self.undo_stack.undo(text) else {
            return false;
        };
        self.apply_restored_cursor(ctx, text, restored_cursor);
        true
    }

    pub fn redo(&mut self, ctx: &egui::Context, text: &mut String) -> bool {
        let Some(restored_cursor) = self.undo_stack.redo(text) else {
            return false;
        };
        self.apply_restored_cursor(ctx, text, restored_cursor);
        true
    }

    pub fn copy_selection(&self, ctx: &egui::Context, text: &str) -> bool {
        if let Some(rect_sel) = self.rect_selection.filter(|r| !r.is_zero_width()) {
            let galley = self.cached_galley_for(text);
            let spans = resolve_row_spans(text, galley.as_deref());
            ctx.copy_text(extract_rect_text(text, &spans, rect_sel));
            return true;
        }
        if let Some(multi_sel) = self.multi_selection.as_ref()
            && let Some(extracted) = extract_multi_text(text, multi_sel)
        {
            ctx.copy_text(extracted);
            return true;
        }
        let (start_char, end_char) = self.active_char_range(text);
        if start_char >= end_char {
            return false;
        }
        let start_byte = char_to_byte(text, start_char);
        let end_byte = char_to_byte(text, end_char);
        ctx.copy_text(text[start_byte..end_byte].to_owned());
        true
    }

    pub fn cut_selection(&mut self, ctx: &egui::Context, text: &mut String) -> bool {
        if let Some(rect_sel) = self.rect_selection.filter(|r| !r.is_zero_width()) {
            let galley = self.cached_galley_for(text);
            let spans = resolve_row_spans(text, galley.as_deref());
            ctx.copy_text(extract_rect_text(text, &spans, rect_sel));
            let before_cursor = self.current_cursor_pair(text);
            let (patches, new_sel, new_cursor) =
                replace_rect_text(text, &spans, rect_sel, "", false);
            self.rect_selection = new_sel.is_meaningful().then_some(new_sel);
            self.cursor_char = new_cursor;
            self.selection_range = None;
            self.pending_cursor = Some((new_cursor, new_cursor));
            self.pending_focus = true;
            if !patches.is_empty() {
                let now = ctx.input(|i| i.time);
                self.undo_stack.push_patches(
                    patches,
                    before_cursor,
                    (new_cursor, new_cursor),
                    EditKind::Discrete,
                    now,
                );
            }
            return true;
        }
        if let Some(multi_sel) = self.multi_selection.clone()
            && let Some(extracted) = extract_multi_text(text, &multi_sel)
        {
            ctx.copy_text(extracted);
            let before_cursor = self.current_cursor_pair(text);
            let (patches, updated) = replace_multi_text(text, &multi_sel, "");
            let new_cursor = updated.primary().head;
            self.multi_selection = updated.is_multi().then_some(updated);
            self.cursor_char = new_cursor;
            self.selection_range = None;
            self.pending_cursor = Some((new_cursor, new_cursor));
            self.pending_focus = true;
            if !patches.is_empty() {
                let now = ctx.input(|i| i.time);
                self.undo_stack.push_patches(
                    patches,
                    before_cursor,
                    (new_cursor, new_cursor),
                    EditKind::Discrete,
                    now,
                );
            }
            return true;
        }
        let (start_char, end_char) = self.active_char_range(text);
        if start_char >= end_char {
            return false;
        }
        let before_cursor = self.current_cursor_pair(text);
        let start_byte = char_to_byte(text, start_char);
        let end_byte = char_to_byte(text, end_char);
        let deleted = text[start_byte..end_byte].to_owned();
        ctx.copy_text(deleted.clone());
        text.replace_range(start_byte..end_byte, "");
        self.cursor_char = start_char;
        self.selection_range = None;
        self.pending_cursor = Some((start_char, start_char));
        self.pending_focus = true;
        let now = ctx.input(|i| i.time);
        self.undo_stack.push_patches(
            vec![TextPatch::new(start_byte, deleted, String::new())],
            before_cursor,
            (start_char, start_char),
            EditKind::Discrete,
            now,
        );
        true
    }

    pub fn delete_selection(&mut self, ctx: &egui::Context, text: &mut String) -> bool {
        if let Some(rect_sel) = self.rect_selection.filter(|r| !r.is_zero_width()) {
            let galley = self.cached_galley_for(text);
            let spans = resolve_row_spans(text, galley.as_deref());
            let before_cursor = self.current_cursor_pair(text);
            let (patches, new_sel, new_cursor) =
                replace_rect_text(text, &spans, rect_sel, "", false);
            self.rect_selection = new_sel.is_meaningful().then_some(new_sel);
            self.cursor_char = new_cursor;
            self.selection_range = None;
            self.pending_cursor = Some((new_cursor, new_cursor));
            self.pending_focus = true;
            if !patches.is_empty() {
                let now = ctx.input(|i| i.time);
                self.undo_stack.push_patches(
                    patches,
                    before_cursor,
                    (new_cursor, new_cursor),
                    EditKind::Discrete,
                    now,
                );
            }
            return true;
        }
        if let Some(multi_sel) = self.multi_selection.clone()
            && multi_sel.has_non_empty()
        {
            let before_cursor = self.current_cursor_pair(text);
            let (patches, updated) = replace_multi_text(text, &multi_sel, "");
            let new_cursor = updated.primary().head;
            self.multi_selection = updated.is_multi().then_some(updated);
            self.cursor_char = new_cursor;
            self.selection_range = None;
            self.pending_cursor = Some((new_cursor, new_cursor));
            self.pending_focus = true;
            if !patches.is_empty() {
                let now = ctx.input(|i| i.time);
                self.undo_stack.push_patches(
                    patches,
                    before_cursor,
                    (new_cursor, new_cursor),
                    EditKind::Discrete,
                    now,
                );
            }
            return true;
        }
        let (start_char, end_char) = self.active_char_range(text);
        if start_char >= end_char {
            return false;
        }
        let before_cursor = self.current_cursor_pair(text);
        let start_byte = char_to_byte(text, start_char);
        let end_byte = char_to_byte(text, end_char);
        let deleted = text[start_byte..end_byte].to_owned();
        text.replace_range(start_byte..end_byte, "");
        self.cursor_char = start_char;
        self.selection_range = None;
        self.pending_cursor = Some((start_char, start_char));
        self.pending_focus = true;
        let now = ctx.input(|i| i.time);
        self.undo_stack.push_patches(
            vec![TextPatch::new(start_byte, deleted, String::new())],
            before_cursor,
            (start_char, start_char),
            EditKind::Discrete,
            now,
        );
        true
    }

    pub fn select_all(&mut self, ctx: &egui::Context, text: &str) {
        let max_chars = text.chars().count();
        self.cursor_char = max_chars;
        self.rect_selection = None;
        self.rect_drag_active = false;
        self.rect_drag_anchor_x = None;
        self.clear_multi_selection();
        self.selection_range = if max_chars > 0 {
            Some((0, max_chars))
        } else {
            None
        };
        self.pending_cursor = Some((0, max_chars));
        self.pending_focus = true;
        let id = self.widget_id();
        let mut state = egui::TextEdit::load_state(ctx, id).unwrap_or_default();
        state.cursor.set_char_range(Some(CCursorRange::two(
            CCursor::new(0),
            CCursor::new(max_chars),
        )));
        state.store(ctx, id);
        ctx.memory_mut(|mem| mem.request_focus(id));
    }

    pub fn request_paste(&mut self, ctx: &egui::Context, text: &str) {
        let id = self.widget_id();
        let mut state = egui::TextEdit::load_state(ctx, id).unwrap_or_default();
        state
            .cursor
            .set_char_range(Some(self.current_ccursor_range(text)));
        state.store(ctx, id);
        self.pending_focus = true;
        ctx.memory_mut(|mem| mem.request_focus(id));
        ctx.send_viewport_cmd(egui::ViewportCommand::RequestPaste);
    }

    pub fn trigger_completions(&mut self) {
        self.pending_explicit_completion = true;
        self.pending_focus = true;
        self.popup_dismissed_at_cursor = None;
    }

    fn resolve_text_meta(&mut self, text: &str, text_hash: u64) -> (usize, usize) {
        if let Some(meta) = self.cached_text_meta {
            if meta.text_hash == text_hash && meta.text_len == text.len() {
                return (meta.line_count, meta.char_count);
            }
        }
        let line_count = text.bytes().filter(|&b| b == b'\n').count() + 1;
        let char_count = text.chars().count();
        self.cached_text_meta = Some(CachedTextMeta {
            text_hash,
            text_len: text.len(),
            line_count,
            char_count,
        });
        (line_count, char_count)
    }

    fn resolve_line_col(
        &mut self,
        text: &str,
        text_hash: u64,
        cursor_char: usize,
    ) -> (usize, usize) {
        if let Some(cached) = self.cached_cursor_pos {
            if cached.text_hash == text_hash
                && cached.text_len == text.len()
                && cached.cursor_char == cursor_char
            {
                return cached.line_col;
            }
        }
        let line_col = cursor_line_col(text, cursor_char);
        self.cached_cursor_pos = Some(CachedCursorPos {
            text_hash,
            text_len: text.len(),
            cursor_char,
            line_col,
        });
        line_col
    }

    #[allow(clippy::too_many_arguments)]
    pub fn show(
        &mut self,
        ui: &mut egui::Ui,
        text: &mut String,
        base_dir: Option<&Path>,
        headings: &[HeadingAnchor],
        palette: &ThemePalette,
        zoom: ZoomState,
        show_line_numbers: bool,
        i18n: &I18n,
    ) -> EditorOutput {
        self.show_for_file_type(
            ui,
            text,
            FileType::Markdown,
            CsvDelimiter::Auto,
            true,
            base_dir,
            headings,
            palette,
            zoom,
            show_line_numbers,
            i18n,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn show_for_file_type(
        &mut self,
        ui: &mut egui::Ui,
        text: &mut String,
        file_type: FileType,
        csv_delimiter: CsvDelimiter,
        csv_has_header: bool,
        base_dir: Option<&Path>,
        headings: &[HeadingAnchor],
        palette: &ThemePalette,
        zoom: ZoomState,
        show_line_numbers: bool,
        i18n: &I18n,
    ) -> EditorOutput {
        let mut changed = false;
        let editor_id = self.widget_id();
        let popup_id = ui.scope_id().with("mymd_editor_completion_popup");
        let is_markdown = file_type == FileType::Markdown;
        self.disable_builtin_text_edit_undoer(ui.ctx());

        if !is_markdown {
            self.popup_open = false;
            self.cached_completions = None;
        }

        // Intercept Ctrl+Z / Ctrl+Y / Ctrl+Shift+Z before TextEdit processes input so all
        // keyboard undo/redo flows through our diff-based UndoStack.
        if ui.memory(|m| m.has_focus(editor_id)) {
            let redo_pressed = ui.ctx().input_mut(|i| {
                i.consume_shortcut(&KeyboardShortcut::new(
                    Modifiers::COMMAND | Modifiers::SHIFT,
                    Key::Z,
                )) || i.consume_shortcut(&KeyboardShortcut::new(Modifiers::COMMAND, Key::Y))
            });
            if redo_pressed {
                if self.redo(ui.ctx(), text) {
                    changed = true;
                }
            } else {
                let undo_pressed = ui.ctx().input_mut(|i| {
                    i.consume_shortcut(&KeyboardShortcut::new(Modifiers::COMMAND, Key::Z))
                });
                if undo_pressed && self.undo(ui.ctx(), text) {
                    changed = true;
                }
            }
        }

        changed |= self.show_find_bar(ui, text, palette, i18n);

        // Apply pending editor focus before keyboard handlers (handle_code_keys / 2a / 2c / 2f)
        // so a focus-regain frame never skips rect/multi handlers and lets TextEdit mutate only
        // the single primary cursor.
        // A menu item or toolbar button that asked for focus was clicked this frame, outside the
        // editor; egui drops focus on such a click, so apply the request on the next frame.
        let defer_focus = self.pending_focus && {
            let (clicked, pos) = ui.input(|i| {
                (
                    i.pointer.any_pressed() || i.pointer.any_released(),
                    i.pointer.interact_pos(),
                )
            });
            clicked
                && pos.is_none_or(|pos| {
                    let on_editor = self.last_editor_rect.is_some_and(|r| r.contains(pos));
                    // A menu drawn over the editor is a different layer.
                    !on_editor || ui.ctx().layer_id_at(pos) != Some(ui.layer_id())
                })
        };
        if defer_focus {
            ui.ctx().request_repaint();
        }
        if self.pending_focus && !defer_focus && !self.find.open && !self.is_goto_line_open() {
            self.pending_focus = false;
            ui.memory_mut(|mem| {
                if !mem.has_focus(editor_id) {
                    mem.request_focus(editor_id);
                }
            });
        }

        // 1. Intercept popup keys BEFORE TextEdit processes input (Markdown only).
        let keys = if is_markdown {
            popup::intercept_popup_keys(ui.ctx(), self.popup_open)
        } else {
            popup::PopupKeyEvents::default()
        };
        if keys.dismiss {
            self.popup_open = false;
            self.popup_dismissed_at_cursor = Some(self.cursor_char);
        }

        self.scroll_popup_to_selected = false;
        if is_markdown && self.popup_open {
            if let Some(result) = &self.cached_completions {
                let len = result.items.len();
                if len > 0 {
                    if keys.move_up {
                        self.selected_idx = if self.selected_idx == 0 {
                            len - 1
                        } else {
                            self.selected_idx - 1
                        };
                        self.scroll_popup_to_selected = true;
                    }
                    if keys.move_down {
                        self.selected_idx = (self.selected_idx + 1) % len;
                        self.scroll_popup_to_selected = true;
                    }
                }
            }

            if keys.accept {
                let accepted_item = self
                    .cached_completions
                    .as_ref()
                    .and_then(|res| res.items.get(self.selected_idx))
                    .cloned();
                if let Some(item) = accepted_item {
                    self.accept_completion_item(text, &item);
                    changed = true;
                } else {
                    self.popup_open = false;
                }
            }
        }

        changed |= self.handle_code_keys(ui.ctx(), text, file_type);
        self.show_goto_line(ui, text, palette, i18n);

        let mut text_hash = hash_str(text);
        let (mut line_count, mut max_chars) = self.resolve_text_meta(text, text_hash);
        let editor_font_family = self.active_font_family();
        let editor_font_generation = self.font_generation;
        let base_font_size = zoom.scaled(14.5).round().max(8.0);
        let rect_char_width =
            measure_mono_char_width_in_family(ui, base_font_size, &editor_font_family);
        let cached_galley = self.cached_galley_for(text);
        let visual_row_count = cached_galley
            .as_ref()
            .map_or(line_count, |g| g.rows.len().max(1));
        if let Some(sel) = self.rect_selection {
            self.rect_selection = Some(sel.clamped_to_row_count(visual_row_count));
        }
        if let Some(ms) = self.multi_selection.as_mut() {
            ms.clamp_in_place(max_chars);
        }

        let popup_layer = popup::popup_layer_id(popup_id);
        let pointer_pos = ui.ctx().pointer_interact_pos();
        let pointer_layer = pointer_pos.and_then(|pos| ui.ctx().layer_id_at(pos));
        let pointer_on_popup = self.popup_open && pointer_layer == Some(popup_layer);
        let ctx_menu_open = self.context_menu_open || egui::Popup::is_any_open(ui.ctx());
        let pointer_on_editor_layer = pointer_layer == Some(ui.layer_id());
        let pointer_in_editor_rect = pointer_pos
            .zip(self.last_editor_rect)
            .is_some_and(|(pos, rect)| rect.contains(pos));

        let now = ui.input(|i| i.time);
        let mut rect_drag_just_ended = false;
        let mut multi_drag_just_ended = false;

        // 2a. Keyboard rectangular selection: Alt + Shift + Arrow keys (intercepted before TextEdit
        // so egui does not run its slow linear word-jump selection).
        if ui.memory(|m| m.has_focus(editor_id)) {
            let mut rect_arrow_keys: Vec<Key> = Vec::new();
            ui.ctx().input_mut(|input| {
                input.events.retain(|event| {
                    if let Event::Key {
                        key,
                        pressed: true,
                        modifiers,
                        ..
                    } = event
                        && modifiers.alt
                        && modifiers.shift
                        && !modifiers.ctrl
                        && !modifiers.command
                        && matches!(
                            key,
                            Key::ArrowUp | Key::ArrowDown | Key::ArrowLeft | Key::ArrowRight
                        )
                    {
                        rect_arrow_keys.push(*key);
                        false
                    } else {
                        true
                    }
                });
            });
            if !rect_arrow_keys.is_empty() {
                let mut sel = self.rect_selection.unwrap_or_else(|| {
                    let g = char_index_to_grid(text, cached_galley.as_deref(), self.cursor_char);
                    RectSelection::new(g, g)
                });
                for key in rect_arrow_keys {
                    sel = move_rect_head(visual_row_count, sel, key);
                }
                self.rect_selection = Some(sel);
                self.clear_multi_selection();
                self.selection_range = None;
                self.popup_open = false;
                let new_cursor = grid_to_char_index(text, cached_galley.as_deref(), sel.head);
                self.cursor_char = new_cursor;
                self.pending_cursor = Some((new_cursor, new_cursor));
                self.caret_blink_time = now;
                ui.ctx().request_repaint();
            }
        }

        // 2b. Mouse rectangular selection: Alt + Left Mouse Drag (bypasses TextEdit linear drag).
        // Dragging straight downward creates synchronized multi-cursors; dragging an area selects
        // a rectangular block that behaves like selected text (Tab indents, Del deletes, typing
        // replaces).
        let (alt_only_for_drag, ctrl_only_for_multi, shift_held, primary_pressed, primary_down) =
            ui.input(|i| {
                (
                    i.modifiers.alt && !i.modifiers.ctrl && !i.modifiers.command,
                    (i.modifiers.ctrl || i.modifiers.command) && !i.modifiers.alt,
                    i.modifiers.shift,
                    i.pointer.primary_pressed(),
                    i.pointer.primary_down(),
                )
            });
        if !self.rect_drag_active
            && alt_only_for_drag
            && primary_pressed
            && pointer_on_editor_layer
            && pointer_in_editor_rect
            && !ctx_menu_open
        {
            if let (Some(pos), Some(galley_pos), Some(galley)) =
                (pointer_pos, self.last_galley_pos, cached_galley.as_deref())
            {
                let grid = screen_pos_to_grid(galley, galley_pos, pos, rect_char_width);
                let anchor = if shift_held {
                    self.rect_selection.map_or(grid, |r| r.anchor)
                } else {
                    grid
                };
                let sel = RectSelection::new(anchor, grid);
                self.rect_drag_active = true;
                self.rect_drag_anchor_x = (!shift_held).then_some(pos.x);
                self.rect_selection = Some(sel);
                self.clear_multi_selection();
                self.selection_range = None;
                self.popup_open = false;
                let new_cursor = grid_to_char_index(text, Some(galley), grid);
                self.cursor_char = new_cursor;
                self.pending_cursor = Some((new_cursor, new_cursor));
                self.pending_focus = true;
                self.caret_blink_time = now;
                ui.ctx().request_repaint();
            }
        } else if self.rect_drag_active {
            if let (Some(pos), Some(galley_pos), Some(galley), Some(prev)) = (
                ui.ctx().pointer_latest_pos().or(pointer_pos),
                self.last_galley_pos,
                cached_galley.as_deref(),
                self.rect_selection,
            ) {
                let mut head = screen_pos_to_grid(galley, galley_pos, pos, rect_char_width);
                // Keep straight vertical drags locked to the starting column despite minor hand
                // jitter (< 60% of one character cell) so dragging downward cleanly creates
                // multi-cursors instead of an unintended 1-character box selection.
                if head.row != prev.anchor.row
                    && self
                        .rect_drag_anchor_x
                        .is_some_and(|ax| (pos.x - ax).abs() < rect_char_width * 0.60)
                {
                    head.col = prev.anchor.col;
                }
                let sel = RectSelection::new(prev.anchor, head);
                if sel != prev {
                    self.rect_selection = Some(sel);
                    let new_cursor = grid_to_char_index(text, Some(galley), head);
                    self.cursor_char = new_cursor;
                    self.pending_cursor = Some((new_cursor, new_cursor));
                    self.caret_blink_time = now;
                    ui.ctx().request_repaint();
                }
            }
            if primary_down {
                self.selection_range = None;
                self.pending_focus = true;
            } else {
                self.rect_drag_active = false;
                self.rect_drag_anchor_x = None;
                rect_drag_just_ended = true;
                self.pending_focus = true;
                self.caret_blink_time = now;
                if let Some(sel) = self.rect_selection {
                    if !sel.is_meaningful() {
                        self.rect_selection = None;
                    } else if sel.is_zero_width() {
                        // Straight downward/upward Alt+drag -> genuine multi-cursors blinking
                        // together across all touched rows (full multi-cursor typing, navigation,
                        // Enter, Tab, Backspace, Delete, and atomic undo).
                        let spans = resolve_row_spans(text, cached_galley.as_deref());
                        let (row_char_spans, primary_idx) =
                            rect_to_row_char_spans(text, &spans, sel);
                        let multi_spans: Vec<SelectionSpan> = row_char_spans
                            .into_iter()
                            .map(|(_, h)| SelectionSpan::caret(h.min(max_chars)))
                            .collect();
                        let ms = MultiSelection::from_spans(multi_spans, primary_idx, max_chars);
                        let head = ms.primary().head;
                        self.rect_selection = None;
                        self.selection_range = None;
                        self.cursor_char = head;
                        self.pending_cursor = Some((head, head));
                        if ms.is_multi() {
                            self.multi_selection = Some(ms);
                        }
                    }
                }
                ui.ctx().request_repaint();
            }
        } else if primary_pressed && pointer_on_editor_layer && !alt_only_for_drag {
            self.rect_selection = None;
        }

        // 2c. Keyboard & clipboard editing while a rectangular selection is active.
        if let Some(mut active_rect) = self.rect_selection
            && !self.rect_drag_active
            && !rect_drag_just_ended
            && ui.memory(|m| m.has_focus(editor_id))
        {
            enum RectInputAction {
                Copy,
                Cut,
                Paste(String),
                Insert(String),
                Enter,
                Backspace,
                Delete,
                Escape,
                CancelPassthrough,
            }

            let mut actions: Vec<RectInputAction> = Vec::new();
            let rect_has_area = !active_rect.is_zero_width();
            ui.ctx().input_mut(|input| {
                input.events.retain(|event| match event {
                    Event::Copy => {
                        actions.push(RectInputAction::Copy);
                        false
                    }
                    Event::Cut => {
                        actions.push(RectInputAction::Cut);
                        false
                    }
                    Event::Paste(pasted) => {
                        actions.push(RectInputAction::Paste(pasted.clone()));
                        false
                    }
                    Event::Text(inserted)
                        if !inserted.is_empty()
                            && !inserted.chars().all(|c| c == '\n' || c == '\r') =>
                    {
                        actions.push(RectInputAction::Insert(inserted.clone()));
                        false
                    }
                    Event::Ime(egui::ImeEvent::Commit(committed))
                        if !committed.is_empty()
                            && !committed.chars().all(|c| c == '\n' || c == '\r') =>
                    {
                        actions.push(RectInputAction::Insert(committed.clone()));
                        false
                    }
                    Event::Key {
                        key: Key::Enter,
                        pressed: true,
                        modifiers,
                        ..
                    } if !modifiers.ctrl && !modifiers.command && !modifiers.alt => {
                        actions.push(RectInputAction::Enter);
                        false
                    }
                    Event::Key {
                        key: Key::Tab,
                        pressed: true,
                        modifiers,
                        ..
                    } => {
                        if modifiers.is_none() {
                            actions.push(RectInputAction::Insert(
                                code_edit::detect_indent(text, file_type).unit(),
                            ));
                        }
                        // Consume all Tab presses while rect_selection is active so TextEdit
                        // never inserts a single-cursor literal `\t` on the head row.
                        false
                    }
                    Event::Key {
                        key: Key::Backspace,
                        pressed: true,
                        modifiers,
                        ..
                    } if !modifiers.alt && (rect_has_area || (!modifiers.ctrl && !modifiers.command)) => {
                        actions.push(RectInputAction::Backspace);
                        false
                    }
                    Event::Key {
                        key: Key::Delete,
                        pressed: true,
                        modifiers,
                        ..
                    } if !modifiers.alt && (rect_has_area || (!modifiers.ctrl && !modifiers.command)) => {
                        actions.push(RectInputAction::Delete);
                        false
                    }
                    Event::Key {
                        key: Key::Escape,
                        pressed: true,
                        ..
                    } => {
                        actions.push(RectInputAction::Escape);
                        false
                    }
                    Event::Key {
                        key:
                            Key::ArrowUp
                            | Key::ArrowDown
                            | Key::ArrowLeft
                            | Key::ArrowRight
                            | Key::Home
                            | Key::End
                            | Key::PageUp
                            | Key::PageDown,
                        pressed: true,
                        ..
                    } => {
                        actions.push(RectInputAction::CancelPassthrough);
                        true
                    }
                    Event::Key {
                        key: Key::A,
                        pressed: true,
                        modifiers,
                        ..
                    } if modifiers.command => {
                        actions.push(RectInputAction::CancelPassthrough);
                        true
                    }
                    _ => true,
                });
            });

            let mut keep_rect = true;
            let mut rect_mutated = false;

            for action in actions {
                if !keep_rect {
                    break;
                }
                let active_galley = if rect_mutated {
                    None
                } else {
                    cached_galley.as_deref()
                };
                match action {
                    RectInputAction::Copy => {
                        if !active_rect.is_zero_width() {
                            let spans = resolve_row_spans(text, active_galley);
                            ui.ctx().copy_text(extract_rect_text(text, &spans, active_rect));
                        }
                    }
                    RectInputAction::Cut => {
                        if !active_rect.is_zero_width() {
                            let spans = resolve_row_spans(text, active_galley);
                            ui.ctx().copy_text(extract_rect_text(text, &spans, active_rect));
                            let before_cursor = self.current_cursor_pair(text);
                            let (patches, new_sel, new_cursor) =
                                replace_rect_text(text, &spans, active_rect, "", false);
                            active_rect = new_sel;
                            keep_rect = new_sel.is_meaningful();
                            self.cursor_char = new_cursor;
                            self.pending_cursor = Some((new_cursor, new_cursor));
                            self.caret_blink_time = now;
                            if !patches.is_empty() {
                                self.undo_stack.push_patches(
                                    patches,
                                    before_cursor,
                                    (new_cursor, new_cursor),
                                    EditKind::Discrete,
                                    now,
                                );
                                rect_mutated = true;
                            }
                        }
                    }
                    RectInputAction::Paste(pasted) => {
                        let spans = resolve_row_spans(text, active_galley);
                        let before_cursor = self.current_cursor_pair(text);
                        let (patches, new_sel, new_cursor) =
                            replace_rect_text(text, &spans, active_rect, &pasted, true);
                        active_rect = new_sel;
                        keep_rect = new_sel.is_meaningful();
                        self.cursor_char = new_cursor;
                        self.pending_cursor = Some((new_cursor, new_cursor));
                        self.caret_blink_time = now;
                        if !patches.is_empty() {
                            self.undo_stack.push_patches(
                                patches,
                                before_cursor,
                                (new_cursor, new_cursor),
                                EditKind::Discrete,
                                now,
                            );
                            rect_mutated = true;
                        }
                    }
                    RectInputAction::Insert(inserted) => {
                        let spans = resolve_row_spans(text, active_galley);
                        let before_cursor = self.current_cursor_pair(text);
                        let (patches, new_sel, new_cursor) =
                            replace_rect_text(text, &spans, active_rect, &inserted, true);
                        active_rect = new_sel;
                        keep_rect = new_sel.is_meaningful();
                        self.cursor_char = new_cursor;
                        self.pending_cursor = Some((new_cursor, new_cursor));
                        self.caret_blink_time = now;
                        if !patches.is_empty() {
                            self.undo_stack.push_patches(
                                patches,
                                before_cursor,
                                (new_cursor, new_cursor),
                                EditKind::Discrete,
                                now,
                            );
                            rect_mutated = true;
                        }
                    }
                    RectInputAction::Enter => {
                        let spans = resolve_row_spans(text, active_galley);
                        let (row_char_spans, primary_idx) =
                            rect_to_row_char_spans(text, &spans, active_rect);
                        let multi_spans: Vec<SelectionSpan> = row_char_spans
                            .into_iter()
                            .map(|(a, h)| SelectionSpan::new(a.min(max_chars), h.min(max_chars)))
                            .collect();
                        let ms = MultiSelection::from_spans(multi_spans, primary_idx, max_chars);
                        let nl = if text.contains("\r\n") { "\r\n" } else { "\n" };
                        let before_cursor = self.current_cursor_pair(text);
                        let (patches, updated) = replace_multi_text(text, &ms, nl);
                        let new_cursor = updated.primary().head;
                        keep_rect = false;
                        self.cursor_char = new_cursor;
                        self.pending_cursor = Some((new_cursor, new_cursor));
                        self.caret_blink_time = now;
                        if updated.is_multi() {
                            self.multi_selection = Some(updated);
                        }
                        if !patches.is_empty() {
                            self.undo_stack.push_patches(
                                patches,
                                before_cursor,
                                (new_cursor, new_cursor),
                                EditKind::Discrete,
                                now,
                            );
                            rect_mutated = true;
                        }
                    }
                    RectInputAction::Backspace => {
                        let spans = resolve_row_spans(text, active_galley);
                        let before_cursor = self.current_cursor_pair(text);
                        let (patches, new_sel, new_cursor) =
                            backspace_rect(text, &spans, active_rect);
                        active_rect = new_sel;
                        keep_rect = new_sel.is_meaningful();
                        self.cursor_char = new_cursor;
                        self.pending_cursor = Some((new_cursor, new_cursor));
                        self.caret_blink_time = now;
                        if !patches.is_empty() {
                            self.undo_stack.push_patches(
                                patches,
                                before_cursor,
                                (new_cursor, new_cursor),
                                EditKind::Discrete,
                                now,
                            );
                            rect_mutated = true;
                        }
                    }
                    RectInputAction::Delete => {
                        let spans = resolve_row_spans(text, active_galley);
                        let before_cursor = self.current_cursor_pair(text);
                        let (patches, new_sel, new_cursor) =
                            delete_forward_rect(text, &spans, active_rect);
                        active_rect = new_sel;
                        keep_rect = new_sel.is_meaningful();
                        self.cursor_char = new_cursor;
                        self.pending_cursor = Some((new_cursor, new_cursor));
                        self.caret_blink_time = now;
                        if !patches.is_empty() {
                            self.undo_stack.push_patches(
                                patches,
                                before_cursor,
                                (new_cursor, new_cursor),
                                EditKind::Discrete,
                                now,
                            );
                            rect_mutated = true;
                        }
                    }
                    RectInputAction::Escape | RectInputAction::CancelPassthrough => {
                        keep_rect = false;
                        ui.ctx().request_repaint();
                    }
                }
            }

            if keep_rect {
                self.rect_selection = Some(active_rect);
                self.selection_range = None;
            } else {
                self.rect_selection = None;
            }

            if rect_mutated {
                changed = true;
                text_hash = hash_str(text);
                (line_count, max_chars) = self.resolve_text_meta(text, text_hash);
                ui.ctx().request_repaint();
            }
        }

        // 2d. Keyboard multi-cursor creation: Ctrl+Alt+Up/Down (add cursor above/below)
        // and Ctrl+D (select word under cursor / add next matching occurrence).
        if self.rect_selection.is_none()
            && !self.rect_drag_active
            && ui.memory(|m| m.has_focus(editor_id))
        {
            enum MultiCreateAction {
                AddAbove,
                AddBelow,
                NextOccurrence,
            }
            let mut create_actions: Vec<MultiCreateAction> = Vec::new();
            ui.ctx().input_mut(|input| {
                input.events.retain(|event| {
                    if let Event::Key {
                        key,
                        pressed: true,
                        modifiers,
                        ..
                    } = event
                    {
                        if (modifiers.ctrl || modifiers.command)
                            && modifiers.alt
                            && !modifiers.shift
                            && matches!(key, Key::ArrowUp | Key::ArrowDown)
                        {
                            create_actions.push(if *key == Key::ArrowDown {
                                MultiCreateAction::AddBelow
                            } else {
                                MultiCreateAction::AddAbove
                            });
                            return false;
                        }
                        if (modifiers.ctrl || modifiers.command)
                            && !modifiers.alt
                            && !modifiers.shift
                            && *key == Key::D
                        {
                            create_actions.push(MultiCreateAction::NextOccurrence);
                            return false;
                        }
                    }
                    true
                });
            });

            for action in create_actions {
                match action {
                    MultiCreateAction::AddAbove | MultiCreateAction::AddBelow => {
                        let down = matches!(action, MultiCreateAction::AddBelow);
                        let ms = add_cursor_vertically(
                            text,
                            cached_galley.as_deref(),
                            self.multi_selection.as_ref(),
                            self.cursor_char,
                            down,
                        );
                        if ms.is_multi() {
                            let head = ms.primary().head;
                            self.multi_selection = Some(ms);
                            self.selection_range = None;
                            self.popup_open = false;
                            self.cursor_char = head;
                            self.pending_cursor = Some((head, head));
                            self.caret_blink_time = now;
                            ui.ctx().request_repaint();
                        }
                    }
                    MultiCreateAction::NextOccurrence => {
                        let live_range = egui::TextEdit::load_state(ui.ctx(), editor_id)
                            .and_then(|s| s.cursor.char_range())
                            .filter(|r| !r.is_empty())
                            .map(|r| {
                                let a = r.secondary.index.0.min(max_chars);
                                let b = r.primary.index.0.min(max_chars);
                                (a.min(b), a.max(b))
                            })
                            .or(self.selection_range);
                        match add_next_occurrence(
                            text,
                            self.multi_selection.as_ref(),
                            self.cursor_char,
                            live_range,
                        ) {
                            NextOccurrenceResult::NoChange => {}
                            NextOccurrenceResult::SingleSelection(a, b) => {
                                self.clear_multi_selection();
                                self.cursor_char = b;
                                self.selection_range = Some((a, b));
                                self.pending_cursor = Some((a, b));
                                self.popup_open = false;
                                ui.ctx().request_repaint();
                            }
                            NextOccurrenceResult::Multi(ms) => {
                                let head = ms.primary().head;
                                self.multi_selection = Some(ms);
                                self.selection_range = None;
                                self.popup_open = false;
                                self.cursor_char = head;
                                self.pending_cursor = Some((head, head));
                                self.caret_blink_time = now;
                                ui.ctx().request_repaint();
                            }
                        }
                    }
                }
            }
        }

        // 2e. Mouse multi-cursor & multi-selection: Ctrl+Click (add/toggle caret),
        // Ctrl+Drag (add disjoint selection), Ctrl+Double-Click (add word selection),
        // and Ctrl+Shift+Click (extend primary span while keeping all other spans).
        if !self.rect_drag_active && !rect_drag_just_ended {
            if !self.multi_drag_active
                && ctrl_only_for_multi
                && primary_pressed
                && pointer_on_editor_layer
                && pointer_in_editor_rect
                && !ctx_menu_open
            {
                if let (Some(pos), Some(galley_pos), Some(galley)) =
                    (pointer_pos, self.last_galley_pos, cached_galley.as_deref())
                {
                    let clicked_char =
                        screen_pos_to_char_index(galley, galley_pos, pos).min(max_chars);
                    let click_now = ui.input(|i| i.time);
                    let is_ctrl_double_click = self.last_ctrl_click.is_some_and(|(prev_t, prev_c)| {
                        prev_c == clicked_char && click_now > prev_t && (click_now - prev_t) <= 0.35
                    });
                    self.last_ctrl_click = if is_ctrl_double_click {
                        None
                    } else {
                        Some((click_now, clicked_char))
                    };
                    self.rect_selection = None;
                    self.popup_open = false;

                    if shift_held && let Some(ms) = self.multi_selection.as_mut() {
                        ms.set_primary_head(clicked_char, max_chars);
                        self.multi_drag_active = true;
                        self.multi_drag_toggle_idx = None;
                        self.multi_drag_word_anchor = None;
                        self.selection_range = None;
                        self.cursor_char = clicked_char;
                        self.pending_cursor = Some((clicked_char, clicked_char));
                        self.pending_focus = true;
                        ui.ctx().request_repaint();
                    } else {
                        let mut ms = if let Some(existing) = self.multi_selection.take() {
                            existing
                        } else {
                            let existing_span = egui::TextEdit::load_state(ui.ctx(), editor_id)
                                .and_then(|s| s.cursor.char_range())
                                .map(|r| {
                                    SelectionSpan::new(
                                        r.secondary.index.0.min(max_chars),
                                        r.primary.index.0.min(max_chars),
                                    )
                                })
                                .unwrap_or_else(|| {
                                    if let Some((a, b)) = self.selection_range {
                                        SelectionSpan::new(a.min(max_chars), b.min(max_chars))
                                    } else {
                                        SelectionSpan::caret(self.cursor_char.min(max_chars))
                                    }
                                });
                            MultiSelection::from_unmerged(vec![existing_span], 0, max_chars)
                        };

                        if is_ctrl_double_click {
                            let (ws, we) = word_bounds_at(text, clicked_char);
                            let word_span = SelectionSpan::new(ws, we);
                            if let Some(caret_idx) = ms.find_caret_at(clicked_char) {
                                ms.set_span_and_make_primary(caret_idx, word_span, max_chars);
                            } else {
                                ms.push_unmerged(word_span, max_chars);
                            }
                            self.multi_drag_toggle_idx = None;
                            self.multi_drag_word_anchor = Some((ws, we));
                        } else if ms.is_multi()
                            && let Some(existing_idx) = ms.find_caret_at(clicked_char)
                        {
                            ms.set_primary_idx(existing_idx);
                            self.multi_drag_toggle_idx = Some(existing_idx);
                            self.multi_drag_word_anchor = None;
                        } else if ms.len() == 1
                            && ms.primary().is_empty()
                            && ms.primary().head == clicked_char
                        {
                            self.multi_drag_toggle_idx = None;
                            self.multi_drag_word_anchor = None;
                        } else {
                            ms.push_unmerged(SelectionSpan::caret(clicked_char), max_chars);
                            self.multi_drag_toggle_idx = None;
                            self.multi_drag_word_anchor = None;
                        }

                        let head = ms.primary().head;
                        self.multi_selection = Some(ms);
                        self.multi_drag_active = true;
                        self.selection_range = None;
                        self.cursor_char = head;
                        self.pending_cursor = Some((head, head));
                        self.pending_focus = true;
                        ui.ctx().request_repaint();
                    }
                }
            } else if self.multi_drag_active {
                if let (Some(pos), Some(galley_pos), Some(galley), Some(ms)) = (
                    ui.ctx().pointer_latest_pos().or(pointer_pos),
                    self.last_galley_pos,
                    cached_galley.as_deref(),
                    self.multi_selection.as_mut(),
                ) {
                    let dragged_char =
                        screen_pos_to_char_index(galley, galley_pos, pos).min(max_chars);
                    if let Some((wa0, wa1)) = self.multi_drag_word_anchor {
                        let (wb0, wb1) = word_bounds_at(text, dragged_char);
                        let new_span = if wb0 < wa0 {
                            SelectionSpan::new(wa1, wb0)
                        } else {
                            SelectionSpan::new(wa0, wb1.max(wa1))
                        };
                        if new_span != ms.primary() {
                            ms.set_primary_span(new_span, max_chars);
                            self.cursor_char = new_span.head;
                            self.pending_cursor = Some((new_span.head, new_span.head));
                            ui.ctx().request_repaint();
                        }
                    } else if dragged_char != ms.primary().head {
                        // Dragging away from a pending toggle-remove caret converts it into a
                        // selection instead of removing it.
                        self.multi_drag_toggle_idx = None;
                        ms.set_primary_head(dragged_char, max_chars);
                        self.cursor_char = dragged_char;
                        self.pending_cursor = Some((dragged_char, dragged_char));
                        ui.ctx().request_repaint();
                    }
                }

                if primary_down {
                    self.selection_range = None;
                    self.pending_focus = true;
                } else {
                    self.multi_drag_active = false;
                    self.multi_drag_word_anchor = None;
                    multi_drag_just_ended = true;
                    self.pending_focus = true;
                    self.caret_blink_time = now;
                    if let Some(mut ms) = self.multi_selection.take() {
                        if let Some(toggle_idx) = self.multi_drag_toggle_idx.take() {
                            ms.remove_at(toggle_idx);
                        }
                        ms.normalize(max_chars);
                        if ms.is_multi() {
                            let head = ms.primary().head;
                            self.cursor_char = head;
                            self.selection_range = None;
                            self.pending_cursor = Some((head, head));
                            self.multi_selection = Some(ms);
                        } else {
                            let only = ms.primary();
                            self.cursor_char = only.head;
                            self.selection_range = (!only.is_empty())
                                .then_some((only.min(), only.max()));
                            self.pending_cursor = Some((only.anchor, only.head));
                        }
                    }
                    ui.ctx().request_repaint();
                }
            } else if primary_pressed
                && pointer_on_editor_layer
                && !ctrl_only_for_multi
                && !alt_only_for_drag
                && let Some(ms) = self.multi_selection.take()
            {
                if shift_held {
                    let p = ms.primary();
                    self.pending_cursor = Some((p.anchor, p.head));
                }
                self.clear_multi_selection();
            }
        }

        // 2f. Keyboard navigation, editing & clipboard while multi-selection is active.
        if let Some(mut active_multi) = self.multi_selection.clone()
            && !self.multi_drag_active
            && !rect_drag_just_ended
            && !multi_drag_just_ended
            && ui.memory(|m| m.has_focus(editor_id))
        {
            enum MultiInputAction {
                Copy,
                Cut,
                Paste(String),
                Insert(String),
                Backspace { word: bool },
                Delete { word: bool },
                Move { key: Key, shift: bool, word: bool },
                Escape,
                CancelPassthrough,
            }

            let mut actions: Vec<MultiInputAction> = Vec::new();
            ui.ctx().input_mut(|input| {
                input.events.retain(|event| match event {
                    Event::Copy => {
                        actions.push(MultiInputAction::Copy);
                        false
                    }
                    Event::Cut => {
                        actions.push(MultiInputAction::Cut);
                        false
                    }
                    Event::Paste(pasted) => {
                        actions.push(MultiInputAction::Paste(pasted.clone()));
                        false
                    }
                    Event::Text(inserted)
                        if !inserted.is_empty()
                            && !inserted.chars().all(|c| c == '\n' || c == '\r') =>
                    {
                        actions.push(MultiInputAction::Insert(inserted.clone()));
                        false
                    }
                    Event::Ime(egui::ImeEvent::Commit(committed))
                        if !committed.is_empty()
                            && !committed.chars().all(|c| c == '\n' || c == '\r') =>
                    {
                        actions.push(MultiInputAction::Insert(committed.clone()));
                        false
                    }
                    Event::Key {
                        key: Key::Enter,
                        pressed: true,
                        modifiers,
                        ..
                    } if !modifiers.ctrl && !modifiers.command && !modifiers.alt => {
                        let nl = if text.contains("\r\n") { "\r\n" } else { "\n" };
                        actions.push(MultiInputAction::Insert(nl.to_owned()));
                        false
                    }
                    Event::Key {
                        key: Key::Tab,
                        pressed: true,
                        modifiers,
                        ..
                    } => {
                        if modifiers.is_none() {
                            actions.push(MultiInputAction::Insert("\t".to_owned()));
                        }
                        // Consume all Tab presses while multi_selection is active so TextEdit
                        // never inserts a single-cursor literal `\t` on only the primary cursor.
                        false
                    }
                    Event::Key {
                        key: Key::Backspace,
                        pressed: true,
                        modifiers,
                        ..
                    } if !modifiers.alt => {
                        actions.push(MultiInputAction::Backspace {
                            word: modifiers.ctrl || modifiers.command,
                        });
                        false
                    }
                    Event::Key {
                        key: Key::Delete,
                        pressed: true,
                        modifiers,
                        ..
                    } if !modifiers.alt => {
                        actions.push(MultiInputAction::Delete {
                            word: modifiers.ctrl || modifiers.command,
                        });
                        false
                    }
                    Event::Key {
                        key:
                            key @ (Key::ArrowLeft
                            | Key::ArrowRight
                            | Key::ArrowUp
                            | Key::ArrowDown
                            | Key::Home
                            | Key::End),
                        pressed: true,
                        modifiers,
                        ..
                    } if !modifiers.alt => {
                        actions.push(MultiInputAction::Move {
                            key: *key,
                            shift: modifiers.shift,
                            word: modifiers.ctrl || modifiers.command,
                        });
                        false
                    }
                    Event::Key {
                        key: Key::Escape,
                        pressed: true,
                        ..
                    } => {
                        actions.push(MultiInputAction::Escape);
                        false
                    }
                    Event::Key {
                        key: Key::PageUp | Key::PageDown,
                        pressed: true,
                        ..
                    } => {
                        actions.push(MultiInputAction::CancelPassthrough);
                        true
                    }
                    Event::Key {
                        key: Key::A,
                        pressed: true,
                        modifiers,
                        ..
                    } if modifiers.command => {
                        actions.push(MultiInputAction::CancelPassthrough);
                        true
                    }
                    _ => true,
                });
            });

            let now = ui.input(|i| i.time);
            let had_actions = !actions.is_empty();
            let mut keep_multi = true;
            let mut multi_mutated = false;

            for action in actions {
                if !keep_multi {
                    break;
                }
                let active_galley = if multi_mutated {
                    None
                } else {
                    cached_galley.as_deref()
                };
                match action {
                    MultiInputAction::Copy => {
                        if let Some(extracted) = extract_multi_text(text, &active_multi) {
                            ui.ctx().copy_text(extracted);
                        }
                    }
                    MultiInputAction::Cut => {
                        if let Some(extracted) = extract_multi_text(text, &active_multi) {
                            ui.ctx().copy_text(extracted);
                            let before_cursor = self.current_cursor_pair(text);
                            let (patches, updated) = replace_multi_text(text, &active_multi, "");
                            let new_cursor = updated.primary().head;
                            active_multi = updated;
                            keep_multi = active_multi.is_multi();
                            self.cursor_char = new_cursor;
                            self.pending_cursor = Some((new_cursor, new_cursor));
                            if !patches.is_empty() {
                                self.undo_stack.push_patches(
                                    patches,
                                    before_cursor,
                                    (new_cursor, new_cursor),
                                    EditKind::Discrete,
                                    now,
                                );
                                multi_mutated = true;
                            }
                        }
                    }
                    MultiInputAction::Paste(pasted) => {
                        let before_cursor = self.current_cursor_pair(text);
                        let (patches, updated) = paste_multi_text(text, &active_multi, &pasted);
                        let new_cursor = updated.primary().head;
                        active_multi = updated;
                        keep_multi = active_multi.is_multi();
                        self.cursor_char = new_cursor;
                        self.pending_cursor = Some((new_cursor, new_cursor));
                        if !patches.is_empty() {
                            self.undo_stack.push_patches(
                                patches,
                                before_cursor,
                                (new_cursor, new_cursor),
                                EditKind::Discrete,
                                now,
                            );
                            multi_mutated = true;
                        }
                    }
                    MultiInputAction::Insert(inserted) => {
                        let before_cursor = self.current_cursor_pair(text);
                        let (patches, updated) =
                            replace_multi_text(text, &active_multi, &inserted);
                        let new_cursor = updated.primary().head;
                        active_multi = updated;
                        keep_multi = active_multi.is_multi();
                        self.cursor_char = new_cursor;
                        self.pending_cursor = Some((new_cursor, new_cursor));
                        if !patches.is_empty() {
                            self.undo_stack.push_patches(
                                patches,
                                before_cursor,
                                (new_cursor, new_cursor),
                                EditKind::Discrete,
                                now,
                            );
                            multi_mutated = true;
                        }
                    }
                    MultiInputAction::Backspace { word } => {
                        let before_cursor = self.current_cursor_pair(text);
                        let (patches, updated) = backspace_multi(text, &active_multi, word);
                        let new_cursor = updated.primary().head;
                        active_multi = updated;
                        keep_multi = active_multi.is_multi();
                        self.cursor_char = new_cursor;
                        self.pending_cursor = Some((new_cursor, new_cursor));
                        if !patches.is_empty() {
                            self.undo_stack.push_patches(
                                patches,
                                before_cursor,
                                (new_cursor, new_cursor),
                                EditKind::Discrete,
                                now,
                            );
                            multi_mutated = true;
                        }
                    }
                    MultiInputAction::Delete { word } => {
                        let before_cursor = self.current_cursor_pair(text);
                        let (patches, updated) = delete_forward_multi(text, &active_multi, word);
                        let new_cursor = updated.primary().head;
                        active_multi = updated;
                        keep_multi = active_multi.is_multi();
                        self.cursor_char = new_cursor;
                        self.pending_cursor = Some((new_cursor, new_cursor));
                        if !patches.is_empty() {
                            self.undo_stack.push_patches(
                                patches,
                                before_cursor,
                                (new_cursor, new_cursor),
                                EditKind::Discrete,
                                now,
                            );
                            multi_mutated = true;
                        }
                    }
                    MultiInputAction::Move { key, shift, word } => {
                        let updated = move_multi_selection(
                            text,
                            active_galley,
                            &active_multi,
                            key,
                            shift,
                            word,
                        );
                        active_multi = updated;
                        keep_multi = active_multi.is_multi();
                        let p = active_multi.primary();
                        self.cursor_char = p.head;
                        if keep_multi {
                            self.pending_cursor = Some((p.head, p.head));
                        } else {
                            self.pending_cursor = Some((p.anchor, p.head));
                            self.selection_range =
                                (!p.is_empty()).then_some((p.min(), p.max()));
                        }
                        ui.ctx().request_repaint();
                    }
                    MultiInputAction::Escape => {
                        let head = active_multi.primary().head;
                        self.cursor_char = head;
                        self.selection_range = None;
                        self.pending_cursor = Some((head, head));
                        keep_multi = false;
                        ui.ctx().request_repaint();
                    }
                    MultiInputAction::CancelPassthrough => {
                        keep_multi = false;
                        ui.ctx().request_repaint();
                    }
                }
            }

            if keep_multi {
                if had_actions {
                    self.caret_blink_time = now;
                }
                self.multi_selection = Some(active_multi);
                self.selection_range = None;
            } else {
                self.clear_multi_selection();
            }

            if multi_mutated {
                changed = true;
                text_hash = hash_str(text);
                (line_count, max_chars) = self.resolve_text_meta(text, text_hash);
                ui.ctx().request_repaint();
            }
        }

        // Apply any pending cursor / focus before TextEdit::show loads its state.
        let editor_event_filter = EventFilter {
            horizontal_arrows: true,
            vertical_arrows: true,
            tab: true,
            escape: (self.popup_open && file_type == FileType::Markdown)
                || self.rect_selection.is_some()
                || self.multi_selection.is_some(),
        };
        if let Some((start_char, end_char)) = self.pending_cursor.take() {
            let start_c = CCursor::new(start_char.min(max_chars));
            let end_c = CCursor::new(end_char.min(max_chars));
            let mut te_state = egui::TextEdit::load_state(ui.ctx(), editor_id).unwrap_or_default();
            te_state
                .cursor
                .set_char_range(Some(CCursorRange::two(start_c, end_c)));
            te_state.store(ui.ctx(), editor_id);
        }
        if (self.pending_focus && !defer_focus)
            || self.context_menu_open
            || self.rect_drag_active
            || rect_drag_just_ended
            || self.multi_drag_active
            || multi_drag_just_ended
        {
            self.pending_focus = false;
            ui.memory_mut(|mem| {
                if !mem.has_focus(editor_id) {
                    mem.request_focus(editor_id);
                }
            });
        }
        // Always keep the focus-lock filter up to date while focused, even on frames where
        // TextEdit is temporarily non-interactive (during/ending Alt+drag or Ctrl+drag), so
        // Tab / Shift+Tab / Escape are never stolen by egui focus navigation on the next frame.
        if ui.memory(|mem| mem.has_focus(editor_id)) {
            ui.memory_mut(|mem| mem.set_focus_lock_filter(editor_id, editor_event_filter));
        }

        // Preserve any active text selection across right-clicks: egui 0.37's TextCursorState
        // uses `pointer.any_pressed()`, which otherwise collapses selection on secondary click.
        let secondary_only_input = ui.input(|i| {
            (i.pointer.secondary_pressed()
                || i.pointer.secondary_down()
                || i.pointer.secondary_released())
                && !i.pointer.primary_pressed()
                && !i.pointer.primary_down()
        });
        let primary_on_editor = primary_pressed && pointer_on_editor_layer;
        let preserved_selection_range: Option<CCursorRange> = if self.rect_selection.is_none()
            && self.multi_selection.is_none()
            && (secondary_only_input || (self.context_menu_open && !primary_on_editor))
        {
            egui::TextEdit::load_state(ui.ctx(), editor_id)
                .and_then(|s| s.cursor.char_range())
                .filter(|r| !r.is_empty())
                .or_else(|| {
                    self.selection_range
                        .filter(|&(a, b)| a != b)
                        .map(|(a, b)| {
                            CCursorRange::two(
                                CCursor::new(a.min(max_chars)),
                                CCursor::new(b.min(max_chars)),
                            )
                        })
                })
        } else {
            None
        };

        // Avoid surrendering focus from TextEdit when clicking an item in the floating popup,
        // in an open editor context menu, or during/ending an Alt/Ctrl-drag selection.
        let prev_surrender = ui
            .ctx()
            .options(|opts| opts.input_options.surrender_focus_on);
        if pointer_on_popup
            || ctx_menu_open
            || secondary_only_input
            || self.rect_drag_active
            || rect_drag_just_ended
            || self.multi_drag_active
            || multi_drag_just_ended
        {
            ui.ctx().options_mut(|opts| {
                opts.input_options.surrender_focus_on = SurrenderFocusOn::Never;
            });
        }

        let editor_bg = palette.editor.bg.to_color32();
        let avail_rect = ui.available_rect_before_wrap();
        ui.painter().rect_filled(avail_rect, CornerRadius::ZERO, editor_bg);

        let no_wrap = self.no_wrap;
        let mut scroll_area = if no_wrap { ScrollArea::both() } else { ScrollArea::vertical() }
            .id_salt(("mymd_editor_scroll", self.tab_id))
            .wheel_scroll_multiplier(vec2(1.0, 1.6))
            .auto_shrink([false, false]);
        if let Some(y) = self.pending_scroll_y.take() {
            scroll_area = scroll_area.vertical_scroll_offset(y);
        }

        let digits = ((line_count as f64).log10().floor() as usize + 1).max(3);
        let gutter_width = if show_line_numbers {
            (digits as f32) * (rect_char_width * 0.88).max(base_font_size * 0.62) + 22.0
        } else {
            0.0
        };

        let zoom_percent = zoom.percent();
        let active_line_for_gutter = self.resolve_line_col(text, text_hash, self.cursor_char).0;
        let cursor_char_snapshot = self.cursor_char;
        let rect_drag_active = self.rect_drag_active;
        let rect_selection_snapshot = self.rect_selection;
        let multi_drag_active = self.multi_drag_active;
        let multi_selection_snapshot = self.multi_selection.clone();
        let caret_blink_time_snapshot = self.caret_blink_time;
        let suppress_builtin_cursor =
            rect_selection_snapshot.is_some() || multi_selection_snapshot.is_some();
        let te_interactive =
            !(rect_drag_active || rect_drag_just_ended || multi_drag_active || multi_drag_just_ended);
        let initial_text_len = text.len();
        let initial_text_hash = text_hash;
        let before_edit_cursor = self.current_cursor_pair(text);
        let cached_job_slot = &mut self.cached_layout_job;
        let incremental_highlighter = &mut self.highlighter;
        let bracket_cache_slot = &mut self.bracket_cache;
        let diff_baseline = &self.diff_baseline;
        let diff_baseline_gen = self.diff_baseline_gen;
        let cached_line_diff_slot = &mut self.cached_line_diff;
        let mut did_scroll_jump = false;
        let pending_scroll_to_cursor = std::mem::take(&mut self.pending_scroll_to_cursor);
        let jump_flash_alpha = self.jump_flash.and_then(|(line, started)| {
            let elapsed = started.elapsed().as_secs_f32();
            const FLASH_SECS: f32 = 1.4;
            if elapsed < FLASH_SECS {
                Some((line, (1.0 - elapsed / FLASH_SECS).clamp(0.0, 1.0)))
            } else {
                None
            }
        });
        if jump_flash_alpha.is_some() {
            ui.ctx().request_repaint();
        } else {
            self.jump_flash = None;
        }

        let mut computed_jump_scroll_y: Option<f32> = None;
        let mut find = std::mem::take(&mut self.find);
        let reveal_caret = std::mem::take(&mut self.code_input.reveal_caret);
        let mut recorded_interactive_patches: Vec<TextPatch> = Vec::new();

        let scroll_output = scroll_area.show(ui, |ui| {
            let content_top = ui.cursor().top();
            let min_viewport_h = ui.available_height().max(120.0);
            let mut te_output_opt = None;
            let mut gutter_x_range: Option<(f32, f32)> = None;
            let active_line_bg_shape_idx = ui.painter().add(egui::Shape::Noop);
            let diff_bg_shape_idx = ui.painter().add(egui::Shape::Noop);
            let find_bg_shape_idx = ui.painter().add(egui::Shape::Noop);
            let bracket_bg_shape_idx = ui.painter().add(egui::Shape::Noop);
            let rect_sel_bg_shape_idx = ui.painter().add(egui::Shape::Noop);
            let multi_sel_bg_shape_idx = ui.painter().add(egui::Shape::Noop);

            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = 0.0;

                if show_line_numbers {
                    let gutter_rect = ui.allocate_space(vec2(gutter_width, 1.0)).1;
                    gutter_x_range = Some((gutter_rect.left(), gutter_rect.right()));
                }

                let editor_width = ui.available_width().max(40.0);
                let mut layouter_calls = 0usize;
                let mut layouter = |ui: &egui::Ui, buf: &dyn egui::TextBuffer, wrap_width: f32| {
                    let wrap_width = if no_wrap { f32::INFINITY } else { wrap_width };
                    let s = buf.as_str();
                    let wrap_width_px = wrap_width.max(0.0).round() as u32;
                    let buf_hash = if layouter_calls == 0 && s.len() == initial_text_len {
                        initial_text_hash
                    } else {
                        hash_str(s)
                    };
                    layouter_calls += 1;
                    let (font_options, atlas_size, atlas_fill) = ui.fonts(|f| {
                        (
                            f.options().clone(),
                            f.font_image_size(),
                            f.font_atlas_fill_ratio(),
                        )
                    });
                    if let Some(cached) = cached_job_slot.as_mut()
                        && cached.matches(
                            s,
                            buf_hash,
                            wrap_width_px,
                            zoom_percent,
                            &palette.id,
                            file_type,
                            csv_delimiter,
                            csv_has_header,
                            editor_font_generation,
                        )
                    {
                        if let Some(cg) = cached.galley.as_ref()
                            && cg.is_valid_for(&font_options, atlas_size, atlas_fill)
                        {
                            return Arc::clone(&cg.galley);
                        }
                        let job = (*cached.job).clone();
                        let galley = ui.fonts_mut(|f| f.layout_job(job));
                        let (new_opts, new_size, new_fill) = ui.fonts(|f| {
                            (
                                f.options().clone(),
                                f.font_image_size(),
                                f.font_atlas_fill_ratio(),
                            )
                        });
                        cached.galley = Some(CachedEditorGalley {
                            font_options: new_opts,
                            atlas_size: new_size,
                            atlas_fill_ratio: new_fill,
                            galley: Arc::clone(&galley),
                        });
                        return galley;
                    }

                    let job = incremental_highlighter.build_layout_job(
                        s,
                        file_type,
                        csv_delimiter,
                        csv_has_header,
                        wrap_width,
                        palette,
                        zoom,
                    );
                    let galley = ui.fonts_mut(|f| f.layout_job(job));
                    let job_arc = Arc::clone(&galley.job);
                    let (new_opts, new_size, new_fill) = ui.fonts(|f| {
                        (
                            f.options().clone(),
                            f.font_image_size(),
                            f.font_atlas_fill_ratio(),
                        )
                    });
                    *cached_job_slot = Some(CachedEditorLayoutJob {
                        text_len: s.len(),
                        text_hash: buf_hash,
                        wrap_width_px,
                        zoom_percent,
                        theme_id: palette.id.clone(),
                        file_type,
                        csv_delimiter,
                        csv_has_header,
                        font_generation: editor_font_generation,
                        job: job_arc,
                        galley: Some(CachedEditorGalley {
                            font_options: new_opts,
                            atlas_size: new_size,
                            atlas_fill_ratio: new_fill,
                            galley: Arc::clone(&galley),
                        }),
                    });
                    galley
                };

                let mut diff_buf = DiffBuffer::new(text);
                let saved_cursor_stroke = ui.visuals().text_cursor.stroke;
                if suppress_builtin_cursor {
                    ui.visuals_mut().text_cursor.stroke = egui::Stroke::NONE;
                }
                let te_output = egui::TextEdit::multiline(&mut diff_buf)
                    .id(editor_id)
                    .font(FontId::new(base_font_size, editor_font_family.clone()))
                    .interactive(te_interactive)
                    .desired_width(f32::INFINITY)
                    .min_size(vec2(editor_width, min_viewport_h))
                    .frame(egui::Frame::NONE)
                    .margin(egui::Margin::symmetric(8, 6))
                    .lock_focus(true)
                    .event_filter(editor_event_filter)
                    .layouter(&mut layouter)
                    .show(ui);
                if suppress_builtin_cursor {
                    ui.visuals_mut().text_cursor.stroke = saved_cursor_stroke;
                }
                // `TextEdit::interactive(false)` uses `Sense::hover()`, which makes egui skip
                // registering `editor_id` in `used_ids` and call `Memory::ignore_focus(editor_id)`
                // inside `TextEdit::show`, triggering `Focus::end_pass`'s dead-man's-switch on
                // multi-frame drags. Re-register `editor_id` and re-assert focus + lock filter
                // right afterward so Alt+drag / Ctrl+drag never drop focus during or after drag.
                if !te_interactive {
                    ui.ctx()
                        .check_for_id_clash(editor_id, te_output.response.rect, "widget");
                    let layer_id = ui.layer_id();
                    ui.memory_mut(|mem| {
                        mem.interested_in_focus(editor_id, layer_id);
                        mem.request_focus(editor_id);
                        mem.set_focus_lock_filter(editor_id, editor_event_filter);
                    });
                }
                recorded_interactive_patches = diff_buf.into_patches();

                te_output_opt = Some(te_output);
            });

            let te_output = te_output_opt.expect("TextEdit always runs inside horizontal_top");

            if no_wrap {
                // Pin the gutter to the viewport's left edge while the text scrolls sideways
                // under it (the gutter paints an opaque background over the text).
                let clip_left = ui.clip_rect().left();
                gutter_x_range = gutter_x_range.map(|(left, right)| {
                    let shift = (clip_left - left).max(0.0);
                    (left + shift, right + shift)
                });

                // When the caret moves, keep it clear of the pinned gutter: egui's own reveal
                // only keeps it inside the viewport, which includes the strip under the gutter.
                let moved = te_output.cursor_range.map(|r| r.primary.index.0);
                if let Some(caret_char) = moved
                    && (caret_char != cursor_char_snapshot || te_output.response.changed())
                    && te_output.response.has_focus()
                {
                    let caret = te_output
                        .galley
                        .pos_from_cursor(CCursor::new(caret_char))
                        .translate(te_output.galley_pos.to_vec2());
                    const PAD: f32 = 24.0;
                    let target = Rect::from_min_max(
                        pos2(caret.left() - gutter_width - PAD, caret.top()),
                        pos2(caret.right() + PAD, caret.bottom()),
                    );
                    ui.scroll_to_rect_animation(target, None, egui::style::ScrollAnimation::none());
                }
            }

            // Compute exact scroll offset to center the jumped cursor target inside the ScrollArea.
            if pending_scroll_to_cursor {
                let caret_local = te_output
                    .galley
                    .pos_from_cursor(CCursor::new(cursor_char_snapshot.min(max_chars)));
                let caret_content_y = (te_output.galley_pos.y - content_top) + caret_local.center().y;
                computed_jump_scroll_y = Some((caret_content_y - min_viewport_h * 0.4).max(0.0));
                ui.ctx().request_repaint();
                did_scroll_jump = true;
            }

            if reveal_caret {
                code_edit::reveal_caret(ui, &te_output, cursor_char_snapshot.min(max_chars));
            }

            // Bring the current find hit into view, only when it is off screen.
            if std::mem::take(&mut find.pending_scroll)
                && let Some(hit) = find.current_match()
            {
                let caret = te_output
                    .galley
                    .pos_from_cursor(CCursor::new(hit.c0.min(max_chars)))
                    .translate(te_output.galley_pos.to_vec2());
                let clip = ui.clip_rect();
                if caret.top() < clip.top() || caret.bottom() > clip.bottom() {
                    let content_y = caret.center().y - content_top;
                    computed_jump_scroll_y = Some((content_y - min_viewport_h * 0.4).max(0.0));
                    ui.ctx().request_repaint();
                }
            }

            // Resolve cached per-line visual diff against last-saved baseline using post-edit text.
            let line_diff_ref: Option<&LineDiffMap> = if let Some(base_gen) = diff_baseline_gen {
                let post_hash = if recorded_interactive_patches.is_empty() {
                    text_hash
                } else {
                    hash_str(text)
                };
                let cache_valid = cached_line_diff_slot.as_ref().is_some_and(|c| {
                    c.baseline_gen == base_gen && c.text_len == text.len() && c.text_hash == post_hash
                });
                if !cache_valid {
                    let map = compute_line_diff(diff_baseline, text);
                    *cached_line_diff_slot = Some(CachedLineDiff {
                        baseline_gen: base_gen,
                        text_hash: post_hash,
                        text_len: text.len(),
                        map,
                    });
                }
                cached_line_diff_slot
                    .as_ref()
                    .map(|c| &c.map)
                    .filter(|m| !m.is_empty())
            } else {
                None
            };

            paint_active_line_background(
                ui,
                active_line_bg_shape_idx,
                &te_output,
                active_line_for_gutter,
                palette,
            );

            if let Some(line_diff) = line_diff_ref {
                paint_diff_background_tints(ui, diff_bg_shape_idx, &te_output, line_diff, palette);
            }

            if find.open {
                let post_hash = if recorded_interactive_patches.is_empty() {
                    text_hash
                } else {
                    hash_str(text)
                };
                find.refresh(text, post_hash);
                find::paint_find_hits(
                    ui,
                    find_bg_shape_idx,
                    &te_output,
                    &find,
                    palette,
                );
            }

            // Bracket pair and block around a plain (single) caret.
            let plain_caret = te_output
                .cursor_range
                .filter(|_| rect_selection_snapshot.is_none() && multi_selection_snapshot.is_none())
                .map(|r| r.primary.index.0);
            let bracket_geometry = bracket_cache_slot
                .update(&te_output.galley, text, plain_caret, incremental_highlighter)
                .cloned();
            if let Some(geometry) = &bracket_geometry {
                brackets::paint_behind_text(ui, bracket_bg_shape_idx, &te_output, geometry, palette);
            }

            let active_caret_stroke = ui.visuals().text_cursor.stroke;
            let editor_has_focus = ui.memory(|m| m.has_focus(editor_id));
            if let Some(rect_sel) = rect_selection_snapshot {
                let carets_active =
                    editor_has_focus || rect_drag_active || rect_drag_just_ended || ctx_menu_open;
                let show_carets = carets_active
                    && multi_caret_blink_visible(
                        ui,
                        now - caret_blink_time_snapshot,
                        rect_drag_active || ctx_menu_open,
                    );
                paint_rect_selection(
                    ui,
                    rect_sel_bg_shape_idx,
                    &te_output.galley,
                    te_output.galley_pos,
                    rect_sel,
                    rect_char_width,
                    palette,
                    show_carets,
                    active_caret_stroke,
                    rect_drag_active && rect_sel.is_zero_width(),
                );
            }

            if let Some(multi_sel) = multi_selection_snapshot.as_ref() {
                let carets_active = editor_has_focus
                    || multi_drag_active
                    || multi_drag_just_ended
                    || rect_drag_just_ended
                    || ctx_menu_open;
                let show_carets = carets_active
                    && multi_caret_blink_visible(
                        ui,
                        now - caret_blink_time_snapshot,
                        multi_drag_active || ctx_menu_open,
                    );
                paint_multi_selection(
                    ui,
                    multi_sel_bg_shape_idx,
                    &te_output.galley,
                    te_output.galley_pos,
                    multi_sel,
                    palette,
                    show_carets,
                    active_caret_stroke,
                );
            }

            // Draw subtle jump-to-source flash highlight over the target line.
            if let Some((flash_line, alpha)) = jump_flash_alpha {
                draw_jump_line_flash(ui, &te_output, flash_line, alpha, palette);
            }

            if let Some((gutter_left, gutter_right)) = gutter_x_range {
                let editor_rect = te_output.response.rect;
                let gutter_rect = Rect::from_min_max(
                    pos2(gutter_left, editor_rect.top()),
                    pos2(gutter_right, editor_rect.bottom().max(editor_rect.top() + min_viewport_h)),
                );
                draw_line_number_gutter(
                    ui,
                    gutter_rect,
                    &te_output,
                    active_line_for_gutter,
                    cursor_char_snapshot,
                    line_diff_ref,
                    palette,
                    base_font_size,
                    &editor_font_family,
                );
            }

            if let Some(line_diff) = line_diff_ref {
                paint_diff_foreground_markers(ui, &te_output, gutter_x_range, line_diff, palette);
            }
            if let Some(geometry) = &bracket_geometry {
                brackets::paint_gutter_bar(ui, &te_output, gutter_x_range, geometry, palette);
            }

            te_output
        });

        self.find = find;

        if let Some(target_y) = computed_jump_scroll_y {
            let max_scroll = (scroll_output.content_size.y - scroll_output.inner_rect.height()).max(0.0);
            self.pending_scroll_y = Some(target_y.clamp(0.0, max_scroll));
            ui.ctx().request_repaint();
        }

        ui.ctx().options_mut(|opts| {
            opts.input_options.surrender_focus_on = prev_surrender;
        });

        let te_output = scroll_output.inner;
        let visible_editor_rect = te_output.response.rect.intersect(scroll_output.inner_rect);
        self.last_editor_rect = Some(if visible_editor_rect.is_positive() {
            visible_editor_rect
        } else {
            te_output.response.rect
        });
        self.last_galley_pos = Some(te_output.galley_pos);

        if self.rect_drag_active
            || (alt_only_for_drag && te_output.response.hovered() && !ctx_menu_open)
        {
            ui.ctx().set_cursor_icon(egui::CursorIcon::Crosshair);
        }

        let te_changed = te_output.response.changed() || !recorded_interactive_patches.is_empty();
        if te_changed {
            changed = true;
            text_hash = hash_str(text);
            (line_count, max_chars) = self.resolve_text_meta(text, text_hash);
            let _ = line_count;
            if !recorded_interactive_patches.is_empty() {
                let after_cursor = te_output
                    .cursor_range
                    .map(|r| {
                        (
                            r.secondary.index.0.min(max_chars),
                            r.primary.index.0.min(max_chars),
                        )
                    })
                    .unwrap_or_else(|| self.current_cursor_pair(text));
                let kind = classify_interactive_patches(&recorded_interactive_patches);
                let now = ui.input(|i| i.time);
                self.undo_stack.push_patches(
                    recorded_interactive_patches,
                    before_edit_cursor,
                    after_cursor,
                    kind,
                    now,
                );
            }
        }

        // Update scroll metrics.
        self.last_scroll_y = scroll_output.state.clamped_offset().y;
        self.last_content_height = scroll_output.content_size.y;
        self.last_viewport_height = scroll_output.inner_rect.height();

        // Update cursor & selection from TextEditOutput, restoring selection if right-click clobbered it.
        let prev_cursor = self.cursor_char;
        if let Some(rect_sel) = self.rect_selection {
            self.cursor_char =
                grid_to_char_index(text, Some(&te_output.galley), rect_sel.head).min(max_chars);
            self.selection_range = None;
            if secondary_only_input || self.context_menu_open {
                ui.memory_mut(|mem| mem.request_focus(editor_id));
            }
        } else if let Some(multi_sel) = self.multi_selection.as_ref() {
            self.cursor_char = multi_sel.primary().head.min(max_chars);
            self.selection_range = None;
            if secondary_only_input || self.context_menu_open {
                ui.memory_mut(|mem| mem.request_focus(editor_id));
            }
        } else if let Some(preserved) = preserved_selection_range {
            let primary = preserved.primary.index.0.min(max_chars);
            let secondary = preserved.secondary.index.0.min(max_chars);
            let restored = CCursorRange::two(CCursor::new(secondary), CCursor::new(primary));
            let mut te_state = egui::TextEdit::load_state(ui.ctx(), editor_id).unwrap_or_default();
            if te_state.cursor.char_range() != Some(restored) {
                te_state.cursor.set_char_range(Some(restored));
                te_state.store(ui.ctx(), editor_id);
                ui.ctx().request_repaint();
            }
            ui.memory_mut(|mem| mem.request_focus(editor_id));
            self.cursor_char = primary;
            self.selection_range = Some((primary.min(secondary), primary.max(secondary)));
        } else if te_output.response.has_focus() {
            if let Some(range) = te_output.cursor_range {
                let primary = range.primary.index.0.min(max_chars);
                let secondary = range.secondary.index.0.min(max_chars);
                self.cursor_char = primary;
                self.selection_range = if primary != secondary {
                    Some((primary.min(secondary), primary.max(secondary)))
                } else {
                    None
                };
            } else if self.cursor_char > max_chars {
                self.cursor_char = max_chars;
            }
        } else if self.cursor_char > max_chars {
            self.cursor_char = max_chars;
            self.selection_range = None;
        }

        // Dismiss IntelliSense popup when right-clicking the editor.
        if te_output.response.secondary_clicked() {
            self.popup_open = false;
        }

        // Editor right-click context menu.
        let mut context_actions = Vec::new();
        let can_undo = self.can_undo(ui.ctx(), text);
        let can_redo = self.can_redo(ui.ctx(), text);
        let has_sel = self.has_selection();
        let has_text = !text.is_empty();
        let structured_mode = self.active_structured_mode;
        let auto_close = self.auto_close;
        te_output.response.context_menu(|ui| {
            render_editor_context_menu(
                ui,
                file_type,
                structured_mode,
                can_undo,
                can_redo,
                has_sel,
                has_text,
                auto_close,
                i18n,
                &mut context_actions,
            );
        });
        self.context_menu_open = te_output.response.context_menu_opened();

        // Reset dismissal if cursor moved away from dismissed position.
        if let Some(dismissed_at) = self.popup_dismissed_at_cursor {
            if self.cursor_char != dismissed_at || te_changed {
                self.popup_dismissed_at_cursor = None;
            }
        }

        let text_len_changed = text.len() != self.last_text_len;
        self.last_text_len = text.len();

        let explicit_trigger = keys.explicit_trigger || std::mem::take(&mut self.pending_explicit_completion);
        let has_focus = te_output.response.has_focus();
        let should_query = is_markdown
            && self.rect_selection.is_none()
            && self.multi_selection.is_none()
            && (explicit_trigger
                || (has_focus
                    && (te_changed
                        || text_len_changed
                        || (self.popup_open && self.cursor_char != prev_cursor))));

        if !is_markdown {
            self.popup_open = false;
            self.cached_completions = None;
        } else if should_query {
            let is_dismissed_here =
                !explicit_trigger && self.popup_dismissed_at_cursor == Some(self.cursor_char);
            if is_dismissed_here {
                self.popup_open = false;
            } else {
                let wiki_notes = Arc::clone(&self.wiki_notes);
                let req = CompletionRequest {
                    text: text.as_str(),
                    cursor_char: self.cursor_char,
                    base_dir,
                    headings,
                    explicit: explicit_trigger,
                    wiki_notes: wiki_notes.as_slice(),
                };
                if let Some(result) = compute_completions(&req) {
                    if result.items.is_empty() {
                        self.popup_open = false;
                        self.cached_completions = None;
                    } else {
                        let trigger_changed = self
                            .cached_completions
                            .as_ref()
                            .is_none_or(|prev| prev.trigger != result.trigger);
                        if trigger_changed || self.selected_idx >= result.items.len() {
                            self.selected_idx = 0;
                        }
                        self.cached_completions = Some(result);
                        self.popup_open = true;
                    }
                } else {
                    self.popup_open = false;
                    self.cached_completions = None;
                }
            }
        } else if !has_focus && !pointer_on_popup {
            self.popup_open = false;
        }

        // Render completion popup anchored at the caret screen rect.
        if self.popup_open {
            if let Some(result) = self.cached_completions.clone() {
                let caret_local = te_output
                    .galley
                    .pos_from_cursor(CCursor::new(self.cursor_char));
                let caret_screen = caret_local.translate(te_output.galley_pos.to_vec2());

                if let Some(clicked_idx) = popup::show_completion_popup(
                    ui.ctx(),
                    popup_id,
                    caret_screen,
                    &result,
                    &mut self.selected_idx,
                    self.scroll_popup_to_selected,
                    palette,
                    i18n,
                ) {
                    if let Some(item) = result.items.get(clicked_idx) {
                        self.accept_completion_item(text, item);
                        text_hash = hash_str(text);
                        let (_, new_max_chars) = self.resolve_text_meta(text, text_hash);
                        max_chars = new_max_chars;
                        let new_cc = CCursor::new(self.cursor_char.min(max_chars));
                        let mut te_state =
                            egui::TextEdit::load_state(ui.ctx(), editor_id).unwrap_or_default();
                        te_state
                            .cursor
                            .set_char_range(Some(CCursorRange::one(new_cc)));
                        te_state.store(ui.ctx(), editor_id);
                        ui.memory_mut(|mem| mem.request_focus(editor_id));
                        ui.ctx().request_repaint();
                        changed = true;
                    }
                }
            }
        }

        self.refresh_find(text, text_hash);
        if self.show_inline_replace(
            ui,
            text,
            &te_output.galley,
            te_output.galley_pos,
            scroll_output.inner_rect,
            !ctx_menu_open,
            palette,
            i18n,
        ) {
            changed = true;
            text_hash = hash_str(text);
            self.resolve_text_meta(text, text_hash);
        }

        let line_col = self.resolve_line_col(text, text_hash, self.cursor_char);
        EditorOutput {
            changed,
            cursor_char: self.cursor_char,
            line_col,
            scroll_offset_y: self.last_scroll_y,
            content_height: self.last_content_height,
            viewport_height: self.last_viewport_height,
            scroll_jumped: did_scroll_jump,
            context_actions,
        }
    }

    fn accept_completion_item(&mut self, text: &mut String, item: &CompletionItem) {
        let before_cursor = self.current_cursor_pair(text);
        let (new_text, new_cursor) = apply_completion(text, item);
        let patch = TextPatch::from_diff(text, &new_text);
        *text = new_text;
        let max_chars = text.chars().count();
        self.cursor_char = new_cursor.min(max_chars);
        self.rect_selection = None;
        self.rect_drag_active = false;
        self.rect_drag_anchor_x = None;
        self.clear_multi_selection();
        self.selection_range = None;
        self.pending_cursor = Some((self.cursor_char, self.cursor_char));
        self.pending_focus = true;
        self.popup_open = false;
        self.cached_completions = None;
        self.popup_dismissed_at_cursor = None;
        self.selected_idx = 0;
        self.last_text_len = text.len();
        if let Some(patch) = patch {
            self.undo_stack.push_patches(
                vec![patch],
                before_cursor,
                (self.cursor_char, self.cursor_char),
                EditKind::Discrete,
                0.0,
            );
        }
    }

    fn active_char_range(&self, text: &str) -> (usize, usize) {
        let char_len = text.chars().count();
        if let Some((a, b)) = self.selection_range {
            let start = a.min(b).min(char_len);
            let end = a.max(b).min(char_len);
            (start, end)
        } else {
            let c = self.cursor_char.min(char_len);
            (c, c)
        }
    }

    pub fn apply_format_action(&mut self, text: &mut String, action: FormatAction) -> bool {
        let before_cursor = self.current_cursor_pair(text);
        let old_text = text.clone();
        let mutated = self.apply_format_action_inner(text, action);
        if mutated && let Some(patch) = TextPatch::from_diff(&old_text, text) {
            let after_cursor = self.current_cursor_pair(text);
            self.undo_stack
                .push_patches(vec![patch], before_cursor, after_cursor, EditKind::Discrete, 0.0);
        }
        mutated
    }

    /// Insert a fenced ```` ```mermaid ```` block containing `template_body` at the active caret
    /// or selection, recording an undo step and placing the caret inside the diagram body.
    pub fn insert_mermaid_block(&mut self, text: &mut String, template_body: &str) -> bool {
        let before_cursor = self.current_cursor_pair(text);
        let old_text = text.clone();
        self.rect_selection = None;
        self.rect_drag_active = false;
        self.rect_drag_anchor_x = None;
        self.clear_multi_selection();
        self.popup_open = false;

        let (start_char, end_char) = self.active_char_range(text);
        let start_byte = char_to_byte(text, start_char);
        let end_byte = char_to_byte(text, end_char);
        let (snippet, caret_offset_chars) =
            build_fenced_mermaid_insertion(text, start_byte, end_byte, template_body);

        text.replace_range(start_byte..end_byte, &snippet);
        let caret = start_char + caret_offset_chars;
        self.cursor_char = caret;
        self.selection_range = None;
        self.pending_cursor = Some((caret, caret));
        self.pending_focus = true;
        self.pending_scroll_to_cursor = true;

        if let Some(patch) = TextPatch::from_diff(&old_text, text) {
            let after_cursor = self.current_cursor_pair(text);
            self.undo_stack.push_patches(
                vec![patch],
                before_cursor,
                after_cursor,
                EditKind::Discrete,
                0.0,
            );
        }
        true
    }

    fn apply_format_action_inner(&mut self, text: &mut String, action: FormatAction) -> bool {
        self.rect_selection = None;
        self.rect_drag_active = false;
        self.rect_drag_anchor_x = None;
        self.clear_multi_selection();
        let (start_char, end_char) = self.active_char_range(text);
        let start_byte = char_to_byte(text, start_char);
        let end_byte = char_to_byte(text, end_char);
        let has_selection = start_char < end_char;

        match action {
            FormatAction::Bold
            | FormatAction::Italic
            | FormatAction::Strikethrough
            | FormatAction::InlineCode => {
                let (prefix, suffix, placeholder) = match action {
                    FormatAction::Bold => ("**", "**", "bold text"),
                    FormatAction::Italic => ("*", "*", "italic text"),
                    FormatAction::Strikethrough => ("~~", "~~", "strikethrough"),
                    FormatAction::InlineCode => ("`", "`", "code"),
                    _ => unreachable!(),
                };
                let prefix_chars = prefix.chars().count();
                if has_selection {
                    let selected = text[start_byte..end_byte].to_owned();
                    let selected_chars = selected.chars().count();
                    let replacement = format!("{prefix}{selected}{suffix}");
                    text.replace_range(start_byte..end_byte, &replacement);
                    let inner_start = start_char + prefix_chars;
                    let inner_end = inner_start + selected_chars;
                    self.cursor_char = inner_end;
                    self.selection_range = Some((inner_start, inner_end));
                    self.pending_cursor = Some((inner_start, inner_end));
                } else {
                    let replacement = format!("{prefix}{placeholder}{suffix}");
                    text.insert_str(start_byte, &replacement);
                    let inner_start = start_char + prefix_chars;
                    let inner_end = inner_start + placeholder.chars().count();
                    self.cursor_char = inner_end;
                    self.selection_range = Some((inner_start, inner_end));
                    self.pending_cursor = Some((inner_start, inner_end));
                }
                self.pending_focus = true;
                true
            }
            FormatAction::Heading(level) => {
                let level = level.clamp(1, 6) as usize;
                let line_start_byte = text[..start_byte].rfind('\n').map_or(0, |idx| idx + 1);
                let line_start_char = byte_to_char(text, line_start_byte);
                let rest = &text[line_start_byte..];
                let existing_hashes = rest.bytes().take_while(|&b| b == b'#').count();
                let new_prefix = format!("{} ", "#".repeat(level));
                let new_prefix_chars = level + 1;

                if existing_hashes > 0
                    && existing_hashes <= 6
                    && rest.as_bytes().get(existing_hashes) == Some(&b' ')
                {
                    let old_prefix_len = existing_hashes + 1;
                    text.replace_range(
                        line_start_byte..line_start_byte + old_prefix_len,
                        &new_prefix,
                    );
                    let delta = new_prefix_chars as isize - old_prefix_len as isize;
                    let new_cursor = ((self.cursor_char as isize) + delta)
                        .max((line_start_char + new_prefix_chars) as isize)
                        as usize;
                    self.cursor_char = new_cursor;
                    self.selection_range = None;
                    self.pending_cursor = Some((new_cursor, new_cursor));
                } else {
                    text.insert_str(line_start_byte, &new_prefix);
                    let new_cursor = if self.cursor_char >= line_start_char {
                        self.cursor_char + new_prefix_chars
                    } else {
                        line_start_char + new_prefix_chars
                    };
                    self.cursor_char = new_cursor;
                    self.selection_range = None;
                    self.pending_cursor = Some((new_cursor, new_cursor));
                }
                self.pending_focus = true;
                true
            }
            FormatAction::Link | FormatAction::Image => {
                let is_image = matches!(action, FormatAction::Image);
                let bang = if is_image { "!" } else { "" };
                let placeholder = if is_image { "alt text" } else { "link text" };
                let bang_chars = bang.chars().count();
                if has_selection {
                    let selected = text[start_byte..end_byte].to_owned();
                    let resolved_dest = normalize_selected_url(&selected).or_else(|| {
                        if is_image {
                            normalize_selected_local_path(&selected)
                        } else {
                            None
                        }
                    });
                    if let Some(dest_url) = resolved_dest {
                        let trimmed = selected.trim();
                        let leading_bytes = selected.len() - selected.trim_start().len();
                        let trailing_bytes = selected.len() - selected.trim_end().len();
                        let leading = &selected[..leading_bytes];
                        let trailing = &selected[selected.len() - trailing_bytes..];
                        let leading_chars = leading.chars().count();
                        let label = if is_image { placeholder } else { trimmed };
                        let label_chars = label.chars().count();
                        let formatted_dest = if dest_url
                            .chars()
                            .any(|c| c.is_whitespace() || matches!(c, '(' | ')'))
                        {
                            format!("<{dest_url}>")
                        } else {
                            dest_url
                        };
                        let replacement =
                            format!("{leading}{bang}[{label}]({formatted_dest}){trailing}");
                        text.replace_range(start_byte..end_byte, &replacement);
                        let inner_start = start_char + leading_chars + bang_chars + 1;
                        let inner_end = inner_start + label_chars;
                        self.cursor_char = inner_end;
                        self.selection_range = Some((inner_start, inner_end));
                        self.pending_cursor = Some((inner_start, inner_end));
                    } else {
                        let selected_chars = selected.chars().count();
                        let replacement = format!("{bang}[{selected}](url)");
                        text.replace_range(start_byte..end_byte, &replacement);
                        let url_start = start_char + bang_chars + 1 + selected_chars + 2;
                        let url_end = url_start + 3;
                        self.cursor_char = url_end;
                        self.selection_range = Some((url_start, url_end));
                        self.pending_cursor = Some((url_start, url_end));
                    }
                } else {
                    let replacement = format!("{bang}[{placeholder}](url)");
                    text.insert_str(start_byte, &replacement);
                    let inner_start = start_char + bang_chars + 1;
                    let inner_end = inner_start + placeholder.chars().count();
                    self.cursor_char = inner_end;
                    self.selection_range = Some((inner_start, inner_end));
                    self.pending_cursor = Some((inner_start, inner_end));
                }
                self.pending_focus = true;
                true
            }
            FormatAction::BulletList
            | FormatAction::NumberedList
            | FormatAction::TaskList
            | FormatAction::Blockquote => {
                self.apply_line_prefix(text, start_byte, end_byte, action);
                self.pending_focus = true;
                true
            }
            FormatAction::CodeBlock => {
                let needs_leading_nl =
                    start_byte > 0 && !text[..start_byte].ends_with('\n');
                let leading = if needs_leading_nl { "\n" } else { "" };
                let leading_chars = leading.chars().count();

                if has_selection {
                    let selected = text[start_byte..end_byte].to_owned();
                    let needs_trailing_nl = !selected.ends_with('\n');
                    let trailing = if needs_trailing_nl { "\n" } else { "" };
                    let replacement = format!("{leading}```\n{selected}{trailing}```\n");
                    text.replace_range(start_byte..end_byte, &replacement);
                    let inner_start = start_char + leading_chars + 4;
                    let inner_end = inner_start + selected.chars().count();
                    self.cursor_char = inner_end;
                    self.selection_range = Some((inner_start, inner_end));
                    self.pending_cursor = Some((inner_start, inner_end));
                } else {
                    let replacement = format!("{leading}```\n\n```\n");
                    text.insert_str(start_byte, &replacement);
                    let inside = start_char + leading_chars + 4;
                    self.cursor_char = inside;
                    self.selection_range = None;
                    self.pending_cursor = Some((inside, inside));
                }
                self.pending_focus = true;
                true
            }
            FormatAction::Table => {
                let needs_leading_nl =
                    start_byte > 0 && !text[..start_byte].ends_with('\n');
                let leading = if needs_leading_nl { "\n" } else { "" };
                let leading_chars = leading.chars().count();
                let snippet = format!(
                    "{leading}| Column 1 | Column 2 |\n| --- | --- |\n| Cell 1 | Cell 2 |\n"
                );
                text.replace_range(start_byte..end_byte, &snippet);
                let col1_start = start_char + leading_chars + 2;
                let col1_end = col1_start + "Column 1".chars().count();
                self.cursor_char = col1_end;
                self.selection_range = Some((col1_start, col1_end));
                self.pending_cursor = Some((col1_start, col1_end));
                self.pending_focus = true;
                true
            }
            FormatAction::HorizontalRule => {
                let needs_leading_nl =
                    start_byte > 0 && !text[..start_byte].ends_with('\n');
                let leading = if needs_leading_nl { "\n" } else { "" };
                let snippet = format!("{leading}---\n");
                let snippet_chars = snippet.chars().count();
                text.replace_range(start_byte..end_byte, &snippet);
                let new_cursor = start_char + snippet_chars;
                self.cursor_char = new_cursor;
                self.selection_range = None;
                self.pending_cursor = Some((new_cursor, new_cursor));
                self.pending_focus = true;
                true
            }
        }
    }

    fn apply_line_prefix(
        &mut self,
        text: &mut String,
        start_byte: usize,
        end_byte: usize,
        action: FormatAction,
    ) {
        let block_start = text[..start_byte].rfind('\n').map_or(0, |idx| idx + 1);
        let effective_end = if end_byte > start_byte && text[..end_byte].ends_with('\n') {
            end_byte - 1
        } else {
            end_byte
        };
        let block_end = text[effective_end..]
            .find('\n')
            .map_or(text.len(), |rel| effective_end + rel);

        let slice = &text[block_start..block_end];
        let lines: Vec<&str> = slice.split('\n').collect();
        let mut rebuilt = String::with_capacity(slice.len() + lines.len() * 6);
        let mut added_total_chars = 0usize;

        for (i, line) in lines.iter().enumerate() {
            if i > 0 {
                rebuilt.push('\n');
            }
            let prefix = match action {
                FormatAction::BulletList => "- ".to_owned(),
                FormatAction::NumberedList => format!("{}. ", i + 1),
                FormatAction::TaskList => "- [ ] ".to_owned(),
                FormatAction::Blockquote => "> ".to_owned(),
                _ => String::new(),
            };
            added_total_chars += prefix.chars().count();
            rebuilt.push_str(&prefix);
            rebuilt.push_str(line);
        }

        let block_start_char = byte_to_char(text, block_start);
        text.replace_range(block_start..block_end, &rebuilt);

        if start_byte == end_byte {
            let new_cursor = byte_to_char(text, start_byte).max(block_start_char) + added_total_chars;
            let clamped = new_cursor.min(text.chars().count());
            self.cursor_char = clamped;
            self.selection_range = None;
            self.pending_cursor = Some((clamped, clamped));
        } else {
            let new_end = block_start_char + rebuilt.chars().count();
            self.cursor_char = new_end;
            self.selection_range = Some((block_start_char, new_end));
            self.pending_cursor = Some((block_start_char, new_end));
        }
    }

    pub fn insert_text_at_cursor(&mut self, text: &mut String, snippet: &str) -> bool {
        self.rect_selection = None;
        self.rect_drag_active = false;
        self.rect_drag_anchor_x = None;
        self.clear_multi_selection();
        let (start_char, end_char) = self.active_char_range(text);
        if snippet.is_empty() && start_char == end_char {
            return false;
        }
        let before_cursor = self.current_cursor_pair(text);
        let start_byte = char_to_byte(text, start_char);
        let end_byte = char_to_byte(text, end_char);
        let deleted = text[start_byte..end_byte].to_owned();
        text.replace_range(start_byte..end_byte, snippet);
        let new_cursor = start_char + snippet.chars().count();
        self.cursor_char = new_cursor;
        self.selection_range = None;
        self.pending_cursor = Some((new_cursor, new_cursor));
        self.pending_focus = true;
        self.undo_stack.push_patches(
            vec![TextPatch::new(start_byte, deleted, snippet.to_owned())],
            before_cursor,
            (new_cursor, new_cursor),
            EditKind::Discrete,
            0.0,
        );
        true
    }

    /// Soft-wrap long lines (`true`) or let them run on with horizontal scrolling (`false`).
    pub fn set_word_wrap(&mut self, wrap: bool) {
        self.no_wrap = !wrap;
    }

    pub fn word_wrap(&self) -> bool {
        !self.no_wrap
    }

    /// Replace the `[[` completion candidates when their revision changes.
    pub fn set_wiki_notes(&mut self, notes: &[crate::knowledge::WikiNote], revision: u64) {
        if revision != self.wiki_notes_revision {
            self.wiki_notes = Arc::new(notes.to_vec());
            self.wiki_notes_revision = revision;
        }
    }

    pub fn jump_to_byte(&mut self, text: &str, byte_offset: usize) {
        let char_idx = byte_to_char(text, byte_offset);
        let (line, _) = cursor_line_col(text, char_idx);
        self.cursor_char = char_idx;
        self.rect_selection = None;
        self.rect_drag_active = false;
        self.rect_drag_anchor_x = None;
        self.clear_multi_selection();
        self.selection_range = None;
        self.pending_cursor = Some((char_idx, char_idx));
        self.pending_focus = true;
        self.pending_scroll_to_cursor = true;
        self.jump_flash = Some((line, Instant::now()));
    }

    pub fn cursor_char(&self) -> usize {
        self.cursor_char
    }

    pub fn set_scroll_y(&mut self, y: f32) {
        self.pending_scroll_y = Some(y.max(0.0));
    }
}

#[allow(clippy::too_many_arguments)]
fn render_editor_context_menu(
    ui: &mut egui::Ui,
    file_type: FileType,
    structured_mode: StructuredViewMode,
    can_undo: bool,
    can_redo: bool,
    has_sel: bool,
    has_text: bool,
    auto_close: bool,
    i18n: &I18n,
    actions: &mut Vec<EditorContextAction>,
) {
    ui.set_min_width(215.0);

    if ui
        .add_enabled(can_undo, Button::new(i18n.t("edit_menu.undo")).shortcut_text("Ctrl+Z"))
        .clicked()
    {
        actions.push(EditorContextAction::Edit(EditAction::Undo));
        ui.close();
    }
    if ui
        .add_enabled(can_redo, Button::new(i18n.t("edit_menu.redo")).shortcut_text("Ctrl+Y"))
        .clicked()
    {
        actions.push(EditorContextAction::Edit(EditAction::Redo));
        ui.close();
    }

    ui.separator();

    if ui
        .add_enabled(has_sel, Button::new(i18n.t("edit_menu.cut")).shortcut_text("Ctrl+X"))
        .clicked()
    {
        actions.push(EditorContextAction::Edit(EditAction::Cut));
        ui.close();
    }
    if ui
        .add_enabled(has_sel, Button::new(i18n.t("edit_menu.copy")).shortcut_text("Ctrl+C"))
        .clicked()
    {
        actions.push(EditorContextAction::Edit(EditAction::Copy));
        ui.close();
    }
    if ui
        .add(Button::new(i18n.t("edit_menu.paste")).shortcut_text("Ctrl+V"))
        .clicked()
    {
        actions.push(EditorContextAction::Edit(EditAction::Paste));
        ui.close();
    }
    if ui
        .add_enabled(has_sel, Button::new(i18n.t("edit_menu.delete")).shortcut_text("Del"))
        .clicked()
    {
        actions.push(EditorContextAction::Edit(EditAction::Delete));
        ui.close();
    }

    ui.separator();

    if ui
        .add_enabled(
            has_text,
            Button::new(i18n.t("edit_menu.select_all")).shortcut_text("Ctrl+A"),
        )
        .clicked()
    {
        actions.push(EditorContextAction::Edit(EditAction::SelectAll));
        ui.close();
    }

    ui.separator();
    for (key, shortcut, act) in [
        ("edit_menu.find", "Ctrl+F", EditAction::Find),
        ("edit_menu.replace", "Ctrl+H", EditAction::Replace),
    ] {
        if ui
            .add(Button::new(i18n.t(key)).shortcut_text(shortcut))
            .clicked()
        {
            actions.push(EditorContextAction::Edit(act));
            ui.close();
        }
    }

    if let Some(act) = code_edit::render_line_menu(ui, file_type, auto_close, i18n) {
        actions.push(EditorContextAction::Edit(act));
    }

    if file_type.supports_preview() {
        ui.separator();
        let label = reveal_in_preview_label(file_type, structured_mode, i18n);
        if ui
            .add(Button::new(label).shortcut_text("Ctrl+Shift+R"))
            .clicked()
        {
            actions.push(EditorContextAction::Edit(EditAction::RevealInPreview));
            ui.close();
        }
    }

    match file_type {
        FileType::Markdown => {
            ui.separator();
            ui.menu_button(i18n.t("edit_menu.format"), |ui| {
                ui.set_min_width(185.0);
                for (key, shortcut, act) in [
                    ("edit_menu.bold", Some("Ctrl+B"), FormatAction::Bold),
                    ("edit_menu.italic", Some("Ctrl+I"), FormatAction::Italic),
                    ("edit_menu.strikethrough", None, FormatAction::Strikethrough),
                    ("edit_menu.inline_code", None, FormatAction::InlineCode),
                    ("edit_menu.heading_1", None, FormatAction::Heading(1)),
                    ("edit_menu.heading_2", None, FormatAction::Heading(2)),
                    ("edit_menu.heading_3", None, FormatAction::Heading(3)),
                    ("edit_menu.blockquote", None, FormatAction::Blockquote),
                    ("edit_menu.code_block", None, FormatAction::CodeBlock),
                ] {
                    let label = i18n.t(key);
                    let btn = if let Some(sc) = shortcut {
                        Button::new(label).shortcut_text(sc)
                    } else {
                        Button::new(label)
                    };
                    if ui.add(btn).clicked() {
                        actions.push(EditorContextAction::Format(act));
                        ui.close();
                    }
                }
            });
            ui.menu_button(i18n.t("edit_menu.insert"), |ui| {
                ui.set_min_width(185.0);
                for (key, shortcut, act) in [
                    ("edit_menu.link", Some("Ctrl+K"), FormatAction::Link),
                    ("edit_menu.image", None, FormatAction::Image),
                    ("edit_menu.bullet_list", None, FormatAction::BulletList),
                    ("edit_menu.numbered_list", None, FormatAction::NumberedList),
                    ("edit_menu.task_list", None, FormatAction::TaskList),
                    ("edit_menu.table", None, FormatAction::Table),
                    ("edit_menu.horizontal_rule", None, FormatAction::HorizontalRule),
                ] {
                    let label = i18n.t(key);
                    let btn = if let Some(sc) = shortcut {
                        Button::new(label).shortcut_text(sc)
                    } else {
                        Button::new(label)
                    };
                    if ui.add(btn).clicked() {
                        actions.push(EditorContextAction::Format(act));
                        ui.close();
                    }
                }
            });
            if ui
                .add(
                    Button::new(i18n.t("edit_menu.trigger_completions"))
                        .shortcut_text("Ctrl+Space"),
                )
                .clicked()
            {
                actions.push(EditorContextAction::Edit(EditAction::TriggerCompletions));
                ui.close();
            }
        }
        FileType::Json | FileType::Xml => {
            ui.separator();
            if ui
                .add(
                    Button::new(i18n.t("edit_menu.format_pretty"))
                        .shortcut_text("Ctrl+Shift+F"),
                )
                .clicked()
            {
                actions.push(EditorContextAction::DataTool(DataToolAction::PrettyPrint));
                ui.close();
            }
            if ui.button(i18n.t("edit_menu.minify")).clicked() {
                actions.push(EditorContextAction::DataTool(DataToolAction::Minify));
                ui.close();
            }
            if ui.button(i18n.t("edit_menu.validate")).clicked() {
                actions.push(EditorContextAction::DataTool(DataToolAction::Validate));
                ui.close();
            }
        }
        FileType::Csv => {
            ui.separator();
            if ui.button(i18n.t("edit_menu.validate_csv")).clicked() {
                actions.push(EditorContextAction::DataTool(DataToolAction::Validate));
                ui.close();
            }
        }
        FileType::Mermaid => {
            ui.separator();
            if ui.button(i18n.t("edit_menu.validate")).clicked() {
                actions.push(EditorContextAction::DataTool(DataToolAction::Validate));
                ui.close();
            }
        }
        FileType::Code(_) | FileType::PlainText => {}
    }
}

fn draw_jump_line_flash(
    ui: &egui::Ui,
    te_output: &egui::text_edit::TextEditOutput,
    target_line: usize,
    alpha: f32,
    palette: &ThemePalette,
) {
    let rows = &te_output.galley.rows;
    if rows.is_empty() {
        return;
    }
    let editor_rect = te_output.response.rect;
    let accent = palette.ui.accent.to_color32();
    let fill = egui::Color32::from_rgba_unmultiplied(
        accent.r(),
        accent.g(),
        accent.b(),
        (58.0 * alpha).round().clamp(0.0, 255.0) as u8,
    );
    let bar_color = egui::Color32::from_rgba_unmultiplied(
        accent.r(),
        accent.g(),
        accent.b(),
        (230.0 * alpha).round().clamp(0.0, 255.0) as u8,
    );

    let mut line_num = 1usize;
    let mut top_y: Option<f32> = None;
    let mut bot_y: Option<f32> = None;

    for row in rows {
        if line_num == target_line {
            let r_top = te_output.galley_pos.y + row.pos.y;
            let r_bot = r_top + row.size.y;
            top_y = Some(top_y.map_or(r_top, |t| t.min(r_top)));
            bot_y = Some(bot_y.map_or(r_bot, |b| b.max(r_bot)));
        } else if line_num > target_line {
            break;
        }
        if row.ends_with_newline {
            line_num += 1;
        }
    }

    if let (Some(y0), Some(y1)) = (top_y, bot_y) {
        let highlight_rect = Rect::from_min_max(
            pos2(editor_rect.left(), y0),
            pos2(editor_rect.right(), y1),
        );
        ui.painter()
            .rect_filled(highlight_rect, CornerRadius::ZERO, fill);
        let bar_rect = Rect::from_min_max(
            pos2(editor_rect.left(), y0),
            pos2(editor_rect.left() + 3.0, y1),
        );
        ui.painter()
            .rect_filled(bar_rect, CornerRadius::ZERO, bar_color);
    }
}

#[derive(Debug, Clone, Copy)]
struct VisibleLogicalLine {
    line_idx: usize,
    top_y: f32,
    bot_y: f32,
}

/// Collect visible logical line vertical spans (merging wrapped visual rows per logical line).
/// Also returns `(total_seen_lines, last_visible_or_final_bot_y, reached_end)`.
fn collect_visible_logical_lines(
    te_output: &egui::text_edit::TextEditOutput,
    clip: Rect,
) -> (Vec<VisibleLogicalLine>, usize, f32, bool) {
    let rows = &te_output.galley.rows;
    let mut result = Vec::new();
    if rows.is_empty() {
        return (result, 0, te_output.galley_pos.y, true);
    }

    let mut line_idx = 0usize;
    let mut cur_top: Option<f32> = None;
    let mut cur_bot = te_output.galley_pos.y;
    let mut reached_end = true;

    for row in rows {
        let r_top = te_output.galley_pos.y + row.pos.y;
        let r_bot = r_top + row.size.y;
        if cur_top.is_none() {
            if r_top > clip.bottom() + 6.0 {
                reached_end = false;
                break;
            }
            cur_top = Some(r_top);
        }
        cur_bot = r_bot;

        if row.ends_with_newline {
            if let Some(t) = cur_top.take()
                && cur_bot >= clip.top() - 6.0
            {
                result.push(VisibleLogicalLine {
                    line_idx,
                    top_y: t,
                    bot_y: cur_bot,
                });
            }
            line_idx += 1;
        }
    }

    if let Some(t) = cur_top {
        if cur_bot >= clip.top() - 6.0 {
            result.push(VisibleLogicalLine {
                line_idx,
                top_y: t,
                bot_y: cur_bot,
            });
        }
        line_idx += 1;
    }

    (result, line_idx, cur_bot, reached_end)
}

/// Paint the active logical line background across the full editor canvas BEHIND `TextEdit` text.
fn paint_active_line_background(
    ui: &egui::Ui,
    bg_shape_idx: egui::layers::ShapeIdx,
    te_output: &egui::text_edit::TextEditOutput,
    active_line_1based: usize,
    palette: &ThemePalette,
) {
    let target_idx = active_line_1based.saturating_sub(1);
    let clip = ui.clip_rect();
    let editor_rect = te_output.response.rect;
    let (visible_lines, _, _, _) = collect_visible_logical_lines(te_output, clip);

    if let Some(line) = visible_lines.into_iter().find(|l| l.line_idx == target_idx) {
        let rect = Rect::from_min_max(
            pos2(editor_rect.left(), line.top_y),
            pos2(editor_rect.right(), line.bot_y),
        );
        ui.painter().set(
            bg_shape_idx,
            egui::Shape::rect_filled(
                rect,
                CornerRadius::ZERO,
                palette.editor.active_line_bg.to_color32(),
            ),
        );
    }
}

/// Paint full-line duo-tone patterned backgrounds BEHIND `TextEdit` text using a pre-reserved `ShapeIdx`.
fn paint_diff_background_tints(
    ui: &egui::Ui,
    bg_shape_idx: egui::layers::ShapeIdx,
    te_output: &egui::text_edit::TextEditOutput,
    line_diff: &LineDiffMap,
    palette: &ThemePalette,
) {
    let clip = ui.clip_rect();
    let editor_rect = te_output.response.rect;
    let anchor = te_output.galley_pos;
    let (visible_lines, _, _, _) = collect_visible_logical_lines(te_output, clip);

    let mut shapes = Vec::new();
    for line in visible_lines {
        let status = line_diff.status_for_line(line.line_idx);
        let rect = Rect::from_min_max(
            pos2(editor_rect.left(), line.top_y),
            pos2(editor_rect.right(), line.bot_y),
        );
        if let Some(shape) = diff_bg_pattern_shape(ui.ctx(), rect, anchor, status, palette) {
            shapes.push(shape);
        }
    }

    if !shapes.is_empty() {
        ui.painter().set(bg_shape_idx, egui::Shape::Vec(shapes));
    }
}

/// Paint crimson deletion ribbons across the editor, plus left-edge patterned bars
/// when the line-number gutter is hidden.
fn paint_diff_foreground_markers(
    ui: &egui::Ui,
    te_output: &egui::text_edit::TextEditOutput,
    gutter_x_range: Option<(f32, f32)>,
    line_diff: &LineDiffMap,
    palette: &ThemePalette,
) {
    let clip = ui.clip_rect();
    let editor_rect = te_output.response.rect;
    let anchor = te_output.galley_pos;
    let painter = ui.painter();
    let (visible_lines, total_seen, last_bot_y, reached_end) =
        collect_visible_logical_lines(te_output, clip);

    // When line numbers are hidden, paint left-edge duo-tone vertical bars along `editor_rect.left()`.
    if gutter_x_range.is_none() {
        for line in &visible_lines {
            let status = line_diff.status_for_line(line.line_idx);
            let bar_rect = Rect::from_min_max(
                pos2(editor_rect.left(), line.top_y),
                pos2(editor_rect.left() + 5.0, line.bot_y),
            );
            paint_diff_bar(painter, bar_rect, anchor, status, palette);
        }
    }

    if line_diff.deleted_boundaries.is_empty() {
        return;
    }

    let tri_anchor_x = gutter_x_range.map_or(editor_rect.left(), |(_, gr)| gr - 7.0);

    let paint_deletion_at = |y: f32| {
        if y < clip.top() - 6.0 || y > clip.bottom() + 6.0 {
            return;
        }
        paint_diff_deletion_ribbon(
            painter,
            editor_rect.left(),
            editor_rect.right(),
            y,
            Some(tri_anchor_x),
            palette,
        );
    };

    if visible_lines.is_empty() {
        if line_diff.has_deletion_at(0) {
            paint_deletion_at(te_output.galley_pos.y);
        }
        return;
    }

    for line in &visible_lines {
        if line_diff.has_deletion_at(line.line_idx) {
            paint_deletion_at(line.top_y);
        }
    }

    if reached_end
        && line_diff
            .deleted_boundaries
            .iter()
            .any(|&b| b >= total_seen)
    {
        paint_deletion_at(last_bot_y);
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_line_number_gutter(
    ui: &egui::Ui,
    gutter_rect: Rect,
    te_output: &egui::text_edit::TextEditOutput,
    active_line: usize,
    _cursor_char: usize,
    line_diff: Option<&LineDiffMap>,
    palette: &ThemePalette,
    base_font_size: f32,
    font_family: &FontFamily,
) {
    let painter = ui.painter();
    painter.rect_filled(gutter_rect, CornerRadius::ZERO, palette.editor.gutter_bg.to_color32());

    let border_x = gutter_rect.right();
    painter.line_segment(
        [pos2(border_x, gutter_rect.top()), pos2(border_x, gutter_rect.bottom())],
        egui::Stroke::new(1.0, palette.ui.border.to_color32()),
    );

    let clip = ui.clip_rect();
    let gutter_font = FontId::new((base_font_size * 0.85).round().max(9.0), font_family.clone());
    let normal_color = palette.editor.gutter_text.to_color32();
    let active_color = palette.editor.text.to_color32();
    let num_right_x = gutter_rect.right() - 10.0;

    let rows = &te_output.galley.rows;
    if rows.is_empty() {
        let y = te_output.galley_pos.y;
        painter.text(
            pos2(num_right_x, y),
            egui::Align2::RIGHT_TOP,
            "1",
            gutter_font,
            active_color,
        );
        return;
    }

    // Paint continuous vertical duo-tone patterned diff bars along the gutter right edge.
    if let Some(diff) = line_diff {
        let anchor = te_output.galley_pos;
        let (visible_lines, _, _, _) = collect_visible_logical_lines(te_output, clip);
        for line in visible_lines {
            let status = diff.status_for_line(line.line_idx);
            let bar_rect = Rect::from_min_max(
                pos2(gutter_rect.right() - 5.5, line.top_y),
                pos2(gutter_rect.right() - 0.5, line.bot_y),
            );
            paint_diff_bar(painter, bar_rect, anchor, status, palette);
        }
    }

    let mut line_num = 1usize;
    let mut is_line_start = true;

    for row in rows {
        if is_line_start {
            let row_top = te_output.galley_pos.y + row.pos.y;
            if row_top > clip.bottom() {
                break;
            }
            let row_bottom = row_top + row.size.y;
            if row_bottom >= clip.top() {
                if line_num == active_line {
                    let active_rect = Rect::from_min_max(
                        pos2(gutter_rect.left(), row_top),
                        pos2(gutter_rect.right() - 4.5, row_bottom),
                    );
                    painter.rect_filled(
                        active_rect,
                        CornerRadius::ZERO,
                        palette.editor.active_line_bg.to_color32(),
                    );
                }
                let color = if line_num == active_line {
                    active_color
                } else {
                    normal_color
                };
                painter.text(
                    pos2(num_right_x, row_top + (row.size.y - gutter_font.size) * 0.5),
                    egui::Align2::RIGHT_TOP,
                    line_num.to_string(),
                    gutter_font.clone(),
                    color,
                );
            }
        }

        if row.ends_with_newline {
            line_num += 1;
            is_line_start = true;
        } else {
            is_line_start = false;
        }
    }
}

fn normalize_selected_url(selected: &str) -> Option<String> {
    let trimmed = selected.trim();
    if trimmed.is_empty() || trimmed.chars().any(char::is_whitespace) {
        return None;
    }
    let lower = trimmed.to_ascii_lowercase();
    for prefix in ["https://", "http://", "ftp://", "ftps://"] {
        if let Some(rest) = lower.strip_prefix(prefix) {
            let host = rest.split(['/', '?', '#']).next().unwrap_or("");
            if !host.is_empty() {
                return Some(trimmed.to_owned());
            }
            return None;
        }
    }
    for prefix in ["mailto:", "file://", "tel:"] {
        if lower.starts_with(prefix) && trimmed.len() > prefix.len() {
            return Some(trimmed.to_owned());
        }
    }
    if lower.starts_with("www.") && trimmed.len() > 4 {
        let host = trimmed[4..].split(['/', '?', '#']).next().unwrap_or("");
        if let Some(dot) = host.find('.')
            && dot > 0
            && dot + 1 < host.len()
            && !host.ends_with('.')
        {
            return Some(format!("https://{trimmed}"));
        }
    }
    None
}

fn normalize_selected_local_path(selected: &str) -> Option<String> {
    let trimmed = selected.trim();
    if trimmed.is_empty() || trimmed.contains('\n') || trimmed.contains('\r') {
        return None;
    }
    let unquoted = trimmed
        .strip_prefix('"')
        .and_then(|s| s.strip_suffix('"'))
        .or_else(|| trimmed.strip_prefix('\'').and_then(|s| s.strip_suffix('\'')))
        .map(str::trim)
        .unwrap_or(trimmed);
    if unquoted.is_empty() {
        return None;
    }
    let bytes = unquoted.as_bytes();
    let is_windows_abs = (bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && matches!(bytes[2], b'\\' | b'/'))
        || unquoted.starts_with(r"\\");
    let is_unix_abs = unquoted.starts_with('/');
    let has_image_ext = Path::new(unquoted)
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| {
            matches!(
                ext.to_ascii_lowercase().as_str(),
                "png" | "jpg" | "jpeg" | "gif" | "webp" | "svg" | "bmp" | "ico" | "avif"
            )
        });
    if is_windows_abs || is_unix_abs || has_image_ext {
        let forward = unquoted.replace('\\', "/");
        Some(forward.strip_prefix("//?/").unwrap_or(&forward).to_owned())
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn format_bold_italic_and_link_without_selection() {
        let mut ed = EditorState::new();
        let mut text = String::from("Hello 🚀");
        ed.jump_to_byte(&text, text.len());

        assert!(ed.apply_format_action(&mut text, FormatAction::Bold));
        assert_eq!(text, "Hello 🚀**bold text**");
        assert_eq!(ed.selection_range, Some((9, 18)));
        assert_eq!(ed.cursor_char(), 18);

        let mut text2 = String::from("Hi ");
        ed.jump_to_byte(&text2, text2.len());
        assert!(ed.apply_format_action(&mut text2, FormatAction::Italic));
        assert_eq!(text2, "Hi *italic text*");
        assert_eq!(ed.selection_range, Some((4, 15)));

        let mut text3 = String::new();
        ed.jump_to_byte(&text3, 0);
        assert!(ed.apply_format_action(&mut text3, FormatAction::Link));
        assert_eq!(text3, "[link text](url)");
        assert_eq!(ed.selection_range, Some((1, 10)));
    }

    #[test]
    fn format_with_utf8_selection_wraps_properly() {
        let mut ed = EditorState::new();
        let mut text = String::from("你好 🚀 世界");
        // Select "🚀 世界" (chars 3..7)
        ed.selection_range = Some((3, 7));
        ed.cursor_char = 7;

        assert!(ed.apply_format_action(&mut text, FormatAction::Bold));
        assert_eq!(text, "你好 **🚀 世界**");
        // Inner range is chars 5..9 ("🚀 世界")
        assert_eq!(ed.selection_range, Some((5, 9)));
        assert_eq!(ed.cursor_char(), 9);

        // Link wraps selection and selects "url"
        let mut text2 = String::from("点击 这里");
        ed.selection_range = Some((3, 5));
        ed.cursor_char = 5;
        assert!(ed.apply_format_action(&mut text2, FormatAction::Link));
        assert_eq!(text2, "点击 [这里](url)");
        assert_eq!(ed.selection_range, Some((8, 11)));
    }

    #[test]
    fn format_link_and_image_use_selected_url_as_destination() {
        let mut ed = EditorState::new();
        let mut text = String::from("Ticket: https://www.miniatur-wunderland.de/");
        ed.selection_range = Some((8, text.chars().count()));
        ed.cursor_char = text.chars().count();

        assert!(ed.apply_format_action(&mut text, FormatAction::Link));
        assert_eq!(
            text,
            "Ticket: [https://www.miniatur-wunderland.de/](https://www.miniatur-wunderland.de/)"
        );
        // Label inside [...] is selected so the user can keep it or type custom link text
        assert_eq!(ed.selection_range, Some((9, 44)));

        let mut www_text = String::from("Visit www.example.com/docs ");
        ed.selection_range = Some((6, www_text.chars().count()));
        ed.cursor_char = www_text.chars().count();
        assert!(ed.apply_format_action(&mut www_text, FormatAction::Link));
        assert_eq!(
            www_text,
            "Visit [www.example.com/docs](https://www.example.com/docs) "
        );
        assert_eq!(ed.selection_range, Some((7, 27)));

        let mut img_text = String::from("https://example.com/pic.png");
        ed.selection_range = Some((0, img_text.chars().count()));
        ed.cursor_char = img_text.chars().count();
        assert!(ed.apply_format_action(&mut img_text, FormatAction::Image));
        assert_eq!(img_text, "![alt text](https://example.com/pic.png)");
        assert_eq!(ed.selection_range, Some((2, 10)));

        let mut win_img = String::from(
            r#""C:\Users\Michael\Pictures\Screenshots\Screenshot 2026-06-10 165603.png""#,
        );
        ed.selection_range = Some((0, win_img.chars().count()));
        ed.cursor_char = win_img.chars().count();
        assert!(ed.apply_format_action(&mut win_img, FormatAction::Image));
        assert_eq!(
            win_img,
            "![alt text](<C:/Users/Michael/Pictures/Screenshots/Screenshot 2026-06-10 165603.png>)"
        );
        assert_eq!(ed.selection_range, Some((2, 10)));
    }

    #[test]
    fn format_heading_task_list_table_and_code_block() {
        let mut ed = EditorState::new();
        let mut text = String::from("Title 🚀");
        ed.jump_to_byte(&text, 3);
        assert!(ed.apply_format_action(&mut text, FormatAction::Heading(2)));
        assert_eq!(text, "## Title 🚀");
        assert_eq!(ed.cursor_char(), 6);

        // Switching heading level replaces existing `#` prefix cleanly
        assert!(ed.apply_format_action(&mut text, FormatAction::Heading(1)));
        assert_eq!(text, "# Title 🚀");
        assert_eq!(ed.cursor_char(), 5);

        let mut list_text = String::from("first\nsecond");
        ed.selection_range = Some((0, list_text.chars().count()));
        assert!(ed.apply_format_action(&mut list_text, FormatAction::TaskList));
        assert_eq!(list_text, "- [ ] first\n- [ ] second");

        let mut table_text = String::from("intro");
        ed.jump_to_byte(&table_text, table_text.len());
        assert!(ed.apply_format_action(&mut table_text, FormatAction::Table));
        assert!(table_text.starts_with("intro\n| Column 1 | Column 2 |"));

        let mut code_text = String::from("let x = 1;");
        ed.selection_range = Some((0, code_text.chars().count()));
        assert!(ed.apply_format_action(&mut code_text, FormatAction::CodeBlock));
        assert_eq!(code_text, "```\nlet x = 1;\n```\n");
    }

    #[test]
    fn insert_text_at_cursor_handles_utf8_and_selection_replacement() {
        let mut ed = EditorState::new();
        let mut text = String::from("A 🚀 B");
        // Cursor right after 🚀 (char index 3)
        ed.jump_to_byte(&text, "A 🚀".len());
        assert_eq!(ed.cursor_char(), 3);

        assert!(ed.insert_text_at_cursor(&mut text, "中文"));
        assert_eq!(text, "A 🚀中文 B");
        assert_eq!(ed.cursor_char(), 5);

        // Replace "中文" (chars 3..5) with "✨"
        ed.selection_range = Some((3, 5));
        assert!(ed.insert_text_at_cursor(&mut text, "✨"));
        assert_eq!(text, "A 🚀✨ B");
        assert_eq!(ed.cursor_char(), 4);
    }

    #[test]
    fn jump_to_byte_and_set_scroll_y_update_state() {
        let mut ed = EditorState::new();
        let text = "abc🚀def";
        // Mid-emoji byte offset clamps cleanly to char boundary
        ed.jump_to_byte(text, 5);
        assert_eq!(ed.cursor_char(), 3);

        ed.set_scroll_y(-10.0);
        assert_eq!(ed.pending_scroll_y, Some(0.0));
        ed.set_scroll_y(123.5);
        assert_eq!(ed.pending_scroll_y, Some(123.5));
    }

    #[test]
    fn text_meta_and_cursor_caches_reuse_and_invalidate() {
        let mut ed = EditorState::new();
        let mut text = String::from("line1\nline2 🚀");
        let h1 = hash_str(&text);

        assert_eq!(ed.resolve_text_meta(&text, h1), (2, 13));
        assert_eq!(ed.resolve_line_col(&text, h1, 8), (2, 3));
        // Repeated query hits cached values cleanly
        assert_eq!(ed.resolve_text_meta(&text, h1), (2, 13));
        assert_eq!(ed.resolve_line_col(&text, h1, 8), (2, 3));

        // Cursor change updates line/col without invalidating text meta
        assert_eq!(ed.resolve_line_col(&text, h1, 13), (2, 8));

        // Text change invalidates both caches cleanly
        text.push_str("\nline3");
        let h2 = hash_str(&text);
        assert_eq!(ed.resolve_text_meta(&text, h2), (3, 19));
        assert_eq!(ed.resolve_line_col(&text, h2, 16), (3, 3));
    }

    #[test]
    fn galley_cache_invalidates_on_file_type_csv_delimiter_and_header_changes() {
        let palette = highlighter::test_helpers::dummy_palette();
        let text = "a,b\n1,2";
        let job = highlighter::build_layout_job(
            text,
            FileType::Csv,
            CsvDelimiter::Auto,
            true,
            500.0,
            &palette,
            ZoomState::default(),
        );

        let cached = CachedEditorLayoutJob {
            text_len: text.len(),
            text_hash: hash_str(text),
            wrap_width_px: 500,
            zoom_percent: 100,
            theme_id: palette.id.clone(),
            file_type: FileType::Csv,
            csv_delimiter: CsvDelimiter::Auto,
            csv_has_header: true,
            font_generation: 1,
            job: Arc::new(job),
            galley: None,
        };

        assert!(cached.matches(
            text,
            hash_str(text),
            500,
            100,
            &palette.id,
            FileType::Csv,
            CsvDelimiter::Auto,
            true,
            1,
        ));

        // Changing file_type, csv_delimiter, csv_has_header, theme, or font_generation invalidates cache
        assert!(!cached.matches(
            text,
            hash_str(text),
            500,
            100,
            &palette.id,
            FileType::PlainText,
            CsvDelimiter::Auto,
            true,
            1,
        ));
        assert!(!cached.matches(
            text,
            hash_str(text),
            500,
            100,
            &palette.id,
            FileType::Csv,
            CsvDelimiter::Semicolon,
            true,
            1,
        ));
        assert!(!cached.matches(
            text,
            hash_str(text),
            500,
            100,
            &palette.id,
            FileType::Csv,
            CsvDelimiter::Auto,
            false,
            1,
        ));
        assert!(!cached.matches(
            text,
            hash_str(text),
            500,
            100,
            "other-theme",
            FileType::Csv,
            CsvDelimiter::Auto,
            true,
            1,
        ));
        assert!(!cached.matches(
            text,
            hash_str(text),
            500,
            100,
            &palette.id,
            FileType::Csv,
            CsvDelimiter::Auto,
            true,
            2,
        ));
    }

    #[test]
    fn word_wrap_off_keeps_long_lines_on_one_row() {
        let palette = highlighter::test_helpers::dummy_palette();
        let i18n = I18n::default();
        let mut text = "word ".repeat(400);
        let rows_for = |ed: &mut EditorState, text: &mut String| {
            let ctx = egui::Context::default();
            let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
                ed.show_for_file_type(
                    ui,
                    text,
                    FileType::PlainText,
                    CsvDelimiter::Auto,
                    true,
                    None,
                    &[],
                    &palette,
                    ZoomState::default(),
                    true,
                    &i18n,
                );
            });
            out.textures_delta.clear();
            ed.cached_galley_for(text).expect("galley cached").rows.len()
        };

        let mut ed = EditorState::new();
        assert!(ed.word_wrap(), "wrapping is on by default");
        assert!(rows_for(&mut ed, &mut text) > 1, "a 2000-char line wraps");

        ed.set_word_wrap(false);
        assert_eq!(rows_for(&mut ed, &mut text), 1, "no-wrap keeps it on one row");

        ed.set_word_wrap(true);
        assert!(rows_for(&mut ed, &mut text) > 1, "turning wrap back on re-wraps");
    }

    #[test]
    fn show_for_file_type_gates_intellisense_and_updates_galley_cache() {
        let palette = highlighter::test_helpers::dummy_palette();
        let mut ed = EditorState::new();
        ed.popup_open = true;
        ed.cached_completions = Some(CompletionResult {
            items: Vec::new(),
            trigger: "#".to_owned(),
        });
        let mut text = String::from("{\"k\": \"v\"}");
        let ctx = egui::Context::default();

        let i18n = I18n::default();
        let mut out1 = ctx.run_ui(egui::RawInput::default(), |ui| {
            ed.show_for_file_type(
                ui,
                &mut text,
                FileType::Json,
                CsvDelimiter::Auto,
                true,
                None,
                &[],
                &palette,
                ZoomState::default(),
                true,
                &i18n,
            );
        });
        out1.textures_delta.clear();

        assert!(!ed.popup_open);
        assert!(ed.cached_completions.is_none());
        let first_job = Arc::clone(&ed.cached_layout_job.as_ref().unwrap().job);
        assert_eq!(ed.cached_layout_job.as_ref().unwrap().file_type, FileType::Json);

        // Same inputs reuse the exact cached LayoutJob Arc
        let mut out2 = ctx.run_ui(egui::RawInput::default(), |ui| {
            ed.show_for_file_type(
                ui,
                &mut text,
                FileType::Json,
                CsvDelimiter::Auto,
                true,
                None,
                &[],
                &palette,
                ZoomState::default(),
                true,
                &i18n,
            );
        });
        out2.textures_delta.clear();
        let second_job = Arc::clone(&ed.cached_layout_job.as_ref().unwrap().job);
        assert!(Arc::ptr_eq(&first_job, &second_job));

        // Changing file_type invalidates and replaces the cached LayoutJob
        let mut out3 = ctx.run_ui(egui::RawInput::default(), |ui| {
            ed.show_for_file_type(
                ui,
                &mut text,
                FileType::PlainText,
                CsvDelimiter::Auto,
                true,
                None,
                &[],
                &palette,
                ZoomState::default(),
                true,
                &i18n,
            );
        });
        out3.textures_delta.clear();
        let third_job = Arc::clone(&ed.cached_layout_job.as_ref().unwrap().job);
        assert!(!Arc::ptr_eq(&second_job, &third_job));
        assert_eq!(ed.cached_layout_job.as_ref().unwrap().file_type, FileType::PlainText);
    }

    #[test]
    fn theme_mode_switch_rebuilds_galley_against_new_font_atlas() {
        let registry = crate::theme::ThemeRegistry::new_with_builtins();
        let dark = registry.get("one-dark").clone();
        let light = registry.get("github-light").clone();

        let mut ed = EditorState::new();
        let mut text = String::from("{\n  \"hello\": \"world\",\n  \"count\": 42\n}");
        let ctx = egui::Context::default();

        let i18n = I18n::default();
        // Frame 1: Dark mode initializes Dark GlyphAtlas.
        crate::theme::apply_egui_visuals(&ctx, &dark);
        let mut out1 = ctx.run_ui(egui::RawInput::default(), |ui| {
            ed.show_for_file_type(
                ui,
                &mut text,
                FileType::Json,
                CsvDelimiter::Auto,
                true,
                None,
                &[],
                &dark,
                ZoomState::default(),
                true,
                &i18n,
            );
        });
        out1.textures_delta.clear();

        // Frame 2: Mid-frame switch to Light mode (just like clicking toolbar ToggleThemeMode),
        // laying out with the Light palette while this frame still uses Dark's atlas.
        let mut galley_frame2 = None;
        let mut out2 = ctx.run_ui(egui::RawInput::default(), |ui| {
            crate::theme::apply_egui_visuals(ui.ctx(), &light);
            ed.show_for_file_type(
                ui,
                &mut text,
                FileType::Json,
                CsvDelimiter::Auto,
                true,
                None,
                &[],
                &light,
                ZoomState::default(),
                true,
                &i18n,
            );
            let job = (*ed.cached_layout_job.as_ref().unwrap().job).clone();
            galley_frame2 = Some(ui.fonts_mut(|f| f.layout_job(job)));
        });
        out2.textures_delta.clear();
        let job_frame2 = Arc::clone(&ed.cached_layout_job.as_ref().unwrap().job);
        let galley_frame2 = galley_frame2.expect("frame 2 galley");

        // Frame 3: Next frame begins with rebuilt Light GlyphAtlas (`Fonts::begin_pass` cleared epaint cache).
        // `cached_layout_job` should reuse the exact Light LayoutJob without re-tokenizing,
        // while `epaint` lays out a fresh `Arc<Galley>` against the new Light atlas.
        let mut galley_frame3 = None;
        let mut out3 = ctx.run_ui(egui::RawInput::default(), |ui| {
            ed.show_for_file_type(
                ui,
                &mut text,
                FileType::Json,
                CsvDelimiter::Auto,
                true,
                None,
                &[],
                &light,
                ZoomState::default(),
                true,
                &i18n,
            );
            let job = (*ed.cached_layout_job.as_ref().unwrap().job).clone();
            galley_frame3 = Some(ui.fonts_mut(|f| f.layout_job(job)));
        });
        out3.textures_delta.clear();
        let job_frame3 = Arc::clone(&ed.cached_layout_job.as_ref().unwrap().job);
        let galley_frame3 = galley_frame3.expect("frame 3 galley");

        assert!(Arc::ptr_eq(&job_frame2, &job_frame3));
        assert!(!Arc::ptr_eq(&galley_frame2, &galley_frame3));

        // Frame 4: Stable Light pass hits epaint's GalleyCache in O(1) as well.
        let mut galley_frame4 = None;
        let mut out4 = ctx.run_ui(egui::RawInput::default(), |ui| {
            ed.show_for_file_type(
                ui,
                &mut text,
                FileType::Json,
                CsvDelimiter::Auto,
                true,
                None,
                &[],
                &light,
                ZoomState::default(),
                true,
                &i18n,
            );
            let job = (*ed.cached_layout_job.as_ref().unwrap().job).clone();
            galley_frame4 = Some(ui.fonts_mut(|f| f.layout_job(job)));
        });
        out4.textures_delta.clear();
        let galley_frame4 = galley_frame4.expect("frame 4 galley");
        assert!(Arc::ptr_eq(&galley_frame3, &galley_frame4));
    }

    #[test]
    fn edit_actions_cut_delete_select_all_and_undo_redo_with_utf8() {
        let ctx = egui::Context::default();
        let mut ed = EditorState::new();
        let mut text = String::from("Hello 🚀 世界");

        ed.select_all(&ctx, &text);
        assert!(ed.has_selection());
        assert_eq!(ed.selection_range, Some((0, 10)));

        ed.selection_range = Some((6, 8));
        ed.cursor_char = 8;
        assert!(ed.cut_selection(&ctx, &mut text));
        assert_eq!(text, "Hello 世界");
        assert_eq!(ed.cursor_char(), 6);
        assert!(ed.can_undo(&ctx, &text));

        assert!(ed.undo(&ctx, &mut text));
        assert_eq!(text, "Hello 🚀 世界");
        assert!(ed.can_redo(&ctx, &text));

        assert!(ed.redo(&ctx, &mut text));
        assert_eq!(text, "Hello 世界");

        ed.selection_range = Some((6, 8));
        ed.cursor_char = 8;
        assert!(ed.delete_selection(&ctx, &mut text));
        assert_eq!(text, "Hello ");
        assert!(ed.undo(&ctx, &mut text));
        assert_eq!(text, "Hello 世界");

        let i18n = I18n::default();
        assert_eq!(
            reveal_in_preview_label(FileType::Markdown, StructuredViewMode::Tree, &i18n),
            "Reveal in Preview"
        );
        assert_eq!(
            reveal_in_preview_label(FileType::Json, StructuredViewMode::Diagram, &i18n),
            "Reveal in Diagram"
        );
        assert_eq!(
            reveal_in_preview_label(FileType::Csv, StructuredViewMode::Table, &i18n),
            "Reveal in Table"
        );
        assert_eq!(
            reveal_in_preview_label(FileType::Xml, StructuredViewMode::Tree, &i18n),
            "Reveal in Tree"
        );
    }

    #[test]
    fn jump_to_byte_actually_scrolls_editor_scroll_area_and_moves_cursor() {
        let palette = highlighter::test_helpers::dummy_palette();
        let i18n = I18n::default();
        let mut ed = EditorState::new();
        let mut text = (1..=120)
            .map(|i| format!("Line {i:03}: some markdown content here"))
            .collect::<Vec<_>>()
            .join("\n");
        let target_offset = text.find("Line 100:").unwrap();
        let ctx = egui::Context::default();

        let make_input = || egui::RawInput {
            screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(500.0, 300.0))),
            ..Default::default()
        };

        // Frame 1: initial layout at top (scroll_offset_y == 0)
        let mut out1 = ctx.run_ui(make_input(), |ui| {
            let res = ed.show_for_file_type(
                ui,
                &mut text,
                FileType::Markdown,
                CsvDelimiter::Auto,
                true,
                None,
                &[],
                &palette,
                ZoomState::default(),
                true,
                &i18n,
            );
            assert!(res.scroll_offset_y < 1.0);
        });
        out1.textures_delta.clear();

        // Trigger jump_to_byte to line 100
        ed.jump_to_byte(&text, target_offset);

        // Frame 2: applies pending cursor + issues scroll_to_rect INSIDE ScrollArea
        let mut out2 = ctx.run_ui(make_input(), |ui| {
            let res = ed.show_for_file_type(
                ui,
                &mut text,
                FileType::Markdown,
                CsvDelimiter::Auto,
                true,
                None,
                &[],
                &palette,
                ZoomState::default(),
                true,
                &i18n,
            );
            assert_eq!(res.line_col.0, 100);
            assert!(res.scroll_jumped);
        });
        out2.textures_delta.clear();

        // Frame 3: ScrollArea settles at scrolled offset well past 0!
        let mut final_scroll_y = 0.0;
        let mut final_line = 0;
        let mut out3 = ctx.run_ui(make_input(), |ui| {
            let res = ed.show_for_file_type(
                ui,
                &mut text,
                FileType::Markdown,
                CsvDelimiter::Auto,
                true,
                None,
                &[],
                &palette,
                ZoomState::default(),
                true,
                &i18n,
            );
            final_scroll_y = res.scroll_offset_y;
            final_line = res.line_col.0;
        });
        out3.textures_delta.clear();
        assert_eq!(final_line, 100);
        assert!(
            final_scroll_y > 500.0,
            "expected editor ScrollArea to scroll down to line 100, got scroll_y={final_scroll_y}"
        );
    }

    #[test]
    fn secondary_click_in_editor_preserves_active_selection() {
        let palette = highlighter::test_helpers::dummy_palette();
        let i18n = I18n::default();
        let mut ed = EditorState::new();
        let mut text = String::from("Select this phrase and right click it.");
        let ctx = egui::Context::default();

        let screen = Rect::from_min_size(pos2(0.0, 0.0), vec2(500.0, 300.0));
        let click_pos = pos2(120.0, 20.0);

        // Frame 1: select "Select this" (chars 0..11) and focus editor.
        ed.select_all(&ctx, &text);
        ed.selection_range = Some((0, 11));
        ed.cursor_char = 11;
        ed.pending_cursor = Some((0, 11));
        ed.pending_focus = true;

        let mut out1 = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            },
            |ui| {
                ed.show_for_file_type(
                    ui,
                    &mut text,
                    FileType::Markdown,
                    CsvDelimiter::Auto,
                    true,
                    None,
                    &[],
                    &palette,
                    ZoomState::default(),
                    true,
                    &i18n,
                );
            },
        );
        out1.textures_delta.clear();
        assert_eq!(ed.selection_range, Some((0, 11)));

        // Frame 2: hover over editor + press right mouse button.
        let mut out2 = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(screen),
                events: vec![
                    egui::Event::PointerMoved(click_pos),
                    egui::Event::PointerButton {
                        pos: click_pos,
                        button: egui::PointerButton::Secondary,
                        pressed: true,
                        modifiers: egui::Modifiers::NONE,
                    },
                ],
                ..Default::default()
            },
            |ui| {
                ed.show_for_file_type(
                    ui,
                    &mut text,
                    FileType::Markdown,
                    CsvDelimiter::Auto,
                    true,
                    None,
                    &[],
                    &palette,
                    ZoomState::default(),
                    true,
                    &i18n,
                );
            },
        );
        out2.textures_delta.clear();
        assert_eq!(
            ed.selection_range,
            Some((0, 11)),
            "right-click press must not clear selection"
        );

        // Frame 3: release right mouse button (opens context menu).
        let mut out3 = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(screen),
                events: vec![egui::Event::PointerButton {
                    pos: click_pos,
                    button: egui::PointerButton::Secondary,
                    pressed: false,
                    modifiers: egui::Modifiers::NONE,
                }],
                ..Default::default()
            },
            |ui| {
                ed.show_for_file_type(
                    ui,
                    &mut text,
                    FileType::Markdown,
                    CsvDelimiter::Auto,
                    true,
                    None,
                    &[],
                    &palette,
                    ZoomState::default(),
                    true,
                    &i18n,
                );
            },
        );
        out3.textures_delta.clear();
        assert_eq!(
            ed.selection_range,
            Some((0, 11)),
            "right-click release / open context menu must preserve selection"
        );
        let stored_range = egui::TextEdit::load_state(&ctx, EditorState::editor_id())
            .and_then(|s| s.cursor.char_range())
            .expect("TextEdit state should retain selection");
        assert!(!stored_range.is_empty());
    }

    #[test]
    fn direct_galley_cache_reuses_arc_on_idle_and_rebuilds_on_theme_atlas_change() {
        let registry = crate::theme::ThemeRegistry::new_with_builtins();
        let dark = registry.get("one-dark").clone();
        let light = registry.get("github-light").clone();
        let i18n = I18n::default();
        let ctx = egui::Context::default();
        let mut ed = EditorState::new();
        let mut text = String::from("# Title\n\nParagraph text.\n");

        crate::theme::apply_egui_visuals(&ctx, &dark);
        let mut out1 = ctx.run_ui(egui::RawInput::default(), |ui| {
            ed.show_for_file_type(
                ui,
                &mut text,
                FileType::Markdown,
                CsvDelimiter::Auto,
                true,
                None,
                &[],
                &dark,
                ZoomState::default(),
                true,
                &i18n,
            );
        });
        out1.textures_delta.clear();
        let g1 = Arc::clone(&ed.cached_layout_job.as_ref().unwrap().galley.as_ref().unwrap().galley);

        // Idle frame with identical inputs reuses exact cached Arc<Galley> directly.
        let mut out2 = ctx.run_ui(egui::RawInput::default(), |ui| {
            ed.show_for_file_type(
                ui,
                &mut text,
                FileType::Markdown,
                CsvDelimiter::Auto,
                true,
                None,
                &[],
                &dark,
                ZoomState::default(),
                true,
                &i18n,
            );
        });
        out2.textures_delta.clear();
        let g2 = Arc::clone(&ed.cached_layout_job.as_ref().unwrap().galley.as_ref().unwrap().galley);
        assert!(Arc::ptr_eq(&g1, &g2));

        // Switch theme mid-frame (Dark -> Light): frame 3 lays out Light job on Dark atlas,
        // frame 4 detects new Light atlas via TextOptions and rebuilds cached Arc<Galley>.
        let mut out3 = ctx.run_ui(egui::RawInput::default(), |ui| {
            crate::theme::apply_egui_visuals(ui.ctx(), &light);
            ed.show_for_file_type(
                ui,
                &mut text,
                FileType::Markdown,
                CsvDelimiter::Auto,
                true,
                None,
                &[],
                &light,
                ZoomState::default(),
                true,
                &i18n,
            );
        });
        out3.textures_delta.clear();
        let g3 = Arc::clone(&ed.cached_layout_job.as_ref().unwrap().galley.as_ref().unwrap().galley);
        let j3 = Arc::clone(&ed.cached_layout_job.as_ref().unwrap().job);

        let mut out4 = ctx.run_ui(egui::RawInput::default(), |ui| {
            ed.show_for_file_type(
                ui,
                &mut text,
                FileType::Markdown,
                CsvDelimiter::Auto,
                true,
                None,
                &[],
                &light,
                ZoomState::default(),
                true,
                &i18n,
            );
        });
        out4.textures_delta.clear();
        let g4 = Arc::clone(&ed.cached_layout_job.as_ref().unwrap().galley.as_ref().unwrap().galley);
        let j4 = Arc::clone(&ed.cached_layout_job.as_ref().unwrap().job);
        assert!(Arc::ptr_eq(&j3, &j4), "LayoutJob should be reused across atlas rebuild");
        assert!(!Arc::ptr_eq(&g3, &g4), "Galley must rebuild against new Light atlas");

        // Subsequent stable Light frame reuses exact cached Arc<Galley>.
        let mut out5 = ctx.run_ui(egui::RawInput::default(), |ui| {
            ed.show_for_file_type(
                ui,
                &mut text,
                FileType::Markdown,
                CsvDelimiter::Auto,
                true,
                None,
                &[],
                &light,
                ZoomState::default(),
                true,
                &i18n,
            );
        });
        out5.textures_delta.clear();
        let g5 = Arc::clone(&ed.cached_layout_job.as_ref().unwrap().galley.as_ref().unwrap().galley);
        assert!(Arc::ptr_eq(&g4, &g5));
    }

    #[test]
    fn diff_undo_redo_handles_interactive_typing_shortcuts_and_programmatic_edits() {
        let palette = highlighter::test_helpers::dummy_palette();
        let i18n = I18n::default();
        let ctx = egui::Context::default();
        let mut ed = EditorState::new();
        let mut text = String::from("Hi ");

        // Frame 1: focus editor at end of text.
        ed.jump_to_byte(&text, text.len());
        let mut out1 = ctx.run_ui(
            egui::RawInput {
                time: Some(1.0),
                ..Default::default()
            },
            |ui| {
                ed.show_for_file_type(
                    ui,
                    &mut text,
                    FileType::Markdown,
                    CsvDelimiter::Auto,
                    true,
                    None,
                    &[],
                    &palette,
                    ZoomState::default(),
                    true,
                    &i18n,
                );
            },
        );
        out1.textures_delta.clear();
        assert!(!ed.can_undo(&ctx, &text));

        // Frame 2: type "ok" interactively into TextEdit -> captured via DiffBuffer.
        let mut out2 = ctx.run_ui(
            egui::RawInput {
                time: Some(1.1),
                events: vec![egui::Event::Text("o".to_owned())],
                ..Default::default()
            },
            |ui| {
                let res = ed.show_for_file_type(
                    ui,
                    &mut text,
                    FileType::Markdown,
                    CsvDelimiter::Auto,
                    true,
                    None,
                    &[],
                    &palette,
                    ZoomState::default(),
                    true,
                    &i18n,
                );
                assert!(res.changed);
            },
        );
        out2.textures_delta.clear();
        let mut out3 = ctx.run_ui(
            egui::RawInput {
                time: Some(1.2),
                events: vec![egui::Event::Text("k".to_owned())],
                ..Default::default()
            },
            |ui| {
                ed.show_for_file_type(
                    ui,
                    &mut text,
                    FileType::Markdown,
                    CsvDelimiter::Auto,
                    true,
                    None,
                    &[],
                    &palette,
                    ZoomState::default(),
                    true,
                    &i18n,
                );
            },
        );
        out3.textures_delta.clear();
        assert_eq!(text, "Hi ok");
        assert!(ed.can_undo(&ctx, &text));

        // Frame 4: press Ctrl+Z -> undoes the coalesced "ok" word in one step.
        let mut out4 = ctx.run_ui(
            egui::RawInput {
                time: Some(1.5),
                events: vec![egui::Event::Key {
                    key: Key::Z,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: Modifiers::COMMAND,
                }],
                ..Default::default()
            },
            |ui| {
                let res = ed.show_for_file_type(
                    ui,
                    &mut text,
                    FileType::Markdown,
                    CsvDelimiter::Auto,
                    true,
                    None,
                    &[],
                    &palette,
                    ZoomState::default(),
                    true,
                    &i18n,
                );
                assert!(res.changed);
            },
        );
        out4.textures_delta.clear();
        assert_eq!(text, "Hi ");
        assert!(ed.can_redo(&ctx, &text));

        // Frame 5: press Ctrl+Y -> redoes "ok".
        let mut out5 = ctx.run_ui(
            egui::RawInput {
                time: Some(1.6),
                events: vec![egui::Event::Key {
                    key: Key::Y,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: Modifiers::COMMAND,
                }],
                ..Default::default()
            },
            |ui| {
                let res = ed.show_for_file_type(
                    ui,
                    &mut text,
                    FileType::Markdown,
                    CsvDelimiter::Auto,
                    true,
                    None,
                    &[],
                    &palette,
                    ZoomState::default(),
                    true,
                    &i18n,
                );
                assert!(res.changed);
            },
        );
        out5.textures_delta.clear();
        assert_eq!(text, "Hi ok");

        // Programmatic format + external diff both undo/redo cleanly.
        ed.selection_range = Some((3, 5));
        ed.cursor_char = 5;
        assert!(ed.apply_format_action(&mut text, FormatAction::Bold));
        assert_eq!(text, "Hi **ok**");
        assert!(ed.undo(&ctx, &mut text));
        assert_eq!(text, "Hi ok");

        let before_ext = text.clone();
        text.push_str("!");
        ed.record_external_diff(&ctx, &before_ext, &text);
        assert!(ed.undo(&ctx, &mut text));
        assert_eq!(text, "Hi ok");
        assert!(ed.redo(&ctx, &mut text));
        assert_eq!(text, "Hi ok!");
    }

    #[test]
    fn go_to_bracket_moves_caret_between_ends_after_a_frame() {
        let palette = highlighter::test_helpers::dummy_palette();
        let i18n = I18n::default();
        let ctx = egui::Context::default();
        let mut ed = EditorState::new();
        let mut text = "def f():
    for i in range(3):
        pass
".to_owned();
        let mut out = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(800.0, 600.0))),
                ..Default::default()
            },
            |ui| {
                ed.show_for_file_type(
                    ui,
                    &mut text,
                    FileType::Code(crate::model::CodeLang::Python),
                    CsvDelimiter::Auto,
                    true,
                    None,
                    &[],
                    &palette,
                    ZoomState::default(),
                    true,
                    &i18n,
                );
            },
        );
        out.textures_delta.clear();
        let open = text.find("(3)").unwrap();
        ed.cursor_char = open;
        ed.go_to_bracket(&ctx, &text);
        assert_eq!(ed.cursor_char, open + 3);
        ed.go_to_bracket(&ctx, &text);
        assert_eq!(ed.cursor_char, open);
    }

    #[test]
    fn select_to_bracket_from_menu_selects_after_a_frame() {
        let palette = highlighter::test_helpers::dummy_palette();
        let i18n = I18n::default();
        let ctx = egui::Context::default();
        let mut ed = EditorState::new();
        let mut text = "def f():
    for i in range(3):
        pass
".to_owned();
        let open = text.find("(3)").unwrap();
        ed.pending_cursor = Some((open + 1, open + 1));
        let frame = |ed: &mut EditorState, text: &mut String| {
            let mut out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(800.0, 600.0))),
                    ..Default::default()
                },
                |ui| {
                    ed.show_for_file_type(
                        ui,
                        text,
                        FileType::Code(crate::model::CodeLang::Python),
                        CsvDelimiter::Auto,
                        true,
                        None,
                        &[],
                        &palette,
                        ZoomState::default(),
                        true,
                        &i18n,
                    );
                },
            );
            out.textures_delta.clear();
        };
        frame(&mut ed, &mut text);
        frame(&mut ed, &mut text);
        ed.select_to_bracket(&ctx, &text);
        frame(&mut ed, &mut text);
        frame(&mut ed, &mut text);
        let r = egui::TextEdit::load_state(&ctx, EditorState::editor_id())
            .unwrap()
            .cursor
            .char_range()
            .unwrap();
        assert_eq!((r.secondary.index.0, r.primary.index.0), (open + 1, open + 2));
    }

    #[test]
    fn editor_incremental_highlighter_relexes_single_line_on_edit_and_zero_on_resize() {
        let palette = highlighter::test_helpers::dummy_palette();
        let i18n = I18n::default();
        let ctx = egui::Context::default();
        let mut ed = EditorState::new();

        let mut lines: Vec<String> = (0..1000)
            .map(|i| format!("- Item {i}: **value** `code_{i}`\n"))
            .collect();
        let mut text: String = lines.concat();

        // Frame 1: cold initial highlight of all 1000 lines.
        let mut out1 = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(800.0, 600.0))),
                ..Default::default()
            },
            |ui| {
                ed.show_for_file_type(
                    ui,
                    &mut text,
                    FileType::Markdown,
                    CsvDelimiter::Auto,
                    true,
                    None,
                    &[],
                    &palette,
                    ZoomState::default(),
                    true,
                    &i18n,
                );
            },
        );
        out1.textures_delta.clear();
        assert_eq!(ed.highlighter.last_stats().total_lines, 1000);
        assert_eq!(ed.highlighter.last_stats().relexed_lines, 1000);
        assert!(!ed.highlighter.last_stats().was_incremental);

        // Frame 2: edit 1 line in the middle -> only 1 line re-lexed!
        lines[500] = "- Item 500: **updated** *fast*\n".to_owned();
        text = lines.concat();
        let mut out2 = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(800.0, 600.0))),
                ..Default::default()
            },
            |ui| {
                ed.show_for_file_type(
                    ui,
                    &mut text,
                    FileType::Markdown,
                    CsvDelimiter::Auto,
                    true,
                    None,
                    &[],
                    &palette,
                    ZoomState::default(),
                    true,
                    &i18n,
                );
            },
        );
        out2.textures_delta.clear();
        assert!(ed.highlighter.last_stats().was_incremental);
        assert_eq!(ed.highlighter.last_stats().relexed_lines, 1);

        // Frame 3: resize viewport width without editing text -> 0 lines re-lexed!
        let mut out3 = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(1100.0, 600.0))),
                ..Default::default()
            },
            |ui| {
                ed.show_for_file_type(
                    ui,
                    &mut text,
                    FileType::Markdown,
                    CsvDelimiter::Auto,
                    true,
                    None,
                    &[],
                    &palette,
                    ZoomState::default(),
                    true,
                    &i18n,
                );
            },
        );
        out3.textures_delta.clear();
        assert!(ed.highlighter.last_stats().was_incremental);
        assert_eq!(ed.highlighter.last_stats().relexed_lines, 0);
    }

    #[test]
    fn editor_visual_line_diff_tracks_edits_and_clears_on_save() {
        let palette = highlighter::test_helpers::dummy_palette();
        let i18n = I18n::default();
        let ctx = egui::Context::default();
        let mut ed = EditorState::new();

        let saved = "alpha\nbeta\ngamma\ndelta\n";
        let mut text = saved.to_owned();
        ed.sync_diff_baseline(saved, 1);

        // Clean state: empty diff map.
        let mut out1 = ctx.run_ui(egui::RawInput::default(), |ui| {
            ed.show_for_file_type(
                ui,
                &mut text,
                FileType::Markdown,
                CsvDelimiter::Auto,
                true,
                None,
                &[],
                &palette,
                ZoomState::default(),
                true,
                &i18n,
            );
        });
        out1.textures_delta.clear();
        assert!(ed.cached_line_diff.as_ref().unwrap().map.is_empty());

        // Edit: modify line 1 ("beta" -> "beta!"), insert a new line, delete "delta".
        text = "alpha\nbeta!\ninserted\ngamma\n".to_owned();
        let mut out2 = ctx.run_ui(egui::RawInput::default(), |ui| {
            ed.show_for_file_type(
                ui,
                &mut text,
                FileType::Markdown,
                CsvDelimiter::Auto,
                true,
                None,
                &[],
                &palette,
                ZoomState::default(),
                true,
                &i18n,
            );
        });
        out2.textures_delta.clear();
        let diff = &ed.cached_line_diff.as_ref().unwrap().map;
        assert_eq!(diff.status_for_line(0), diff::LineDiffKind::Unchanged);
        assert_eq!(diff.status_for_line(1), diff::LineDiffKind::Modified);
        assert_eq!(diff.status_for_line(2), diff::LineDiffKind::Added);
        assert_eq!(diff.status_for_line(3), diff::LineDiffKind::Unchanged);
        assert_eq!(diff.deleted_boundaries, vec![4]);

        // Simulate Save: baseline updates with a new generation -> diff clears immediately.
        ed.sync_diff_baseline(&text, 2);
        let mut out3 = ctx.run_ui(egui::RawInput::default(), |ui| {
            ed.show_for_file_type(
                ui,
                &mut text,
                FileType::Markdown,
                CsvDelimiter::Auto,
                true,
                None,
                &[],
                &palette,
                ZoomState::default(),
                true,
                &i18n,
            );
        });
        out3.textures_delta.clear();
        assert!(ed.cached_line_diff.as_ref().unwrap().map.is_empty());
    }

    #[test]
    fn editor_alt_drag_rectangle_selection_copy_and_right_click_preserve() {
        let palette = highlighter::test_helpers::dummy_palette();
        let i18n = I18n::default();
        let ctx = egui::Context::default();
        let mut ed = EditorState::new();
        let mut text = "abcdef\n123456\nUVWXYZ".to_owned();
        let screen = Rect::from_min_size(pos2(0.0, 0.0), vec2(800.0, 600.0));

        // Frame 1: warm layout so galley & editor rect are cached.
        let mut out1 = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            },
            |ui| {
                ed.show_for_file_type(
                    ui,
                    &mut text,
                    FileType::PlainText,
                    CsvDelimiter::Auto,
                    true,
                    None,
                    &[],
                    &palette,
                    ZoomState::default(),
                    true,
                    &i18n,
                );
            },
        );
        out1.textures_delta.clear();

        let galley_pos = ed.last_galley_pos.expect("galley_pos cached");
        let galley = Arc::clone(
            &ed.cached_layout_job
                .as_ref()
                .unwrap()
                .galley
                .as_ref()
                .unwrap()
                .galley,
        );
        let row0 = &galley.rows[0];
        let row2 = &galley.rows[2];
        let start_pos = pos2(
            galley_pos.x + row0.glyphs[1].pos.x + 0.5,
            galley_pos.y + row0.pos.y + row0.size.y * 0.5,
        );
        let end_pos = pos2(
            galley_pos.x + row2.glyphs[4].pos.x + 0.5,
            galley_pos.y + row2.pos.y + row2.size.y * 0.5,
        );

        let alt = Modifiers {
            alt: true,
            ..Default::default()
        };

        // Frame 2: Alt + Primary Press at (line 0, col 1).
        let mut out2 = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(screen),
                events: vec![
                    Event::ModifiersChanged(alt),
                    Event::PointerMoved(start_pos),
                    Event::PointerButton {
                        pos: start_pos,
                        button: egui::PointerButton::Primary,
                        pressed: true,
                        modifiers: alt,
                    },
                ],
                ..Default::default()
            },
            |ui| {
                ed.show_for_file_type(
                    ui,
                    &mut text,
                    FileType::PlainText,
                    CsvDelimiter::Auto,
                    true,
                    None,
                    &[],
                    &palette,
                    ZoomState::default(),
                    true,
                    &i18n,
                );
            },
        );
        out2.textures_delta.clear();
        assert!(ed.rect_drag_active);
        assert_eq!(ed.selection_range, None);

        // Frame 3: Alt + Drag to (line 2, col 4).
        let mut out3 = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(screen),
                events: vec![Event::PointerMoved(end_pos)],
                ..Default::default()
            },
            |ui| {
                ed.show_for_file_type(
                    ui,
                    &mut text,
                    FileType::PlainText,
                    CsvDelimiter::Auto,
                    true,
                    None,
                    &[],
                    &palette,
                    ZoomState::default(),
                    true,
                    &i18n,
                );
            },
        );
        out3.textures_delta.clear();
        assert!(ed.rect_drag_active);
        assert_eq!(ed.selection_range, None);

        // Frame 4: Release primary mouse button.
        let mut out4 = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(screen),
                events: vec![Event::PointerButton {
                    pos: end_pos,
                    button: egui::PointerButton::Primary,
                    pressed: false,
                    modifiers: alt,
                }],
                ..Default::default()
            },
            |ui| {
                ed.show_for_file_type(
                    ui,
                    &mut text,
                    FileType::PlainText,
                    CsvDelimiter::Auto,
                    true,
                    None,
                    &[],
                    &palette,
                    ZoomState::default(),
                    true,
                    &i18n,
                );
            },
        );
        out4.textures_delta.clear();
        assert!(!ed.rect_drag_active);
        let sel = ed.rect_selection().expect("rect selection retained");
        assert_eq!(sel.row_range(), (0, 2));
        assert_eq!(sel.col_range(), (1, 4));
        assert!(ed.has_selection());
        let spans = resolve_row_spans(&text, Some(&galley));
        assert_eq!(extract_rect_text(&text, &spans, sel), "bcd\n234\nVWX");

        // Frame 5: Right-click preserves rectangular selection.
        let mut out5 = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(screen),
                events: vec![
                    Event::ModifiersChanged(Modifiers::NONE),
                    Event::PointerMoved(end_pos),
                    Event::PointerButton {
                        pos: end_pos,
                        button: egui::PointerButton::Secondary,
                        pressed: true,
                        modifiers: Modifiers::NONE,
                    },
                ],
                ..Default::default()
            },
            |ui| {
                ed.show_for_file_type(
                    ui,
                    &mut text,
                    FileType::PlainText,
                    CsvDelimiter::Auto,
                    true,
                    None,
                    &[],
                    &palette,
                    ZoomState::default(),
                    true,
                    &i18n,
                );
            },
        );
        out5.textures_delta.clear();
        assert_eq!(ed.rect_selection(), Some(sel));

        // Copy & Cut via EditorState methods work on the rectangular selection.
        let mut out6 = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            },
            |_ui| {
                assert!(ed.cut_selection(&ctx, &mut text));
            },
        );
        let copied = out6.platform_output.commands.iter().find_map(|cmd| {
            if let egui::OutputCommand::CopyText(s) = cmd {
                Some(s.clone())
            } else {
                None
            }
        });
        out6.textures_delta.clear();
        assert_eq!(copied.as_deref(), Some("bcd\n234\nVWX"));
        assert_eq!(text, "aef\n156\nUYZ");
        // Atomic undo restores all 3 lines at once.
        assert!(ed.undo(&ctx, &mut text));
        assert_eq!(text, "abcdef\n123456\nUVWXYZ");
    }

    #[test]
    fn editor_alt_shift_arrows_rect_typing_paste_escape_and_atomic_undo() {
        let palette = highlighter::test_helpers::dummy_palette();
        let i18n = I18n::default();
        let ctx = egui::Context::default();
        let mut ed = EditorState::new();
        let mut text = "alpha\nbeta\ngamma".to_owned();
        let screen = Rect::from_min_size(pos2(0.0, 0.0), vec2(800.0, 600.0));

        // Frame 1: focus editor at char 0 (line 0, col 0).
        ed.pending_focus = true;
        ed.cursor_char = 0;
        ed.pending_cursor = Some((0, 0));
        let mut out1 = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(screen),
                time: Some(1.0),
                ..Default::default()
            },
            |ui| {
                ed.show_for_file_type(
                    ui,
                    &mut text,
                    FileType::PlainText,
                    CsvDelimiter::Auto,
                    true,
                    None,
                    &[],
                    &palette,
                    ZoomState::default(),
                    true,
                    &i18n,
                );
            },
        );
        out1.textures_delta.clear();

        let alt_shift = Modifiers {
            alt: true,
            shift: true,
            ..Default::default()
        };

        // Frame 2: Alt+Shift+Down twice -> zero-width column caret across all 3 lines at col 0.
        let mut out2 = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(screen),
                time: Some(1.1),
                events: vec![
                    Event::Key {
                        key: Key::ArrowDown,
                        physical_key: None,
                        pressed: true,
                        repeat: false,
                        modifiers: alt_shift,
                    },
                    Event::Key {
                        key: Key::ArrowDown,
                        physical_key: None,
                        pressed: true,
                        repeat: false,
                        modifiers: alt_shift,
                    },
                ],
                ..Default::default()
            },
            |ui| {
                ed.show_for_file_type(
                    ui,
                    &mut text,
                    FileType::PlainText,
                    CsvDelimiter::Auto,
                    true,
                    None,
                    &[],
                    &palette,
                    ZoomState::default(),
                    true,
                    &i18n,
                );
            },
        );
        out2.textures_delta.clear();
        let sel = ed.rect_selection().expect("alt+shift+down created rect sel");
        assert_eq!(sel.row_range(), (0, 2));
        assert_eq!(sel.col_range(), (0, 0));

        // Frame 3: Type "- " into all 3 lines simultaneously.
        let mut out3 = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(screen),
                time: Some(1.2),
                events: vec![Event::Text("- ".to_owned())],
                ..Default::default()
            },
            |ui| {
                let res = ed.show_for_file_type(
                    ui,
                    &mut text,
                    FileType::PlainText,
                    CsvDelimiter::Auto,
                    true,
                    None,
                    &[],
                    &palette,
                    ZoomState::default(),
                    true,
                    &i18n,
                );
                assert!(res.changed);
            },
        );
        out3.textures_delta.clear();
        assert_eq!(text, "- alpha\n- beta\n- gamma");
        assert_eq!(ed.rect_selection().unwrap().col_range(), (2, 2));

        // Frame 4: Paste multi-line prefix row-by-row.
        let mut out4 = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(screen),
                time: Some(1.3),
                events: vec![Event::Paste("1.\n2.\n3.".to_owned())],
                ..Default::default()
            },
            |ui| {
                let res = ed.show_for_file_type(
                    ui,
                    &mut text,
                    FileType::PlainText,
                    CsvDelimiter::Auto,
                    true,
                    None,
                    &[],
                    &palette,
                    ZoomState::default(),
                    true,
                    &i18n,
                );
                assert!(res.changed);
            },
        );
        out4.textures_delta.clear();
        assert_eq!(text, "- 1.alpha\n- 2.beta\n- 3.gamma");

        // Frame 5: Escape exits rectangular selection while keeping editor focus.
        let mut out5 = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(screen),
                time: Some(1.4),
                events: vec![Event::Key {
                    key: Key::Escape,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: Modifiers::NONE,
                }],
                ..Default::default()
            },
            |ui| {
                ed.show_for_file_type(
                    ui,
                    &mut text,
                    FileType::PlainText,
                    CsvDelimiter::Auto,
                    true,
                    None,
                    &[],
                    &palette,
                    ZoomState::default(),
                    true,
                    &i18n,
                );
            },
        );
        out5.textures_delta.clear();
        assert!(ed.rect_selection().is_none());
        assert!(ctx.memory(|m| m.has_focus(EditorState::editor_id())));

        // Two atomic Ctrl+Z undos revert paste, then "- " across all 3 lines.
        assert!(ed.undo(&ctx, &mut text));
        assert_eq!(text, "- alpha\n- beta\n- gamma");
        assert!(ed.undo(&ctx, &mut text));
        assert_eq!(text, "alpha\nbeta\ngamma");
        assert!(ed.redo(&ctx, &mut text));
        assert_eq!(text, "- alpha\n- beta\n- gamma");
    }

    #[test]
    fn editor_alt_drag_on_soft_wrapped_lines_selects_true_visual_rectangle() {
        let palette = highlighter::test_helpers::dummy_palette();
        let i18n = I18n::default();
        let ctx = egui::Context::default();
        let mut ed = EditorState::new();
        let mut text = "- **Drag & Drop**: Drop `.md` / text files anywhere to open them, or drop images into the editor.\n- **Slash Commands**: Type `/` at the start of a line to insert headings, tables, or code blocks.".to_owned();
        // Narrow viewport so each logical line wraps across multiple visual rows.
        let screen = Rect::from_min_size(pos2(0.0, 0.0), vec2(320.0, 600.0));

        let mut out1 = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            },
            |ui| {
                ed.show_for_file_type(
                    ui,
                    &mut text,
                    FileType::Markdown,
                    CsvDelimiter::Auto,
                    true,
                    None,
                    &[],
                    &palette,
                    ZoomState::default(),
                    true,
                    &i18n,
                );
            },
        );
        out1.textures_delta.clear();

        let galley_pos = ed.last_galley_pos.expect("galley_pos cached");
        let galley = ed.cached_galley_for(&text).expect("galley cached");
        assert!(
            galley.rows.len() >= 4,
            "expected wrapped visual rows, got {}",
            galley.rows.len()
        );

        let r0 = &galley.rows[0];
        let r2 = &galley.rows[2];
        let start_pos = pos2(
            galley_pos.x + r0.pos.x + r0.glyphs[4].pos.x + 0.5,
            galley_pos.y + r0.pos.y + r0.size.y * 0.5,
        );
        let end_pos = pos2(
            galley_pos.x + r2.pos.x + r2.glyphs[10].pos.x + 0.5,
            galley_pos.y + r2.pos.y + r2.size.y * 0.5,
        );
        let alt = Modifiers {
            alt: true,
            ..Default::default()
        };

        let mut out2 = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(screen),
                events: vec![
                    Event::ModifiersChanged(alt),
                    Event::PointerMoved(start_pos),
                    Event::PointerButton {
                        pos: start_pos,
                        button: egui::PointerButton::Primary,
                        pressed: true,
                        modifiers: alt,
                    },
                ],
                ..Default::default()
            },
            |ui| {
                ed.show_for_file_type(
                    ui,
                    &mut text,
                    FileType::Markdown,
                    CsvDelimiter::Auto,
                    true,
                    None,
                    &[],
                    &palette,
                    ZoomState::default(),
                    true,
                    &i18n,
                );
            },
        );
        out2.textures_delta.clear();

        let mut out3 = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(screen),
                events: vec![
                    Event::PointerMoved(end_pos),
                    Event::PointerButton {
                        pos: end_pos,
                        button: egui::PointerButton::Primary,
                        pressed: false,
                        modifiers: alt,
                    },
                ],
                ..Default::default()
            },
            |ui| {
                ed.show_for_file_type(
                    ui,
                    &mut text,
                    FileType::Markdown,
                    CsvDelimiter::Auto,
                    true,
                    None,
                    &[],
                    &palette,
                    ZoomState::default(),
                    true,
                    &i18n,
                );
            },
        );
        out3.textures_delta.clear();

        let sel = ed.rect_selection().expect("wrapped rect selection active");
        // Must stay a narrow 6-column vertical box across visual rows 0..=2,
        // NOT expand into logical-line columns 50+ across wrapped rows.
        assert_eq!(sel.row_range(), (0, 2));
        assert_eq!(sel.col_range(), (4, 10));

        let spans = resolve_row_spans(&text, Some(&galley));
        let extracted = extract_rect_text(&text, &spans, sel);
        let extracted_lines: Vec<&str> = extracted.split('\n').collect();
        assert_eq!(extracted_lines.len(), 3);
        for line in &extracted_lines {
            assert!(line.chars().count() <= 6, "unexpected wide slice: {line:?}");
        }
    }

    #[test]
    fn editor_ctrl_click_multi_cursor_typing_toggle_off_and_atomic_undo() {
        let ctx = egui::Context::default();
        let mut ed = EditorState::new();
        let mut text = "alpha\nbeta\ngamma".to_owned();
        let original = text.clone();
        let palette = highlighter::test_helpers::dummy_palette();
        let i18n = I18n::default();
        let screen = Rect::from_min_size(pos2(0.0, 0.0), vec2(520.0, 260.0));

        let run_frame = |ed: &mut EditorState, text: &mut String, events: Vec<Event>| {
            let mut out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(screen),
                    events,
                    ..Default::default()
                },
                |ui| {
                    ed.show_for_file_type(
                        ui,
                        text,
                        FileType::Markdown,
                        CsvDelimiter::Auto,
                        true,
                        None,
                        &[],
                        &palette,
                        ZoomState::default(),
                        true,
                        &i18n,
                    );
                },
            );
            out.textures_delta.clear();
        };

        // Frame 1: initial layout + cache galley.
        run_frame(&mut ed, &mut text, vec![]);
        let galley_pos = ed.last_galley_pos.expect("galley_pos cached");
        let galley = ed.cached_galley_for(&text).expect("galley cached");
        assert!(galley.rows.len() >= 3);

        let pos_at = |row_idx: usize, col: usize| {
            let r = &galley.rows[row_idx];
            let x = if col < r.glyphs.len() {
                r.glyphs[col].pos.x + 0.5
            } else {
                r.size.x + 1.0
            };
            pos2(
                galley_pos.x + r.pos.x + x,
                galley_pos.y + r.pos.y + r.size.y * 0.5,
            )
        };

        let p0 = pos_at(0, 0);
        let p1 = pos_at(1, 0);
        let p2 = pos_at(2, 0);
        let ctrl = Modifiers {
            ctrl: true,
            command: true,
            ..Default::default()
        };

        // Focus editor at (0, 0).
        run_frame(
            &mut ed,
            &mut text,
            vec![
                Event::PointerMoved(p0),
                Event::PointerButton {
                    pos: p0,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: Modifiers::NONE,
                },
            ],
        );
        run_frame(
            &mut ed,
            &mut text,
            vec![Event::PointerButton {
                pos: p0,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: Modifiers::NONE,
            }],
        );
        assert!(ed.multi_selection().is_none());

        // Ctrl+Click row 1 col 0 -> 2 carets.
        run_frame(
            &mut ed,
            &mut text,
            vec![
                Event::ModifiersChanged(ctrl),
                Event::PointerMoved(p1),
                Event::PointerButton {
                    pos: p1,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: ctrl,
                },
            ],
        );
        run_frame(
            &mut ed,
            &mut text,
            vec![Event::PointerButton {
                pos: p1,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: ctrl,
            }],
        );
        assert_eq!(ed.multi_selection().expect("2 carets").len(), 2);

        // Ctrl+Click row 2 col 0 -> 3 carets.
        run_frame(
            &mut ed,
            &mut text,
            vec![
                Event::PointerMoved(p2),
                Event::PointerButton {
                    pos: p2,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: ctrl,
                },
            ],
        );
        run_frame(
            &mut ed,
            &mut text,
            vec![Event::PointerButton {
                pos: p2,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: ctrl,
            }],
        );
        assert_eq!(ed.multi_selection().expect("3 carets").len(), 3);

        // Ctrl+Click row 1 col 0 again -> toggles that caret off (back to 2 carets: row 0 & row 2).
        run_frame(
            &mut ed,
            &mut text,
            vec![
                Event::PointerMoved(p1),
                Event::PointerButton {
                    pos: p1,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: ctrl,
                },
            ],
        );
        run_frame(
            &mut ed,
            &mut text,
            vec![Event::PointerButton {
                pos: p1,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: ctrl,
            }],
        );
        assert_eq!(ed.multi_selection().expect("2 carets after toggle").len(), 2);

        // Type "- " at both remaining carets.
        run_frame(
            &mut ed,
            &mut text,
            vec![
                Event::ModifiersChanged(Modifiers::NONE),
                Event::Text("- ".to_owned()),
            ],
        );
        assert_eq!(text, "- alpha\nbeta\n- gamma");
        assert_eq!(ed.multi_selection().expect("still 2 carets").len(), 2);

        // Escape collapses multi-selection to single cursor.
        run_frame(
            &mut ed,
            &mut text,
            vec![Event::Key {
                key: Key::Escape,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: Modifiers::NONE,
            }],
        );
        assert!(ed.multi_selection().is_none());

        // Single atomic undo reverts both lines at once.
        assert!(ed.undo(&ctx, &mut text));
        assert_eq!(text, original);
    }

    #[test]
    fn editor_ctrl_drag_disjoint_multi_selection_paste_and_right_click_preserve() {
        let ctx = egui::Context::default();
        let mut ed = EditorState::new();
        let mut text = "one two three\nfour five six".to_owned();
        let palette = highlighter::test_helpers::dummy_palette();
        let i18n = I18n::default();
        let screen = Rect::from_min_size(pos2(0.0, 0.0), vec2(520.0, 260.0));

        let run_frame = |ed: &mut EditorState, text: &mut String, events: Vec<Event>| -> Vec<egui::OutputCommand> {
            let mut out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(screen),
                    events,
                    ..Default::default()
                },
                |ui| {
                    ed.show_for_file_type(
                        ui,
                        text,
                        FileType::Markdown,
                        CsvDelimiter::Auto,
                        true,
                        None,
                        &[],
                        &palette,
                        ZoomState::default(),
                        true,
                        &i18n,
                    );
                },
            );
            let cmds = out.platform_output.commands.clone();
            out.textures_delta.clear();
            cmds
        };

        run_frame(&mut ed, &mut text, vec![]);
        let galley_pos = ed.last_galley_pos.expect("galley_pos cached");
        let galley = ed.cached_galley_for(&text).expect("galley cached");

        let pos_at = |row_idx: usize, col: usize| {
            let r = &galley.rows[row_idx];
            let x = if col < r.glyphs.len() {
                r.glyphs[col].pos.x + 0.5
            } else {
                r.size.x + 1.0
            };
            pos2(
                galley_pos.x + r.pos.x + x,
                galley_pos.y + r.pos.y + r.size.y * 0.5,
            )
        };

        // Pre-select "one" [0..3] via pending cursor and focus editor.
        ed.cursor_char = 3;
        ed.selection_range = Some((0, 3));
        ed.pending_cursor = Some((0, 3));
        ed.pending_focus = true;
        run_frame(&mut ed, &mut text, vec![]);

        let ctrl = Modifiers {
            ctrl: true,
            command: true,
            ..Default::default()
        };
        let drag_start = pos_at(1, 5); // start of "five"
        let drag_end = pos_at(1, 9); // end of "five"

        // Ctrl+Drag across "five" on row 1.
        run_frame(
            &mut ed,
            &mut text,
            vec![
                Event::ModifiersChanged(ctrl),
                Event::PointerMoved(drag_start),
                Event::PointerButton {
                    pos: drag_start,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: ctrl,
                },
            ],
        );
        assert!(ed.multi_drag_active);
        run_frame(
            &mut ed,
            &mut text,
            vec![
                Event::PointerMoved(drag_end),
                Event::PointerButton {
                    pos: drag_end,
                    button: egui::PointerButton::Primary,
                    pressed: false,
                    modifiers: ctrl,
                },
            ],
        );
        assert!(!ed.multi_drag_active);

        let ms = ed.multi_selection().expect("disjoint multi-selection active").clone();
        assert_eq!(ms.len(), 2);
        assert_eq!(
            extract_multi_text(&text, &ms).as_deref(),
            Some("one\nfive")
        );

        // Right-click must preserve the multi-selection.
        run_frame(
            &mut ed,
            &mut text,
            vec![
                Event::ModifiersChanged(Modifiers::NONE),
                Event::PointerMoved(drag_start),
                Event::PointerButton {
                    pos: drag_start,
                    button: egui::PointerButton::Secondary,
                    pressed: true,
                    modifiers: Modifiers::NONE,
                },
            ],
        );
        assert_eq!(ed.multi_selection(), Some(&ms));

        // Copy emits joined multi-selection text.
        let copy_cmds = run_frame(&mut ed, &mut text, vec![Event::Copy]);
        assert!(
            copy_cmds
                .iter()
                .any(|c| matches!(c, egui::OutputCommand::CopyText(s) if s == "one\nfive")),
            "expected CopyText(\"one\\nfive\"), got {copy_cmds:?}"
        );

        // Paste 2 lines -> distributes into the 2 disjoint selections.
        run_frame(&mut ed, &mut text, vec![Event::Paste("FIRST\nSECOND".to_owned())]);
        assert_eq!(text, "FIRST two three\nfour SECOND six");
    }

    #[test]
    fn editor_ctrl_d_and_ctrl_shift_arrows_multi_selection() {
        let ctx = egui::Context::default();
        let mut ed = EditorState::new();
        let mut text = "foo bar foo\nbaz foo".to_owned();
        let palette = highlighter::test_helpers::dummy_palette();
        let i18n = I18n::default();
        let screen = Rect::from_min_size(pos2(0.0, 0.0), vec2(520.0, 260.0));

        let run_frame = |ed: &mut EditorState, text: &mut String, events: Vec<Event>| {
            let mut out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(screen),
                    events,
                    ..Default::default()
                },
                |ui| {
                    ed.show_for_file_type(
                        ui,
                        text,
                        FileType::Markdown,
                        CsvDelimiter::Auto,
                        true,
                        None,
                        &[],
                        &palette,
                        ZoomState::default(),
                        true,
                        &i18n,
                    );
                },
            );
            out.textures_delta.clear();
        };

        // Focus editor at char 1 (inside first "foo").
        ed.cursor_char = 1;
        ed.pending_cursor = Some((1, 1));
        ed.pending_focus = true;
        run_frame(&mut ed, &mut text, vec![]);

        let ctrl = Modifiers {
            ctrl: true,
            command: true,
            ..Default::default()
        };
        let ctrl_shift = Modifiers {
            ctrl: true,
            command: true,
            shift: true,
            ..Default::default()
        };
        let ctrl_d = Event::Key {
            key: Key::D,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: ctrl,
        };

        // 1st Ctrl+D selects first "foo".
        run_frame(&mut ed, &mut text, vec![ctrl_d.clone()]);
        assert!(ed.multi_selection().is_none());
        assert_eq!(ed.selection_range, Some((0, 3)));

        // 2nd & 3rd Ctrl+D add the other two "foo"s.
        run_frame(&mut ed, &mut text, vec![ctrl_d.clone()]);
        assert_eq!(ed.multi_selection().expect("2 foos").len(), 2);
        run_frame(&mut ed, &mut text, vec![ctrl_d]);
        assert_eq!(ed.multi_selection().expect("3 foos").len(), 3);

        // Replace all 3 occurrences by typing "qux".
        run_frame(&mut ed, &mut text, vec![Event::Text("qux".to_owned())]);
        assert_eq!(text, "qux bar qux\nbaz qux");

        // Ctrl+Shift+ArrowLeft selects all 3 "qux" words back.
        run_frame(
            &mut ed,
            &mut text,
            vec![Event::Key {
                key: Key::ArrowLeft,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: ctrl_shift,
            }],
        );
        let ms = ed.multi_selection().expect("3 qux words selected");
        assert_eq!(
            extract_multi_text(&text, ms).as_deref(),
            Some("qux\nqux\nqux")
        );
    }

    #[test]
    fn editor_alt_drag_downward_creates_blinking_multi_cursors_and_types_at_all_fronts() {
        let ctx = egui::Context::default();
        let palette = highlighter::test_helpers::dummy_palette();
        crate::theme::apply_egui_visuals(&ctx, &palette);
        let i18n = I18n::default();
        let mut ed = EditorState::new();
        let mut text = "alpha\nbeta\ngamma".to_owned();
        let original = text.clone();
        let screen = Rect::from_min_size(pos2(0.0, 0.0), vec2(520.0, 260.0));
        let caret_color = palette.editor.caret.to_color32();

        let count_caret_lines = |shapes: &[egui::epaint::ClippedShape]| -> usize {
            fn walk(shape: &egui::Shape, color: egui::Color32) -> usize {
                match shape {
                    egui::Shape::LineSegment { points, stroke }
                        if stroke.color == color
                            && (points[0].x - points[1].x).abs() < 0.1
                            && (points[1].y - points[0].y).abs() >= 6.0 =>
                    {
                        1
                    }
                    egui::Shape::Vec(v) => v.iter().map(|s| walk(s, color)).sum(),
                    _ => 0,
                }
            }
            shapes.iter().map(|cs| walk(&cs.shape, caret_color)).sum()
        };

        let run_frame =
            |ed: &mut EditorState, text: &mut String, time: f64, events: Vec<Event>| -> usize {
                let mut out = ctx.run_ui(
                    egui::RawInput {
                        screen_rect: Some(screen),
                        time: Some(time),
                        focused: true,
                        events,
                        ..Default::default()
                    },
                    |ui| {
                        ed.show_for_file_type(
                            ui,
                            text,
                            FileType::Markdown,
                            CsvDelimiter::Auto,
                            true,
                            None,
                            &[],
                            &palette,
                            ZoomState::default(),
                            true,
                            &i18n,
                        );
                    },
                );
                let carets = count_caret_lines(&out.shapes);
                out.textures_delta.clear();
                carets
            };

        // Frame 1: warm layout (editor intentionally unfocused before Alt+drag).
        run_frame(&mut ed, &mut text, 1.0, vec![]);
        assert!(!ctx.memory(|m| m.has_focus(EditorState::editor_id())));
        let galley_pos = ed.last_galley_pos.expect("galley_pos cached");
        let galley = ed.cached_galley_for(&text).expect("galley cached");
        assert_eq!(galley.rows.len(), 3);

        let r0 = &galley.rows[0];
        let r2 = &galley.rows[2];
        // Click slightly left of col 0 midpoint, then drag straight down with +1.5px horizontal jitter.
        let start_pos = pos2(
            galley_pos.x + r0.pos.x + 1.0,
            galley_pos.y + r0.pos.y + r0.size.y * 0.5,
        );
        let end_pos = pos2(
            start_pos.x + 1.5,
            galley_pos.y + r2.pos.y + r2.size.y * 0.5,
        );
        let alt = Modifiers {
            alt: true,
            ..Default::default()
        };

        // Press Alt + Left Mouse at row 0 col 0.
        run_frame(
            &mut ed,
            &mut text,
            1.1,
            vec![
                Event::ModifiersChanged(alt),
                Event::PointerMoved(start_pos),
                Event::PointerButton {
                    pos: start_pos,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: alt,
                },
            ],
        );
        assert!(ed.rect_drag_active);
        assert!(ctx.memory(|m| m.has_focus(EditorState::editor_id())));

        // Drag straight downward across 3 rows (with minor x jitter).
        let drag_carets = run_frame(
            &mut ed,
            &mut text,
            1.2,
            vec![Event::PointerMoved(end_pos)],
        );
        assert_eq!(drag_carets, 3, "all 3 rows show solid carets while dragging");
        assert!(ctx.memory(|m| m.has_focus(EditorState::editor_id())));

        // Release mouse -> converts to 3-cursor MultiSelection, keeps editor focus, all 3 carets on.
        let release_carets = run_frame(
            &mut ed,
            &mut text,
            1.3,
            vec![
                Event::PointerButton {
                    pos: end_pos,
                    button: egui::PointerButton::Primary,
                    pressed: false,
                    modifiers: alt,
                },
                Event::ModifiersChanged(Modifiers::NONE),
            ],
        );
        assert!(!ed.rect_drag_active);
        assert!(ed.rect_selection().is_none());
        assert_eq!(ed.multi_selection().expect("3 multi-cursors").len(), 3);
        assert!(ctx.memory(|m| m.has_focus(EditorState::editor_id())));
        assert_eq!(release_carets, 3, "exactly 3 carets visible on release (no extra TextEdit cursor)");

        // Blink cycle: during off phase (t = 1.3 + 0.65 = 1.95), all 3 carets hide together.
        let off_carets = run_frame(&mut ed, &mut text, 1.95, vec![]);
        assert_eq!(off_carets, 0, "all 3 carets blink off in unison");

        // Next on phase (t = 1.3 + 1.15 = 2.45): all 3 carets reappear together.
        let on_carets = run_frame(&mut ed, &mut text, 2.45, vec![]);
        assert_eq!(on_carets, 3, "all 3 carets blink back on in unison");

        // Typing affects all 3 cursor fronts immediately and resets carets to visible.
        let typed_carets = run_frame(&mut ed, &mut text, 2.5, vec![Event::Text("- ".to_owned())]);
        assert_eq!(text, "- alpha\n- beta\n- gamma");
        assert_eq!(ed.multi_selection().expect("still 3 carets").len(), 3);
        assert_eq!(typed_carets, 3);

        // Escape exits multi-cursor while keeping focus; single undo reverts all 3 lines.
        run_frame(
            &mut ed,
            &mut text,
            2.6,
            vec![Event::Key {
                key: Key::Escape,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: Modifiers::NONE,
            }],
        );
        assert!(ed.multi_selection().is_none());
        assert!(ctx.memory(|m| m.has_focus(EditorState::editor_id())));
        assert!(ed.undo(&ctx, &mut text));
        assert_eq!(text, original);
    }

    #[test]
    fn editor_alt_drag_area_supports_tab_indent_shift_tab_delete_and_typing_replacement() {
        let ctx = egui::Context::default();
        let palette = highlighter::test_helpers::dummy_palette();
        crate::theme::apply_egui_visuals(&ctx, &palette);
        let i18n = I18n::default();
        let mut ed = EditorState::new();
        let mut text = "abcdef\n123456\nUVWXYZ".to_owned();
        let screen = Rect::from_min_size(pos2(0.0, 0.0), vec2(600.0, 300.0));

        let run_frame = |ed: &mut EditorState, text: &mut String, time: f64, events: Vec<Event>| {
            let mut out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(screen),
                    time: Some(time),
                    focused: true,
                    events,
                    ..Default::default()
                },
                |ui| {
                    ed.show_for_file_type(
                        ui,
                        text,
                        FileType::Markdown,
                        CsvDelimiter::Auto,
                        true,
                        None,
                        &[],
                        &palette,
                        ZoomState::default(),
                        true,
                        &i18n,
                    );
                },
            );
            out.textures_delta.clear();
        };

        run_frame(&mut ed, &mut text, 1.0, vec![]);
        let galley_pos = ed.last_galley_pos.expect("galley_pos cached");
        let galley = ed.cached_galley_for(&text).expect("galley cached");
        let r0 = &galley.rows[0];
        let r2 = &galley.rows[2];
        let start_pos = pos2(
            galley_pos.x + r0.pos.x + r0.glyphs[1].pos.x + 0.5,
            galley_pos.y + r0.pos.y + r0.size.y * 0.5,
        );
        let end_pos = pos2(
            galley_pos.x + r2.pos.x + r2.glyphs[4].pos.x + 0.5,
            galley_pos.y + r2.pos.y + r2.size.y * 0.5,
        );
        let alt = Modifiers {
            alt: true,
            ..Default::default()
        };

        // Alt+drag area (rows 0..=2, cols 1..4 -> "bcd" / "234" / "VWX").
        run_frame(
            &mut ed,
            &mut text,
            1.1,
            vec![
                Event::ModifiersChanged(alt),
                Event::PointerMoved(start_pos),
                Event::PointerButton {
                    pos: start_pos,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: alt,
                },
            ],
        );
        run_frame(&mut ed, &mut text, 1.2, vec![Event::PointerMoved(end_pos)]);
        run_frame(
            &mut ed,
            &mut text,
            1.3,
            vec![
                Event::PointerButton {
                    pos: end_pos,
                    button: egui::PointerButton::Primary,
                    pressed: false,
                    modifiers: alt,
                },
                Event::ModifiersChanged(Modifiers::NONE),
            ],
        );
        assert!(ctx.memory(|m| m.has_focus(EditorState::editor_id())));
        let sel = ed.rect_selection().expect("rect area selected");
        assert_eq!(sel.row_range(), (0, 2));
        assert_eq!(sel.col_range(), (1, 4));

        // Tab indents the selected area's lines, keeps editor focus, and preserves the box selection shifted right.
        run_frame(
            &mut ed,
            &mut text,
            1.4,
            vec![Event::Key {
                key: Key::Tab,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: Modifiers::NONE,
            }],
        );
        assert_eq!(text, "    abcdef\n    123456\n    UVWXYZ");
        assert!(ctx.memory(|m| m.has_focus(EditorState::editor_id())));
        let indented_sel = ed.rect_selection().expect("rect selection preserved after Tab");
        assert_eq!(indented_sel.row_range(), (0, 2));
        assert_eq!(indented_sel.col_range(), (5, 8));

        // Shift+Tab outdents the area and shifts the box back to (1, 4).
        run_frame(
            &mut ed,
            &mut text,
            1.5,
            vec![Event::Key {
                key: Key::Tab,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: Modifiers::SHIFT,
            }],
        );
        assert_eq!(text, "abcdef\n123456\nUVWXYZ");
        assert!(ctx.memory(|m| m.has_focus(EditorState::editor_id())));
        assert_eq!(ed.rect_selection().expect("rect preserved after Shift+Tab").col_range(), (1, 4));

        // Del deletes ONLY the selected rectangular area.
        run_frame(
            &mut ed,
            &mut text,
            1.6,
            vec![Event::Key {
                key: Key::Delete,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: Modifiers::NONE,
            }],
        );
        assert_eq!(text, "aef\n156\nUYZ");

        // Undo and re-drag area, then type "XY" to replace only the selected rectangular area.
        assert!(ed.undo(&ctx, &mut text));
        assert_eq!(text, "abcdef\n123456\nUVWXYZ");
        run_frame(&mut ed, &mut text, 1.7, vec![]);
        run_frame(
            &mut ed,
            &mut text,
            1.8,
            vec![
                Event::ModifiersChanged(alt),
                Event::PointerMoved(start_pos),
                Event::PointerButton {
                    pos: start_pos,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: alt,
                },
            ],
        );
        run_frame(&mut ed, &mut text, 1.9, vec![Event::PointerMoved(end_pos)]);
        run_frame(
            &mut ed,
            &mut text,
            2.0,
            vec![
                Event::PointerButton {
                    pos: end_pos,
                    button: egui::PointerButton::Primary,
                    pressed: false,
                    modifiers: alt,
                },
                Event::ModifiersChanged(Modifiers::NONE),
            ],
        );
        run_frame(&mut ed, &mut text, 2.1, vec![Event::Text("XY".to_owned())]);
        assert_eq!(text, "aXYef\n1XY56\nUXYYZ");

        // Modified Tab (e.g. Alt still held) must never leak a single-row `\t` into TextEdit.
        let alt_tab = Event::Key {
            key: Key::Tab,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: alt,
        };
        run_frame(&mut ed, &mut text, 2.2, vec![alt_tab]);
        assert_eq!(text, "aXYef\n1XY56\nUXYYZ");

        // IME Commit (e.g. CJK input on Windows) must apply to all rows/cursors, not just the head row.
        run_frame(
            &mut ed,
            &mut text,
            2.3,
            vec![Event::Ime(egui::ImeEvent::Commit("中".to_owned()))],
        );
        assert_eq!(text, "aXY中ef\n1XY中56\nUXY中YZ");
    }

    #[test]
    fn build_fenced_mermaid_insertion_handles_empty_midline_and_newlines() {
        let body = "flowchart TD\n    A --> B\n";

        // 1. Empty document: no leading newline, clean trailing newline, caret inside body.
        let (snippet, caret) = build_fenced_mermaid_insertion("", 0, 0, body);
        assert_eq!(snippet, "```mermaid\nflowchart TD\n    A --> B\n```\n");
        assert_eq!(caret, "```mermaid\n".chars().count());
        assert!(snippet[caret..].starts_with("flowchart TD"));

        // 2. Mid-line cursor: adds leading and trailing newlines so fence starts at column 0
        //    and following text is not glued to the closing fence.
        let text = "Hello world";
        let (snippet, caret) = build_fenced_mermaid_insertion(text, 5, 5, body);
        assert_eq!(snippet, "\n```mermaid\nflowchart TD\n    A --> B\n```\n");
        let mut combined = text.to_owned();
        combined.replace_range(5..5, &snippet);
        assert_eq!(
            combined,
            "Hello\n```mermaid\nflowchart TD\n    A --> B\n```\n world"
        );
        assert!(combined[char_to_byte(&combined, 5 + caret)..].starts_with("flowchart TD"));

        // 3. Cursor at start of a fresh line after trailing newline: no extra leading newline.
        let text = "# Heading\n";
        let (snippet, caret) = build_fenced_mermaid_insertion(text, text.len(), text.len(), body);
        assert_eq!(snippet, "```mermaid\nflowchart TD\n    A --> B\n```\n");
        assert_eq!(caret, "```mermaid\n".chars().count());

        // 4. Cursor before an existing newline: avoids doubling the trailing newline.
        let text = "Intro\nNext paragraph";
        let (snippet, _) = build_fenced_mermaid_insertion(text, 5, 5, body);
        let mut combined = text.to_owned();
        combined.replace_range(5..5, &snippet);
        assert_eq!(
            combined,
            "Intro\n```mermaid\nflowchart TD\n    A --> B\n```\nNext paragraph"
        );
    }

    #[test]
    fn insert_mermaid_block_places_caret_in_body_focuses_and_records_undo() {
        let ctx = egui::Context::default();
        let mut ed = EditorState::new();
        let mut text = "Notes: draft".to_owned();
        ed.cursor_char = 6; // mid-line right after "Notes:"
        ed.selection_range = None;

        let body = "sequenceDiagram\n    Alice->>Bob: Hi\n";
        assert!(ed.insert_mermaid_block(&mut text, body));
        assert_eq!(
            text,
            "Notes:\n```mermaid\nsequenceDiagram\n    Alice->>Bob: Hi\n```\n draft"
        );
        assert!(ed.pending_focus);
        assert!(ed.pending_scroll_to_cursor);
        assert!(ed.selection_range.is_none());
        let caret_byte = char_to_byte(&text, ed.cursor_char);
        assert!(
            text[caret_byte..].starts_with("sequenceDiagram"),
            "caret should land at start of inserted diagram body, got {:?}",
            &text[caret_byte..]
        );

        // Undo must cleanly restore the original text and cursor.
        assert!(ed.can_undo(&ctx, &text));
        assert!(ed.undo(&ctx, &mut text));
        assert_eq!(text, "Notes: draft");
        assert_eq!(ed.cursor_char, 6);
    }
}
