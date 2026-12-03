use egui::layers::ShapeIdx;
use egui::{Color32, CornerRadius, Key, Pos2, Rect, Shape, Stroke, pos2};

use crate::editor::undo::TextPatch;
use crate::model::ThemePalette;

/// 0-based visual `(row, col)` coordinate in the editor's laid-out galley.
///
/// Operating in visual rows ensures rectangular selection stays a true vertical box even
/// when long paragraphs soft-wrap across multiple visual rows, while behaving 1:1 with
/// logical lines whenever lines are unwrapped.
///
/// `col` counts Unicode scalar values (`char`s) from the start of the visual row and may
/// exceed the row's current length (virtual column space) so dragging across short or
/// empty lines stays aligned.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GridPos {
    pub row: usize,
    pub col: usize,
}

/// Byte/char range of a single visual row in the document text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RowSpan {
    /// Start byte offset in `text`.
    pub start_byte: usize,
    /// Exclusive end byte offset of visible content (excluding trailing `\r` and `\n`).
    pub end_byte: usize,
    /// Start `CCursor` char index in `text`.
    pub start_char: usize,
    /// True if this row terminates a logical line (`ends_with_newline` or final row).
    pub is_line_end: bool,
}

/// Rectangular (column/box) text selection defined by an anchor corner and a moving head corner.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RectSelection {
    pub anchor: GridPos,
    pub head: GridPos,
}

impl RectSelection {
    pub fn new(anchor: GridPos, head: GridPos) -> Self {
        Self { anchor, head }
    }

    /// Inclusive `(min_row, max_row)` 0-based visual row bounds.
    pub fn row_range(&self) -> (usize, usize) {
        (
            self.anchor.row.min(self.head.row),
            self.anchor.row.max(self.head.row),
        )
    }

    /// Half-open `[min_col, max_col)` 0-based character column bounds.
    pub fn col_range(&self) -> (usize, usize) {
        (
            self.anchor.col.min(self.head.col),
            self.anchor.col.max(self.head.col),
        )
    }

    pub fn is_zero_width(&self) -> bool {
        self.anchor.col == self.head.col
    }

    /// True if the rectangle spans multiple rows OR has a non-zero column width.
    pub fn is_meaningful(&self) -> bool {
        self.anchor != self.head
    }

    /// Clamp row indices against the current visual row count so edits/resizes stay in range.
    pub fn clamped_to_row_count(&self, row_count: usize) -> Self {
        let max_row = row_count.saturating_sub(1);
        Self {
            anchor: GridPos {
                row: self.anchor.row.min(max_row),
                col: self.anchor.col,
            },
            head: GridPos {
                row: self.head.row.min(max_row),
                col: self.head.col,
            },
        }
    }
}

/// Build `RowSpan` entries by splitting on logical `\n` lines (fallback when no galley is cached).
pub fn row_spans_logical(text: &str) -> Vec<RowSpan> {
    let bytes = text.as_bytes();
    let mut spans = Vec::new();
    let mut start_byte = 0usize;
    let mut start_char = 0usize;
    let mut char_count = 0usize;

    for (bi, ch) in text.char_indices() {
        if ch == '\n' {
            let end_byte = if bi > start_byte && bytes[bi - 1] == b'\r' {
                bi - 1
            } else {
                bi
            };
            spans.push(RowSpan {
                start_byte,
                end_byte,
                start_char,
                is_line_end: true,
            });
            start_byte = bi + 1;
            char_count += 1;
            start_char = char_count;
        } else {
            char_count += 1;
        }
    }

    let end_byte = if bytes.len() > start_byte && bytes[bytes.len() - 1] == b'\r' {
        bytes.len() - 1
    } else {
        bytes.len()
    };
    spans.push(RowSpan {
        start_byte,
        end_byte,
        start_char,
        is_line_end: true,
    });
    spans
}

/// Build visual `RowSpan` entries matching `galley.rows` (falling back to logical lines if
/// `galley` is absent or out of sync with `text`).
pub fn resolve_row_spans(text: &str, galley: Option<&egui::Galley>) -> Vec<RowSpan> {
    let Some(galley) = galley else {
        return row_spans_logical(text);
    };
    if galley.rows.is_empty() || galley.text() != text {
        return row_spans_logical(text);
    }

    let mut char_offsets: Vec<usize> = text.char_indices().map(|(bi, _)| bi).collect();
    char_offsets.push(text.len());
    let total_chars = char_offsets.len() - 1;
    let num_rows = galley.rows.len();

    let mut spans = Vec::with_capacity(num_rows);
    let mut cur_char = 0usize;

    for (ri, row) in galley.rows.iter().enumerate() {
        let start_char = cur_char.min(total_chars);
        let end_char = (start_char + row.glyphs.len()).min(total_chars);

        let start_byte = char_offsets[start_char];
        let mut end_byte = char_offsets[end_char];
        if end_byte > start_byte && text.as_bytes()[end_byte - 1] == b'\r' {
            end_byte -= 1;
        }

        spans.push(RowSpan {
            start_byte,
            end_byte,
            start_char,
            is_line_end: row.ends_with_newline || ri + 1 == num_rows,
        });

        cur_char = end_char + usize::from(row.ends_with_newline);
    }

    if spans.is_empty() {
        spans.push(RowSpan {
            start_byte: 0,
            end_byte: 0,
            start_char: 0,
            is_line_end: true,
        });
    }
    spans
}

fn slice_col_to_byte(row_text: &str, col: usize) -> usize {
    if col == 0 {
        return 0;
    }
    row_text
        .char_indices()
        .nth(col)
        .map_or(row_text.len(), |(bi, _)| bi)
}

/// Convert a 0-based `CCursor` char index into a 0-based visual `GridPos`.
pub fn char_index_to_grid(text: &str, galley: Option<&egui::Galley>, char_idx: usize) -> GridPos {
    let spans = resolve_row_spans(text, galley);
    for (ri, span) in spans.iter().enumerate() {
        let row_chars = text[span.start_byte..span.end_byte].chars().count();
        let row_end_char = span.start_char + row_chars;
        if char_idx <= row_end_char {
            // Prefer the next wrapped row's col 0 only when `char_idx` equals its start and this
            // row did not end with a newline (soft-wrap boundary).
            if char_idx == row_end_char && !span.is_line_end && ri + 1 < spans.len() {
                return GridPos {
                    row: ri + 1,
                    col: 0,
                };
            }
            return GridPos {
                row: ri,
                col: char_idx.saturating_sub(span.start_char),
            };
        }
    }
    let last_ri = spans.len().saturating_sub(1);
    let last_span = spans[last_ri];
    GridPos {
        row: last_ri,
        col: text[last_span.start_byte..last_span.end_byte].chars().count(),
    }
}

/// Convert a 0-based visual `GridPos` into a `CCursor` char index clamped to the row's length.
pub fn grid_to_char_index(text: &str, galley: Option<&egui::Galley>, pos: GridPos) -> usize {
    let spans = resolve_row_spans(text, galley);
    grid_to_char_index_with_spans(text, &spans, pos)
}

pub fn grid_to_char_index_with_spans(text: &str, spans: &[RowSpan], pos: GridPos) -> usize {
    let target_row = pos.row.min(spans.len().saturating_sub(1));
    let span = spans[target_row];
    let row_chars = text[span.start_byte..span.end_byte].chars().count();
    span.start_char + pos.col.min(row_chars)
}

/// Convert each visual row of `sel` into a `(anchor_char, head_char)` pair clamped to that row's
/// content, returning `(row_char_spans, primary_index)`.
pub fn rect_to_row_char_spans(
    text: &str,
    spans: &[RowSpan],
    sel: RectSelection,
) -> (Vec<(usize, usize)>, usize) {
    if spans.is_empty() {
        return (Vec::new(), 0);
    }
    let (min_row, max_row) = sel.row_range();
    let last = max_row.min(spans.len().saturating_sub(1));
    let first = min_row.min(last);
    let target_head_row = sel.head.row.clamp(first, last);

    let mut out = Vec::with_capacity(last - first + 1);
    let mut primary_idx = 0usize;
    for row in first..=last {
        let anchor_c = grid_to_char_index_with_spans(
            text,
            spans,
            GridPos {
                row,
                col: sel.anchor.col,
            },
        );
        let head_c = grid_to_char_index_with_spans(
            text,
            spans,
            GridPos {
                row,
                col: sel.head.col,
            },
        );
        if row == target_head_row {
            primary_idx = out.len();
        }
        out.push((anchor_c, head_c));
    }
    (out, primary_idx)
}

/// Extend or move `sel.head` in response to `Alt + Shift + Arrow` keys.
pub fn move_rect_head(row_count: usize, sel: RectSelection, key: Key) -> RectSelection {
    let max_row = row_count.saturating_sub(1);
    let mut head = sel.head;
    match key {
        Key::ArrowUp => {
            head.row = head.row.saturating_sub(1);
        }
        Key::ArrowDown => {
            head.row = (head.row + 1).min(max_row);
        }
        Key::ArrowLeft => {
            head.col = head.col.saturating_sub(1);
        }
        Key::ArrowRight => {
            head.col = head.col.saturating_add(1);
        }
        _ => {}
    }
    RectSelection {
        anchor: sel.anchor,
        head,
    }
}

/// Extract the rectangular text block, joining each visual row's `[min_col..max_col)` slice with `\n`.
pub fn extract_rect_text(text: &str, spans: &[RowSpan], sel: RectSelection) -> String {
    let (min_col, max_col) = sel.col_range();
    if min_col >= max_col || spans.is_empty() {
        return String::new();
    }
    let (min_row, max_row) = sel.row_range();
    let last = max_row.min(spans.len().saturating_sub(1));
    let first = min_row.min(last);

    let mut out = String::new();
    for (idx, span) in spans[first..=last].iter().enumerate() {
        if idx > 0 {
            out.push('\n');
        }
        let row_str = &text[span.start_byte..span.end_byte];
        let b0 = slice_col_to_byte(row_str, min_col);
        let b1 = slice_col_to_byte(row_str, max_col);
        if b0 < b1 {
            out.push_str(&row_str[b0..b1]);
        }
    }
    out
}

/// Replace `[min_col..max_col)` across visual rows `min_row..=max_row` with `replacement`.
///
/// - Single-line `replacement` (no `\n`) is applied to every selected visual row.
/// - Multi-line `replacement` applies line `i` to `min_row + i`.
/// - When `pad_short_lines` is true and a hard-terminated line (`span.is_line_end`) is shorter
///   than `min_col`, spaces are inserted up to `min_col` before inserting non-empty text so
///   columns stay aligned. Soft-wrapped intermediate rows shorter than `min_col` are skipped
///   for insertion so wrapped words are not corrupted.
///
/// Returns `(patches, new_selection, new_cursor_char)`. Patches are ordered bottom-to-top
/// matching mutation order so `UndoStack` replays forward and backward cleanly.
pub fn replace_rect_text(
    text: &mut String,
    spans: &[RowSpan],
    sel: RectSelection,
    replacement: &str,
    pad_short_lines: bool,
) -> (Vec<TextPatch>, RectSelection, usize) {
    if spans.is_empty() {
        return (Vec::new(), sel, 0);
    }
    let (min_row, max_row) = sel.row_range();
    let last_in_doc = spans.len().saturating_sub(1);
    let first = min_row.min(last_in_doc);
    let last = max_row.min(last_in_doc);
    let (min_col, max_col) = sel.col_range();

    let normalized = replacement.replace("\r\n", "\n");
    let paste_lines: Vec<&str> = normalized.split('\n').collect();
    let is_multiline_paste = paste_lines.len() > 1;
    let effective_last = if is_multiline_paste {
        last.max((first + paste_lines.len().saturating_sub(1)).min(last_in_doc))
    } else {
        last
    };

    let mut patches = Vec::with_capacity(effective_last - first + 1);
    let mut advance_cols = 0usize;
    let mut head_char_after = None;

    for row_idx in (first..=effective_last).rev() {
        let rel = row_idx - first;
        let piece = if is_multiline_paste {
            paste_lines.get(rel).copied().unwrap_or("")
        } else {
            paste_lines[0]
        };
        if !is_multiline_paste || rel == 0 {
            advance_cols = piece.chars().count();
        }

        let span = spans[row_idx];
        let row_str = &text[span.start_byte..span.end_byte];
        let row_chars = row_str.chars().count();

        if !span.is_line_end && row_chars < min_col {
            continue;
        }

        let b0 = slice_col_to_byte(row_str, min_col);
        let b1 = slice_col_to_byte(row_str, max_col);
        let abs_start = span.start_byte + b0;
        let abs_end = span.start_byte + b1;

        let mut inserted = String::new();
        if pad_short_lines && span.is_line_end && !piece.is_empty() && row_chars < min_col {
            for _ in 0..(min_col - row_chars) {
                inserted.push(' ');
            }
        }
        inserted.push_str(piece);

        let deleted = text[abs_start..abs_end].to_owned();
        if deleted != inserted {
            text.replace_range(abs_start..abs_end, &inserted);
            patches.push(TextPatch::new(abs_start, deleted, inserted.clone()));
        }

        if row_idx == effective_last {
            let new_byte = abs_start + inserted.len();
            head_char_after = Some(text[..new_byte.min(text.len())].chars().count());
        }
    }

    let new_col = min_col + advance_cols;
    let new_sel = RectSelection {
        anchor: GridPos {
            row: first,
            col: new_col,
        },
        head: GridPos {
            row: effective_last,
            col: new_col,
        },
    };
    let cursor_char = head_char_after.unwrap_or_else(|| {
        let post_spans = row_spans_logical(text);
        grid_to_char_index_with_spans(text, &post_spans, new_sel.head)
    });
    (patches, new_sel, cursor_char)
}

/// Handle `Backspace` with an active rectangle selection.
///
/// - If `min_col < max_col`, deletes the selected block and collapses to `min_col`.
/// - If zero-width (`min_col == max_col > 0`), deletes 1 character before `min_col` on
///   each selected visual row that reaches `min_col`, shifting the column caret left by 1.
pub fn backspace_rect(
    text: &mut String,
    spans: &[RowSpan],
    sel: RectSelection,
) -> (Vec<TextPatch>, RectSelection, usize) {
    let (min_col, max_col) = sel.col_range();
    if min_col < max_col {
        return replace_rect_text(text, spans, sel, "", false);
    }
    if min_col == 0 || spans.is_empty() {
        let cursor_char = grid_to_char_index_with_spans(text, spans, sel.head);
        return (Vec::new(), sel, cursor_char);
    }

    let (min_row, max_row) = sel.row_range();
    let last = max_row.min(spans.len().saturating_sub(1));
    let first = min_row.min(last);
    let del_col = min_col - 1;

    let mut patches = Vec::with_capacity(last - first + 1);
    let mut head_char_after = None;

    for row_idx in (first..=last).rev() {
        let span = spans[row_idx];
        let row_str = &text[span.start_byte..span.end_byte];
        let b0 = slice_col_to_byte(row_str, del_col);
        let b1 = slice_col_to_byte(row_str, min_col);
        let abs_start = span.start_byte + b0;
        let abs_end = span.start_byte + b1;
        if b0 < b1 {
            let deleted = text[abs_start..abs_end].to_owned();
            text.replace_range(abs_start..abs_end, "");
            patches.push(TextPatch::new(abs_start, deleted, String::new()));
        }
        if row_idx == last {
            head_char_after = Some(text[..abs_start.min(text.len())].chars().count());
        }
    }

    let new_sel = RectSelection {
        anchor: GridPos {
            row: first,
            col: del_col,
        },
        head: GridPos {
            row: last,
            col: del_col,
        },
    };
    let cursor_char = head_char_after.unwrap_or_else(|| {
        let post_spans = row_spans_logical(text);
        grid_to_char_index_with_spans(text, &post_spans, new_sel.head)
    });
    (patches, new_sel, cursor_char)
}

/// Handle forward `Delete` with an active rectangle selection.
///
/// - If `min_col < max_col`, deletes the selected block and collapses to `min_col`.
/// - If zero-width (`min_col == max_col`), deletes 1 character at `min_col` on each visual row
///   that has a character at that column.
pub fn delete_forward_rect(
    text: &mut String,
    spans: &[RowSpan],
    sel: RectSelection,
) -> (Vec<TextPatch>, RectSelection, usize) {
    let (min_col, max_col) = sel.col_range();
    if min_col < max_col {
        return replace_rect_text(text, spans, sel, "", false);
    }
    if spans.is_empty() {
        return (Vec::new(), sel, 0);
    }

    let (min_row, max_row) = sel.row_range();
    let last = max_row.min(spans.len().saturating_sub(1));
    let first = min_row.min(last);

    let mut patches = Vec::with_capacity(last - first + 1);
    let mut head_char_after = None;

    for row_idx in (first..=last).rev() {
        let span = spans[row_idx];
        let row_str = &text[span.start_byte..span.end_byte];
        let b0 = slice_col_to_byte(row_str, min_col);
        let b1 = slice_col_to_byte(row_str, min_col + 1);
        let abs_start = span.start_byte + b0;
        let abs_end = span.start_byte + b1;
        if b0 < b1 {
            let deleted = text[abs_start..abs_end].to_owned();
            text.replace_range(abs_start..abs_end, "");
            patches.push(TextPatch::new(abs_start, deleted, String::new()));
        }
        if row_idx == last {
            head_char_after = Some(text[..abs_start.min(text.len())].chars().count());
        }
    }

    let cursor_char = head_char_after.unwrap_or_else(|| {
        let post_spans = row_spans_logical(text);
        grid_to_char_index_with_spans(text, &post_spans, sel.head)
    });
    (patches, sel, cursor_char)
}

/// Map a screen pointer coordinate onto a 0-based visual `GridPos` using `galley`.
///
/// Uses visual rows directly so soft-wrapped paragraphs select as a crisp vertical box,
/// with virtual column space past the end of short rows.
pub fn screen_pos_to_grid(
    galley: &egui::Galley,
    galley_pos: Pos2,
    screen_pos: Pos2,
    char_width: f32,
) -> GridPos {
    let rows = &galley.rows;
    if rows.is_empty() {
        return GridPos { row: 0, col: 0 };
    }

    let local = screen_pos - galley_pos;
    let safe_cw = char_width.max(1.0);

    let mut target_row_idx = rows.len() - 1;
    for (ri, row) in rows.iter().enumerate() {
        let row_bot = row.pos.y + row.size.y;
        if local.y < row_bot || ri + 1 == rows.len() {
            target_row_idx = ri;
            break;
        }
    }

    let row = &rows[target_row_idx];
    let row_x = local.x - row.pos.x;
    let row_glyphs = &row.glyphs;

    let col = if row_x <= 0.0 {
        0usize
    } else if row_x <= row.size.x {
        let mut chosen = row_glyphs.len();
        for (gi, glyph) in row_glyphs.iter().enumerate() {
            let mid = glyph.pos.x + glyph.advance_width * 0.5;
            if row_x < mid {
                chosen = gi;
                break;
            }
        }
        chosen
    } else {
        let extra = ((row_x - row.size.x) / safe_cw).round().max(0.0) as usize;
        row_glyphs.len() + extra
    };

    GridPos {
        row: target_row_idx,
        col,
    }
}

fn row_x_for_col(row: &egui::epaint::text::PlacedRow, col_in_row: usize, char_width: f32) -> f32 {
    let n = row.glyphs.len();
    if col_in_row == 0 {
        0.0
    } else if col_in_row < n {
        row.glyphs[col_in_row].pos.x
    } else if col_in_row == n {
        row.size.x
    } else {
        row.size.x + ((col_in_row - n) as f32) * char_width.max(1.0)
    }
}

/// Compute whether synchronized multi-carets are currently in the "on" phase of their blink cycle,
/// scheduling the next wake-up repaint just like `egui::text_selection::visuals::paint_text_cursor`.
pub fn multi_caret_blink_visible(
    ui: &egui::Ui,
    time_since_activity: f64,
    force_solid: bool,
) -> bool {
    if force_solid {
        return true;
    }
    if !ui.input(|i| i.focused) {
        return false;
    }
    let tc = &ui.visuals().text_cursor;
    if !tc.blink {
        return true;
    }
    let on_duration = tc.on_duration.max(0.05);
    let off_duration = tc.off_duration.max(0.05);
    let total_duration = on_duration + off_duration;
    let elapsed = time_since_activity.max(0.0);
    let time_in_cycle = (elapsed % (total_duration as f64)) as f32;
    let (visible, wake_in) = if time_in_cycle < on_duration {
        (true, on_duration - time_in_cycle)
    } else {
        (false, total_duration - time_in_cycle)
    };
    ui.request_repaint_after_secs(wake_in);
    visible
}

/// Paint rectangular selection backgrounds behind `TextEdit` text (using `bg_shape_idx`),
/// translucent foreground overlays over spans that paint their own section background
/// (such as inline code pills), and multi-line vertical carets at `sel.head.col`.
#[allow(clippy::too_many_arguments)]
pub fn paint_rect_selection(
    ui: &egui::Ui,
    bg_shape_idx: ShapeIdx,
    galley: &egui::Galley,
    galley_pos: Pos2,
    sel: RectSelection,
    char_width: f32,
    palette: &ThemePalette,
    show_carets: bool,
    caret_stroke: Stroke,
    clamp_zero_width_to_eol: bool,
) {
    let rows = &galley.rows;
    if rows.is_empty() {
        return;
    }

    let clip = ui.clip_rect();
    let (min_row, max_row) = sel.row_range();
    let last_row = max_row.min(rows.len() - 1);
    let first_row = min_row.min(last_row);
    let (min_col, max_col) = sel.col_range();

    let sel_fill = palette.ui.selection_bg.to_color32();
    let virtual_fill = sel_fill.gamma_multiply(0.35);
    let code_overlay_fill =
        Color32::from_rgba_unmultiplied(sel_fill.r(), sel_fill.g(), sel_fill.b(), 145);
    let effective_caret_stroke = if caret_stroke.width > 0.0 && caret_stroke.color != Color32::TRANSPARENT {
        caret_stroke
    } else {
        Stroke::new(2.0, palette.editor.caret.to_color32())
    };
    let safe_cw = char_width.max(1.0);

    // Collect sorted byte ranges of sections that paint an opaque background (e.g., inline code)
    // so we can overlay a translucent selection tint over them without washing out normal text.
    let bg_section_ranges: Vec<std::ops::Range<usize>> = galley
        .job
        .sections
        .iter()
        .filter(|s| s.format.background != Color32::TRANSPARENT && !s.byte_range.is_empty())
        .map(|s| s.byte_range.start.0..s.byte_range.end.0)
        .collect();
    let spans = if !bg_section_ranges.is_empty() && min_col < max_col {
        Some(resolve_row_spans(galley.text(), Some(galley)))
    } else {
        None
    };

    let mut bg_shapes: Vec<Shape> = Vec::new();
    let painter = ui.painter();

    for (ri, row) in rows.iter().enumerate().skip(first_row) {
        if ri > last_row {
            break;
        }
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

        if min_col < max_col {
            // Real character highlight behind TextEdit glyphs.
            let real_start = min_col.min(n);
            let real_end = max_col.min(n);
            if real_start < real_end {
                let x0 = row_base_x + row_x_for_col(row, real_start, safe_cw);
                let x1 = row_base_x + row_x_for_col(row, real_end, safe_cw);
                if x1 > x0 {
                    bg_shapes.push(Shape::rect_filled(
                        Rect::from_min_max(pos2(x0, r_top), pos2(x1, r_bot)),
                        CornerRadius::ZERO,
                        sel_fill,
                    ));
                }

                // Overlay translucent tint across spans with opaque section backgrounds
                // (e.g., inline code `` `foo` ``) so the rectangular highlight is unbroken.
                if let Some(row_spans) = spans.as_ref()
                    && let Some(span) = row_spans.get(ri)
                {
                    let row_str = &galley.text()[span.start_byte..span.end_byte];
                    let sel_b0 = span.start_byte + slice_col_to_byte(row_str, real_start);
                    let sel_b1 = span.start_byte + slice_col_to_byte(row_str, real_end);
                    let first_sec = bg_section_ranges.partition_point(|r| r.end <= sel_b0);
                    for sec in &bg_section_ranges[first_sec..] {
                        if sec.start >= sel_b1 {
                            break;
                        }
                        let ov_start = sec.start.max(sel_b0);
                        let ov_end = sec.end.min(sel_b1);
                        if ov_start < ov_end {
                            let c0 = row_str[..ov_start - span.start_byte].chars().count();
                            let c1 = row_str[..ov_end - span.start_byte].chars().count();
                            let ox0 = row_base_x + row_x_for_col(row, c0, safe_cw);
                            let ox1 = row_base_x + row_x_for_col(row, c1, safe_cw);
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

            // Subtle virtual overhang past EOL so rectangular selection remains visually aligned.
            if max_col > n {
                let virt_start = min_col.max(n);
                if virt_start < max_col {
                    let x0 = row_base_x + row_x_for_col(row, virt_start, safe_cw);
                    let x1 = row_base_x + row_x_for_col(row, max_col, safe_cw);
                    if x1 > x0 {
                        bg_shapes.push(Shape::rect_filled(
                            Rect::from_min_max(pos2(x0, r_top), pos2(x1, r_bot)),
                            CornerRadius::ZERO,
                            virtual_fill,
                        ));
                    }
                }
            }
        }

        if show_carets {
            let caret_col = if clamp_zero_width_to_eol && min_col == max_col {
                sel.head.col.min(n)
            } else {
                sel.head.col
            };
            let cx = (row_base_x + row_x_for_col(row, caret_col, safe_cw)).round() + 0.5;
            painter.line_segment(
                [pos2(cx, r_top + 1.0), pos2(cx, (r_bot - 1.0).max(r_top + 2.0))],
                effective_caret_stroke,
            );
        }
    }

    if !bg_shapes.is_empty() {
        painter.set(bg_shape_idx, Shape::Vec(bg_shapes));
    }
}

/// Measure monospace character advance width for virtual-column calculations.
pub fn measure_mono_char_width(ui: &egui::Ui, base_font_size: f32) -> f32 {
    measure_mono_char_width_in_family(ui, base_font_size, &egui::FontFamily::Monospace)
}

/// Measure monospace character advance width in the active editor font family.
pub fn measure_mono_char_width_in_family(
    ui: &egui::Ui,
    base_font_size: f32,
    font_family: &egui::FontFamily,
) -> f32 {
    let font_id = egui::FontId::new(base_font_size, font_family.clone());
    ui.fonts_mut(|f| f.glyph_width(&font_id, ' '))
        .max(base_font_size * 0.5)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extract_and_replace_rect_handles_short_lines_and_utf8() {
        let mut text = "abcdef\n12\n你好世界!\nxyz".to_owned();
        let spans = row_spans_logical(&text);
        let sel = RectSelection::new(GridPos { row: 0, col: 1 }, GridPos { row: 2, col: 4 });
        assert_eq!(extract_rect_text(&text, &spans, sel), "bcd\n2\n好世界");

        let (patches, new_sel, _) = replace_rect_text(&mut text, &spans, sel, "X", false);
        assert_eq!(text, "aXef\n1X\n你X!\nxyz");
        assert_eq!(new_sel.row_range(), (0, 2));
        assert_eq!(new_sel.col_range(), (2, 2));

        // Verify undo patches replay cleanly in reverse order.
        let mut undone = text.clone();
        for p in patches.iter().rev() {
            assert!(p.apply_backward(&mut undone));
        }
        assert_eq!(undone, "abcdef\n12\n你好世界!\nxyz");
    }

    #[test]
    fn zero_width_column_typing_and_backspace_work_atomically() {
        let mut text = "alpha\nbeta\ngamma".to_owned();
        let sel = RectSelection::new(GridPos { row: 0, col: 0 }, GridPos { row: 2, col: 0 });
        let spans1 = row_spans_logical(&text);
        let (p1, sel, _) = replace_rect_text(&mut text, &spans1, sel, "- ", true);
        assert_eq!(text, "- alpha\n- beta\n- gamma");
        assert_eq!(sel.col_range(), (2, 2));
        assert_eq!(p1.len(), 3);

        let spans2 = row_spans_logical(&text);
        let (p2, sel, _) = backspace_rect(&mut text, &spans2, sel);
        assert_eq!(text, "-alpha\n-beta\n-gamma");
        assert_eq!(sel.col_range(), (1, 1));
        assert_eq!(p2.len(), 3);

        let spans3 = row_spans_logical(&text);
        let (p3, sel, _) = delete_forward_rect(&mut text, &spans3, sel);
        assert_eq!(text, "-lpha\n-eta\n-amma");
        assert_eq!(sel.col_range(), (1, 1));
        assert_eq!(p3.len(), 3);
    }

    #[test]
    fn multiline_paste_replaces_row_by_row_and_pads_short_lines() {
        let mut text = "aaaa\nb\ncccc".to_owned();
        let spans = row_spans_logical(&text);
        let sel = RectSelection::new(GridPos { row: 0, col: 2 }, GridPos { row: 2, col: 3 });
        let (patches, _new_sel, _) =
            replace_rect_text(&mut text, &spans, sel, "11\n22\n33", true);
        assert_eq!(text, "aa11a\nb 22\ncc33c");

        let mut reverted = text.clone();
        for p in patches.iter().rev() {
            assert!(p.apply_backward(&mut reverted));
        }
        assert_eq!(reverted, "aaaa\nb\ncccc");
    }

    #[test]
    fn crlf_row_spans_and_grid_roundtrip() {
        let text = "ab\r\ncd\r\nef";
        let spans = row_spans_logical(text);
        assert_eq!(
            spans
                .iter()
                .map(|s| (s.start_byte, s.end_byte))
                .collect::<Vec<_>>(),
            vec![(0, 2), (4, 6), (8, 10)]
        );
        let ci = grid_to_char_index(text, None, GridPos { row: 1, col: 1 });
        assert_eq!(ci, 5); // 'a','b','\r','\n','c' -> index 5 is 'd'
        assert_eq!(
            char_index_to_grid(text, None, ci),
            GridPos { row: 1, col: 1 }
        );
    }
}
