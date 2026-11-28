use egui::layers::ShapeIdx;
use egui::{CornerRadius, Key, Pos2, Rect, Shape, Stroke, pos2, vec2};

use crate::editor::undo::TextPatch;
use crate::model::ThemePalette;

/// 0-based logical `(line, col)` coordinate in the editor document.
///
/// `col` counts Unicode scalar values (`char`s) from the start of the logical line
/// and may exceed the line's current length (virtual column space) so rectangular
/// dragging across short or empty lines stays aligned.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GridPos {
    pub line: usize,
    pub col: usize,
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

    /// Inclusive `(min_line, max_line)` 0-based logical line bounds.
    pub fn line_range(&self) -> (usize, usize) {
        (
            self.anchor.line.min(self.head.line),
            self.anchor.line.max(self.head.line),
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

    /// True if the rectangle spans multiple lines OR has a non-zero column width.
    pub fn is_meaningful(&self) -> bool {
        self.anchor != self.head
    }

    /// Clamp line indices against the document's line count so edits/reloads never go out of range.
    pub fn clamped_to_line_count(&self, line_count: usize) -> Self {
        let max_line = line_count.saturating_sub(1);
        Self {
            anchor: GridPos {
                line: self.anchor.line.min(max_line),
                col: self.anchor.col,
            },
            head: GridPos {
                line: self.head.line.min(max_line),
                col: self.head.col,
            },
        }
    }
}

/// Return `(start_byte, content_end_byte)` for every logical line in `text`,
/// excluding trailing `\r` and `\n`. Always returns at least one span.
pub fn line_byte_spans(text: &str) -> Vec<(usize, usize)> {
    let bytes = text.as_bytes();
    let mut spans = Vec::new();
    let mut start = 0usize;
    for (i, &b) in bytes.iter().enumerate() {
        if b == b'\n' {
            let content_end = if i > start && bytes[i - 1] == b'\r' {
                i - 1
            } else {
                i
            };
            spans.push((start, content_end));
            start = i + 1;
        }
    }
    let content_end = if bytes.len() > start && bytes[bytes.len() - 1] == b'\r' {
        bytes.len() - 1
    } else {
        bytes.len()
    };
    spans.push((start, content_end));
    spans
}

fn line_col_to_byte(line_text: &str, col: usize) -> usize {
    if col == 0 {
        return 0;
    }
    line_text
        .char_indices()
        .nth(col)
        .map_or(line_text.len(), |(bi, _)| bi)
}

/// Convert a 0-based `CCursor` char index into a 0-based logical `GridPos`.
pub fn char_index_to_grid(text: &str, char_idx: usize) -> GridPos {
    let mut line = 0usize;
    let mut col = 0usize;
    for (i, ch) in text.chars().enumerate() {
        if i == char_idx {
            return GridPos { line, col };
        }
        if ch == '\n' {
            line += 1;
            col = 0;
        } else if ch != '\r' {
            col += 1;
        }
    }
    GridPos { line, col }
}

/// Convert a 0-based logical `GridPos` into a `CCursor` char index clamped to the line's length.
pub fn grid_to_char_index(text: &str, pos: GridPos) -> usize {
    let spans = line_byte_spans(text);
    let target_line = pos.line.min(spans.len().saturating_sub(1));
    let (line_start, line_end) = spans[target_line];
    let prefix_chars = text[..line_start].chars().count();
    let line_chars = text[line_start..line_end].chars().count();
    prefix_chars + pos.col.min(line_chars)
}

/// Extend or move `sel.head` in response to `Alt + Shift + Arrow` keys.
pub fn move_rect_head(text: &str, sel: RectSelection, key: Key) -> RectSelection {
    let line_count = text.bytes().filter(|&b| b == b'\n').count() + 1;
    let max_line = line_count.saturating_sub(1);
    let mut head = sel.head;
    match key {
        Key::ArrowUp => {
            head.line = head.line.saturating_sub(1);
        }
        Key::ArrowDown => {
            head.line = (head.line + 1).min(max_line);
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

/// Extract the rectangular text block, joining each line's `[min_col..max_col)` slice with `\n`.
pub fn extract_rect_text(text: &str, sel: RectSelection) -> String {
    let (min_col, max_col) = sel.col_range();
    if min_col >= max_col {
        return String::new();
    }
    let spans = line_byte_spans(text);
    let (min_line, max_line) = sel.line_range();
    let last = max_line.min(spans.len().saturating_sub(1));
    let first = min_line.min(last);

    let mut out = String::new();
    for (idx, &(line_start, line_end)) in spans[first..=last].iter().enumerate() {
        if idx > 0 {
            out.push('\n');
        }
        let line_str = &text[line_start..line_end];
        let b0 = line_col_to_byte(line_str, min_col);
        let b1 = line_col_to_byte(line_str, max_col);
        if b0 < b1 {
            out.push_str(&line_str[b0..b1]);
        }
    }
    out
}

/// Replace `[min_col..max_col)` across `min_line..=max_line` with `replacement`.
///
/// - Single-line `replacement` (no `\n`) is applied to every line in the rectangle.
/// - Multi-line `replacement` applies line `i` to `min_line + i` (if `paste_lines` has
///   more lines than the rectangle, extends across available lines when `sel` is multi-line
///   or has width > 0; lines beyond `paste_lines.len()` have their selected slice cleared).
/// - When `pad_short_lines` is true and a line is shorter than `min_col`, spaces are inserted
///   up to `min_col` before inserting non-empty text so columns stay aligned.
///
/// Returns `(patches, new_selection, new_cursor_char)`. Patches are ordered bottom-to-top
/// matching mutation order so `UndoStack` replays forward and backward cleanly.
pub fn replace_rect_text(
    text: &mut String,
    sel: RectSelection,
    replacement: &str,
    pad_short_lines: bool,
) -> (Vec<TextPatch>, RectSelection, usize) {
    let spans = line_byte_spans(text);
    let (min_line, max_line) = sel.line_range();
    let last_in_doc = spans.len().saturating_sub(1);
    let first = min_line.min(last_in_doc);
    let last = max_line.min(last_in_doc);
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

    for line_idx in (first..=effective_last).rev() {
        let rel = line_idx - first;
        let piece = if is_multiline_paste {
            paste_lines.get(rel).copied().unwrap_or("")
        } else {
            paste_lines[0]
        };
        if !is_multiline_paste {
            advance_cols = piece.chars().count();
        } else if rel == 0 {
            advance_cols = piece.chars().count();
        }

        let (line_start, line_end) = spans[line_idx];
        let line_str = &text[line_start..line_end];
        let line_chars = line_str.chars().count();

        let b0 = line_col_to_byte(line_str, min_col);
        let b1 = line_col_to_byte(line_str, max_col);
        let abs_start = line_start + b0;
        let abs_end = line_start + b1;

        let mut inserted = String::new();
        if pad_short_lines && !piece.is_empty() && line_chars < min_col {
            for _ in 0..(min_col - line_chars) {
                inserted.push(' ');
            }
        }
        inserted.push_str(piece);

        let deleted = text[abs_start..abs_end].to_owned();
        if deleted == inserted {
            continue;
        }
        text.replace_range(abs_start..abs_end, &inserted);
        patches.push(TextPatch::new(abs_start, deleted, inserted));
    }

    let new_col = min_col + advance_cols;
    let new_sel = RectSelection {
        anchor: GridPos {
            line: first,
            col: new_col,
        },
        head: GridPos {
            line: effective_last,
            col: new_col,
        },
    };
    let cursor_char = grid_to_char_index(text, new_sel.head);
    (patches, new_sel, cursor_char)
}

/// Handle `Backspace` with an active rectangle selection.
///
/// - If `min_col < max_col`, deletes the selected block and collapses to `min_col`.
/// - If zero-width (`min_col == max_col > 0`), deletes 1 character before `min_col` on
///   each line that reaches `min_col`, shifting the column caret left by 1.
pub fn backspace_rect(
    text: &mut String,
    sel: RectSelection,
) -> (Vec<TextPatch>, RectSelection, usize) {
    let (min_col, max_col) = sel.col_range();
    if min_col < max_col {
        return replace_rect_text(text, sel, "", false);
    }
    if min_col == 0 {
        let cursor_char = grid_to_char_index(text, sel.head);
        return (Vec::new(), sel, cursor_char);
    }

    let spans = line_byte_spans(text);
    let (min_line, max_line) = sel.line_range();
    let last = max_line.min(spans.len().saturating_sub(1));
    let first = min_line.min(last);
    let del_col = min_col - 1;

    let mut patches = Vec::with_capacity(last - first + 1);
    for line_idx in (first..=last).rev() {
        let (line_start, line_end) = spans[line_idx];
        let line_str = &text[line_start..line_end];
        let b0 = line_col_to_byte(line_str, del_col);
        let b1 = line_col_to_byte(line_str, min_col);
        if b0 < b1 {
            let abs_start = line_start + b0;
            let abs_end = line_start + b1;
            let deleted = text[abs_start..abs_end].to_owned();
            text.replace_range(abs_start..abs_end, "");
            patches.push(TextPatch::new(abs_start, deleted, String::new()));
        }
    }

    let new_sel = RectSelection {
        anchor: GridPos {
            line: first,
            col: del_col,
        },
        head: GridPos {
            line: last,
            col: del_col,
        },
    };
    let cursor_char = grid_to_char_index(text, new_sel.head);
    (patches, new_sel, cursor_char)
}

/// Handle forward `Delete` with an active rectangle selection.
///
/// - If `min_col < max_col`, deletes the selected block and collapses to `min_col`.
/// - If zero-width (`min_col == max_col`), deletes 1 character at `min_col` on each line
///   that has a character at that column.
pub fn delete_forward_rect(
    text: &mut String,
    sel: RectSelection,
) -> (Vec<TextPatch>, RectSelection, usize) {
    let (min_col, max_col) = sel.col_range();
    if min_col < max_col {
        return replace_rect_text(text, sel, "", false);
    }

    let spans = line_byte_spans(text);
    let (min_line, max_line) = sel.line_range();
    let last = max_line.min(spans.len().saturating_sub(1));
    let first = min_line.min(last);

    let mut patches = Vec::with_capacity(last - first + 1);
    for line_idx in (first..=last).rev() {
        let (line_start, line_end) = spans[line_idx];
        let line_str = &text[line_start..line_end];
        let b0 = line_col_to_byte(line_str, min_col);
        let b1 = line_col_to_byte(line_str, min_col + 1);
        if b0 < b1 {
            let abs_start = line_start + b0;
            let abs_end = line_start + b1;
            let deleted = text[abs_start..abs_end].to_owned();
            text.replace_range(abs_start..abs_end, "");
            patches.push(TextPatch::new(abs_start, deleted, String::new()));
        }
    }

    let cursor_char = grid_to_char_index(text, sel.head);
    (patches, sel, cursor_char)
}

/// Map a screen pointer coordinate onto a 0-based logical `GridPos` using `galley`.
///
/// Supports wrapped lines, empty lines, variable heading font sizes, and virtual column
/// space past the end of short lines so box dragging stays smooth and aligned.
pub fn screen_pos_to_grid(
    galley: &egui::Galley,
    galley_pos: Pos2,
    screen_pos: Pos2,
    char_width: f32,
) -> GridPos {
    let rows = &galley.rows;
    if rows.is_empty() {
        return GridPos { line: 0, col: 0 };
    }

    let local = screen_pos - galley_pos + vec2(galley.rect.left(), 0.0);
    let safe_cw = char_width.max(1.0);

    let mut target_row_idx = rows.len() - 1;
    let mut target_line = 0usize;
    let mut target_row_col_start = 0usize;

    let mut cur_line = 0usize;
    let mut cur_col = 0usize;

    for (ri, row) in rows.iter().enumerate() {
        let row_top = row.pos.y;
        let row_bot = row_top + row.size.y;
        let is_first = ri == 0;
        let is_last = ri + 1 == rows.len();

        if (is_first && local.y < row_bot) || (local.y >= row_top && local.y < row_bot) || is_last {
            target_row_idx = ri;
            target_line = cur_line;
            target_row_col_start = cur_col;
            break;
        }

        if row.ends_with_newline {
            cur_line += 1;
            cur_col = 0;
        } else {
            cur_col += row.glyphs.len();
        }
    }

    let row = &rows[target_row_idx];
    let row_is_line_end = row.ends_with_newline || target_row_idx + 1 == rows.len();
    let row_glyphs = &row.glyphs;

    let col_in_row = if local.x <= 0.0 {
        0usize
    } else if local.x <= row.size.x {
        let mut chosen = row_glyphs.len();
        for (gi, glyph) in row_glyphs.iter().enumerate() {
            let mid = glyph.pos.x + glyph.advance_width * 0.5;
            if local.x < mid {
                chosen = gi;
                break;
            }
        }
        chosen
    } else if row_is_line_end {
        let extra = ((local.x - row.size.x) / safe_cw).round().max(0.0) as usize;
        row_glyphs.len() + extra
    } else {
        row_glyphs.len()
    };

    GridPos {
        line: target_line,
        col: target_row_col_start + col_in_row,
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

/// Paint rectangular selection backgrounds behind `TextEdit` text (using `bg_shape_idx`)
/// and multi-line vertical carets in the foreground at `sel.head.col`.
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
) {
    let rows = &galley.rows;
    if rows.is_empty() {
        return;
    }

    let clip = ui.clip_rect();
    let (min_line, max_line) = sel.line_range();
    let (min_col, max_col) = sel.col_range();
    let base_x = galley_pos.x - galley.rect.left();
    let sel_fill = palette.ui.selection_bg.to_color32();
    let virtual_fill = sel_fill.gamma_multiply(0.35);
    let caret_color = palette.ui.accent.to_color32();
    let safe_cw = char_width.max(1.0);

    let mut bg_shapes: Vec<Shape> = Vec::new();
    let painter = ui.painter();

    let mut cur_line = 0usize;
    let mut cur_col = 0usize;

    for (ri, row) in rows.iter().enumerate() {
        let row_is_line_end = row.ends_with_newline || ri + 1 == rows.len();
        let row_col_start = cur_col;
        let row_col_end = cur_col + row.glyphs.len();

        let r_top = galley_pos.y + row.pos.y;
        let r_bot = r_top + row.size.y;

        if cur_line > max_line || r_top > clip.bottom() + 4.0 {
            break;
        }

        if cur_line >= min_line && r_bot >= clip.top() - 4.0 {
            if min_col < max_col {
                // Real character highlight overlap within this visual row.
                let real_start = min_col.max(row_col_start);
                let real_end = max_col.min(row_col_end);
                if real_start < real_end {
                    let x0 = base_x + row_x_for_col(row, real_start - row_col_start, safe_cw);
                    let x1 = base_x + row_x_for_col(row, real_end - row_col_start, safe_cw);
                    if x1 > x0 {
                        bg_shapes.push(Shape::rect_filled(
                            Rect::from_min_max(pos2(x0, r_top), pos2(x1, r_bot)),
                            CornerRadius::ZERO,
                            sel_fill,
                        ));
                    }
                }

                // Subtle virtual overhang past EOL so rectangular selection remains visually aligned.
                if row_is_line_end && max_col > row_col_end {
                    let virt_start = min_col.max(row_col_end);
                    if virt_start < max_col {
                        let x0 = base_x + row_x_for_col(row, virt_start - row_col_start, safe_cw);
                        let x1 = base_x + row_x_for_col(row, max_col - row_col_start, safe_cw);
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
                let head_in_row = (sel.head.col >= row_col_start && sel.head.col <= row_col_end)
                    || (row_is_line_end && sel.head.col > row_col_end);
                // Avoid drawing duplicate carets on wrapped boundary if next row starts at head.col
                let duplicate_on_wrap = !row_is_line_end && sel.head.col == row_col_end;
                if head_in_row && !duplicate_on_wrap {
                    let cx = base_x + row_x_for_col(row, sel.head.col - row_col_start, safe_cw);
                    painter.line_segment(
                        [pos2(cx, r_top), pos2(cx, r_bot)],
                        Stroke::new(1.5, caret_color),
                    );
                }
            }
        }

        if row.ends_with_newline {
            cur_line += 1;
            cur_col = 0;
        } else {
            cur_col = row_col_end;
        }
    }

    if !bg_shapes.is_empty() {
        painter.set(bg_shape_idx, Shape::Vec(bg_shapes));
    }
}

/// Measure monospace character advance width for virtual-column calculations.
pub fn measure_mono_char_width(ui: &egui::Ui, base_font_size: f32) -> f32 {
    let font_id = egui::FontId::monospace(base_font_size);
    ui.fonts_mut(|f| f.glyph_width(&font_id, ' ')).max(base_font_size * 0.5)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extract_and_replace_rect_handles_short_lines_and_utf8() {
        let mut text = "abcdef\n12\n你好世界!\nxyz".to_owned();
        let sel = RectSelection::new(
            GridPos { line: 0, col: 1 },
            GridPos { line: 2, col: 4 },
        );
        assert_eq!(extract_rect_text(&text, sel), "bcd\n2\n好世界");

        let (patches, new_sel, _) = replace_rect_text(&mut text, sel, "X", false);
        assert_eq!(text, "aXef\n1X\n你X!\nxyz");
        assert_eq!(new_sel.line_range(), (0, 2));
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
        let sel = RectSelection::new(
            GridPos { line: 0, col: 0 },
            GridPos { line: 2, col: 0 },
        );
        let (p1, sel, _) = replace_rect_text(&mut text, sel, "- ", true);
        assert_eq!(text, "- alpha\n- beta\n- gamma");
        assert_eq!(sel.col_range(), (2, 2));
        assert_eq!(p1.len(), 3);

        let (p2, sel, _) = backspace_rect(&mut text, sel);
        assert_eq!(text, "-alpha\n-beta\n-gamma");
        assert_eq!(sel.col_range(), (1, 1));
        assert_eq!(p2.len(), 3);

        let (p3, sel, _) = delete_forward_rect(&mut text, sel);
        assert_eq!(text, "-lpha\n-eta\n-amma");
        assert_eq!(sel.col_range(), (1, 1));
        assert_eq!(p3.len(), 3);
    }

    #[test]
    fn multiline_paste_replaces_row_by_row_and_pads_short_lines() {
        let mut text = "aaaa\nb\ncccc".to_owned();
        let sel = RectSelection::new(
            GridPos { line: 0, col: 2 },
            GridPos { line: 2, col: 3 },
        );
        let (patches, _new_sel, _) = replace_rect_text(&mut text, sel, "11\n22\n33", true);
        assert_eq!(text, "aa11a\nb 22\ncc33c");

        let mut reverted = text.clone();
        for p in patches.iter().rev() {
            assert!(p.apply_backward(&mut reverted));
        }
        assert_eq!(reverted, "aaaa\nb\ncccc");
    }

    #[test]
    fn crlf_line_spans_and_grid_roundtrip() {
        let text = "ab\r\ncd\r\nef";
        assert_eq!(line_byte_spans(text), vec![(0, 2), (4, 6), (8, 10)]);
        let ci = grid_to_char_index(text, GridPos { line: 1, col: 1 });
        assert_eq!(ci, 5); // 'a','b','\r','\n','c' -> index 5 is 'd'
        assert_eq!(char_index_to_grid(text, ci), GridPos { line: 1, col: 1 });
    }
}
