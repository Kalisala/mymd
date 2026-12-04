//! Bracket matching and block ("bracket area") detection for code files.
//!
//! The highlighter records where `()[]{}` occur as code while it tokenizes each line, so brackets
//! inside strings and comments are already left out. This module only walks those per-line lists:
//! nothing here re-reads or re-tokenizes the text, and every walk stops after a fixed budget so a
//! huge file cannot stall typing. For indentation languages (Python, YAML) the block around the
//! caret also comes from indentation.

/// A bracket found in code on one line, at a byte offset from the start of that line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct LineBracket {
    pub offset: u32,
    pub byte: u8,
}

/// Read-only access to the highlighter's per-line data, without copying it.
pub(crate) trait BracketLines {
    fn line_count(&self) -> usize;
    /// Byte length of the line, including its line ending.
    fn line_len(&self, line: usize) -> usize;
    fn brackets(&self, line: usize) -> &[LineBracket];
}

/// How many brackets (or lines, for indentation) a single walk may visit.
const SCAN_BUDGET: usize = 200_000;

pub(crate) fn is_bracket(b: u8) -> bool {
    matches!(b, b'(' | b')' | b'[' | b']' | b'{' | b'}')
}

fn is_open(b: u8) -> bool {
    matches!(b, b'(' | b'[' | b'{')
}

/// 0, 1, 2 for round, square, curly.
fn kind(b: u8) -> usize {
    match b {
        b'(' | b')' => 0,
        b'[' | b']' => 1,
        _ => 2,
    }
}

/// A block to mark: a guide runs down from the `top` line to the `bottom` line at the column of
/// `guide`. All values are byte offsets into the text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Scope {
    pub guide: usize,
    pub top: usize,
    pub bottom: usize,
    /// Brackets end the guide above the closing bracket's line; indentation blocks include the
    /// last body line.
    pub include_bottom_line: bool,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct BracketHighlight {
    /// The bracket at the caret and its partner, as byte offsets.
    pub pair: Option<(usize, usize)>,
    /// A bracket at the caret that has no partner.
    pub unmatched: Option<usize>,
    pub scope: Option<Scope>,
}

/// Position of a bracket: line index, index in that line's list, absolute byte offset.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct At {
    line: usize,
    idx: usize,
    byte: usize,
    b: u8,
}

struct Locator {
    /// Start byte of each line, built once per analysis.
    starts: Vec<usize>,
    total: usize,
}

impl Locator {
    fn new(lines: &impl BracketLines) -> Self {
        let mut starts = Vec::with_capacity(lines.line_count());
        let mut pos = 0;
        for i in 0..lines.line_count() {
            starts.push(pos);
            pos += lines.line_len(i);
        }
        Self { starts, total: pos }
    }

    /// Line holding `byte`; a caret at the very end belongs to the last line.
    fn line_of(&self, byte: usize) -> Option<usize> {
        if self.starts.is_empty() {
            return None;
        }
        let i = self.starts.partition_point(|&s| s <= byte);
        Some(i.saturating_sub(1).min(self.starts.len() - 1))
    }
}

fn at(lines: &impl BracketLines, loc: &Locator, line: usize, idx: usize) -> At {
    let lb = lines.brackets(line)[idx];
    At {
        line,
        idx,
        byte: loc.starts[line] + lb.offset as usize,
        b: lb.byte,
    }
}

/// The bracket right at the caret, if any. A closing bracket just before the caret wins, then an
/// opening one just after it, so the caret can sit between `)` and `(` and still pick sensibly.
fn bracket_at_caret(lines: &impl BracketLines, loc: &Locator, caret: usize) -> Option<At> {
    let line = loc.line_of(caret)?;
    let list = lines.brackets(line);
    let find = |byte: usize| {
        list.iter()
            .position(|lb| loc.starts[line] + lb.offset as usize == byte)
            .map(|idx| at(lines, loc, line, idx))
    };
    let before = caret.checked_sub(1).and_then(|b| {
        if b >= loc.starts[line] { find(b) } else { None }
    });
    let after = find(caret);
    match (before, after) {
        (Some(b), _) if !is_open(b.b) => Some(b),
        (_, Some(a)) if is_open(a.b) => Some(a),
        (_, Some(a)) => Some(a),
        (Some(b), None) => Some(b),
        (None, None) => None,
    }
}

/// Walk brackets after `from` (exclusive) looking for the closer of `opener`.
fn find_close(lines: &impl BracketLines, loc: &Locator, from: At) -> Option<At> {
    let k = kind(from.b);
    let mut depth = 0usize;
    let mut budget = SCAN_BUDGET;
    let mut idx = from.idx + 1;
    for line in from.line..lines.line_count() {
        let list = lines.brackets(line);
        while idx < list.len() {
            budget = budget.checked_sub(1)?;
            let b = list[idx].byte;
            if kind(b) == k {
                if is_open(b) {
                    depth += 1;
                } else if depth == 0 {
                    return Some(at(lines, loc, line, idx));
                } else {
                    depth -= 1;
                }
            }
            idx += 1;
        }
        idx = 0;
    }
    None
}

/// Walk brackets before `from` (exclusive) looking for the opener of `closer`.
fn find_open(lines: &impl BracketLines, loc: &Locator, from: At) -> Option<At> {
    let k = kind(from.b);
    let mut depth = 0usize;
    let mut budget = SCAN_BUDGET;
    let mut line = from.line;
    let mut end = from.idx;
    loop {
        let list = lines.brackets(line);
        for idx in (0..end).rev() {
            budget = budget.checked_sub(1)?;
            let b = list[idx].byte;
            if kind(b) == k {
                if !is_open(b) {
                    depth += 1;
                } else if depth == 0 {
                    return Some(at(lines, loc, line, idx));
                } else {
                    depth -= 1;
                }
            }
        }
        if line == 0 {
            return None;
        }
        line -= 1;
        end = lines.brackets(line).len();
    }
}

/// How many one-line pairs the block search steps out of before giving up.
const MAX_ONE_LINE_PAIRS: usize = 64;

/// The innermost pair around `caret`: the nearest opener before it that is not closed before it.
/// With `multi_line_only`, pairs that open and close on one line are stepped over, so the result
/// is the innermost pair that spans lines.
fn enclosing_pair(
    lines: &impl BracketLines,
    loc: &Locator,
    caret: usize,
    multi_line_only: bool,
) -> Option<(At, At)> {
    let mut line = loc.line_of(caret)?;
    let mut depth = [0usize; 3];
    let mut budget = SCAN_BUDGET;
    let mut one_line_pairs = 0;
    let list = lines.brackets(line);
    let mut end = list.partition_point(|lb| loc.starts[line] + (lb.offset as usize) < caret);
    loop {
        let list = lines.brackets(line);
        for idx in (0..end).rev() {
            budget = budget.checked_sub(1)?;
            let b = list[idx].byte;
            let k = kind(b);
            if !is_open(b) {
                depth[k] += 1;
            } else if depth[k] > 0 {
                depth[k] -= 1;
            } else {
                let open = at(lines, loc, line, idx);
                let close = find_close(lines, loc, open)?;
                if !multi_line_only || close.line != open.line {
                    return Some((open, close));
                }
                one_line_pairs += 1;
                if one_line_pairs > MAX_ONE_LINE_PAIRS {
                    return None;
                }
            }
        }
        if line == 0 {
            return None;
        }
        line -= 1;
        end = lines.brackets(line).len();
    }
}

fn first_non_ws(text: &str, line_start: usize) -> usize {
    let rest = &text[line_start..];
    line_start + (rest.len() - rest.trim_start_matches([' ', '\t']).len())
}

fn bracket_scope(text: &str, loc: &Locator, open: At, close: At) -> Option<Scope> {
    (open.line != close.line).then(|| Scope {
        guide: first_non_ws(text, loc.starts[open.line]),
        top: open.byte,
        bottom: close.byte,
        include_bottom_line: false,
    })
}

/// Indentation of a line in columns (tabs to the next multiple of 8, as Python counts them), or
/// `None` for lines that do not take part: blank, whitespace-only, or comment-only.
fn indent_of(line: &str) -> Option<usize> {
    let mut cols = 0;
    for ch in line.chars() {
        match ch {
            ' ' => cols += 1,
            '\t' => cols = (cols / 8 + 1) * 8,
            '\r' | '\n' | '#' => return None,
            _ => return Some(cols),
        }
    }
    None
}

/// The indentation block around the caret line. If the caret line opens a block (the next real
/// line is indented deeper), that block is the one shown.
fn indent_scope(text: &str, loc: &Locator, caret_line: usize) -> Option<Scope> {
    let n = loc.starts.len();
    let line_text = |i: usize| -> &str {
        let end = loc.starts.get(i + 1).copied().unwrap_or(loc.total);
        &text[loc.starts[i]..end]
    };
    let indent = |i: usize| indent_of(line_text(i));

    // The caret's reference line: itself, or the nearest real line above a blank one.
    let mut r = caret_line;
    let mut budget = SCAN_BUDGET;
    while indent(r).is_none() {
        budget = budget.checked_sub(1)?;
        r = r.checked_sub(1)?;
    }
    let r_indent = indent(r)?;

    let next_real = (r + 1..n.min(r + 1 + SCAN_BUDGET)).find_map(|i| indent(i).map(|d| (i, d)));
    let header = if next_real.is_some_and(|(_, d)| d > r_indent) {
        r
    } else {
        (r.saturating_sub(SCAN_BUDGET)..r)
            .rev()
            .find(|&i| indent(i).is_some_and(|d| d < r_indent))?
    };
    let header_indent = indent(header)?;

    let mut last_body = None;
    for i in header + 1..n.min(header + 1 + SCAN_BUDGET) {
        match indent(i) {
            Some(d) if d > header_indent => last_body = Some(i),
            Some(_) => break,
            None => {}
        }
    }
    let last_body = last_body?;
    let guide = first_non_ws(text, loc.starts[header]);
    Some(Scope {
        guide,
        top: guide,
        bottom: first_non_ws(text, loc.starts[last_body]),
        include_bottom_line: true,
    })
}

/// Everything to draw for a caret at byte `caret`.
pub(crate) fn analyze(
    lines: &impl BracketLines,
    text: &str,
    caret: usize,
    indent_mode: bool,
) -> BracketHighlight {
    let loc = Locator::new(lines);
    if loc.total != text.len() || caret > text.len() {
        return BracketHighlight::default();
    }
    let mut out = BracketHighlight::default();
    let mut bracket_block = None;
    if let Some(src) = bracket_at_caret(lines, &loc, caret) {
        let partner = if is_open(src.b) {
            find_close(lines, &loc, src)
        } else {
            find_open(lines, &loc, src)
        };
        match partner {
            Some(p) => {
                let (open, close) = if is_open(src.b) { (src, p) } else { (p, src) };
                out.pair = Some((src.byte, p.byte));
                bracket_block = bracket_scope(text, &loc, open, close);
            }
            None => out.unmatched = Some(src.byte),
        }
    }
    if bracket_block.is_none() {
        bracket_block = enclosing_pair(lines, &loc, caret, true)
            .and_then(|(open, close)| bracket_scope(text, &loc, open, close));
    }
    let indent_block = if indent_mode {
        loc.line_of(caret)
            .and_then(|line| indent_scope(text, &loc, line))
    } else {
        None
    };
    // Show whichever block is nested deeper, i.e. starts later.
    out.scope = match (bracket_block, indent_block) {
        (Some(b), Some(i)) => Some(if b.top >= i.top { b } else { i }),
        (b, i) => b.or(i),
    };
    out
}

/// Where "Go to Bracket" puts the caret: from an opening bracket to just after its partner, from
/// a closing bracket to just before its partner, and from inside a pair to its closing bracket.
pub(crate) fn jump_target(lines: &impl BracketLines, text: &str, caret: usize) -> Option<usize> {
    let loc = Locator::new(lines);
    if loc.total != text.len() || caret > text.len() {
        return None;
    }
    if let Some(src) = bracket_at_caret(lines, &loc, caret) {
        return if is_open(src.b) {
            find_close(lines, &loc, src).map(|c| c.byte + 1)
        } else {
            find_open(lines, &loc, src).map(|o| o.byte)
        };
    }
    enclosing_pair(lines, &loc, caret, false).map(|(_, close)| close.byte)
}

/// What "Select to Bracket" selects next for the selection `start..end`: the contents of the
/// innermost pair that holds it, then that pair with its brackets, then the next pair out. In
/// indentation languages an indentation block (its body, then with its header line) competes,
/// and the smaller of the two wins.
pub(crate) fn select_target(
    lines: &impl BracketLines,
    text: &str,
    start: usize,
    end: usize,
    indent_mode: bool,
) -> Option<(usize, usize)> {
    let loc = Locator::new(lines);
    if loc.total != text.len() || start > end || end > text.len() {
        return None;
    }
    let grows = |(s, e): (usize, usize)| s <= start && e >= end && (s, e) != (start, end);

    let mut bracket = None;
    let mut pos = start;
    for _ in 0..MAX_ONE_LINE_PAIRS {
        let Some((open, close)) = enclosing_pair(lines, &loc, pos, false) else {
            break;
        };
        let inner = (open.byte + 1, close.byte);
        let outer = (open.byte, close.byte + 1);
        if let Some(r) = [inner, outer].into_iter().find(|&r| grows(r)) {
            bracket = Some(r);
            break;
        }
        pos = open.byte;
    }

    let mut indent = None;
    if indent_mode {
        let line_end = |line: usize| {
            let e = loc.starts.get(line + 1).copied().unwrap_or(loc.total);
            let s = &text[loc.starts[line]..e];
            loc.starts[line] + s.trim_end_matches(['\r', '\n']).len()
        };
        let mut line = loc.line_of(start);
        for _ in 0..MAX_ONE_LINE_PAIRS {
            let Some(scope) = line.and_then(|l| indent_scope(text, &loc, l)) else {
                break;
            };
            let header = loc.line_of(scope.top)?;
            let last = loc.line_of(scope.bottom)?;
            let body_start = (header + 1..=last)
                .find(|&l| indent_of(&text[loc.starts[l]..line_end(l)]).is_some())
                .map_or(scope.bottom, |l| first_non_ws(text, loc.starts[l]));
            let body = (body_start, line_end(last));
            let whole = (scope.top, line_end(last));
            if let Some(r) = [body, whole].into_iter().find(|&r| grows(r)) {
                indent = Some(r);
                break;
            }
            // Step out to the block that holds this header.
            let header_indent = indent_of(&text[loc.starts[header]..]);
            line = (header.saturating_sub(SCAN_BUDGET)..header).rev().find(|&l| {
                let end = loc.starts.get(l + 1).copied().unwrap_or(loc.total);
                indent_of(&text[loc.starts[l]..end])
                    .is_some_and(|d| header_indent.is_some_and(|h| d < h))
            });
        }
    }

    match (bracket, indent) {
        (Some(b), Some(i)) => Some(if b.1 - b.0 <= i.1 - i.0 { b } else { i }),
        (b, i) => b.or(i),
    }
}

// -- Drawing ---------------------------------------------------------------------------------

use std::sync::Arc;

use egui::text::CCursor;
use egui::{Color32, CornerRadius, Galley, Rect, Shape, Stroke, StrokeKind, pos2, vec2};

use crate::editor::highlighter::IncrementalHighlighter;
use crate::model::{ThemePalette, byte_to_char};

/// What to draw, in galley coordinates, so it can be reused every frame until the caret moves or
/// the text is laid out again.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct BracketGeometry {
    /// Bracket boxes; `true` marks an unmatched bracket.
    boxes: Vec<(Rect, bool)>,
    /// Guide line segments (x, top y, bottom y), broken around rows that reach the guide column.
    guide: Vec<(f32, f32, f32)>,
    /// Gutter bar: top y, bottom y.
    bar: Option<(f32, f32)>,
}

#[derive(Debug, Default)]
pub(super) struct BracketPaintCache {
    /// Galley identity, text length, caret char.
    key: Option<(usize, usize, usize)>,
    geometry: Option<BracketGeometry>,
}

impl BracketPaintCache {
    /// Geometry for this frame. Recomputed only when the caret moved or the text was laid out
    /// again; otherwise this is a field read.
    pub(super) fn update(
        &mut self,
        galley: &Arc<Galley>,
        text: &str,
        caret_char: Option<usize>,
        highlighter: &IncrementalHighlighter,
    ) -> Option<&BracketGeometry> {
        let Some(caret_char) = caret_char else {
            self.key = None;
            self.geometry = None;
            return None;
        };
        let key = (Arc::as_ptr(galley) as usize, text.len(), caret_char);
        if self.key != Some(key) {
            self.key = Some(key);
            self.geometry = highlighter.tracks_brackets().then(|| {
                let caret = crate::model::char_to_byte(text, caret_char);
                highlighter
                    .bracket_highlight(text, caret)
                    .and_then(|hl| geometry(galley, text, hl))
            }).flatten();
        }
        self.geometry.as_ref()
    }
}

fn geometry(galley: &Galley, text: &str, hl: BracketHighlight) -> Option<BracketGeometry> {
    let cursor = |byte: usize| galley.pos_from_cursor(CCursor::new(byte_to_char(text, byte)));
    let glyph = |byte: usize| {
        let a = cursor(byte);
        let b = cursor(byte + 1);
        let width = if (b.min.y - a.min.y).abs() < 0.5 && b.min.x > a.min.x {
            b.min.x - a.min.x
        } else {
            a.height() * 0.55
        };
        Rect::from_min_size(a.min, vec2(width, a.height()))
    };
    let mut boxes = Vec::new();
    if let Some((a, b)) = hl.pair {
        boxes.push((glyph(a), false));
        boxes.push((glyph(b), false));
    }
    if let Some(u) = hl.unmatched {
        boxes.push((glyph(u), true));
    }
    let (mut guide, mut bar) = (Vec::new(), None);
    if let Some(scope) = hl.scope {
        // With word wrap a logical line spans several rows, so measure from the last row of the
        // header line and to the last row of the bottom line.
        let line_end = |byte: usize| {
            let byte = byte.min(text.len());
            text[byte..].find('\n').map_or(text.len(), |n| byte + n)
        };
        let top = cursor(scope.top);
        let header_end = cursor(line_end(scope.top));
        let bottom = cursor(scope.bottom);
        let bottom_end = cursor(line_end(scope.bottom));
        let x = cursor(scope.guide).min.x;
        let y0 = header_end.max.y;
        let y1 = if scope.include_bottom_line {
            bottom_end.max.y
        } else {
            bottom.min.y
        };
        if y1 > y0 + 0.5 {
            guide = guide_segments(galley, x, y0, y1);
        }
        let bar_bottom = if scope.include_bottom_line {
            bottom_end.max.y
        } else {
            bottom.max.y
        };
        bar = Some((top.min.y, bar_bottom));
    }
    (!boxes.is_empty() || !guide.is_empty() || bar.is_some()).then_some(BracketGeometry {
        boxes,
        guide,
        bar,
    })
}

/// Splits the guide from `y0` to `y1` at `x` around rows whose text reaches the guide column,
/// such as wrapped continuation rows, which start at the left edge rather than at the indent.
fn guide_segments(galley: &Galley, x: f32, y0: f32, y1: f32) -> Vec<(f32, f32, f32)> {
    let mut segments: Vec<(f32, f32, f32)> = Vec::new();
    let mut open: Option<f32> = Some(y0);
    for placed in &galley.rows {
        let rect = placed.rect();
        if rect.max.y <= y0 + 0.5 || rect.min.y >= y1 - 0.5 {
            continue;
        }
        let blocked = placed
            .row
            .glyphs
            .iter()
            .any(|g| !g.chr.is_whitespace() && placed.pos.x + g.pos.x < x + 1.0);
        match (blocked, open) {
            (true, Some(start)) => {
                if rect.min.y > start + 0.5 {
                    segments.push((x, start, rect.min.y));
                }
                open = None;
            }
            (false, None) => open = Some(rect.min.y.max(y0)),
            _ => {}
        }
    }
    if let Some(start) = open
        && y1 > start + 0.5
    {
        segments.push((x, start, y1));
    }
    segments
}

/// Bracket boxes and the guide line, drawn behind the text into a slot reserved before it.
pub(super) fn paint_behind_text(
    ui: &egui::Ui,
    slot: egui::layers::ShapeIdx,
    te_output: &egui::text_edit::TextEditOutput,
    geometry: &BracketGeometry,
    palette: &ThemePalette,
) {
    let origin = te_output.galley_pos.to_vec2();
    let accent = palette.ui.accent.to_color32();
    let danger = palette.ui.danger.to_color32();
    let mut shapes = Vec::with_capacity(geometry.boxes.len() * 2 + geometry.guide.len());
    let ppp = ui.ctx().pixels_per_point();
    for &(x, y0, y1) in &geometry.guide {
        let x = ((x + origin.x) * ppp).round() / ppp + 0.5 / ppp;
        shapes.push(Shape::line_segment(
            [pos2(x, y0 + origin.y), pos2(x, y1 + origin.y)],
            Stroke::new(1.0, accent.gamma_multiply(0.55)),
        ));
    }
    for &(rect, unmatched) in &geometry.boxes {
        let color: Color32 = if unmatched { danger } else { accent };
        shapes.push(Shape::rect_filled(
            rect.translate(origin).expand(0.5),
            CornerRadius::same(2),
            color.gamma_multiply(0.16),
        ));
        shapes.push(Shape::rect_stroke(
            rect.translate(origin).expand(0.5),
            CornerRadius::same(2),
            Stroke::new(1.0, color.gamma_multiply(0.85)),
            StrokeKind::Inside,
        ));
    }
    ui.painter().set(slot, Shape::Vec(shapes));
}

/// A short bar in the line-number gutter spanning the block, drawn after the gutter itself and
/// left of the diff markers.
pub(super) fn paint_gutter_bar(
    ui: &egui::Ui,
    te_output: &egui::text_edit::TextEditOutput,
    gutter_x_range: Option<(f32, f32)>,
    geometry: &BracketGeometry,
    palette: &ThemePalette,
) {
    let (Some((y0, y1)), Some((_, right))) = (geometry.bar, gutter_x_range) else {
        return;
    };
    let y = te_output.galley_pos.y;
    ui.painter().rect_filled(
        Rect::from_min_max(pos2(right - 8.0, y0 + y), pos2(right - 6.5, y1 + y)),
        CornerRadius::same(1),
        palette.ui.accent.to_color32().gamma_multiply(0.75),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Test double: every bracket counts unless the line has a `"` before it (a crude string).
    struct Lines {
        lens: Vec<usize>,
        brackets: Vec<Vec<LineBracket>>,
    }

    impl Lines {
        fn new(text: &str) -> Self {
            let mut lens = Vec::new();
            let mut brackets = Vec::new();
            for line in text.split_inclusive('\n') {
                lens.push(line.len());
                let mut in_str = false;
                let mut list = Vec::new();
                for (i, b) in line.bytes().enumerate() {
                    if b == b'"' {
                        in_str = !in_str;
                    } else if !in_str && is_bracket(b) {
                        list.push(LineBracket {
                            offset: i as u32,
                            byte: b,
                        });
                    }
                }
                brackets.push(list);
            }
            Self { lens, brackets }
        }
    }

    impl BracketLines for Lines {
        fn line_count(&self) -> usize {
            self.lens.len()
        }
        fn line_len(&self, line: usize) -> usize {
            self.lens[line]
        }
        fn brackets(&self, line: usize) -> &[LineBracket] {
            &self.brackets[line]
        }
    }

    /// `|` marks the caret; returns (text without it, caret byte).
    fn split(marked: &str) -> (String, usize) {
        let caret = marked.find('|').unwrap();
        (marked.replacen('|', "", 1), caret)
    }

    fn run(marked: &str, indent: bool) -> (String, BracketHighlight) {
        let (text, caret) = split(marked);
        let lines = Lines::new(&text);
        let hl = analyze(&lines, &text, caret, indent);
        (text, hl)
    }

    #[test]
    fn matches_pair_next_to_caret() {
        let (_, hl) = run("f(a, [b])|", false);
        assert_eq!(hl.pair, Some((8, 1)));
        let (_, hl) = run("f|(a, [b])", false);
        assert_eq!(hl.pair, Some((1, 8)));
        let (_, hl) = run("f(a, [|b])", false);
        assert_eq!(hl.pair, Some((5, 7)));
    }

    #[test]
    fn prefers_closer_before_caret_then_opener_after() {
        // Between `)` and `(`: the closer before the caret wins.
        let (_, hl) = run("(a)|(b)", false);
        assert_eq!(hl.pair, Some((2, 0)));
        // Between `(` and `(`: the opener after the caret wins.
        let (_, hl) = run("(|(b))", false);
        assert_eq!(hl.pair, Some((1, 3)));
    }

    #[test]
    fn skips_brackets_the_lexer_left_out_and_other_kinds() {
        // The `)` inside the string is not in the list; `[` `]` are a different kind.
        let (_, hl) = run("|(\")\" + [x])", false);
        assert_eq!(hl.pair, Some((0, 10)));
    }

    #[test]
    fn reports_unmatched_bracket() {
        let (_, hl) = run("fn a() {|", false);
        assert_eq!(hl.unmatched, Some(7));
        assert_eq!(hl.pair, None);
        let (_, hl) = run("x)|", false);
        assert_eq!(hl.unmatched, Some(1));
    }

    #[test]
    fn multi_line_pair_gives_guide_from_opening_line_indent() {
        let (text, hl) = run("fn a() {\n    if x {\n        y|\n    }\n}\n", false);
        let s = hl.scope.unwrap();
        assert_eq!(&text[s.top..s.top + 1], "{");
        assert_eq!(s.top, text.find("x {").unwrap() + 2);
        assert_eq!(&text[s.bottom..s.bottom + 1], "}");
        assert_eq!(s.bottom, text.find("    }").unwrap() + 4);
        assert_eq!(s.guide, text.find("if").unwrap());
        assert!(!s.include_bottom_line);
        assert_eq!(hl.pair, None);
    }

    #[test]
    fn single_line_pair_has_no_scope() {
        let (_, hl) = run("call(a, |b)", false);
        assert_eq!(hl.scope, None);
    }

    #[test]
    fn one_line_pairs_are_stepped_over_to_find_the_block() {
        let src = "fn a() {
    let v = vec![1, (2 + 3)|];
}
";
        let (text, hl) = run(src, false);
        assert!(hl.pair.is_some());
        let s = hl.scope.unwrap();
        assert_eq!(s.top, text.find('{').unwrap());
        assert_eq!(s.bottom, text.rfind('}').unwrap());
    }

    #[test]
    fn indentation_block_for_python() {
        let src = "def f():\n    a = 1\n\n    if a:\n        b()|\n    c\nd\n";
        let (text, hl) = run(src, true);
        let s = hl.scope.unwrap();
        // Innermost block: the `if` body.
        assert_eq!(s.top, text.find("if").unwrap());
        assert_eq!(s.bottom, text.find("b()").unwrap());
        assert!(s.include_bottom_line);

        // On the header line itself, its own body is shown, past blank lines.
        let src = "def f():|\n    a = 1\n\n    if a:\n        b()\n    c\nd\n";
        let (text, hl) = run(src, true);
        let s = hl.scope.unwrap();
        assert_eq!(s.top, text.find("def").unwrap());
        assert_eq!(s.bottom, text.find("    c").unwrap() + 4);
    }

    #[test]
    fn indentation_ignores_comment_lines_and_top_level() {
        let src = "def f():\n# note at column 0\n    a|\nb\n";
        let (text, hl) = run(src, true);
        let s = hl.scope.unwrap();
        assert_eq!(s.top, 0);
        assert_eq!(s.bottom, text.find("    a").unwrap() + 4);
        let (_, hl) = run("a = 1|\nb = 2\n", true);
        assert_eq!(hl.scope, None);
    }

    #[test]
    fn deeper_bracket_block_wins_over_indentation_block() {
        let src = "def f():\n    x = [\n        1,|\n    ]\n";
        let (text, hl) = run(src, true);
        let s = hl.scope.unwrap();
        assert_eq!(s.top, text.find('[').unwrap());
        assert!(!s.include_bottom_line);
    }

    #[test]
    fn jump_target_toggles_between_ends() {
        let (text, caret) = split("x = |{ a: (1) }");
        let lines = Lines::new(&text);
        let there = jump_target(&lines, &text, caret).unwrap();
        assert_eq!(there, text.len());
        let back = jump_target(&lines, &text, there).unwrap();
        assert_eq!(back, caret);
        // From inside, go to the enclosing closer.
        let (text, caret) = split("{ a: |1 }");
        let lines = Lines::new(&text);
        assert_eq!(jump_target(&lines, &text, caret), Some(text.len() - 1));
    }

    #[test]
    fn caret_at_end_after_trailing_newline_is_safe() {
        let (_, hl) = run("{\n}\n|", false);
        assert_eq!(hl, BracketHighlight::default());
        let (_, hl) = run("|", true);
        assert_eq!(hl, BracketHighlight::default());
    }

    #[test]
    fn guide_skips_wrapped_rows() {
        let marked = "def f():
    with get(url, headers={\"Ac|cept\": \"a\", \"User\": \"b\"}, timeout=(3, 5)) as r:
        r.raise_for_status()
        return r.json_aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa()
";
        let (text, hl) = run(marked, true);
        assert!(hl.scope.is_some());
        let ctx = egui::Context::default();
        let mut galley = None;
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            galley = Some(ui.ctx().fonts_mut(|f| {
                f.layout(text.clone(), egui::FontId::monospace(14.0), Color32::WHITE, 260.0)
            }));
        });
        out.textures_delta.clear();
        let galley = galley.unwrap();
        let cursor = |byte: usize| galley.pos_from_cursor(CCursor::new(byte_to_char(&text, byte)));
        // The header line wraps; the guide must start below its last row.
        let header_end = cursor(text.find(" as r:").unwrap() + 6);
        assert!(header_end.min.y > cursor(text.find("with").unwrap()).min.y);
        let g = geometry(&galley, &text, hl).unwrap();
        assert!(!g.guide.is_empty());
        let first = g.guide[0];
        assert!(first.1 >= header_end.max.y - 0.5, "{g:?}");
        // The wrapped tail of the last line starts left of the guide, so the guide stops above it.
        let tail = cursor(text.rfind("()\n").unwrap());
        assert!(tail.min.y > cursor(text.find("return").unwrap()).min.y);
        for &(_, y0, y1) in &g.guide {
            assert!(y1 <= tail.min.y + 0.5 || y0 >= tail.max.y - 0.5, "{g:?}");
        }
        assert!(g.bar.unwrap().1 >= tail.max.y - 0.5);
    }
}
