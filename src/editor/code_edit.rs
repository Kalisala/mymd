//! Code-editing commands: indentation, auto-indent, comments, line moves, and Go to Line.
//!
//! Commands are planned as pure functions over byte ranges, then applied through one path in
//! `EditorState` so undo, multi-cursor, and column selections behave the same for all of them.

use egui::text::CCursor;
use egui::{Area, Event, Frame, Id, Key, Margin, Modifiers, Order, TextEdit, pos2};

use super::EditorState;
use super::multi_select::{MultiSelection, SelectionSpan};
use super::rect_select::{GridPos, RectSelection, grid_to_char_index, resolve_row_spans};
use super::undo::{EditKind, TextPatch};
use crate::i18n::I18n;
use crate::model::{CodeLang, EditAction, FileType, ThemePalette, byte_to_char, char_to_byte};

const DEFAULT_WIDTH: usize = 4;
const MAX_DETECT_LINES: usize = 5_000;
/// How far back to look for the bracket a typed closing bracket belongs to.
const MAX_BRACKET_SCAN: usize = 200_000;
/// More edits than this become one patch, so undo does not shift the text once per line.
const MAX_SEPARATE_PATCHES: usize = 32;

// ---------------------------------------------------------------------------
// Indentation style
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IndentStyle {
    Tabs,
    Spaces(usize),
}

impl IndentStyle {
    fn width(self) -> usize {
        match self {
            Self::Tabs => DEFAULT_WIDTH,
            Self::Spaces(n) => n,
        }
    }

    pub fn unit(self) -> String {
        match self {
            Self::Tabs => "\t".to_owned(),
            Self::Spaces(n) => " ".repeat(n),
        }
    }

    fn default_for(file_type: FileType) -> Self {
        match file_type {
            FileType::Code(CodeLang::Go) | FileType::PlainText | FileType::Csv => Self::Tabs,
            FileType::Json
            | FileType::Xml
            | FileType::Code(
                CodeLang::Yaml
                | CodeLang::JavaScript
                | CodeLang::TypeScript
                | CodeLang::Html
                | CodeLang::Css
                | CodeLang::Scss,
            ) => Self::Spaces(2),
            _ => Self::Spaces(DEFAULT_WIDTH),
        }
    }
}

/// Indentation used by `text`, or the language's convention when the text has none.
pub fn detect_indent(text: &str, file_type: FileType) -> IndentStyle {
    let default = IndentStyle::default_for(file_type);
    let (mut tabs, mut spaces) = (0usize, 0usize);
    let mut steps = [0usize; 9];
    let mut prev = Some(0usize);
    for line in text.lines().take(MAX_DETECT_LINES) {
        let body = line.trim_start_matches([' ', '\t']);
        // Blank lines and ` * ` comment continuations say nothing about the style.
        if body.is_empty() || body.starts_with("* ") && line.len() - body.len() == 1 || body == "*/"
        {
            continue;
        }
        let lead = &line[..line.len() - body.len()];
        if lead.starts_with('\t') {
            tabs += 1;
            prev = None;
        } else if lead.contains('\t') {
            prev = None;
        } else {
            if lead.len() >= 2 {
                spaces += 1;
            }
            if let Some(p) = prev
                && lead.len() > p
                && (2..=8).contains(&(lead.len() - p))
            {
                steps[lead.len() - p] += 1;
            }
            prev = Some(lead.len());
        }
    }

    // YAML forbids tabs, whatever the file happens to contain.
    let tabs_allowed = file_type != FileType::Code(CodeLang::Yaml);
    if tabs > spaces && tabs_allowed {
        return IndentStyle::Tabs;
    }
    if spaces == 0 {
        return default;
    }
    let fallback = match default {
        IndentStyle::Spaces(n) => n,
        IndentStyle::Tabs => DEFAULT_WIDTH,
    };
    let best = steps.iter().copied().max().unwrap_or(0);
    let width = if best == 0 || steps[fallback] == best {
        fallback
    } else {
        steps.iter().position(|&c| c == best).unwrap_or(fallback)
    };
    IndentStyle::Spaces(width)
}

// ---------------------------------------------------------------------------
// Comment syntax
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Comment {
    Line(&'static str),
    Block(&'static str, &'static str),
}

fn comment_syntax(file_type: FileType, text: &str) -> Option<Comment> {
    use CodeLang as L;
    Some(match file_type {
        FileType::Markdown | FileType::Xml | FileType::Code(L::Html) => {
            Comment::Block("<!--", "-->")
        }
        FileType::Mermaid => Comment::Line("%%"),
        FileType::Code(L::Css) => Comment::Block("/*", "*/"),
        FileType::Code(L::Python | L::Shell | L::PowerShell | L::Yaml | L::Toml) => {
            Comment::Line("#")
        }
        // `.conf` / `.cfg` files mostly use `#`; follow the file.
        FileType::Code(L::Ini) => {
            let uses = |c: char| text.lines().any(|l| l.trim_start().starts_with(c));
            Comment::Line(if uses('#') && !uses(';') { "#" } else { ";" })
        }
        FileType::Code(L::Sql) => Comment::Line("--"),
        FileType::Code(L::Batch) => Comment::Line("REM"),
        FileType::Code(_) => Comment::Line("//"),
        FileType::Json | FileType::Csv | FileType::PlainText => return None,
    })
}

pub fn supports_comments(file_type: FileType) -> bool {
    comment_syntax(file_type, "").is_some()
}

/// File types with bracket matching: JSON and code other than HTML.
pub fn supports_brackets(file_type: FileType) -> bool {
    match file_type {
        FileType::Json => true,
        FileType::Code(lang) => lang != crate::model::CodeLang::Html,
        _ => false,
    }
}

/// Byte length of a line comment marker at the start of `body`, if it is one we toggle.
fn comment_marker_len(body: &str, token: &str) -> Option<usize> {
    let head = body.get(..token.len())?;
    if !head.eq_ignore_ascii_case(token) {
        return (token == "REM" && body.starts_with("::")).then_some(2);
    }
    let next = body[token.len()..].chars().next();
    let is_marker = match token {
        // Doc comments and shebangs are content, not commented-out code.
        "//" => !matches!(next, Some('/' | '!')),
        "#" => next != Some('!'),
        "REM" => next.is_none_or(char::is_whitespace),
        _ => true,
    };
    is_marker.then_some(token.len())
}

/// The code on a line before any trailing line comment, right-trimmed.
fn strip_line_comment(line: &str, file_type: FileType) -> &str {
    let token = match comment_syntax(file_type, "") {
        Some(Comment::Line(t)) if t != "REM" => t,
        _ => return line.trim_end(),
    };
    // A lone `'` in Rust is usually a lifetime.
    let single_quotes = file_type != FileType::Code(CodeLang::Rust);
    let spaced_hash = token == "#" && file_type != FileType::Code(CodeLang::Python);
    let mut quote: Option<char> = None;
    let mut escaped = false;
    let mut prev = ' ';
    for (i, c) in line.char_indices() {
        match quote {
            Some(q) => {
                if escaped {
                    escaped = false;
                } else if c == '\\' {
                    escaped = true;
                } else if c == q {
                    quote = None;
                }
            }
            None if line[i..].starts_with(token) && (!spaced_hash || prev.is_whitespace()) => {
                return line[..i].trim_end();
            }
            None if c == '"' || c == '`' || (c == '\'' && single_quotes) => quote = Some(c),
            None => {}
        }
        prev = c;
    }
    line.trim_end()
}

// ---------------------------------------------------------------------------
// Edit plans
// ---------------------------------------------------------------------------

/// Replace `text[start..end]` with `new`.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Edit {
    start: usize,
    end: usize,
    new: String,
    /// For a pure insertion: whether a caret exactly at `start` ends up after it.
    pushes_caret: bool,
}

impl Edit {
    fn insert(at: usize, new: impl Into<String>) -> Self {
        Self {
            start: at,
            end: at,
            new: new.into(),
            pushes_caret: true,
        }
    }

    fn replace(start: usize, end: usize, new: impl Into<String>) -> Self {
        Self {
            start,
            end,
            new: new.into(),
            pushes_caret: true,
        }
    }
}

/// `(anchor, head)` byte offsets.
type Span = (usize, usize);

/// Sorted, non-overlapping edits plus the resulting selections.
#[derive(Debug)]
struct Plan {
    edits: Vec<Edit>,
    spans: Vec<Span>,
}

fn lo(s: Span) -> usize {
    s.0.min(s.1)
}

fn hi(s: Span) -> usize {
    s.0.max(s.1)
}

fn map_pos(edits: &[Edit], pos: usize, selection_start: bool) -> usize {
    let mut delta = 0isize;
    for e in edits {
        if e.start == e.end && e.start == pos {
            if e.pushes_caret && !selection_start {
                delta += e.new.len() as isize;
            }
        } else if e.end <= pos {
            delta += e.new.len() as isize - (e.end - e.start) as isize;
        } else if e.start < pos {
            return (e.start as isize + delta) as usize;
        } else {
            break;
        }
    }
    (pos as isize + delta) as usize
}

fn map_spans(edits: &[Edit], spans: &[Span]) -> Vec<Span> {
    spans
        .iter()
        .map(|&s| {
            let is_start = |p: usize| s.0 != s.1 && p == lo(s);
            (
                map_pos(edits, s.0, is_start(s.0)),
                map_pos(edits, s.1, is_start(s.1)),
            )
        })
        .collect()
}

fn line_start(text: &str, pos: usize) -> usize {
    text[..pos].rfind('\n').map_or(0, |i| i + 1)
}

fn line_end(text: &str, pos: usize) -> usize {
    text[pos..].find('\n').map_or(text.len(), |i| pos + i)
}

/// Byte ranges (newline excluded) of contiguous line blocks touched by `spans`. A selection
/// ending at the very start of a line does not include that line.
fn line_blocks(text: &str, spans: &[Span]) -> Vec<(usize, usize)> {
    let mut sorted = spans.to_vec();
    sorted.sort_by_key(|&s| (lo(s), hi(s)));
    let mut blocks: Vec<(usize, usize)> = Vec::new();
    for s in sorted {
        let start = line_start(text, lo(s));
        let last = if hi(s) > lo(s) && hi(s) == line_start(text, hi(s)) {
            hi(s) - 1
        } else {
            hi(s)
        };
        let end = line_end(text, last);
        match blocks.last_mut() {
            Some(b) if start <= b.1 + 1 => b.1 = b.1.max(end),
            _ => blocks.push((start, end)),
        }
    }
    blocks
}

/// `(start, end)` of every line inside `blocks`.
fn block_lines(text: &str, blocks: &[(usize, usize)]) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    for &(start, end) in blocks {
        let mut pos = start;
        for line in text[start..end].split('\n') {
            out.push((pos, pos + line.len()));
            pos += line.len() + 1;
        }
    }
    out
}

fn leading_ws(line: &str) -> &str {
    &line[..line.len() - line.trim_start_matches([' ', '\t']).len()]
}

fn finish(edits: Vec<Edit>, spans: &[Span]) -> Option<Plan> {
    if edits.is_empty() {
        return None;
    }
    let spans = map_spans(&edits, spans);
    Some(Plan { edits, spans })
}

fn plan_indent(text: &str, spans: &[Span], style: IndentStyle) -> Option<Plan> {
    if spans.iter().all(|s| s.0 == s.1) {
        let mut carets: Vec<usize> = spans.iter().map(|s| s.0).collect();
        carets.sort_unstable();
        carets.dedup();
        let edits = carets
            .into_iter()
            .map(|pos| match style {
                IndentStyle::Tabs => Edit::insert(pos, "\t"),
                IndentStyle::Spaces(n) => {
                    let before = &text[line_start(text, pos)..pos];
                    let col = before.chars().fold(0, |col, c| match c {
                        '\t' => col + DEFAULT_WIDTH,
                        _ => col + 1,
                    });
                    Edit::insert(pos, " ".repeat(n - col % n))
                }
            })
            .collect();
        return finish(edits, spans);
    }
    let edits = block_lines(text, &line_blocks(text, spans))
        .into_iter()
        .filter(|&(s, e)| !text[s..e].trim().is_empty())
        .map(|(s, _)| Edit::insert(s, style.unit()))
        .collect();
    finish(edits, spans)
}

fn plan_outdent(text: &str, spans: &[Span], style: IndentStyle) -> Option<Plan> {
    let edits = block_lines(text, &line_blocks(text, spans))
        .into_iter()
        .filter_map(|(s, e)| {
            let line = &text[s..e];
            let n = if line.starts_with('\t') {
                1
            } else {
                let spaces = line.len() - line.trim_start_matches(' ').len();
                // Misaligned lines go to the previous indent stop.
                match spaces % style.width() {
                    0 => spaces.min(style.width()),
                    extra => extra,
                }
            };
            (n > 0).then(|| Edit::replace(s, s + n, ""))
        })
        .collect();
    finish(edits, spans)
}

fn plan_toggle_comment(text: &str, spans: &[Span], file_type: FileType) -> Option<Plan> {
    let syntax = comment_syntax(file_type, text)?;
    let all = block_lines(text, &line_blocks(text, spans));
    let mut lines: Vec<(usize, usize)> = all
        .iter()
        .copied()
        .filter(|&(s, e)| !text[s..e].trim().is_empty())
        .collect();
    if lines.is_empty() {
        if all.len() != 1 {
            return None;
        }
        lines = all;
    }
    // Comment at the shallowest common indent so the block keeps its shape.
    let mut common = leading_ws(&text[lines[0].0..lines[0].1]);
    for &(s, e) in &lines {
        let ws = leading_ws(&text[s..e]);
        let n = common
            .bytes()
            .zip(ws.bytes())
            .take_while(|(a, b)| a == b)
            .count();
        common = &common[..n];
    }
    let common = common.len();

    let mut edits = Vec::new();
    match syntax {
        Comment::Line(token) => {
            let markers: Vec<Option<(usize, usize)>> = lines
                .iter()
                .map(|&(s, e)| {
                    let at = s + leading_ws(&text[s..e]).len();
                    let len = comment_marker_len(&text[at..e], token)?;
                    let space = usize::from(text[at + len..e].starts_with(' '));
                    Some((at, at + len + space))
                })
                .collect();
            if let Some(markers) = markers.into_iter().collect::<Option<Vec<_>>>() {
                edits.extend(markers.into_iter().map(|(s, e)| Edit::replace(s, e, "")));
            } else {
                edits.extend(
                    lines
                        .iter()
                        .map(|&(s, _)| Edit::insert(s + common, format!("{token} "))),
                );
            }
        }
        Comment::Block(open, close) => {
            // (content start, content end) with surrounding whitespace removed.
            let body = |&(s, e): &(usize, usize)| {
                let line = &text[s..e];
                (s + leading_ws(line).len(), s + line.trim_end().len())
            };
            let wrapped = |l: &(usize, usize)| {
                let (b0, b1) = body(l);
                b1 >= b0 + open.len() + close.len()
                    && text[b0..b1].starts_with(open)
                    && text[b0..b1].ends_with(close)
                    && !text[b0 + open.len()..b1 - close.len()].contains(close)
            };
            if lines.iter().all(wrapped) {
                for l in &lines {
                    let (b0, b1) = body(l);
                    let inner = &text[b0 + open.len()..b1 - close.len()];
                    let head = usize::from(inner.starts_with(' '));
                    let tail = usize::from(inner.len() > head && inner.ends_with(' '));
                    edits.push(Edit::replace(b0, b0 + open.len() + head, ""));
                    edits.push(Edit::replace(b1 - close.len() - tail, b1, ""));
                }
            } else {
                // Block comments do not nest; wrapping a line that has one would corrupt it.
                let nested = |&(s, e): &(usize, usize)| {
                    text[s..e].contains(open) || text[s..e].contains(close)
                };
                if lines.iter().any(nested) {
                    return None;
                }
                for l in &lines {
                    let (b0, b1) = body(l);
                    let at = l.0 + common;
                    edits.push(Edit::insert(at, format!("{open} ")));
                    let mut tail = Edit::insert(b1.max(b0), format!(" {close}"));
                    tail.pushes_caret = false;
                    edits.push(tail);
                }
            }
        }
    }
    finish(edits, spans)
}

fn plan_move(text: &str, spans: &[Span], down: bool) -> Option<Plan> {
    let blocks = line_blocks(text, spans);
    let at_edge = if down {
        blocks.last()?.1 == text.len()
    } else {
        blocks.first()?.0 == 0
    };
    if at_edge {
        return None;
    }
    let mut edits = Vec::new();
    let mut shifts = Vec::new();
    for &(s, e) in &blocks {
        if down {
            let next_end = line_end(text, e + 1);
            let swapped = format!("{}\n{}", &text[e + 1..next_end], &text[s..e]);
            shifts.push((s, e, (next_end - e) as isize));
            edits.push(Edit::replace(s, next_end, swapped));
        } else {
            let prev_start = line_start(text, s - 1);
            let swapped = format!("{}\n{}", &text[s..e], &text[prev_start..s - 1]);
            shifts.push((s, e, -((s - prev_start) as isize)));
            edits.push(Edit::replace(prev_start, e, swapped));
        }
    }
    let spans = shift_spans(text.len(), spans, &shifts);
    Some(Plan { edits, spans })
}

/// Move each span by the shift of the block its start is in.
fn shift_spans(new_len: usize, spans: &[Span], shifts: &[(usize, usize, isize)]) -> Vec<Span> {
    spans
        .iter()
        .map(|&s| {
            let shift = shifts
                .iter()
                .find(|(b0, b1, _)| (*b0..=*b1).contains(&lo(s)))
                .map_or(0, |b| b.2);
            let go = |p: usize| ((p as isize + shift).max(0) as usize).min(new_len);
            (go(s.0), go(s.1))
        })
        .collect()
}

fn plan_duplicate(text: &str, spans: &[Span]) -> Option<Plan> {
    let mut edits = Vec::new();
    let mut shifts = Vec::new();
    let mut total = 0usize;
    for (s, e) in line_blocks(text, spans) {
        let copy = format!("\n{}", &text[s..e]);
        total += copy.len();
        // Selections follow the copy, and everything inserted above it.
        shifts.push((s, e, total as isize));
        edits.push(Edit::insert(e, copy));
    }
    let spans = shift_spans(text.len() + total, spans, &shifts);
    Some(Plan { edits, spans })
}

fn closer_of(open: char) -> Option<char> {
    match open {
        '{' => Some('}'),
        '[' => Some(']'),
        '(' => Some(')'),
        _ => None,
    }
}

/// Whether a new line after `code` should be one level deeper.
fn opens_block(code: &str, file_type: FileType) -> bool {
    use CodeLang as L;
    let Some(last) = code.chars().next_back() else {
        return false;
    };
    match file_type {
        FileType::Code(L::Python | L::Yaml) if last == ':' => true,
        FileType::Code(L::Batch) => last == '(',
        FileType::Code(L::Html | L::Ini) => false,
        FileType::Code(_) | FileType::Json => closer_of(last).is_some(),
        _ => false,
    }
}

fn plan_newline(text: &str, spans: &[Span], file_type: FileType, style: IndentStyle) -> Plan {
    // Leading tabs in TSV are empty fields, not indentation.
    let keeps_indent = file_type != FileType::Csv;
    let nl = if text.contains("\r\n") { "\r\n" } else { "\n" };
    let mut order: Vec<usize> = (0..spans.len()).collect();
    order.sort_by_key(|&i| lo(spans[i]));
    let mut edits = Vec::new();
    let mut out = vec![(0, 0); spans.len()];
    let mut delta = 0isize;
    for i in order {
        let (start, end) = (lo(spans[i]), hi(spans[i]));
        let ls = line_start(text, start);
        let before = &text[ls..start];
        let indent = if keeps_indent { leading_ws(before) } else { "" };
        let code = strip_line_comment(before, file_type);
        let mut new = format!("{nl}{indent}");
        let mut from = start;
        if opens_block(code, file_type) {
            new.push_str(&style.unit());
            let closer = code.chars().next_back().and_then(closer_of);
            if closer.is_some() && text[end..].chars().next() == closer {
                // `{|}` opens into three lines with the caret on the middle one.
                let caret = new.len();
                new.push_str(&format!("{nl}{indent}"));
                let pos = (start as isize + delta) as usize + caret;
                out[i] = (pos, pos);
                delta += new.len() as isize - (end - start) as isize;
                edits.push(Edit::replace(start, end, new));
                continue;
            }
        } else if spans.len() == 1
            && start == end
            && !before.is_empty()
            && indent.len() == before.len()
            && line_end(text, end) == end
        {
            // Do not leave trailing whitespace behind on a blank indented line.
            from = ls;
        }
        let pos = (from as isize + delta) as usize + new.len();
        out[i] = (pos, pos);
        delta += new.len() as isize - (end - from) as isize;
        edits.push(Edit::replace(from, end, new));
    }
    Plan { edits, spans: out }
}

/// Typing a closing bracket first on its line aligns it with the line of its opening bracket.
fn plan_close_bracket(text: &str, caret: usize, close: char, file_type: FileType) -> Option<Plan> {
    if !matches!(file_type, FileType::Code(_) | FileType::Json) {
        return None;
    }
    let ls = line_start(text, caret);
    let before = &text[ls..caret];
    if before.is_empty() || leading_ws(before).len() != before.len() {
        return None;
    }
    let open = match close {
        '}' => b'{',
        ']' => b'[',
        ')' => b'(',
        _ => return None,
    };
    let floor = ls.saturating_sub(MAX_BRACKET_SCAN);
    let mut depth = 0usize;
    let opener = (floor..ls).rev().find(|&i| {
        let b = text.as_bytes()[i];
        if b == close as u8 {
            depth += 1;
        } else if b == open {
            if depth == 0 {
                return true;
            }
            depth -= 1;
        }
        false
    })?;
    let indent = leading_ws(&text[line_start(text, opener)..opener]);
    if indent == before {
        return None;
    }
    let new = format!("{indent}{close}");
    let pos = ls + new.len();
    Some(Plan {
        edits: vec![Edit::replace(ls, caret, new)],
        spans: vec![(pos, pos)],
    })
}

// -- Auto-close ---------------------------------------------------------------

/// Characters after the caret that still let an opening bracket or quote insert its partner.
const AUTO_CLOSE_BEFORE: &str = ")]};,:";

/// The partner auto-close inserts for `open` in this file type, if any.
fn auto_pair(open: char, file_type: FileType) -> Option<char> {
    if !supports_brackets(file_type) {
        return None;
    }
    let code = |pred: fn(CodeLang) -> bool| matches!(file_type, FileType::Code(l) if pred(l));
    match open {
        '(' | '[' | '{' => closer_of(open),
        '"' => Some('"'),
        // Rust uses `'` for lifetimes far more often than for char literals.
        '\'' => code(|l| l != CodeLang::Rust).then_some('\''),
        '`' => code(|l| {
            matches!(
                l,
                CodeLang::JavaScript
                    | CodeLang::TypeScript
                    | CodeLang::Go
                    | CodeLang::Shell
                    | CodeLang::Sql
            )
        })
        .then_some('`'),
        _ => None,
    }
}

/// Whether `pos` sits inside a string quoted with `q`, judged from the unescaped quotes before it
/// on its line.
fn inside_quote(text: &str, pos: usize, q: char) -> bool {
    let (mut inside, mut escaped) = (false, false);
    for c in text[line_start(text, pos)..pos].chars() {
        if escaped {
            escaped = false;
        } else if c == '\\' {
            escaped = true;
        } else if c == q {
            inside = !inside;
        }
    }
    inside
}

enum PairAction {
    /// Put the pair around the selection.
    Wrap,
    /// Insert both and leave the caret between them.
    Insert,
    /// The closing quote is already there: step over it.
    Over,
}

/// Typing an opening bracket or quote: insert its partner too, or wrap the selection. Returns
/// `None` (plain typing) unless every caret qualifies.
fn plan_open_pair(text: &str, spans: &[Span], open: char, file_type: FileType) -> Option<Plan> {
    let close = auto_pair(open, file_type)?;
    let quote = open == close;
    let mut actions = Vec::with_capacity(spans.len());
    for &(a, h) in spans {
        let (s, e) = (a.min(h), a.max(h));
        let next = text[e..].chars().next();
        let prev = text[..s].chars().next_back();
        let action = if s != e {
            PairAction::Wrap
        } else if quote && inside_quote(text, s, open) {
            // Closing a string: step over a quote that is already there, else type it plainly.
            if next == Some(close) {
                PairAction::Over
            } else {
                return None;
            }
        } else if quote
            && (prev == Some(open)
                || (open == '\'' && prev.is_some_and(|c| c.is_alphanumeric() || c == '_')))
        {
            // `don't`, or a third quote of a `"""` string.
            return None;
        } else if next.is_none_or(|c| c.is_whitespace() || AUTO_CLOSE_BEFORE.contains(c)) {
            PairAction::Insert
        } else {
            return None;
        };
        actions.push(action);
    }
    let mut edits = Vec::new();
    let mut out = Vec::with_capacity(spans.len());
    let mut delta = 0isize;
    let shift = |p: usize, d: isize| (p as isize + d) as usize;
    let (ol, cl) = (open.len_utf8() as isize, close.len_utf8() as isize);
    for (&(a, h), action) in spans.iter().zip(actions) {
        let (s, e) = (a.min(h), a.max(h));
        match action {
            PairAction::Wrap => {
                edits.push(Edit::insert(s, open));
                edits.push(Edit::insert(e, close));
                out.push((shift(a, delta + ol), shift(h, delta + ol)));
                delta += ol + cl;
            }
            PairAction::Insert => {
                edits.push(Edit::insert(s, format!("{open}{close}")));
                let p = shift(s, delta + ol);
                out.push((p, p));
                delta += ol + cl;
            }
            PairAction::Over => {
                let p = shift(s, delta + cl);
                out.push((p, p));
            }
        }
    }
    Some(Plan { edits, spans: out })
}

/// Typing a closing bracket right before the same bracket steps over it, as long as the line
/// does not lack a closer (then the typed one is needed).
fn plan_type_over(text: &str, spans: &[Span], close: char) -> Option<Plan> {
    let open = match close {
        ')' => '(',
        ']' => '[',
        '}' => '{',
        _ => return None,
    };
    let mut out = Vec::with_capacity(spans.len());
    for &(a, h) in spans {
        if a != h || !text[h..].starts_with(close) {
            return None;
        }
        let line = &text[line_start(text, h)..line_end(text, h)];
        if line.matches(close).count() < line.matches(open).count() {
            return None;
        }
        out.push((h + 1, h + 1));
    }
    Some(Plan {
        edits: Vec::new(),
        spans: out,
    })
}

/// Backspace between an empty pair such as `(|)` deletes both halves.
fn plan_delete_pair(text: &str, spans: &[Span], file_type: FileType) -> Option<Plan> {
    let mut edits = Vec::with_capacity(spans.len());
    let mut out = Vec::with_capacity(spans.len());
    let mut removed = 0;
    for &(a, h) in spans {
        let prev = text[..h].chars().next_back();
        let next = text[h..].chars().next();
        let (Some(p), Some(n)) = (prev, next) else {
            return None;
        };
        if a != h || auto_pair(p, file_type) != Some(n) {
            return None;
        }
        let (s, e) = (h - p.len_utf8(), h + n.len_utf8());
        edits.push(Edit::replace(s, e, ""));
        out.push((s - removed, s - removed));
        removed += e - s;
    }
    Some(Plan { edits, spans: out })
}

/// Apply sorted `edits` to `text` and return patches in application order.
fn apply_edits(text: &mut String, edits: &[Edit]) -> Vec<TextPatch> {
    let (Some(first), Some(last)) = (edits.first(), edits.last()) else {
        return Vec::new();
    };
    if edits.len() <= MAX_SEPARATE_PATCHES {
        return edits
            .iter()
            .rev()
            .map(|e| {
                let deleted = text[e.start..e.end].to_owned();
                text.replace_range(e.start..e.end, &e.new);
                TextPatch::new(e.start, deleted, e.new.clone())
            })
            .collect();
    }
    let (start, end) = (first.start, last.end);
    let mut new = String::with_capacity(end - start);
    let mut pos = start;
    for e in edits {
        new.push_str(&text[pos..e.start]);
        new.push_str(&e.new);
        pos = e.end;
    }
    let patch = TextPatch::new(start, text[start..end].to_owned(), new);
    text.replace_range(start..end, &patch.inserted);
    vec![patch]
}

// ---------------------------------------------------------------------------
// Editor integration
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CodeCommand {
    Indent,
    Outdent,
    ToggleComment,
    MoveUp,
    MoveDown,
    Duplicate,
    Newline,
    CloseBracket(char),
    /// An opening bracket or quote was typed (auto-close).
    OpenPair(char),
    /// Backspace, which deletes an empty auto-closed pair as a whole.
    DeletePair,
    GoToBracket,
    SelectToBracket,
}

impl CodeCommand {
    /// Commands that stand in for a typed key: when they do nothing, the key is typed as usual.
    fn is_typing(self) -> bool {
        matches!(
            self,
            Self::CloseBracket(_) | Self::OpenPair(_) | Self::DeletePair
        )
    }

    /// Command bound to a key press in the focused editor.
    fn from_event(event: &Event) -> Option<Self> {
        if let Event::Text(t) = event {
            return match t.as_str() {
                "}" => Some(Self::CloseBracket('}')),
                "]" => Some(Self::CloseBracket(']')),
                ")" => Some(Self::CloseBracket(')')),
                "(" | "[" | "{" | "\"" | "'" | "`" => t.chars().next().map(Self::OpenPair),
                _ => None,
            };
        }
        let Event::Key {
            key,
            pressed: true,
            modifiers,
            ..
        } = event
        else {
            return None;
        };
        let ctrl = modifiers.ctrl || modifiers.command;
        match (key, ctrl, modifiers.shift, modifiers.alt) {
            (Key::Tab, false, false, false) => Some(Self::Indent),
            (Key::Tab, false, true, false) => Some(Self::Outdent),
            (Key::Enter, false, _, false) => Some(Self::Newline),
            (Key::Slash, true, _, false) => Some(Self::ToggleComment),
            (Key::D, true, true, false) => Some(Self::Duplicate),
            // Ctrl+Shift+\ arrives as `\` or, with Shift applied, `|`.
            (Key::Backslash | Key::Pipe, true, true, false) => Some(Self::GoToBracket),
            (Key::M, true, true, false) => Some(Self::SelectToBracket),
            (Key::Backspace, false, false, false) => Some(Self::DeletePair),
            (Key::ArrowUp, false, false, true) => Some(Self::MoveUp),
            (Key::ArrowDown, false, false, true) => Some(Self::MoveDown),
            _ => None,
        }
    }
}

/// Keyboard handling state that outlives a frame.
#[derive(Debug, Default)]
pub struct CodeInputState {
    /// Events postponed so a command never overtakes text typed before it.
    deferred: Vec<Event>,
    ime_composing: bool,
    pub(super) reveal_caret: bool,
    goto: Option<GotoState>,
}

#[derive(Debug, Default)]
struct GotoState {
    input: String,
    focus_requested: bool,
    had_focus: bool,
}

fn is_editing_event(event: &Event) -> bool {
    matches!(
        event,
        Event::Text(_)
            | Event::Paste(_)
            | Event::Cut
            | Event::Copy
            | Event::Ime(_)
            | Event::Key { pressed: true, .. }
    )
}

impl EditorState {
    /// Selections as `(anchor, head)` bytes, plus the index of the primary one.
    fn live_spans(&self, ctx: &egui::Context, text: &str) -> (Vec<Span>, usize) {
        let byte = |c: usize| char_to_byte(text, c);
        if let Some(rect) = self.rect_selection {
            let rows = resolve_row_spans(text, self.cached_galley_for(text).as_deref());
            let (r0, r1) = rect.row_range();
            if let (Some(a), Some(b)) = (rows.get(r0), rows.get(r1)) {
                return (vec![(a.start_byte, b.end_byte)], 0);
            }
        }
        if let Some(multi) = &self.multi_selection {
            let spans = multi.spans().iter();
            return (
                spans.map(|s| (byte(s.anchor), byte(s.head))).collect(),
                multi.primary_idx(),
            );
        }
        let live = TextEdit::load_state(ctx, self.widget_id()).and_then(|s| s.cursor.char_range());
        let (anchor, head) = match (self.pending_cursor, live) {
            (Some(pending), _) => pending,
            (None, Some(r)) => (r.secondary.index.0, r.primary.index.0),
            (None, None) => self.current_cursor_pair(text),
        };
        (vec![(byte(anchor), byte(head))], 0)
    }

    /// Run a command on the current selection(s). Returns whether `text` changed.
    pub fn run_code_command(
        &mut self,
        ctx: &egui::Context,
        text: &mut String,
        file_type: FileType,
        cmd: CodeCommand,
    ) -> bool {
        self.apply_code_command(ctx, text, file_type, cmd) == Some(true)
    }

    /// Run a command. `None` when it did not apply; otherwise whether `text` changed (stepping
    /// over a closing bracket only moves the caret).
    fn apply_code_command(
        &mut self,
        ctx: &egui::Context,
        text: &mut String,
        file_type: FileType,
        cmd: CodeCommand,
    ) -> Option<bool> {
        match cmd {
            CodeCommand::GoToBracket => {
                self.go_to_bracket(ctx, text);
                return Some(false);
            }
            CodeCommand::SelectToBracket => {
                self.select_to_bracket(ctx, text);
                return Some(false);
            }
            _ => {}
        }
        let (spans, primary) = self.live_spans(ctx, text);
        let style = detect_indent(text, file_type);
        // Tabs are data in CSV / TSV, so indentation must not touch them.
        let indentable = file_type != FileType::Csv;
        let plan = match cmd {
            CodeCommand::Indent if indentable => plan_indent(text, &spans, style),
            CodeCommand::Outdent if indentable => plan_outdent(text, &spans, style),
            CodeCommand::Indent if spans.iter().all(|s| s.0 == s.1) => {
                plan_indent(text, &spans, IndentStyle::Tabs)
            }
            CodeCommand::Indent | CodeCommand::Outdent => None,
            CodeCommand::ToggleComment => plan_toggle_comment(text, &spans, file_type),
            CodeCommand::MoveUp => plan_move(text, &spans, false),
            CodeCommand::MoveDown => plan_move(text, &spans, true),
            CodeCommand::Duplicate => plan_duplicate(text, &spans),
            CodeCommand::Newline => Some(plan_newline(text, &spans, file_type, style)),
            CodeCommand::CloseBracket(c) => {
                let over = if self.auto_close {
                    plan_type_over(text, &spans, c)
                } else {
                    None
                };
                over.or_else(|| {
                    let single_caret = spans.len() == 1 && spans[0].0 == spans[0].1;
                    if single_caret && self.multi_selection.is_none() {
                        plan_close_bracket(text, spans[0].1, c, file_type)
                    } else {
                        None
                    }
                })
            }
            CodeCommand::OpenPair(c) if self.auto_close => {
                plan_open_pair(text, &spans, c, file_type)
            }
            CodeCommand::DeletePair if self.auto_close => {
                plan_delete_pair(text, &spans, file_type)
            }
            CodeCommand::OpenPair(_)
            | CodeCommand::DeletePair
            | CodeCommand::GoToBracket
            | CodeCommand::SelectToBracket => None,
        };
        let plan = plan?;
        let changed = !plan.edits.is_empty();

        let char_span = |text: &str, s: Span| (byte_to_char(text, s.0), byte_to_char(text, s.1));
        let before = char_span(text, spans[primary]);
        let prev_rect = self.rect_selection.take();
        self.rect_drag_active = false;
        let multi = self.multi_selection.is_some() && prev_rect.is_none();
        self.clear_multi_selection();

        let patches = apply_edits(text, &plan.edits);
        let after = char_span(text, plan.spans[primary]);
        let now = ctx.input(|i| i.time);
        self.undo_stack
            .push_patches(patches, before, after, EditKind::Discrete, now);

        let preserved_rect = prev_rect.and_then(|rect| {
            let shifted = match cmd {
                CodeCommand::Indent => {
                    let delta = plan.edits.first().map_or(0, |e| e.new.chars().count());
                    RectSelection::new(
                        GridPos {
                            row: rect.anchor.row,
                            col: rect.anchor.col.saturating_add(delta),
                        },
                        GridPos {
                            row: rect.head.row,
                            col: rect.head.col.saturating_add(delta),
                        },
                    )
                }
                CodeCommand::Outdent => {
                    let delta = plan
                        .edits
                        .iter()
                        .map(|e| e.end.saturating_sub(e.start))
                        .min()
                        .unwrap_or(0);
                    RectSelection::new(
                        GridPos {
                            row: rect.anchor.row,
                            col: rect.anchor.col.saturating_sub(delta),
                        },
                        GridPos {
                            row: rect.head.row,
                            col: rect.head.col.saturating_sub(delta),
                        },
                    )
                }
                CodeCommand::MoveUp if rect.anchor.row > 0 && rect.head.row > 0 => {
                    RectSelection::new(
                        GridPos {
                            row: rect.anchor.row - 1,
                            col: rect.anchor.col,
                        },
                        GridPos {
                            row: rect.head.row - 1,
                            col: rect.head.col,
                        },
                    )
                }
                CodeCommand::MoveDown => RectSelection::new(
                    GridPos {
                        row: rect.anchor.row + 1,
                        col: rect.anchor.col,
                    },
                    GridPos {
                        row: rect.head.row + 1,
                        col: rect.head.col,
                    },
                ),
                CodeCommand::Duplicate => {
                    let (r0, r1) = rect.row_range();
                    let row_span = r1 - r0 + 1;
                    RectSelection::new(
                        GridPos {
                            row: rect.anchor.row + row_span,
                            col: rect.anchor.col,
                        },
                        GridPos {
                            row: rect.head.row + row_span,
                            col: rect.head.col,
                        },
                    )
                }
                _ => return None,
            };
            shifted.is_meaningful().then_some(shifted)
        });

        let (anchor, head) = after;
        self.cursor_char = head;
        self.selection_range = None;
        if let Some(rect) = preserved_rect {
            let rect_head = grid_to_char_index(text, None, rect.head);
            self.rect_selection = Some(rect);
            self.cursor_char = rect_head;
            self.pending_cursor = Some((rect_head, rect_head));
            self.caret_blink_time = now;
        } else {
            if multi {
                let selections = plan
                    .spans
                    .iter()
                    .map(|&s| {
                        let (a, h) = char_span(text, s);
                        SelectionSpan::new(a, h)
                    })
                    .collect();
                let max_chars = text.chars().count();
                let selection = MultiSelection::from_spans(selections, primary, max_chars);
                if selection.is_multi() {
                    self.multi_selection = Some(selection);
                }
            }
            if self.multi_selection.is_some() {
                self.pending_cursor = Some((head, head));
                self.caret_blink_time = now;
            } else {
                self.pending_cursor = Some((anchor, head));
                self.selection_range =
                    (anchor != head).then(|| (anchor.min(head), anchor.max(head)));
            }
        }
        self.popup_open = false;
        self.code_input.reveal_caret = true;
        if cmd != CodeCommand::Newline && !cmd.is_typing() {
            // Not typing: do not let the length change trigger completions.
            self.last_text_len = text.len();
        }
        ctx.request_repaint();
        Some(changed)
    }

    /// Run code commands from this frame's key presses, before `TextEdit` sees them.
    pub(super) fn handle_code_keys(
        &mut self,
        ctx: &egui::Context,
        text: &mut String,
        file_type: FileType,
    ) -> bool {
        if !ctx.memory(|m| m.has_focus(self.widget_id())) {
            self.code_input.deferred.clear();
            self.code_input.ime_composing = false;
            return false;
        }
        let mut events = std::mem::take(&mut self.code_input.deferred);
        ctx.input_mut(|i| events.append(&mut i.events));

        let mut kept = Vec::with_capacity(events.len());
        let mut changed = false;
        let mut typed_first = false;
        let mut defer = false;
        for event in events {
            if defer && is_editing_event(&event) {
                self.code_input.deferred.push(event);
                continue;
            }
            match &event {
                Event::Ime(egui::ImeEvent::Preedit { text, .. }) => {
                    self.code_input.ime_composing = !text.is_empty();
                }
                Event::Ime(egui::ImeEvent::Commit(_)) => self.code_input.ime_composing = false,
                _ => {}
            }
            // While an IME is composing, Enter / Tab / arrows belong to its candidate list.
            let cmd = CodeCommand::from_event(&event)
                .filter(|cmd| !self.code_input.ime_composing && self.accepts(*cmd));
            let Some(cmd) = cmd else {
                typed_first |= is_editing_event(&event);
                kept.push(event);
                continue;
            };
            if typed_first {
                // Text typed earlier this frame has not reached `text` yet, so a typing command
                // would act on stale text: type the key plainly instead.
                if cmd.is_typing() {
                    kept.push(event);
                } else {
                    defer = true;
                    self.code_input.deferred.push(event);
                }
                continue;
            }
            match self.apply_code_command(ctx, text, file_type, cmd) {
                Some(c) => changed |= c,
                None if cmd.is_typing() => {
                    typed_first = true;
                    kept.push(event);
                }
                None => {}
            }
        }
        ctx.input_mut(|i| i.events = kept);
        if defer {
            ctx.request_repaint();
        }
        changed
    }

    fn accepts(&self, cmd: CodeCommand) -> bool {
        match cmd {
            // Typing into a column selection is handled by the column editor.
            CodeCommand::Indent => self.rect_selection.is_none_or(|r| !r.is_zero_width()),
            CodeCommand::Newline => self.rect_selection.is_none(),
            // Typing into a column selection is handled by the column editor; the plans decide
            // the rest (a selection or several carets fall back to plain typing as needed).
            CodeCommand::CloseBracket(_) => self.rect_selection.is_none(),
            CodeCommand::OpenPair(_) | CodeCommand::DeletePair => {
                self.auto_close && self.rect_selection.is_none()
            }
            _ => true,
        }
    }

    // -- Go to Bracket ------------------------------------------------------

    /// Move the caret to the matching bracket (or, from inside a pair, to its closing bracket).
    pub fn go_to_bracket(&mut self, ctx: &egui::Context, text: &str) {
        let caret = crate::model::char_to_byte(text, self.cursor_char);
        let Some(target) = self.highlighter.bracket_jump_target(text, caret) else {
            return;
        };
        let c = crate::model::byte_to_char(text, target);
        self.cursor_char = c;
        self.selection_range = None;
        self.rect_selection = None;
        self.clear_multi_selection();
        self.pending_cursor = Some((c, c));
        self.pending_focus = true;
        self.popup_open = false;
        self.code_input.reveal_caret = true;
        ctx.request_repaint();
    }

    /// Select the contents of the pair around the selection; repeat to take in the brackets and
    /// then the next pair out. Indentation languages also step through indentation blocks.
    pub fn select_to_bracket(&mut self, ctx: &egui::Context, text: &str) {
        let (spans, primary) = self.live_spans(ctx, text);
        let Some(&(a, h)) = spans.get(primary) else {
            return;
        };
        let Some((s, e)) = self
            .highlighter
            .bracket_select_target(text, a.min(h), a.max(h))
        else {
            return;
        };
        let (s, e) = (
            crate::model::byte_to_char(text, s),
            crate::model::byte_to_char(text, e),
        );
        self.cursor_char = e;
        self.selection_range = (s != e).then_some((s, e));
        self.rect_selection = None;
        self.clear_multi_selection();
        self.pending_cursor = Some((s, e));
        self.pending_focus = true;
        self.popup_open = false;
        self.code_input.reveal_caret = true;
        ctx.request_repaint();
    }

    // -- Go to Line ---------------------------------------------------------

    pub fn open_goto_line(&mut self) {
        self.code_input.goto = Some(GotoState::default());
        self.pending_focus = false;
        self.context_menu_open = false;
        self.popup_open = false;
    }

    pub fn is_goto_line_open(&self) -> bool {
        self.code_input.goto.is_some()
    }

    pub fn close_goto_line(&mut self) {
        if self.code_input.goto.take().is_some() {
            self.pending_focus = true;
        }
    }

    pub(super) fn show_goto_line(
        &mut self,
        ui: &egui::Ui,
        text: &str,
        palette: &ThemePalette,
        i18n: &I18n,
    ) {
        let Some(mut goto) = self.code_input.goto.take() else {
            return;
        };
        let ctx = ui.ctx().clone();
        let field_id = Id::unique("mymd_goto_line");
        let pane = ui.available_rect_before_wrap();
        let total = text.split('\n').count();
        let submitted = ctx.memory(|m| m.has_focus(field_id))
            && ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Enter));

        let mut has_focus = false;
        Area::new(Id::unique("mymd_goto_line_area"))
            .order(Order::Middle)
            .pivot(egui::Align2::CENTER_TOP)
            .fixed_pos(pos2(pane.center().x, pane.top() + 6.0))
            .constrain_to(pane)
            .fade_in(false)
            .show(&ctx, |ui| {
                Frame::popup(ui.style())
                    .fill(palette.ui.bg_elevated.to_color32())
                    .inner_margin(Margin::same(8))
                    .show(ui, |ui| {
                        ui.set_max_width(260.0);
                        let hint = i18n.tf("goto.hint", &[("total", &total.to_string())]);
                        let valid = goto.input.trim().is_empty()
                            || parse_line_col(&goto.input).is_some();
                        let mut edit = TextEdit::singleline(&mut goto.input)
                            .id(field_id)
                            .desired_width(240.0);
                        if !valid {
                            edit = edit.text_color(ui.visuals().error_fg_color);
                        }
                        let resp = ui.add(edit);
                        let ui_dir = i18n.direction();
                        let hint_font = egui::TextStyle::Small.resolve(ui.style());
                        let hint_color = ui.visuals().text_color();
                        ui.with_layout(
                            egui::Layout::top_down(crate::bidi::start_align(ui_dir.is_rtl())),
                            |ui| {
                                ui.label(crate::toolbar::ui_widget_text(
                                    &hint,
                                    hint_font,
                                    hint_color,
                                    ui_dir,
                                ));
                            },
                        );
                        // Widgets in an Area's first (sizing) pass cannot hold focus yet.
                        if !ui.is_sizing_pass() && !goto.focus_requested {
                            goto.focus_requested = true;
                            resp.request_focus();
                        }
                        has_focus = resp.has_focus();
                    });
            });
        goto.had_focus |= has_focus;
        ctx.request_repaint();

        if submitted && let Some((line, col)) = parse_line_col(&goto.input) {
            let byte = line_col_to_byte(text, line, col);
            self.jump_to_byte(text, byte);
            return;
        }
        // Clicking elsewhere dismisses it.
        if goto.had_focus && !has_focus {
            return;
        }
        self.code_input.goto = Some(goto);
    }
}

/// Parse `line` or `line:column` (1-based).
fn parse_line_col(input: &str) -> Option<(usize, usize)> {
    let (line, col) = match input.trim().split_once(':') {
        Some((l, c)) if c.trim().is_empty() => (l, "1"),
        Some((l, c)) => (l, c),
        None => (input, "1"),
    };
    let line = line.trim().parse::<usize>().ok().filter(|n| *n > 0)?;
    let col = col.trim().parse::<usize>().ok().filter(|n| *n > 0)?;
    Some((line, col))
}

/// Byte offset of a 1-based line and column, clamped to the document and the line.
fn line_col_to_byte(text: &str, line: usize, col: usize) -> usize {
    let mut start = 0;
    for _ in 1..line {
        match text[start..].find('\n') {
            Some(i) => start += i + 1,
            None => break,
        }
    }
    let end = line_end(text, start);
    start + char_to_byte(&text[start..end], col - 1)
}

/// "Lines" submenu and Go to Line, shared by the Edit and context menus.
pub fn render_line_menu(
    ui: &mut egui::Ui,
    file_type: FileType,
    auto_close: bool,
    i18n: &I18n,
) -> Option<EditAction> {
    let ui_dir = i18n.direction();
    let mut chosen = None;
    ui.menu_button(
        crate::toolbar::ui_menu_text(ui, i18n.t("edit_menu.lines"), ui_dir),
        |ui| {
            ui.set_min_width(215.0);
            for (key, shortcut, action, enabled) in [
                (
                    "edit_menu.toggle_comment",
                    "Ctrl+/",
                    EditAction::ToggleComment,
                    supports_comments(file_type),
                ),
                (
                    "edit_menu.indent",
                    "Tab",
                    EditAction::Indent,
                    file_type != FileType::Csv,
                ),
                (
                    "edit_menu.outdent",
                    "Shift+Tab",
                    EditAction::Outdent,
                    file_type != FileType::Csv,
                ),
                (
                    "edit_menu.move_line_up",
                    "Alt+↑",
                    EditAction::MoveLineUp,
                    true,
                ),
                (
                    "edit_menu.move_line_down",
                    "Alt+↓",
                    EditAction::MoveLineDown,
                    true,
                ),
                (
                    "edit_menu.duplicate_line",
                    "Ctrl+Shift+D",
                    EditAction::DuplicateLine,
                    true,
                ),
            ] {
                let button = egui::Button::new(crate::toolbar::ui_menu_text(
                    ui,
                    i18n.t(key),
                    ui_dir,
                ))
                .shortcut_text(shortcut);
                if ui.add_enabled(enabled, button).clicked() {
                    chosen = Some(action);
                    ui.close();
                }
            }
        },
    );
    let goto = egui::Button::new(crate::toolbar::ui_menu_text(
        ui,
        i18n.t("edit_menu.go_to_line"),
        ui_dir,
    ))
    .shortcut_text("Ctrl+G");
    if ui.add(goto).clicked() {
        chosen = Some(EditAction::GoToLine);
        ui.close();
    }
    let bracket = egui::Button::new(crate::toolbar::ui_menu_text(
        ui,
        i18n.t("edit_menu.go_to_bracket"),
        ui_dir,
    ))
    .shortcut_text("Ctrl+Shift+\\");
    if ui
        .add_enabled(supports_brackets(file_type), bracket)
        .clicked()
    {
        chosen = Some(EditAction::GoToBracket);
        ui.close();
    }
    let select = egui::Button::new(crate::toolbar::ui_menu_text(
        ui,
        i18n.t("edit_menu.select_to_bracket"),
        ui_dir,
    ))
    .shortcut_text("Ctrl+Shift+M");
    if ui
        .add_enabled(supports_brackets(file_type), select)
        .clicked()
    {
        chosen = Some(EditAction::SelectToBracket);
        ui.close();
    }
    let mut on = auto_close;
    if ui
        .checkbox(
            &mut on,
            crate::toolbar::ui_menu_text(ui, i18n.t("edit_menu.auto_close_brackets"), ui_dir),
        )
        .clicked()
    {
        chosen = Some(EditAction::ToggleAutoClose);
        ui.close();
    }
    chosen
}

/// Scroll just enough to show the caret after a command moved it.
pub(super) fn reveal_caret(
    ui: &egui::Ui,
    te_output: &egui::text_edit::TextEditOutput,
    caret_char: usize,
) {
    let caret = te_output
        .galley
        .pos_from_cursor(CCursor::new(caret_char))
        .translate(te_output.galley_pos.to_vec2());
    ui.scroll_to_rect_animation(caret, None, egui::style::ScrollAnimation::none());
}

#[cfg(test)]
mod tests {
    use super::super::highlighter::test_helpers::dummy_palette;
    use super::*;
    use crate::editor::rect_select::{GridPos, RectSelection};
    use crate::model::{CsvDelimiter, ZoomState};
    use egui::{ImeEvent, Rect, vec2};

    const RUST: FileType = FileType::Code(CodeLang::Rust);
    const PY: FileType = FileType::Code(CodeLang::Python);
    const YAML: FileType = FileType::Code(CodeLang::Yaml);
    const HTML: FileType = FileType::Code(CodeLang::Html);

    struct Harness {
        ctx: egui::Context,
        ed: EditorState,
        text: String,
        ft: FileType,
    }

    impl Harness {
        /// `|` marks the caret; a pair of `^` marks a selection (anchor, head).
        fn new(marked: &str, ft: FileType) -> Self {
            let (text, sel) = unmark(marked);
            let mut h = Self {
                ctx: egui::Context::default(),
                ed: EditorState::new(),
                text,
                ft,
            };
            h.ed.pending_focus = true;
            h.ed.pending_cursor = Some(sel);
            for _ in 0..3 {
                h.frame(vec![]);
            }
            h
        }

        fn frame(&mut self, events: Vec<Event>) -> bool {
            let (palette, i18n) = (dummy_palette(), I18n::default());
            let mut changed = false;
            let mut out = self.ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(700.0, 400.0))),
                    events,
                    ..Default::default()
                },
                |ui| {
                    changed |= self
                        .ed
                        .show_for_file_type(
                            ui,
                            &mut self.text,
                            self.ft,
                            CsvDelimiter::Auto,
                            true,
                            None,
                            &[],
                            &palette,
                            ZoomState::default(),
                            true,
                            &i18n,
                        )
                        .changed;
                },
            );
            out.textures_delta.clear();
            changed
        }

        fn press(&mut self, key: Key, m: Modifiers) -> &mut Self {
            self.frame(vec![key_event(key, m)]);
            self.frame(vec![]);
            self
        }

        fn marked(&self) -> String {
            let r = TextEdit::load_state(&self.ctx, EditorState::editor_id())
                .unwrap()
                .cursor
                .char_range()
                .unwrap();
            let (a, h) = (r.secondary.index.0, r.primary.index.0);
            let mut out = String::new();
            for (i, c) in self.text.chars().chain(['\0']).enumerate() {
                if a == h {
                    if i == a {
                        out.push('|');
                    }
                } else if i == a || i == h {
                    out.push('^');
                }
                if c != '\0' {
                    out.push(c);
                }
            }
            out
        }
    }

    fn unmark(marked: &str) -> (String, (usize, usize)) {
        let mut text = String::new();
        let mut marks = Vec::new();
        for c in marked.chars() {
            if c == '|' || c == '^' {
                marks.push(text.chars().count());
            } else {
                text.push(c);
            }
        }
        (text, (marks[0], *marks.last().unwrap()))
    }

    fn key_event(key: Key, modifiers: Modifiers) -> Event {
        Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers,
        }
    }

    const CTRL: Modifiers = Modifiers {
        alt: false,
        ctrl: true,
        shift: false,
        mac_cmd: false,
        command: true,
    };
    const CTRL_SHIFT: Modifiers = Modifiers {
        shift: true,
        ..CTRL
    };

    fn check(ft: FileType, before: &str, key: Key, m: Modifiers, after: &str) {
        let mut h = Harness::new(before, ft);
        let original = h.text.clone();
        h.press(key, m);
        assert_eq!(h.marked(), after, "{before:?}");
        if h.text != original {
            // Every command is exactly one undo step, and redo restores it.
            let (ctx, changed) = (h.ctx.clone(), h.text.clone());
            assert!(h.ed.undo(&ctx, &mut h.text));
            assert_eq!(h.text, original);
            assert!(!h.ed.can_undo(&ctx, &h.text));
            assert!(h.ed.redo(&ctx, &mut h.text));
            assert_eq!(h.text, changed);
        }
    }

    #[test]
    fn detects_tabs_spaces_and_language_defaults() {
        use IndentStyle::{Spaces, Tabs};
        for (text, ft, want) in [
            ("a\n\tb\n\t\tc\n", RUST, Tabs),
            ("a\n    b\n        c\n    d\n", RUST, Spaces(4)),
            ("a\n  b\n    c\n", RUST, Spaces(2)),
            ("a\n   b\n      c\n", RUST, Spaces(3)),
            ("", PY, Spaces(4)),
            ("", YAML, Spaces(2)),
            ("", FileType::Code(CodeLang::Go), Tabs),
            ("", FileType::PlainText, Tabs),
            ("a:\n\tb: 1\n", YAML, Spaces(2)),
            // Comment continuations and a one-off alignment do not count.
            ("/**\n * x\n * y\n */\nfn a() {\n    b(\n        c)\n}\n", RUST, Spaces(4)),
            ("a\n\tb\n\tc\n    d\n", RUST, Tabs),
            ("a\n    b\n    c\n\td\n", RUST, Spaces(4)),
        ] {
            assert_eq!(detect_indent(text, ft), want, "{text:?}");
        }
    }

    #[test]
    fn tab_indents_selection_and_never_deletes_it() {
        let n = Modifiers::NONE;
        check(RUST, "^a\n\n  b^\nc", Key::Tab, n, "^  a\n\n    b^\nc");
        check(RUST, "a ^sel^ b", Key::Tab, n, "    a ^sel^ b");
        check(RUST, "a\n^b\n^c", Key::Tab, n, "a\n^    b\n^c");
        check(RUST, "a\n\t|b", Key::Tab, n, "a\n\t\t|b");
        check(PY, "|x", Key::Tab, n, "    |x");
        check(PY, "ab|", Key::Tab, n, "ab  |");
        check(YAML, "日|", Key::Tab, n, "日 |");
    }

    #[test]
    fn shift_tab_outdents_to_the_previous_stop() {
        let s = Modifiers::SHIFT;
        check(RUST, "a\n    b\n        |c", Key::Tab, s, "a\n    b\n    |c");
        check(RUST, "^    a\n\tb\n  c\nd^", Key::Tab, s, "^a\nb\nc\nd^");
        check(PY, "      |x", Key::Tab, s, "|x");
        check(PY, "|x", Key::Tab, s, "|x");
        check(PY, "  |  x", Key::Tab, s, "|x");
    }

    #[test]
    fn csv_tabs_are_data() {
        let n = Modifiers::NONE;
        check(FileType::Csv, "a|b", Key::Tab, n, "a\t|b");
        check(FileType::Csv, "^a\tb^", Key::Tab, n, "^a\tb^");
        check(FileType::Csv, "\ta|", Key::Tab, Modifiers::SHIFT, "\ta|");
    }

    #[test]
    fn enter_keeps_indent_and_opens_blocks() {
        let n = Modifiers::NONE;
        for (ft, before, after) in [
            (RUST, "    let x;|", "    let x;\n    |"),
            (RUST, "fn a() {|", "fn a() {\n    |"),
            (RUST, "fn a() {|}", "fn a() {\n    |\n}"),
            (RUST, "    f(|)", "    f(\n        |\n    )"),
            (RUST, "x { // why|", "x { // why\n    |"),
            (RUST, "// note {|", "// note {\n|"),
            (RUST, "    |", "\n    |"),
            (RUST, "  ab|cd", "  ab\n  |cd"),
            (RUST, "  a^bc^d", "  a\n  |d"),
            (RUST, "  |  x", "  \n  |  x"),
            (PY, "if x:|", "if x:\n    |"),
            (PY, "if x:  # why|", "if x:  # why\n    |"),
            (PY, "# note:|", "# note:\n|"),
            (PY, "s = '#' + {|}", "s = '#' + {\n    |\n}"),
            (YAML, "a:\n  b:|", "a:\n  b:\n    |"),
            (FileType::Json, "{|}", "{\n  |\n}"),
            (FileType::Markdown, "- a\n  - b|", "- a\n  - b\n  |"),
            (FileType::Markdown, "text (|", "text (\n|"),
            (FileType::Code(CodeLang::Go), "f {|}", "f {\n\t|\n}"),
        ] {
            check(ft, before, Key::Enter, n, after);
        }
        check(FileType::Csv, "\ta|", Key::Enter, n, "\ta\n|");
    }

    #[test]
    fn closing_bracket_aligns_with_its_opener() {
        for (before, close, after) in [
            ("    if x {\n        a();\n        |", "}", "    if x {\n        a();\n    }|"),
            ("f {\n    g { }\n    |", "}", "f {\n    g { }\n}|"),
            ("let v = [\n    |", "]", "let v = [\n]|"),
            ("a |", "}", "a }|"),
            ("    |", "}", "    }|"),
        ] {
            let mut h = Harness::new(before, RUST);
            h.frame(vec![Event::Text(close.into())]);
            h.frame(vec![]);
            assert_eq!(h.marked(), after, "{before:?}");
        }
    }

    #[test]
    fn auto_close_pairs_brackets_and_quotes() {
        const MD: FileType = FileType::Markdown;
        for (ft, before, typed, after) in [
            (RUST, "f|", "(", "f(|)"),
            (RUST, "f| }", "[", "f[|] }"),
            (RUST, "|x", "(", "(|x"),
            (RUST, "f(|)", ")", "f()|"),
            (RUST, "f(g(|)", ")", "f(g()|)"),
            (RUST, "let s = |;", "\"", "let s = \"|\";"),
            (RUST, "let s = \"ab|\";", "\"", "let s = \"ab\"|;"),
            (RUST, "x: &|", "'", "x: &'|"),
            (PY, "don|", "'", "don'|"),
            (PY, "x = |", "'", "x = '|'"),
            (PY, "x = \"\"|", "\"", "x = \"\"\"|"),
            (PY, "^abc^", "\"", "\"^abc^\""),
            (PY, "f^abc^", "(", "f(^abc^)"),
            (MD, "a|", "(", "a(|"),
        ] {
            let mut h = Harness::new(before, ft);
            h.frame(vec![Event::Text(typed.into())]);
            h.frame(vec![]);
            assert_eq!(h.marked(), after, "{before:?} + {typed:?}");
        }
    }

    #[test]
    fn auto_close_can_be_turned_off() {
        let mut h = Harness::new("f|", RUST);
        h.ed.auto_close = false;
        h.frame(vec![Event::Text("(".into())]);
        h.frame(vec![]);
        assert_eq!(h.marked(), "f(|");
        h.frame(vec![Event::Text(")".into())]);
        h.frame(vec![]);
        assert_eq!(h.marked(), "f()|");
    }

    #[test]
    fn backspace_deletes_an_empty_pair() {
        for (before, after) in [("f(|)", "f|"), ("s = \"|\"", "s = |"), ("f(|x)", "f|x)")] {
            let mut h = Harness::new(before, RUST);
            h.press(Key::Backspace, Modifiers::NONE);
            assert_eq!(h.marked(), after, "{before:?}");
        }
    }

    #[test]
    fn typing_a_pair_undoes_in_one_step() {
        let mut h = Harness::new("f|", RUST);
        h.frame(vec![Event::Text("(".into())]);
        h.frame(vec![]);
        assert_eq!(h.text, "f()");
        h.press(Key::Z, Modifiers::COMMAND);
        assert_eq!(h.text, "f");
    }

    #[test]
    fn select_to_bracket_expands_outward() {
        let shift_ctrl = Modifiers::COMMAND | Modifiers::SHIFT;
        let mut h = Harness::new("g{ f(a, b|c) }", RUST);
        for expected in ["g{ f(^a, bc^) }", "g{ f^(a, bc)^ }", "g{^ f(a, bc) ^}", "g^{ f(a, bc) }^"] {
            h.press(Key::M, shift_ctrl);
            assert_eq!(h.marked(), expected);
        }
        let mut h = Harness::new("def f():\n    a = 1\n    b|\nx", PY);
        for expected in [
            "def f():\n    ^a = 1\n    b^\nx",
            "^def f():\n    a = 1\n    b^\nx",
        ] {
            h.press(Key::M, shift_ctrl);
            assert_eq!(h.marked(), expected);
        }
    }

    #[test]
    fn toggles_comments_per_language() {
        for (ft, before, after) in [
            (RUST, "    let x|;", "    // let x|;"),
            (RUST, "    // let x|;", "    let x|;"),
            (RUST, "//x|", "x|"),
            (RUST, "/// doc|", "// /// doc|"),
            (RUST, "^a\n\n    b\n^c", "^// a\n\n//     b\n^c"),
            (RUST, "^// a\n\n//     b\n^c", "^a\n\n    b\n^c"),
            (RUST, "^// a\nb^", "^// // a\n// b^"),
            (RUST, "|", "// |"),
            (PY, "  x|", "  # x|"),
            (PY, "#!/bin/x|", "# #!/bin/x|"),
            (FileType::Code(CodeLang::Sql), "x|", "-- x|"),
            (FileType::Code(CodeLang::Batch), "echo a|", "REM echo a|"),
            (FileType::Code(CodeLang::Batch), "rem echo a|", "echo a|"),
            (FileType::Code(CodeLang::Batch), ":: a|", "a|"),
            (FileType::Code(CodeLang::Batch), "remove|", "REM remove|"),
            (FileType::Code(CodeLang::Ini), "a=1|", "; a=1|"),
            (FileType::Code(CodeLang::Ini), "# c\na=1|", "# c\n# a=1|"),
            (HTML, "  <p>a</p>|", "  <!-- <p>a</p>| -->"),
            (HTML, "  <!-- <p>a|</p> -->", "  <p>a|</p>"),
            (HTML, "<p><!-- x --></p>|", "<p><!-- x --></p>|"),
            (FileType::Code(CodeLang::Css), "a: b;|", "/* a: b;| */"),
            (FileType::Mermaid, "A-->B|", "%% A-->B|"),
            (FileType::Json, "1|", "1|"),
            (FileType::PlainText, "a|", "a|"),
        ] {
            check(ft, before, Key::Slash, CTRL, after);
        }
    }

    #[test]
    fn moves_lines_and_keeps_the_selection() {
        let (up, down, alt) = (Key::ArrowUp, Key::ArrowDown, Modifiers::ALT);
        check(RUST, "a\nb|b\nc", up, alt, "b|b\na\nc");
        check(RUST, "a\nb|b\nc", down, alt, "a\nc\nb|b");
        check(RUST, "a|\nb", up, alt, "a|\nb");
        check(RUST, "a\nb|", down, alt, "a\nb|");
        check(RUST, "a\n^b\nc\n^d", up, alt, "^b\nc\n^a\nd");
        check(RUST, "a\n^b\nc\n^d", down, alt, "a\nd\n^b\nc^");
        check(RUST, "日\n本|\n", up, alt, "本|\n日\n");
        check(RUST, "a|\n", down, alt, "\na|");
    }

    #[test]
    fn duplicates_lines_below() {
        check(RUST, "a|b\nc", Key::D, CTRL_SHIFT, "ab\na|b\nc");
        check(RUST, "^a\nb\n^c", Key::D, CTRL_SHIFT, "a\nb\n^a\nb\n^c");
        check(RUST, "^a\nb^", Key::D, CTRL_SHIFT, "a\nb\n^a\nb^");
    }

    #[test]
    fn commands_apply_to_every_cursor() {
        let run = |text: &str, carets: &[usize], key, m| {
            let mut h = Harness::new(&format!("|{text}"), RUST);
            let spans = carets.iter().map(|&c| SelectionSpan::caret(c)).collect();
            h.ed.multi_selection = Some(MultiSelection::from_spans(spans, 0, text.len()));
            h.press(key, m);
            let heads: Vec<usize> = h
                .ed
                .multi_selection
                .as_ref()
                .map(|s| s.spans().iter().map(|s| s.head).collect())
                .unwrap_or_default();
            let out = h.text.clone();
            let ctx = h.ctx.clone();
            assert!(h.ed.undo(&ctx, &mut h.text));
            assert_eq!(h.text, text);
            (out, heads)
        };
        let (alt, n) = (Modifiers::ALT, Modifiers::NONE);
        assert_eq!(
            run("a\nb\nc\nd", &[2, 6], Key::ArrowUp, alt),
            ("b\na\nd\nc".into(), vec![0, 4])
        );
        assert_eq!(
            run("a\nb\nc", &[0, 4], Key::D, CTRL_SHIFT),
            ("a\na\nb\nc\nc".into(), vec![2, 8])
        );
        assert_eq!(
            run("a\n\nb", &[1, 4], Key::Slash, CTRL),
            ("// a\n\n// b".into(), vec![4, 10])
        );
        assert_eq!(
            run("  a\n  b", &[3, 7], Key::Enter, n),
            ("  a\n  \n  b\n  ".into(), vec![6, 13])
        );
        assert_eq!(
            run("a\nb", &[0, 2], Key::Tab, n),
            ("    a\n    b".into(), vec![4, 10])
        );
    }

    #[test]
    fn column_selection_indents_its_lines() {
        let mut h = Harness::new("|abc\ndef\nghi", RUST);
        let at = |row, col| GridPos { row, col };
        h.ed.rect_selection = Some(RectSelection::new(at(0, 1), at(1, 2)));
        h.press(Key::Tab, Modifiers::NONE);
        assert_eq!(h.text, "    abc\n    def\nghi");
        // A zero-width column types the indent unit instead.
        let mut h = Harness::new("|abc\ndef", PY);
        h.ed.rect_selection = Some(RectSelection::new(at(0, 0), at(1, 0)));
        h.press(Key::Tab, Modifiers::NONE);
        assert_eq!(h.text, "    abc\n    def");
    }

    #[test]
    fn keys_in_one_frame_keep_their_order() {
        let n = Modifiers::NONE;
        let mut h = Harness::new("|", RUST);
        h.frame(vec![
            Event::Text("a {".into()),
            key_event(Key::Enter, n),
            Event::Text("b".into()),
            key_event(Key::Enter, n),
            Event::Text("c".into()),
        ]);
        for _ in 0..4 {
            h.frame(vec![]);
        }
        assert_eq!(h.marked(), "a {\n    b\n    c|");
    }

    #[test]
    fn ime_composition_keeps_enter_and_tab() {
        let mut h = Harness::new("^ab^\ncd", RUST);
        h.ed.code_input.ime_composing = true;
        let ctx = h.ctx.clone();
        for key in [Key::Enter, Key::Tab, Key::ArrowUp] {
            ctx.input_mut(|i| i.events = vec![key_event(key, Modifiers::NONE)]);
            assert!(!h.ed.handle_code_keys(&ctx, &mut h.text, RUST));
            assert_eq!(ctx.input(|i| i.events.len()), 1, "left for the IME");
        }
        ctx.input_mut(|i| {
            i.events = vec![
                Event::Ime(ImeEvent::Commit("日".into())),
                key_event(Key::Enter, Modifiers::NONE),
            ]
        });
        assert!(!h.ed.handle_code_keys(&ctx, &mut h.text, RUST));
        assert_eq!(h.ed.code_input.deferred.len(), 1, "Enter runs after commit");
    }

    #[test]
    fn large_selections_undo_as_one_patch() {
        let text = "x\n".repeat(20_000);
        let mut h = Harness::new(&format!("^{text}^"), RUST);
        h.press(Key::Tab, Modifiers::NONE);
        assert_eq!(h.text, "    x\n".repeat(20_000));
        let ctx = h.ctx.clone();
        assert!(h.ed.undo(&ctx, &mut h.text));
        assert_eq!(h.text, text);
    }

    #[test]
    fn enter_at_the_bottom_scrolls_the_caret_into_view() {
        let mut h = Harness::new(&format!("|{}", "x\n".repeat(10)), RUST);
        let end = h.text.chars().count();
        h.ed.pending_cursor = Some((end, end));
        h.frame(vec![]);
        for _ in 0..60 {
            h.press(Key::Enter, Modifiers::NONE);
        }
        assert!(h.ed.last_scroll_y > 100.0, "{}", h.ed.last_scroll_y);
    }

    #[test]
    fn goto_line_parses_clamps_and_jumps() {
        assert_eq!(parse_line_col("12"), Some((12, 1)));
        assert_eq!(parse_line_col(" 12 : 5 "), Some((12, 5)));
        assert_eq!(parse_line_col("3:"), Some((3, 1)));
        for bad in ["", "0", "a", "1:0", "-1", "1:x"] {
            assert_eq!(parse_line_col(bad), None, "{bad}");
        }
        let t = "ab\n日本\nc";
        assert_eq!(line_col_to_byte(t, 2, 2), 6);
        assert_eq!(line_col_to_byte(t, 2, 99), 9);
        assert_eq!(line_col_to_byte(t, 99, 1), 10);

        let mut h = Harness::new("|a\nb\ncdef\n", RUST);
        h.ed.open_goto_line();
        for _ in 0..3 {
            h.frame(vec![]);
        }
        h.frame(vec![Event::Text("3:3".into())]);
        h.press(Key::Enter, Modifiers::NONE);
        h.frame(vec![]);
        assert!(!h.ed.is_goto_line_open());
        assert_eq!(h.marked(), "a\nb\ncd|ef\n");
        assert!(h.ctx.memory(|m| m.has_focus(EditorState::editor_id())));
    }
}
