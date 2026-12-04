use egui::epaint::text::VariationCoords;
use egui::text::{ByteIndex, LayoutJob, LayoutSection, TextFormat};
use egui::{Color32, FontFamily, FontId, Stroke};

use crate::model::{CsvDelimiter, FileType, ThemePalette, ZoomState};
use crate::editor::brackets::{BracketHighlight, BracketLines, LineBracket, is_bracket};
use crate::preview::code_lexer::{CodeState, CodeTokenKind, LangKind, scan_code_line};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FenceKind {
    Generic,
    Mermaid,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct FenceState {
    ch: char,
    len: usize,
    kind: FenceKind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct CsvLineState {
    in_quotes: bool,
    col_idx: usize,
    at_field_start: bool,
    is_header: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct JsonLineState {
    in_string: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LineState {
    None,
    Markdown { fence: Option<FenceState> },
    Mermaid,
    Xml(XmlState),
    Csv(CsvLineState),
    Json(JsonLineState),
    Code(CodeState),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct RelativeSpan {
    /// Byte offset relative to the start of this line.
    start: u32,
    /// Byte offset relative to the start of this line (exclusive).
    end: u32,
    /// Index into `StyleTable::formats`.
    format_idx: u16,
}

#[derive(Debug, Clone)]
struct CachedLine {
    /// Byte length of this line including its trailing `\r\n` or `\n` (if any).
    byte_len: usize,
    /// Lexer state entering this line.
    state_in: LineState,
    /// Lexer state exiting this line.
    state_out: LineState,
    /// For JSON: first non-ASCII-whitespace byte on this line, if any.
    first_non_ws: Option<u8>,
    /// For JSON: whether a closed string on this line peeked past EOL for `:`.
    depends_on_next_non_ws: bool,
    /// Highlighted spans with byte offsets relative to this line's start.
    spans: Vec<RelativeSpan>,
    /// `()[]{}` that are code (not inside strings or comments), for bracket matching.
    brackets: Vec<LineBracket>,
}

#[derive(Debug, Clone, Default)]
struct StyleTable {
    formats: Vec<TextFormat>,
}

impl StyleTable {
    fn intern(&mut self, fmt: TextFormat) -> u16 {
        if let Some(idx) = self.formats.iter().position(|f| *f == fmt) {
            return idx as u16;
        }
        let idx = self.formats.len();
        self.formats.push(fmt);
        idx as u16
    }

    fn get(&self, idx: u16) -> &TextFormat {
        &self.formats[idx as usize]
    }

    fn clear(&mut self) {
        self.formats.clear();
    }
}

struct LineSpanEmitter<'a> {
    table: &'a mut StyleTable,
    spans: &'a mut Vec<RelativeSpan>,
    cursor: usize,
}

impl<'a> LineSpanEmitter<'a> {
    fn new(table: &'a mut StyleTable, spans: &'a mut Vec<RelativeSpan>) -> Self {
        Self {
            table,
            spans,
            cursor: 0,
        }
    }

    fn push_id(&mut self, len: usize, format_idx: u16) {
        if len == 0 {
            return;
        }
        let start = self.cursor as u32;
        let end = (self.cursor + len) as u32;
        self.cursor += len;
        if let Some(last) = self.spans.last_mut()
            && last.format_idx == format_idx
            && last.end == start
        {
            last.end = end;
            return;
        }
        self.spans.push(RelativeSpan {
            start,
            end,
            format_idx,
        });
    }
}

#[derive(Debug, Clone, Copy)]
struct MermaidStyleIds {
    base: u16,
    comment: u16,
    directive: u16,
    header: u16,
    keyword: u16,
    direction: u16,
    arrow: u16,
    string: u16,
    number: u16,
    bracket: u16,
}

#[derive(Debug, Clone, Copy)]
struct MarkdownStyleIds {
    base: u16,
    punct: u16,
    code_fence: u16,
    code_block: u16,
    blockquote: u16,
    list_marker: u16,
    heading_hash: [u16; 4],
    heading_text: [u16; 4],
    mermaid_fenced: MermaidStyleIds,
}

#[derive(Debug, Clone, Copy)]
struct JsonStyleIds {
    base: u16,
    punct: u16,
    key: u16,
    str_val: u16,
    escape: u16,
    num: u16,
    bool_val: u16,
    null_val: u16,
    error: u16,
}

#[derive(Debug, Clone, Copy)]
struct XmlStyleIds {
    base: u16,
    punct: u16,
    comment: u16,
    code_fence: u16,
    pi: u16,
    tag_name: u16,
    attr_name: u16,
    attr_val: u16,
}

#[derive(Debug, Clone, Copy)]
struct CsvStyleIds {
    base: u16,
    punct: u16,
    body_cols: [u16; 6],
    header_cols: [u16; 6],
}

#[derive(Debug, Clone, Copy)]
struct CodeStyleIds {
    lang: LangKind,
    base: u16,
    keyword: u16,
    ty: u16,
    string: u16,
    number: u16,
    comment: u16,
    func: u16,
    punct: u16,
}

impl CodeStyleIds {
    fn get(&self, kind: CodeTokenKind) -> u16 {
        match kind {
            CodeTokenKind::Plain => self.base,
            CodeTokenKind::Keyword => self.keyword,
            CodeTokenKind::Type => self.ty,
            CodeTokenKind::String => self.string,
            CodeTokenKind::Number => self.number,
            CodeTokenKind::Comment => self.comment,
            CodeTokenKind::Func => self.func,
            CodeTokenKind::Punct => self.punct,
        }
    }
}

#[derive(Debug, Clone, Copy)]
enum LangStyleIds {
    PlainText { base: u16 },
    Markdown(MarkdownStyleIds),
    Mermaid(MermaidStyleIds),
    Json(JsonStyleIds),
    Xml(XmlStyleIds),
    Csv(CsvStyleIds),
    Code(CodeStyleIds),
}

impl Default for LangStyleIds {
    fn default() -> Self {
        Self::PlainText { base: 0 }
    }
}

/// Statistics from the most recent `IncrementalHighlighter::build_layout_job` call.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct HighlightStats {
    pub total_lines: usize,
    pub relexed_lines: usize,
    pub was_incremental: bool,
}

/// Per-line incremental diff syntax highlighter for Markdown, JSON, XML, CSV, source code, and PlainText.
///
/// Retains per-line tokenized spans and cross-line lexer states (`FenceState`, `XmlState`,
/// `CsvLineState`, `JsonLineState`, `CodeState`). When text changes, computes the minimal changed line
/// range via byte prefix/suffix diffing, re-lexes only the affected lines, and propagates
/// cross-line lexer state forward until convergence.
#[derive(Debug, Clone)]
pub struct IncrementalHighlighter {
    text: String,
    file_type: FileType,
    csv_delimiter: CsvDelimiter,
    resolved_csv_delim: u8,
    csv_has_header: bool,
    theme_id: String,
    zoom_percent: u32,
    font_family: FontFamily,
    styles: StyleTable,
    lang_ids: LangStyleIds,
    lines: Vec<CachedLine>,
    total_spans: usize,
    last_stats: HighlightStats,
    initialized: bool,
}

impl Default for IncrementalHighlighter {
    fn default() -> Self {
        Self {
            text: String::new(),
            file_type: FileType::default(),
            csv_delimiter: CsvDelimiter::default(),
            resolved_csv_delim: b',',
            csv_has_header: false,
            theme_id: String::new(),
            zoom_percent: 0,
            font_family: FontFamily::Monospace,
            styles: StyleTable::default(),
            lang_ids: LangStyleIds::default(),
            lines: Vec::new(),
            total_spans: 0,
            last_stats: HighlightStats::default(),
            initialized: false,
        }
    }
}

impl IncrementalHighlighter {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn set_font_family(&mut self, font_family: FontFamily) {
        if self.font_family != font_family {
            self.font_family = font_family;
            self.initialized = false;
        }
    }

    pub fn last_stats(&self) -> HighlightStats {
        self.last_stats
    }

    #[allow(clippy::too_many_arguments)]
    pub fn build_layout_job(
        &mut self,
        text: &str,
        file_type: FileType,
        csv_delimiter: CsvDelimiter,
        csv_has_header: bool,
        wrap_width: f32,
        palette: &ThemePalette,
        zoom: ZoomState,
    ) -> LayoutJob {
        let zoom_percent = zoom.percent();
        let resolved_csv_delim = if file_type == FileType::Csv {
            csv_delimiter
                .as_byte()
                .unwrap_or_else(|| crate::structured::csv::detect_csv_delimiter(text))
        } else {
            b','
        };

        let config_matches = self.initialized
            && self.file_type == file_type
            && self.csv_delimiter == csv_delimiter
            && self.resolved_csv_delim == resolved_csv_delim
            && self.csv_has_header == csv_has_header
            && self.theme_id == palette.id
            && self.zoom_percent == zoom_percent;

        if file_type == FileType::PlainText {
            if !config_matches {
                self.reinit_styles(
                    file_type,
                    csv_delimiter,
                    resolved_csv_delim,
                    csv_has_header,
                    palette,
                    zoom,
                );
            }
            let same_text = config_matches && self.text == text;
            if !same_text {
                self.text.clear();
                self.text.push_str(text);
            }
            self.lines.clear();
            self.total_spans = 1;
            self.last_stats = HighlightStats {
                total_lines: if text.is_empty() { 0 } else { 1 },
                relexed_lines: usize::from(!same_text && !text.is_empty()),
                was_incremental: config_matches,
            };
            let base_id = match self.lang_ids {
                LangStyleIds::PlainText { base } => base,
                _ => 0,
            };
            let mut job = new_layout_job(wrap_width);
            job.append(text, 0.0, self.styles.get(base_id).clone());
            return job;
        }

        if !config_matches {
            self.reinit_styles(
                file_type,
                csv_delimiter,
                resolved_csv_delim,
                csv_has_header,
                palette,
                zoom,
            );
            self.full_lex(text, palette, zoom);
            return self.materialize_layout_job(wrap_width);
        }

        if self.text == text {
            self.last_stats = HighlightStats {
                total_lines: self.lines.len(),
                relexed_lines: 0,
                was_incremental: true,
            };
            return self.materialize_layout_job(wrap_width);
        }

        if self.text.is_empty() || text.is_empty() {
            self.full_lex(text, palette, zoom);
            return self.materialize_layout_job(wrap_width);
        }

        self.incremental_lex(text, palette, zoom);
        self.materialize_layout_job(wrap_width)
    }

    fn reinit_styles(
        &mut self,
        file_type: FileType,
        csv_delimiter: CsvDelimiter,
        resolved_csv_delim: u8,
        csv_has_header: bool,
        palette: &ThemePalette,
        zoom: ZoomState,
    ) {
        self.file_type = file_type;
        self.csv_delimiter = csv_delimiter;
        self.resolved_csv_delim = resolved_csv_delim;
        self.csv_has_header = csv_has_header;
        self.theme_id.clear();
        self.theme_id.push_str(&palette.id);
        self.zoom_percent = zoom.percent();
        self.styles.clear();
        self.lang_ids = init_lang_styles(
            &mut self.styles,
            file_type,
            palette,
            zoom,
            &self.font_family,
        );
        self.initialized = true;
    }

    fn full_lex(&mut self, text: &str, palette: &ThemePalette, zoom: ZoomState) {
        self.text.clear();
        self.text.push_str(text);
        self.lines.clear();
        self.total_spans = 0;

        if text.is_empty() {
            self.last_stats = HighlightStats {
                total_lines: 0,
                relexed_lines: 0,
                was_incremental: false,
            };
            return;
        }

        let mut state = initial_line_state(self.file_type, self.csv_has_header);
        let mut line_start = 0usize;
        while line_start < text.len() {
            let line_end = match text[line_start..].find('\n') {
                Some(rel) => line_start + rel + 1,
                None => text.len(),
            };
            let cached = lex_single_line(
                &text[line_start..line_end],
                &text[line_end..],
                &mut state,
                self.resolved_csv_delim,
                &mut self.styles,
                self.lang_ids,
                palette,
                zoom,
            );
            self.total_spans += cached.spans.len();
            self.lines.push(cached);
            line_start = line_end;
        }

        self.last_stats = HighlightStats {
            total_lines: self.lines.len(),
            relexed_lines: self.lines.len(),
            was_incremental: false,
        };
    }

    fn incremental_lex(&mut self, new_text: &str, palette: &ThemePalette, zoom: ZoomState) {
        let old_b = self.text.as_bytes();
        let new_b = new_text.as_bytes();
        let old_len = old_b.len();
        let new_len = new_b.len();

        let prefix = old_b
            .iter()
            .zip(new_b.iter())
            .take_while(|(a, b)| a == b)
            .count();

        let max_suffix = old_len.min(new_len) - prefix;
        let suffix = old_b[old_len - max_suffix..]
            .iter()
            .rev()
            .zip(new_b[new_len - max_suffix..].iter().rev())
            .take_while(|(a, b)| a == b)
            .count();

        let old_edit_end = old_len - suffix;

        // 1. Locate `start_line` and `start_byte`: the first line affected by the edit.
        let mut start_line = self.lines.len();
        let mut start_byte = old_len;
        let mut offset = 0usize;
        for (i, line) in self.lines.iter().enumerate() {
            let line_end = offset + line.byte_len;
            if prefix < line_end {
                start_line = i;
                start_byte = offset;
                break;
            }
            if prefix == line_end && i + 1 == self.lines.len() {
                if old_b[line_end - 1] == b'\n' {
                    start_line = self.lines.len();
                    start_byte = line_end;
                } else {
                    start_line = i;
                    start_byte = offset;
                }
                break;
            }
            offset = line_end;
        }

        // For JSON, if an edit starts after a line whose closed string peeked across `\n`
        // for `:`, extend `start_line` back to that line (skipping blank lines).
        if self.file_type == FileType::Json && start_line > 0 {
            let mut prev = start_line;
            while prev > 0 && self.lines[prev - 1].first_non_ws.is_none() {
                prev -= 1;
            }
            if prev > 0 && self.lines[prev - 1].depends_on_next_non_ws {
                let target = prev - 1;
                for line in &self.lines[target..start_line] {
                    start_byte -= line.byte_len;
                }
                start_line = target;
            }
        }

        // 2. Locate `old_end_line` (exclusive) and `old_suffix_byte` / `new_suffix_byte`
        //    such that `old_text[old_suffix_byte..] == new_text[new_suffix_byte..]` and
        //    `new_suffix_byte` begins at a valid line boundary in `new_text`.
        let mut old_end_line = start_line;
        let mut old_suffix_byte = start_byte;
        let new_suffix_byte = loop {
            let tail_len = old_len - old_suffix_byte;
            if old_suffix_byte >= old_edit_end && new_len >= tail_len {
                let candidate_new = new_len - tail_len;
                let valid_boundary = candidate_new >= start_byte
                    && (old_end_line == self.lines.len()
                        || candidate_new == 0
                        || new_b[candidate_new - 1] == b'\n');
                if valid_boundary {
                    break candidate_new;
                }
            }
            if old_end_line >= self.lines.len() {
                break new_len;
            }
            old_suffix_byte += self.lines[old_end_line].byte_len;
            old_end_line += 1;
        };

        // 3. Re-lex lines in `new_text[start_byte..new_suffix_byte]`.
        let mut state = if start_line == 0 {
            initial_line_state(self.file_type, self.csv_has_header)
        } else {
            self.lines[start_line - 1].state_out
        };

        let mut replacement = Vec::new();
        let mut relexed_lines = 0usize;
        let mut pos = start_byte;
        while pos < new_suffix_byte {
            let line_end = match new_text[pos..new_suffix_byte].find('\n') {
                Some(rel) => pos + rel + 1,
                None => new_suffix_byte,
            };
            let cached = lex_single_line(
                &new_text[pos..line_end],
                &new_text[line_end..],
                &mut state,
                self.resolved_csv_delim,
                &mut self.styles,
                self.lang_ids,
                palette,
                zoom,
            );
            replacement.push(cached);
            relexed_lines += 1;
            pos = line_end;
        }

        // 4. Splice replacement lines into `self.lines` and update `total_spans`.
        let removed_spans: usize = self.lines[start_line..old_end_line]
            .iter()
            .map(|l| l.spans.len())
            .sum();
        let added_spans: usize = replacement.iter().map(|l| l.spans.len()).sum();
        let inserted_count = replacement.len();
        self.total_spans = self.total_spans - removed_spans + added_spans;
        self.lines.splice(start_line..old_end_line, replacement);

        // 5. Propagate cross-line lexer state forward until convergence.
        let mut idx = start_line + inserted_count;
        let mut byte_offset = new_suffix_byte;
        while idx < self.lines.len() {
            if self.lines[idx].state_in == state {
                break;
            }
            let line_len = self.lines[idx].byte_len;
            let line_end = byte_offset + line_len;
            let old_span_count = self.lines[idx].spans.len();
            let updated = lex_single_line(
                &new_text[byte_offset..line_end],
                &new_text[line_end..],
                &mut state,
                self.resolved_csv_delim,
                &mut self.styles,
                self.lang_ids,
                palette,
                zoom,
            );
            self.total_spans = self.total_spans - old_span_count + updated.spans.len();
            self.lines[idx] = updated;
            relexed_lines += 1;
            byte_offset = line_end;
            idx += 1;
        }

        // 6. Patch cached source text in-place.
        self.text
            .replace_range(start_byte..old_suffix_byte, &new_text[start_byte..new_suffix_byte]);
        debug_assert_eq!(self.text, new_text);

        self.last_stats = HighlightStats {
            total_lines: self.lines.len(),
            relexed_lines,
            was_incremental: true,
        };
    }

    /// True when bracket data is kept for the current file type.
    pub(crate) fn tracks_brackets(&self) -> bool {
        match self.lang_ids {
            LangStyleIds::Json(_) => true,
            LangStyleIds::Code(ids) => ids.lang.has_bracket_blocks(),
            _ => false,
        }
    }

    /// True for languages whose blocks are set by indentation (Python, YAML).
    pub(crate) fn uses_indent_blocks(&self) -> bool {
        matches!(self.lang_ids, LangStyleIds::Code(ids) if ids.lang.has_indent_blocks())
    }

    /// Bracket pair and block around `caret_byte`, if the highlighter last saw exactly `text`.
    pub(crate) fn bracket_highlight(&self, text: &str, caret_byte: usize) -> Option<BracketHighlight> {
        if !self.tracks_brackets() || self.text.len() != text.len() || self.text != text {
            return None;
        }
        let indent = self.uses_indent_blocks();
        Some(crate::editor::brackets::analyze(self, text, caret_byte, indent))
    }

    /// Caret position for "Go to Bracket", if the highlighter last saw exactly `text`.
    pub(crate) fn bracket_jump_target(&self, text: &str, caret_byte: usize) -> Option<usize> {
        if !self.tracks_brackets() || self.text.len() != text.len() || self.text != text {
            return None;
        }
        crate::editor::brackets::jump_target(self, text, caret_byte)
    }

    /// Next "Select to Bracket" range for the selection `start..end` (bytes), if the highlighter
    /// last saw exactly `text`.
    pub(crate) fn bracket_select_target(
        &self,
        text: &str,
        start: usize,
        end: usize,
    ) -> Option<(usize, usize)> {
        if !self.tracks_brackets() || self.text.len() != text.len() || self.text != text {
            return None;
        }
        crate::editor::brackets::select_target(self, text, start, end, self.uses_indent_blocks())
    }

    fn materialize_layout_job(&self, wrap_width: f32) -> LayoutJob {
        let mut job = new_layout_job(wrap_width);
        if self.text.is_empty() {
            let base_fmt = self.styles.get(0).clone();
            job.append("", 0.0, base_fmt);
            return job;
        }

        job.text = self.text.clone();
        job.sections = Vec::with_capacity(self.total_spans);

        let mut line_offset = 0usize;
        for line in &self.lines {
            for span in &line.spans {
                let start = line_offset + span.start as usize;
                let end = line_offset + span.end as usize;
                job.sections.push(LayoutSection {
                    leading_space: 0.0,
                    byte_range: ByteIndex(start)..ByteIndex(end),
                    format: self.styles.get(span.format_idx).clone(),
                });
            }
            line_offset += line.byte_len;
        }

        job
    }
}

impl BracketLines for IncrementalHighlighter {
    fn line_count(&self) -> usize {
        self.lines.len()
    }

    fn line_len(&self, line: usize) -> usize {
        self.lines[line].byte_len
    }

    fn brackets(&self, line: usize) -> &[LineBracket] {
        &self.lines[line].brackets
    }
}

fn initial_line_state(file_type: FileType, csv_has_header: bool) -> LineState {
    match file_type {
        FileType::PlainText => LineState::None,
        FileType::Markdown => LineState::Markdown { fence: None },
        FileType::Mermaid => LineState::Mermaid,
        FileType::Xml => LineState::Xml(XmlState::Outside),
        FileType::Csv => LineState::Csv(CsvLineState {
            in_quotes: false,
            col_idx: 0,
            at_field_start: true,
            is_header: csv_has_header,
        }),
        FileType::Code(_) => LineState::Code(CodeState::default()),
        FileType::Json => LineState::Json(JsonLineState { in_string: false }),
    }
}

fn init_mermaid_styles(
    table: &mut StyleTable,
    palette: &ThemePalette,
    base_size: f32,
    font_family: &FontFamily,
    background: Color32,
    expand_bg: f32,
) -> MermaidStyleIds {
    let mk = |color: Color32, bold: bool, italics: bool| TextFormat {
        font_id: FontId::new(base_size, font_family.clone()),
        color,
        background,
        expand_bg,
        italics,
        coords: if bold { bold_coords() } else { Default::default() },
        ..Default::default()
    };
    MermaidStyleIds {
        base: table.intern(mk(palette.editor.text.to_color32(), false, false)),
        comment: table.intern(mk(palette.editor.blockquote.to_color32(), false, true)),
        directive: table.intern(mk(palette.editor.code_fence.to_color32(), false, false)),
        header: table.intern(mk(palette.editor.heading.to_color32(), true, false)),
        keyword: table.intern(mk(palette.editor.italic.to_color32(), true, false)),
        direction: table.intern(mk(palette.editor.link_text.to_color32(), true, false)),
        arrow: table.intern(mk(palette.editor.bold.to_color32(), true, false)),
        string: table.intern(mk(palette.editor.inline_code_fg.to_color32(), false, false)),
        number: table.intern(mk(palette.editor.list_marker.to_color32(), false, false)),
        bracket: table.intern(mk(palette.editor.punctuation.to_color32(), false, false)),
    }
}

fn init_lang_styles(
    table: &mut StyleTable,
    file_type: FileType,
    palette: &ThemePalette,
    zoom: ZoomState,
    font_family: &FontFamily,
) -> LangStyleIds {
    let base_size = base_font_size(zoom);
    let base_fmt = base_text_format(palette, base_size, font_family);
    let base = table.intern(base_fmt);

    match file_type {
        FileType::PlainText => LangStyleIds::PlainText { base },
        FileType::Markdown => {
            let punct = table.intern(punctuation_format(palette, base_size, font_family));
            let code_fence = table.intern(TextFormat {
                font_id: FontId::new(base_size, font_family.clone()),
                color: palette.editor.code_fence.to_color32(),
                ..Default::default()
            });
            let code_block = table.intern(TextFormat {
                font_id: FontId::new(base_size, font_family.clone()),
                color: palette.editor.inline_code_fg.to_color32(),
                background: subtle_code_bg(palette),
                expand_bg: 1.0,
                ..Default::default()
            });
            let blockquote = table.intern(TextFormat {
                font_id: FontId::new(base_size, font_family.clone()),
                color: palette.editor.blockquote.to_color32(),
                italics: true,
                ..Default::default()
            });
            let list_marker = table.intern(TextFormat {
                font_id: FontId::new(base_size, font_family.clone()),
                color: palette.editor.list_marker.to_color32(),
                ..Default::default()
            });
            let heading_sizes = [
                zoom.scaled(19.0).round().max(9.0),
                zoom.scaled(17.0).round().max(9.0),
                zoom.scaled(15.5).round().max(9.0),
                base_size,
            ];
            let mut heading_hash = [0u16; 4];
            let mut heading_text = [0u16; 4];
            for i in 0..4 {
                heading_hash[i] = table.intern(TextFormat {
                    font_id: FontId::new(heading_sizes[i], font_family.clone()),
                    color: palette.editor.punctuation.to_color32(),
                    coords: bold_coords(),
                    ..Default::default()
                });
                heading_text[i] = table.intern(TextFormat {
                    font_id: FontId::new(heading_sizes[i], font_family.clone()),
                    color: palette.editor.heading.to_color32(),
                    coords: bold_coords(),
                    ..Default::default()
                });
            }
            let mermaid_fenced = init_mermaid_styles(
                table,
                palette,
                base_size,
                font_family,
                subtle_code_bg(palette),
                1.0,
            );
            LangStyleIds::Markdown(MarkdownStyleIds {
                base,
                punct,
                code_fence,
                code_block,
                blockquote,
                list_marker,
                heading_hash,
                heading_text,
                mermaid_fenced,
            })
        }
        FileType::Code(lang) => {
            let mut mk = |color: Color32, bold: bool, italics: bool| {
                table.intern(TextFormat {
                    font_id: FontId::new(base_size, font_family.clone()),
                    color,
                    italics,
                    coords: if bold { bold_coords() } else { Default::default() },
                    ..Default::default()
                })
            };
            // Same palette mapping as fenced code blocks in the preview.
            LangStyleIds::Code(CodeStyleIds {
                lang: LangKind::from_tag(Some(lang.tag())),
                base,
                keyword: mk(palette.editor.italic.to_color32(), true, false),
                ty: mk(palette.editor.heading.to_color32(), false, false),
                string: mk(palette.editor.inline_code_fg.to_color32(), false, false),
                number: mk(palette.editor.list_marker.to_color32(), false, false),
                comment: mk(palette.editor.blockquote.to_color32(), false, true),
                func: mk(palette.editor.link_text.to_color32(), false, false),
                punct: mk(palette.editor.punctuation.to_color32(), false, false),
            })
        }
        FileType::Mermaid => LangStyleIds::Mermaid(init_mermaid_styles(
            table,
            palette,
            base_size,
            font_family,
            Color32::TRANSPARENT,
            0.0,
        )),
        FileType::Json => {
            let punct = table.intern(punctuation_format(palette, base_size, font_family));
            let key = table.intern(TextFormat {
                font_id: FontId::new(base_size, font_family.clone()),
                color: palette.editor.heading.to_color32(),
                coords: bold_coords(),
                ..Default::default()
            });
            let str_val = table.intern(TextFormat {
                font_id: FontId::new(base_size, font_family.clone()),
                color: palette.editor.inline_code_fg.to_color32(),
                ..Default::default()
            });
            let escape = table.intern(TextFormat {
                font_id: FontId::new(base_size, font_family.clone()),
                color: palette.editor.code_fence.to_color32(),
                ..Default::default()
            });
            let num = table.intern(TextFormat {
                font_id: FontId::new(base_size, font_family.clone()),
                color: palette.editor.list_marker.to_color32(),
                ..Default::default()
            });
            let bool_val = table.intern(TextFormat {
                font_id: FontId::new(base_size, font_family.clone()),
                color: palette.editor.italic.to_color32(),
                italics: false,
                ..Default::default()
            });
            let null_val = table.intern(TextFormat {
                font_id: FontId::new(base_size, font_family.clone()),
                color: palette.editor.bold.to_color32(),
                ..Default::default()
            });
            let danger_color = palette.ui.danger.to_color32();
            let error = table.intern(TextFormat {
                font_id: FontId::new(base_size, font_family.clone()),
                color: danger_color,
                underline: Stroke::new(1.0, danger_color),
                ..Default::default()
            });
            LangStyleIds::Json(JsonStyleIds {
                base,
                punct,
                key,
                str_val,
                escape,
                num,
                bool_val,
                null_val,
                error,
            })
        }
        FileType::Xml => {
            let punct = table.intern(punctuation_format(palette, base_size, font_family));
            let comment = table.intern(TextFormat {
                font_id: FontId::new(base_size, font_family.clone()),
                color: palette.editor.blockquote.to_color32(),
                italics: true,
                ..Default::default()
            });
            let code_fence = table.intern(TextFormat {
                font_id: FontId::new(base_size, font_family.clone()),
                color: palette.editor.code_fence.to_color32(),
                ..Default::default()
            });
            let pi = table.intern(TextFormat {
                font_id: FontId::new(base_size, font_family.clone()),
                color: palette.editor.italic.to_color32(),
                ..Default::default()
            });
            let tag_name = table.intern(TextFormat {
                font_id: FontId::new(base_size, font_family.clone()),
                color: palette.editor.heading.to_color32(),
                coords: bold_coords(),
                ..Default::default()
            });
            let attr_name = table.intern(TextFormat {
                font_id: FontId::new(base_size, font_family.clone()),
                color: palette.editor.bold.to_color32(),
                ..Default::default()
            });
            let attr_val = table.intern(TextFormat {
                font_id: FontId::new(base_size, font_family.clone()),
                color: palette.editor.inline_code_fg.to_color32(),
                ..Default::default()
            });
            LangStyleIds::Xml(XmlStyleIds {
                base,
                punct,
                comment,
                code_fence,
                pi,
                tag_name,
                attr_name,
                attr_val,
            })
        }
        FileType::Csv => {
            let punct = table.intern(punctuation_format(palette, base_size, font_family));
            let mut body_cols = [0u16; 6];
            let mut header_cols = [0u16; 6];
            for col in 0..6 {
                body_cols[col] =
                    table.intern(csv_cell_format(palette, base_size, font_family, col, false));
                header_cols[col] =
                    table.intern(csv_cell_format(palette, base_size, font_family, col, true));
            }
            LangStyleIds::Csv(CsvStyleIds {
                base,
                punct,
                body_cols,
                header_cols,
            })
        }
    }
}

fn split_line_ending(full_line: &str) -> (&str, &str) {
    if let Some(without_nl) = full_line.strip_suffix('\n') {
        if let Some(without_crlf) = without_nl.strip_suffix('\r') {
            (without_crlf, "\r\n")
        } else {
            (without_nl, "\n")
        }
    } else {
        (full_line, "")
    }
}

fn first_non_ascii_ws_byte(s: &str) -> Option<u8> {
    s.bytes().find(|b| !b.is_ascii_whitespace())
}

#[allow(clippy::too_many_arguments)]
fn lex_single_line(
    full_line: &str,
    after_line: &str,
    state: &mut LineState,
    csv_delim: u8,
    styles: &mut StyleTable,
    lang_ids: LangStyleIds,
    palette: &ThemePalette,
    _zoom: ZoomState,
) -> CachedLine {
    let state_in = *state;
    let mut spans = Vec::with_capacity(4);
    let mut emitter = LineSpanEmitter::new(styles, &mut spans);
    let mut first_non_ws = None;
    let mut depends_on_next_non_ws = false;
    let mut brackets = Vec::new();

    match (&mut *state, lang_ids) {
        (LineState::Markdown { fence }, LangStyleIds::Markdown(ids)) => {
            let (line, nl) = split_line_ending(full_line);
            highlight_markdown_line(&mut emitter, line, fence, palette, &ids);
            if !nl.is_empty() {
                emitter.push_id(nl.len(), ids.base);
            }
        }
        (LineState::Mermaid, LangStyleIds::Mermaid(ids)) => {
            let (line, nl) = split_line_ending(full_line);
            highlight_mermaid_line(&mut emitter, line, &ids);
            if !nl.is_empty() {
                emitter.push_id(nl.len(), ids.base);
            }
        }
        (LineState::Xml(xml_state), LangStyleIds::Xml(ids)) => {
            let (line, nl) = split_line_ending(full_line);
            highlight_xml_line(&mut emitter, line, xml_state, &ids);
            if !nl.is_empty() {
                emitter.push_id(nl.len(), ids.base);
            }
        }
        (LineState::Code(code_state), LangStyleIds::Code(ids)) => {
            let (line, nl) = split_line_ending(full_line);
            let track = ids.lang.has_bracket_blocks();
            scan_code_line(line, ids.lang, code_state, |len, kind| {
                if track && kind == CodeTokenKind::Punct && len == 1 {
                    let at = emitter.cursor;
                    let b = line.as_bytes()[at];
                    if is_bracket(b) {
                        brackets.push(LineBracket {
                            offset: at as u32,
                            byte: b,
                        });
                    }
                }
                emitter.push_id(len, ids.get(kind));
            });
            emitter.push_id(nl.len(), ids.base);
        }
        (LineState::Csv(csv_state), LangStyleIds::Csv(ids)) => {
            let (line, nl) = split_line_ending(full_line);
            highlight_csv_line(&mut emitter, line, nl, csv_state, csv_delim, &ids);
        }
        (LineState::Json(json_state), LangStyleIds::Json(ids)) => {
            first_non_ws = first_non_ascii_ws_byte(full_line);
            depends_on_next_non_ws =
                highlight_json_line(&mut emitter, full_line, after_line, json_state, &ids, &mut brackets);
        }
        _ => {
            emitter.push_id(full_line.len(), 0);
        }
    }

    debug_assert_eq!(emitter.cursor, full_line.len());

    CachedLine {
        byte_len: full_line.len(),
        state_in,
        state_out: *state,
        first_non_ws,
        depends_on_next_non_ws,
        spans,
        brackets,
    }
}

fn bold_coords() -> VariationCoords {
    VariationCoords::new([(b"wght", 700.0)])
}

fn base_font_size(zoom: ZoomState) -> f32 {
    zoom.scaled(14.5).round().max(8.0)
}

fn new_layout_job(wrap_width: f32) -> LayoutJob {
    let mut job = LayoutJob::default();
    job.wrap.max_width = wrap_width;
    job.break_on_newline = true;
    job.keep_trailing_whitespace = true;
    job
}

fn base_text_format(palette: &ThemePalette, font_size: f32, font_family: &FontFamily) -> TextFormat {
    TextFormat {
        font_id: FontId::new(font_size, font_family.clone()),
        color: palette.editor.text.to_color32(),
        ..Default::default()
    }
}

fn punctuation_format(palette: &ThemePalette, font_size: f32, font_family: &FontFamily) -> TextFormat {
    TextFormat {
        font_id: FontId::new(font_size, font_family.clone()),
        color: palette.editor.punctuation.to_color32(),
        ..Default::default()
    }
}

/// Build an `egui::text::LayoutJob` with syntax highlighting appropriate for `file_type`.
///
/// Guarantees that the emitted `LayoutJob` sections cover `[0..text.len()]` contiguously
/// without gaps, overlaps, or invalid UTF-8 byte boundaries.
pub fn build_layout_job(
    text: &str,
    file_type: FileType,
    csv_delimiter: CsvDelimiter,
    csv_has_header: bool,
    wrap_width: f32,
    palette: &ThemePalette,
    zoom: ZoomState,
) -> LayoutJob {
    let mut hl = IncrementalHighlighter::new();
    hl.build_layout_job(
        text,
        file_type,
        csv_delimiter,
        csv_has_header,
        wrap_width,
        palette,
        zoom,
    )
}

/// Build an `egui::text::LayoutJob` with pure-Rust line-aware Markdown syntax highlighting.
///
/// Guarantees that the emitted `LayoutJob` sections cover `[0..text.len()]` contiguously
/// without gaps, overlaps, or invalid UTF-8 byte boundaries.
pub fn build_markdown_layout_job(
    text: &str,
    wrap_width: f32,
    palette: &ThemePalette,
    zoom: ZoomState,
) -> LayoutJob {
    build_layout_job(
        text,
        FileType::Markdown,
        CsvDelimiter::Auto,
        true,
        wrap_width,
        palette,
        zoom,
    )
}

fn highlight_mermaid_line(
    emitter: &mut LineSpanEmitter<'_>,
    line: &str,
    ids: &MermaidStyleIds,
) {
    use crate::preview::syntax::{MermaidTokenKind, scan_mermaid_tokens};
    scan_mermaid_tokens(line, |len, kind| {
        let id = match kind {
            MermaidTokenKind::Plain => ids.base,
            MermaidTokenKind::Comment => ids.comment,
            MermaidTokenKind::Directive => ids.directive,
            MermaidTokenKind::Header => ids.header,
            MermaidTokenKind::Keyword => ids.keyword,
            MermaidTokenKind::Direction => ids.direction,
            MermaidTokenKind::Arrow => ids.arrow,
            MermaidTokenKind::String => ids.string,
            MermaidTokenKind::Number => ids.number,
            MermaidTokenKind::Bracket => ids.bracket,
        };
        emitter.push_id(len, id);
    });
}

fn highlight_markdown_line(
    emitter: &mut LineSpanEmitter<'_>,
    line: &str,
    fence: &mut Option<FenceState>,
    palette: &ThemePalette,
    ids: &MarkdownStyleIds,
) {
    if let Some(active_fence) = *fence {
        if is_closing_fence(line, active_fence) {
            emitter.push_id(line.len(), ids.code_fence);
            *fence = None;
        } else if active_fence.kind == FenceKind::Mermaid {
            highlight_mermaid_line(emitter, line, &ids.mermaid_fenced);
        } else {
            emitter.push_id(line.len(), ids.code_block);
        }
        return;
    }

    if let Some(opened) = parse_opening_fence(line) {
        emitter.push_id(line.len(), ids.code_fence);
        *fence = Some(opened);
        return;
    }

    if is_horizontal_rule(line) {
        emitter.push_id(line.len(), ids.punct);
        return;
    }

    if let Some((prefix_end, level)) = parse_atx_heading(line) {
        let bucket = match level {
            1 => 0,
            2 => 1,
            3 => 2,
            _ => 3,
        };
        emitter.push_id(prefix_end, ids.heading_hash[bucket]);
        if prefix_end < line.len() {
            highlight_inline(emitter, &line[prefix_end..], ids.heading_text[bucket], palette);
        }
        return;
    }

    if let Some(prefix_end) = parse_blockquote_prefix(line) {
        emitter.push_id(prefix_end, ids.punct);
        if prefix_end < line.len() {
            highlight_inline(emitter, &line[prefix_end..], ids.blockquote, palette);
        }
        return;
    }

    if let Some((indent_end, marker_end, checkbox_end)) = parse_list_prefix(line) {
        if indent_end > 0 {
            emitter.push_id(indent_end, ids.base);
        }
        emitter.push_id(marker_end - indent_end, ids.list_marker);
        let content_start = if let Some(cb_end) = checkbox_end {
            emitter.push_id(cb_end - marker_end, ids.list_marker);
            cb_end
        } else {
            marker_end
        };
        if content_start < line.len() {
            highlight_inline(emitter, &line[content_start..], ids.base, palette);
        }
        return;
    }

    highlight_inline(emitter, line, ids.base, palette);
}

fn subtle_code_bg(palette: &ThemePalette) -> Color32 {
    let c = palette.editor.inline_code_bg.to_color32();
    if c.a() == 255 {
        Color32::from_rgba_unmultiplied(c.r(), c.g(), c.b(), 190)
    } else {
        c
    }
}

fn leading_spaces_up_to_3(line: &str) -> Option<usize> {
    let spaces = line.bytes().take_while(|&b| b == b' ').count();
    (spaces <= 3).then_some(spaces)
}

fn parse_opening_fence(line: &str) -> Option<FenceState> {
    let indent = leading_spaces_up_to_3(line)?;
    let rest = &line[indent..];
    let first = rest.chars().next()?;
    if first != '`' && first != '~' {
        return None;
    }
    let len = rest.bytes().take_while(|&b| b == first as u8).count();
    if len < 3 {
        return None;
    }
    let info = &rest[len..];
    if first == '`' && info.contains('`') {
        return None;
    }
    let lang_token = info.split_whitespace().next().unwrap_or("");
    let kind = if lang_token.eq_ignore_ascii_case("mermaid")
        || lang_token.eq_ignore_ascii_case("mmd")
    {
        FenceKind::Mermaid
    } else {
        FenceKind::Generic
    };
    Some(FenceState {
        ch: first,
        len,
        kind,
    })
}

fn is_closing_fence(line: &str, fence: FenceState) -> bool {
    let Some(indent) = leading_spaces_up_to_3(line) else {
        return false;
    };
    let rest = &line[indent..];
    let count = rest.bytes().take_while(|&b| b == fence.ch as u8).count();
    if count < fence.len {
        return false;
    }
    rest[count..].trim_matches([' ', '\t']).is_empty()
}

fn is_horizontal_rule(line: &str) -> bool {
    let Some(indent) = leading_spaces_up_to_3(line) else {
        return false;
    };
    let rest = &line[indent..];
    let Some(first) = rest.chars().next() else {
        return false;
    };
    if first != '-' && first != '*' && first != '_' {
        return false;
    }
    let mut count = 0usize;
    for ch in rest.chars() {
        if ch == first {
            count += 1;
        } else if ch != ' ' && ch != '\t' {
            return false;
        }
    }
    count >= 3
}

fn parse_atx_heading(line: &str) -> Option<(usize, u8)> {
    let indent = leading_spaces_up_to_3(line)?;
    let rest = &line[indent..];
    let hashes = rest.bytes().take_while(|&b| b == b'#').count();
    if hashes == 0 || hashes > 6 {
        return None;
    }
    let after_hashes = &rest[hashes..];
    if after_hashes.is_empty() {
        return Some((indent + hashes, hashes as u8));
    }
    if after_hashes.starts_with(' ') || after_hashes.starts_with('\t') {
        let ws = after_hashes
            .bytes()
            .take_while(|&b| b == b' ' || b == b'\t')
            .count();
        return Some((indent + hashes + ws, hashes as u8));
    }
    None
}

fn parse_blockquote_prefix(line: &str) -> Option<usize> {
    let indent = leading_spaces_up_to_3(line)?;
    let rest = &line[indent..];
    if !rest.starts_with('>') {
        return None;
    }
    let mut pos = indent;
    let bytes = line.as_bytes();
    while pos < bytes.len() && bytes[pos] == b'>' {
        pos += 1;
        if pos < bytes.len() && (bytes[pos] == b' ' || bytes[pos] == b'\t') {
            pos += 1;
        }
        // Allow nested blockquotes like `> > `
        let lookahead = &line[pos..];
        if let Some(extra) = leading_spaces_up_to_3(lookahead) {
            if lookahead[extra..].starts_with('>') {
                pos += extra;
                continue;
            }
        }
        break;
    }
    Some(pos)
}

fn parse_list_prefix(line: &str) -> Option<(usize, usize, Option<usize>)> {
    let indent_end = line.bytes().take_while(|&b| b == b' ' || b == b'\t').count();
    let rest = &line[indent_end..];
    let bytes = rest.as_bytes();
    if bytes.is_empty() {
        return None;
    }

    let marker_rel_end = if matches!(bytes[0], b'-' | b'*' | b'+') {
        if bytes.get(1).is_some_and(|&b| b == b' ' || b == b'\t') {
            2
        } else {
            return None;
        }
    } else {
        let digits = bytes.iter().take_while(|b| b.is_ascii_digit()).count();
        if digits == 0 || digits > 9 {
            return None;
        }
        if matches!(bytes.get(digits), Some(b'.' | b')'))
            && bytes.get(digits + 1).is_some_and(|&b| b == b' ' || b == b'\t')
        {
            digits + 2
        } else {
            return None;
        }
    };

    let marker_end = indent_end + marker_rel_end;
    let after_marker = &line[marker_end..];
    let checkbox_end = if after_marker.starts_with("[ ]")
        || after_marker.starts_with("[x]")
        || after_marker.starts_with("[X]")
    {
        let after_box = &after_marker[3..];
        if after_box.is_empty() || after_box.starts_with(' ') || after_box.starts_with('\t') {
            let extra_space = usize::from(after_box.starts_with(' ') || after_box.starts_with('\t'));
            Some(marker_end + 3 + extra_space)
        } else {
            None
        }
    } else {
        None
    };

    Some((indent_end, marker_end, checkbox_end))
}

fn highlight_inline(
    emitter: &mut LineSpanEmitter<'_>,
    s: &str,
    base_fmt_id: u16,
    palette: &ThemePalette,
) {
    let mut cached_punct_id: Option<u16> = None;
    let mut pos = 0usize;
    let mut plain_start = 0usize;

    while pos < s.len() {
        let rest = &s[pos..];
        let bytes = rest.as_bytes();

        // Backslash escape for ASCII punctuation (keep as plain text).
        if bytes[0] == b'\\' && bytes.get(1).is_some_and(u8::is_ascii_punctuation) {
            pos += 2;
            continue;
        }

        // Inline code span: `...` or ``...``
        if bytes[0] == b'`' {
            let tick_len = bytes.iter().take_while(|&&b| b == b'`').count();
            if let Some(close_rel) = find_closing_backticks(&rest[tick_len..], tick_len) {
                if plain_start < pos {
                    emitter.push_id(pos - plain_start, base_fmt_id);
                }
                let base_font_id = emitter.table.get(base_fmt_id).font_id.clone();
                let code_bg = palette.editor.inline_code_bg.to_color32();
                let code_delim_id = emitter.table.intern(TextFormat {
                    font_id: base_font_id.clone(),
                    color: palette.editor.punctuation.to_color32(),
                    background: code_bg,
                    expand_bg: 1.0,
                    ..Default::default()
                });
                let code_fg_id = emitter.table.intern(TextFormat {
                    font_id: base_font_id,
                    color: palette.editor.inline_code_fg.to_color32(),
                    background: code_bg,
                    expand_bg: 1.0,
                    ..Default::default()
                });
                let content_start = pos + tick_len;
                let content_end = content_start + close_rel;
                let span_end = content_end + tick_len;

                emitter.push_id(content_start - pos, code_delim_id);
                if content_start < content_end {
                    emitter.push_id(content_end - content_start, code_fg_id);
                }
                emitter.push_id(span_end - content_end, code_delim_id);

                pos = span_end;
                plain_start = pos;
                continue;
            }
            pos += tick_len;
            continue;
        }

        // Link or Image: [text](url) or ![alt](url)
        if bytes[0] == b'[' || (bytes[0] == b'!' && bytes.get(1) == Some(&b'[')) {
            if let Some(link) = parse_inline_link(rest) {
                if plain_start < pos {
                    emitter.push_id(pos - plain_start, base_fmt_id);
                }
                let base_fmt = emitter.table.get(base_fmt_id).clone();
                let punct_id = *cached_punct_id.get_or_insert_with(|| {
                    emitter.table.intern(TextFormat {
                        font_id: base_fmt.font_id.clone(),
                        color: palette.editor.punctuation.to_color32(),
                        ..base_fmt.clone()
                    })
                });
                let link_text_id = emitter.table.intern(TextFormat {
                    font_id: base_fmt.font_id.clone(),
                    color: palette.editor.link_text.to_color32(),
                    underline: Stroke::new(1.0, palette.editor.link_text.to_color32()),
                    ..base_fmt.clone()
                });
                let link_url_id = emitter.table.intern(TextFormat {
                    font_id: base_fmt.font_id.clone(),
                    color: palette.editor.link_url.to_color32(),
                    ..base_fmt
                });

                let open_end = pos + link.open_len;
                let text_end = pos + link.text_end;
                let url_start = pos + link.url_start;
                let url_end = pos + link.url_end;
                let total_end = pos + link.total_len;

                emitter.push_id(open_end - pos, punct_id);
                if open_end < text_end {
                    emitter.push_id(text_end - open_end, link_text_id);
                }
                emitter.push_id(url_start - text_end, punct_id);
                if url_start < url_end {
                    emitter.push_id(url_end - url_start, link_url_id);
                }
                emitter.push_id(total_end - url_end, punct_id);

                pos = total_end;
                plain_start = pos;
                continue;
            }
        }

        // Strikethrough: ~~text~~
        if rest.starts_with("~~") {
            if let Some(close_rel) = find_delimited_span(&rest[2..], "~~", false) {
                if plain_start < pos {
                    emitter.push_id(pos - plain_start, base_fmt_id);
                }
                let base_fmt = emitter.table.get(base_fmt_id).clone();
                let punct_id = *cached_punct_id.get_or_insert_with(|| {
                    emitter.table.intern(TextFormat {
                        font_id: base_fmt.font_id.clone(),
                        color: palette.editor.punctuation.to_color32(),
                        ..base_fmt.clone()
                    })
                });
                let strike_color = palette.editor.strikethrough.to_color32();
                let strike_id = emitter.table.intern(TextFormat {
                    font_id: base_fmt.font_id.clone(),
                    color: strike_color,
                    strikethrough: Stroke::new(1.0, strike_color),
                    ..base_fmt
                });
                let inner_start = pos + 2;
                let inner_end = inner_start + close_rel;
                let span_end = inner_end + 2;

                emitter.push_id(inner_start - pos, punct_id);
                emitter.push_id(inner_end - inner_start, strike_id);
                emitter.push_id(span_end - inner_end, punct_id);

                pos = span_end;
                plain_start = pos;
                continue;
            }
            pos += 2;
            continue;
        }

        // Bold: **text** or __text__
        if rest.starts_with("**") || (rest.starts_with("__") && !prev_is_alnum(s, pos)) {
            let delim = &rest[..2];
            let check_word_boundary = delim == "__";
            if let Some(close_rel) = find_delimited_span(&rest[2..], delim, check_word_boundary) {
                if plain_start < pos {
                    emitter.push_id(pos - plain_start, base_fmt_id);
                }
                let base_fmt = emitter.table.get(base_fmt_id).clone();
                let punct_id = *cached_punct_id.get_or_insert_with(|| {
                    emitter.table.intern(TextFormat {
                        font_id: base_fmt.font_id.clone(),
                        color: palette.editor.punctuation.to_color32(),
                        ..base_fmt.clone()
                    })
                });
                let bold_id = emitter.table.intern(TextFormat {
                    font_id: base_fmt.font_id.clone(),
                    color: palette.editor.bold.to_color32(),
                    coords: bold_coords(),
                    ..base_fmt
                });
                let inner_start = pos + 2;
                let inner_end = inner_start + close_rel;
                let span_end = inner_end + 2;

                emitter.push_id(inner_start - pos, punct_id);
                emitter.push_id(inner_end - inner_start, bold_id);
                emitter.push_id(span_end - inner_end, punct_id);

                pos = span_end;
                plain_start = pos;
                continue;
            }
            pos += 2;
            continue;
        }

        // Italic: *text* or _text_
        if bytes[0] == b'*' || (bytes[0] == b'_' && !prev_is_alnum(s, pos)) {
            let delim = &rest[..1];
            let check_word_boundary = delim == "_";
            if let Some(close_rel) = find_single_emphasis(&rest[1..], bytes[0], check_word_boundary)
            {
                if plain_start < pos {
                    emitter.push_id(pos - plain_start, base_fmt_id);
                }
                let base_fmt = emitter.table.get(base_fmt_id).clone();
                let punct_id = *cached_punct_id.get_or_insert_with(|| {
                    emitter.table.intern(TextFormat {
                        font_id: base_fmt.font_id.clone(),
                        color: palette.editor.punctuation.to_color32(),
                        ..base_fmt.clone()
                    })
                });
                let italic_id = emitter.table.intern(TextFormat {
                    font_id: base_fmt.font_id.clone(),
                    color: palette.editor.italic.to_color32(),
                    italics: true,
                    ..base_fmt
                });
                let inner_start = pos + 1;
                let inner_end = inner_start + close_rel;
                let span_end = inner_end + 1;

                emitter.push_id(inner_start - pos, punct_id);
                emitter.push_id(inner_end - inner_start, italic_id);
                emitter.push_id(span_end - inner_end, punct_id);

                pos = span_end;
                plain_start = pos;
                continue;
            }
        }

        pos += rest.chars().next().map_or(1, char::len_utf8);
    }

    if plain_start < s.len() {
        emitter.push_id(s.len() - plain_start, base_fmt_id);
    }
}

fn prev_is_alnum(s: &str, pos: usize) -> bool {
    s[..pos].chars().next_back().is_some_and(char::is_alphanumeric)
}

fn find_closing_backticks(after_open: &str, tick_len: usize) -> Option<usize> {
    let bytes = after_open.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'`' {
            let run = bytes[i..].iter().take_while(|&&b| b == b'`').count();
            if run == tick_len {
                return Some(i);
            }
            i += run;
        } else {
            i += after_open[i..].chars().next().map_or(1, char::len_utf8);
        }
    }
    None
}

fn find_delimited_span(after_open: &str, delim: &str, word_boundary: bool) -> Option<usize> {
    if after_open.is_empty() || after_open.starts_with(char::is_whitespace) {
        return None;
    }
    let mut search_from = 0usize;
    while let Some(rel) = after_open[search_from..].find(delim) {
        let candidate = search_from + rel;
        if candidate > 0 {
            let before = after_open[..candidate].chars().next_back();
            let after = after_open[candidate + delim.len()..].chars().next();
            let valid_ws = before.is_some_and(|c| !c.is_whitespace());
            let valid_boundary = !word_boundary || !after.is_some_and(char::is_alphanumeric);
            if valid_ws && valid_boundary {
                return Some(candidate);
            }
        }
        search_from = candidate + delim.len();
    }
    None
}

fn find_single_emphasis(after_open: &str, delim_byte: u8, word_boundary: bool) -> Option<usize> {
    if after_open.is_empty() || after_open.starts_with(char::is_whitespace) {
        return None;
    }
    let bytes = after_open.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'\\' && bytes.get(i + 1).is_some_and(u8::is_ascii_punctuation) {
            i += 2;
            continue;
        }
        if bytes[i] == delim_byte {
            if bytes.get(i + 1) == Some(&delim_byte) {
                // Skip doubled delimiter (** or __)
                i += 2;
                continue;
            }
            if i > 0 {
                let before = after_open[..i].chars().next_back();
                let after = after_open[i + 1..].chars().next();
                let valid_ws = before.is_some_and(|c| !c.is_whitespace());
                let valid_boundary = !word_boundary || !after.is_some_and(char::is_alphanumeric);
                if valid_ws && valid_boundary {
                    return Some(i);
                }
            }
        }
        i += after_open[i..].chars().next().map_or(1, char::len_utf8);
    }
    None
}

struct ParsedInlineLink {
    open_len: usize,
    text_end: usize,
    url_start: usize,
    url_end: usize,
    total_len: usize,
}

fn parse_inline_link(rest: &str) -> Option<ParsedInlineLink> {
    let open_len = if rest.starts_with("![") {
        2
    } else if rest.starts_with('[') {
        1
    } else {
        return None;
    };

    let bytes = rest.as_bytes();
    let mut i = open_len;
    let mut text_end = None;
    while i < bytes.len() {
        if bytes[i] == b'\\' && bytes.get(i + 1).is_some_and(u8::is_ascii_punctuation) {
            i += 2;
            continue;
        }
        if bytes[i] == b']' {
            text_end = Some(i);
            break;
        }
        if bytes[i] == b'[' {
            return None;
        }
        i += rest[i..].chars().next().map_or(1, char::len_utf8);
    }
    let text_end = text_end?;
    if bytes.get(text_end + 1) != Some(&b'(') {
        return None;
    }

    let url_start = text_end + 2;
    let mut j = url_start;
    let mut paren_depth = 1usize;
    while j < bytes.len() {
        if bytes[j] == b'\\' && bytes.get(j + 1).is_some_and(u8::is_ascii_punctuation) {
            j += 2;
            continue;
        }
        match bytes[j] {
            b'(' => paren_depth += 1,
            b')' => {
                paren_depth -= 1;
                if paren_depth == 0 {
                    return Some(ParsedInlineLink {
                        open_len,
                        text_end,
                        url_start,
                        url_end: j,
                        total_len: j + 1,
                    });
                }
            }
            _ => {}
        }
        j += rest[j..].chars().next().map_or(1, char::len_utf8);
    }
    None
}

fn emit_json_string_body(
    emitter: &mut LineSpanEmitter<'_>,
    text: &str,
    body_start: usize,
    content_end: usize,
    body_id: u16,
    escape_id: u16,
) {
    let bytes = text.as_bytes();
    let mut i = body_start;
    let mut seg_start = i;
    while i < content_end {
        if bytes[i] == b'\\' {
            if seg_start < i {
                emitter.push_id(i - seg_start, body_id);
            }
            let esc_len = if i + 1 >= content_end {
                1
            } else if bytes[i + 1] == b'u'
                && i + 6 <= content_end
                && bytes[i + 2..i + 6].iter().all(u8::is_ascii_hexdigit)
            {
                6
            } else {
                1 + text[i + 1..content_end]
                    .chars()
                    .next()
                    .map_or(1, char::len_utf8)
            };
            emitter.push_id(esc_len, escape_id);
            i += esc_len;
            seg_start = i;
        } else {
            i += text[i..content_end]
                .chars()
                .next()
                .map_or(1, char::len_utf8);
        }
    }
    if seg_start < content_end {
        emitter.push_id(content_end - seg_start, body_id);
    }
}

fn highlight_json_line(
    emitter: &mut LineSpanEmitter<'_>,
    full_line: &str,
    after_line: &str,
    state: &mut JsonLineState,
    ids: &JsonStyleIds,
    brackets: &mut Vec<LineBracket>,
) -> bool {
    let bytes = full_line.as_bytes();
    let mut pos = 0usize;
    let mut depends_on_next_non_ws = false;

    if state.in_string {
        let (token_end, is_closed) = scan_json_string_from(full_line, 0);
        let content_end = if is_closed { token_end - 1 } else { token_end };
        emit_json_string_body(emitter, full_line, 0, content_end, ids.str_val, ids.escape);
        if is_closed {
            emitter.push_id(token_end - content_end, ids.str_val);
            state.in_string = false;
        }
        pos = token_end;
    }

    while pos < bytes.len() {
        let b = bytes[pos];

        if b.is_ascii_whitespace() {
            let mut end = pos + 1;
            while end < bytes.len() && bytes[end].is_ascii_whitespace() {
                end += 1;
            }
            emitter.push_id(end - pos, ids.base);
            pos = end;
            continue;
        }

        if matches!(b, b'{' | b'}' | b'[' | b']' | b':' | b',') {
            if is_bracket(b) {
                brackets.push(LineBracket {
                    offset: pos as u32,
                    byte: b,
                });
            }
            emitter.push_id(1, ids.punct);
            pos += 1;
            continue;
        }

        if b == b'"' {
            let (token_end, is_closed) = scan_json_string_from(full_line, pos + 1);
            let is_key = if is_closed {
                let mut look = token_end;
                while look < bytes.len() && bytes[look].is_ascii_whitespace() {
                    look += 1;
                }
                if look < bytes.len() {
                    bytes[look] == b':'
                } else {
                    depends_on_next_non_ws = true;
                    first_non_ascii_ws_byte(after_line) == Some(b':')
                }
            } else {
                state.in_string = true;
                false
            };

            let body_id = if is_key { ids.key } else { ids.str_val };
            let content_end = if is_closed { token_end - 1 } else { token_end };

            emitter.push_id(1, body_id);
            emit_json_string_body(emitter, full_line, pos + 1, content_end, body_id, ids.escape);
            if is_closed {
                emitter.push_id(token_end - content_end, body_id);
            }
            pos = token_end;
            continue;
        }

        if b.is_ascii_digit() || (b == b'-' && bytes.get(pos + 1).is_some_and(u8::is_ascii_digit))
        {
            let mut end = pos;
            if bytes[end] == b'-' {
                end += 1;
            }
            while end < bytes.len() && bytes[end].is_ascii_digit() {
                end += 1;
            }
            if bytes.get(end) == Some(&b'.')
                && bytes.get(end + 1).is_some_and(u8::is_ascii_digit)
            {
                end += 1;
                while end < bytes.len() && bytes[end].is_ascii_digit() {
                    end += 1;
                }
            }
            if matches!(bytes.get(end), Some(b'e' | b'E')) {
                let mut exp = end + 1;
                if matches!(bytes.get(exp), Some(b'+' | b'-')) {
                    exp += 1;
                }
                if bytes.get(exp).is_some_and(u8::is_ascii_digit) {
                    end = exp;
                    while end < bytes.len() && bytes[end].is_ascii_digit() {
                        end += 1;
                    }
                }
            }
            emitter.push_id(end - pos, ids.num);
            pos = end;
            continue;
        }

        if let Some(ch) = full_line[pos..].chars().next() {
            if is_json_ident_char(ch) {
                let prev_is_ident = pos > 0
                    && full_line[..pos]
                        .chars()
                        .next_back()
                        .is_some_and(is_json_ident_char);
                let mut end = pos + ch.len_utf8();
                while let Some(next_ch) = full_line[end..].chars().next() {
                    if is_json_ident_char(next_ch) {
                        end += next_ch.len_utf8();
                    } else {
                        break;
                    }
                }
                let ident = &full_line[pos..end];
                let style_id = if !prev_is_ident && (ident == "true" || ident == "false") {
                    ids.bool_val
                } else if !prev_is_ident && ident == "null" {
                    ids.null_val
                } else {
                    ids.error
                };
                emitter.push_id(end - pos, style_id);
                pos = end;
                continue;
            }

            // Unexpected non-whitespace character run.
            let mut end = pos + ch.len_utf8();
            while end < bytes.len() {
                let nb = bytes[end];
                if nb.is_ascii_whitespace()
                    || matches!(nb, b'{' | b'}' | b'[' | b']' | b':' | b',' | b'"')
                    || nb.is_ascii_digit()
                    || (nb == b'-' && bytes.get(end + 1).is_some_and(u8::is_ascii_digit))
                {
                    break;
                }
                let Some(next_ch) = full_line[end..].chars().next() else {
                    break;
                };
                if is_json_ident_char(next_ch) {
                    break;
                }
                end += next_ch.len_utf8();
            }
            emitter.push_id(end - pos, ids.error);
            pos = end;
        }
    }

    depends_on_next_non_ws
}

fn is_json_ident_char(ch: char) -> bool {
    ch.is_alphanumeric() || ch == '_'
}

fn scan_json_string_from(text: &str, start: usize) -> (usize, bool) {
    let bytes = text.as_bytes();
    let mut i = start;
    while i < bytes.len() {
        match bytes[i] {
            b'\\' => {
                i += 1;
                if i < bytes.len() {
                    i += text[i..].chars().next().map_or(1, char::len_utf8);
                }
            }
            b'"' => return (i + 1, true),
            _ => {
                i += text[i..].chars().next().map_or(1, char::len_utf8);
            }
        }
    }
    (bytes.len(), false)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum XmlState {
    Outside,
    Comment,
    CData,
    ProcessingInstruction,
    Declaration,
    InTag {
        need_name: bool,
        attr_quote: Option<u8>,
    },
}

fn highlight_xml_line(
    emitter: &mut LineSpanEmitter<'_>,
    line: &str,
    state: &mut XmlState,
    ids: &XmlStyleIds,
) {
    let bytes = line.as_bytes();
    let mut pos = 0usize;

    while pos < bytes.len() {
        let rest = &line[pos..];
        match *state {
            XmlState::Comment => {
                if let Some(rel) = rest.find("-->") {
                    let end = pos + rel + 3;
                    emitter.push_id(end - pos, ids.comment);
                    pos = end;
                    *state = XmlState::Outside;
                } else {
                    emitter.push_id(rest.len(), ids.comment);
                    pos = bytes.len();
                }
            }
            XmlState::CData => {
                if let Some(rel) = rest.find("]]>") {
                    if rel > 0 {
                        emitter.push_id(rel, ids.code_fence);
                    }
                    emitter.push_id(3, ids.punct);
                    pos += rel + 3;
                    *state = XmlState::Outside;
                } else {
                    emitter.push_id(rest.len(), ids.code_fence);
                    pos = bytes.len();
                }
            }
            XmlState::ProcessingInstruction => {
                if let Some(rel) = rest.find("?>") {
                    let end = pos + rel + 2;
                    emitter.push_id(end - pos, ids.pi);
                    pos = end;
                    *state = XmlState::Outside;
                } else {
                    emitter.push_id(rest.len(), ids.pi);
                    pos = bytes.len();
                }
            }
            XmlState::Declaration => {
                if let Some(rel) = rest.find('>') {
                    let end = pos + rel + 1;
                    emitter.push_id(end - pos, ids.code_fence);
                    pos = end;
                    *state = XmlState::Outside;
                } else {
                    emitter.push_id(rest.len(), ids.code_fence);
                    pos = bytes.len();
                }
            }
            XmlState::Outside => {
                if rest.starts_with("<!--") {
                    emitter.push_id(4, ids.comment);
                    pos += 4;
                    *state = XmlState::Comment;
                } else if rest.starts_with("<![CDATA[") {
                    emitter.push_id(9, ids.punct);
                    pos += 9;
                    *state = XmlState::CData;
                } else if rest.starts_with("<?") {
                    emitter.push_id(2, ids.pi);
                    pos += 2;
                    *state = XmlState::ProcessingInstruction;
                } else if rest.starts_with("<!") {
                    emitter.push_id(2, ids.code_fence);
                    pos += 2;
                    *state = XmlState::Declaration;
                } else if rest.starts_with("</") {
                    emitter.push_id(2, ids.punct);
                    pos += 2;
                    *state = XmlState::InTag {
                        need_name: true,
                        attr_quote: None,
                    };
                } else if bytes[pos] == b'<' {
                    emitter.push_id(1, ids.punct);
                    pos += 1;
                    *state = XmlState::InTag {
                        need_name: true,
                        attr_quote: None,
                    };
                } else if bytes[pos] == b'&' {
                    if let Some(ent_len) = parse_xml_entity(rest) {
                        emitter.push_id(ent_len, ids.code_fence);
                        pos += ent_len;
                    } else {
                        let mut end = pos + 1;
                        while end < bytes.len() && bytes[end] != b'<' && bytes[end] != b'&' {
                            end += line[end..].chars().next().map_or(1, char::len_utf8);
                        }
                        emitter.push_id(end - pos, ids.base);
                        pos = end;
                    }
                } else {
                    let mut end = pos;
                    while end < bytes.len() && bytes[end] != b'<' && bytes[end] != b'&' {
                        end += line[end..].chars().next().map_or(1, char::len_utf8);
                    }
                    emitter.push_id(end - pos, ids.base);
                    pos = end;
                }
            }
            XmlState::InTag {
                need_name,
                attr_quote: Some(q),
            } => {
                let mut i = pos;
                let mut seg_start = pos;
                let mut closed = false;
                while i < bytes.len() {
                    if bytes[i] == q {
                        if seg_start < i {
                            emitter.push_id(i - seg_start, ids.attr_val);
                        }
                        emitter.push_id(1, ids.attr_val);
                        i += 1;
                        closed = true;
                        break;
                    }
                    if bytes[i] == b'&' {
                        if let Some(ent_len) = parse_xml_entity(&line[i..]) {
                            if seg_start < i {
                                emitter.push_id(i - seg_start, ids.attr_val);
                            }
                            emitter.push_id(ent_len, ids.code_fence);
                            i += ent_len;
                            seg_start = i;
                            continue;
                        }
                    }
                    i += line[i..].chars().next().map_or(1, char::len_utf8);
                }
                if !closed && seg_start < i {
                    emitter.push_id(i - seg_start, ids.attr_val);
                }
                pos = i;
                if closed {
                    *state = XmlState::InTag {
                        need_name,
                        attr_quote: None,
                    };
                }
            }
            XmlState::InTag {
                need_name,
                attr_quote: None,
            } => {
                if bytes[pos].is_ascii_whitespace() {
                    let mut end = pos + 1;
                    while end < bytes.len() && bytes[end].is_ascii_whitespace() {
                        end += 1;
                    }
                    emitter.push_id(end - pos, ids.base);
                    pos = end;
                } else if rest.starts_with("/>") {
                    emitter.push_id(2, ids.punct);
                    pos += 2;
                    *state = XmlState::Outside;
                } else if bytes[pos] == b'>' {
                    emitter.push_id(1, ids.punct);
                    pos += 1;
                    *state = XmlState::Outside;
                } else if bytes[pos] == b'=' {
                    emitter.push_id(1, ids.punct);
                    pos += 1;
                    *state = XmlState::InTag {
                        need_name: false,
                        attr_quote: None,
                    };
                } else if bytes[pos] == b'"' || bytes[pos] == b'\'' {
                    let q = bytes[pos];
                    emitter.push_id(1, ids.attr_val);
                    pos += 1;
                    *state = XmlState::InTag {
                        need_name: false,
                        attr_quote: Some(q),
                    };
                } else if bytes[pos] == b'<' {
                    // Unclosed tag followed by a new `<` — recover cleanly.
                    *state = XmlState::Outside;
                } else if bytes[pos] == b'/' {
                    emitter.push_id(1, ids.punct);
                    pos += 1;
                } else {
                    let mut end = pos;
                    while end < bytes.len() {
                        let b = bytes[end];
                        if b.is_ascii_whitespace()
                            || matches!(b, b'>' | b'/' | b'=' | b'"' | b'\'' | b'<')
                        {
                            break;
                        }
                        end += line[end..].chars().next().map_or(1, char::len_utf8);
                    }
                    let style_id = if need_name {
                        ids.tag_name
                    } else {
                        ids.attr_name
                    };
                    emitter.push_id(end - pos, style_id);
                    pos = end;
                    *state = XmlState::InTag {
                        need_name: false,
                        attr_quote: None,
                    };
                }
            }
        }
    }
}

fn parse_xml_entity(s: &str) -> Option<usize> {
    let bytes = s.as_bytes();
    if bytes.first() != Some(&b'&') {
        return None;
    }
    let mut i = 1usize;
    if bytes.get(i) == Some(&b'#') {
        i += 1;
        if matches!(bytes.get(i), Some(b'x' | b'X')) {
            i += 1;
            let digits_start = i;
            while bytes.get(i).is_some_and(u8::is_ascii_hexdigit) {
                i += 1;
            }
            if i > digits_start && bytes.get(i) == Some(&b';') {
                return Some(i + 1);
            }
            return None;
        } else {
            let digits_start = i;
            while bytes.get(i).is_some_and(u8::is_ascii_digit) {
                i += 1;
            }
            if i > digits_start && bytes.get(i) == Some(&b';') {
                return Some(i + 1);
            }
            return None;
        }
    }

    let first = s[i..].chars().next()?;
    if !(first.is_alphabetic() || first == '_' || first == ':') {
        return None;
    }
    i += first.len_utf8();
    while let Some(ch) = s[i..].chars().next() {
        if ch == ';' {
            return Some(i + 1);
        }
        if ch.is_alphanumeric() || matches!(ch, '_' | '-' | '.' | ':') {
            i += ch.len_utf8();
        } else {
            return None;
        }
    }
    None
}

fn csv_column_color(palette: &ThemePalette, col_idx: usize) -> Color32 {
    match col_idx % 6 {
        0 => palette.editor.text.to_color32(),
        1 => palette.editor.link_text.to_color32(),
        2 => palette.editor.inline_code_fg.to_color32(),
        3 => palette.editor.bold.to_color32(),
        4 => palette.editor.italic.to_color32(),
        _ => palette.editor.code_fence.to_color32(),
    }
}

fn csv_cell_format(
    palette: &ThemePalette,
    base_size: f32,
    font_family: &FontFamily,
    col_idx: usize,
    is_header: bool,
) -> TextFormat {
    let mut fmt = TextFormat {
        font_id: FontId::new(base_size, font_family.clone()),
        color: csv_column_color(palette, col_idx),
        ..Default::default()
    };
    if is_header {
        fmt.coords = bold_coords();
    }
    fmt
}

fn csv_cell_style_id(ids: &CsvStyleIds, col_idx: usize, is_header: bool) -> u16 {
    if is_header {
        ids.header_cols[col_idx % 6]
    } else {
        ids.body_cols[col_idx % 6]
    }
}

fn highlight_csv_line(
    emitter: &mut LineSpanEmitter<'_>,
    line: &str,
    nl: &str,
    state: &mut CsvLineState,
    delim: u8,
    ids: &CsvStyleIds,
) {
    let bytes = line.as_bytes();
    let mut pos = 0usize;

    while pos < bytes.len() {
        if state.in_quotes {
            if bytes[pos] == b'"' {
                if bytes.get(pos + 1) == Some(&b'"') {
                    // Escaped `""` inside quoted field -> scan full quoted text run including `""`
                    let style_id = csv_cell_style_id(ids, state.col_idx, state.is_header);
                    let mut end = pos + 2;
                    while end < bytes.len() {
                        if bytes[end] == b'"' {
                            if bytes.get(end + 1) == Some(&b'"') {
                                end += 2;
                                continue;
                            }
                            break;
                        }
                        end += line[end..].chars().next().map_or(1, char::len_utf8);
                    }
                    emitter.push_id(end - pos, style_id);
                    pos = end;
                } else {
                    emitter.push_id(1, ids.punct);
                    pos += 1;
                    state.in_quotes = false;
                }
            } else {
                let style_id = csv_cell_style_id(ids, state.col_idx, state.is_header);
                let mut end = pos;
                while end < bytes.len() {
                    if bytes[end] == b'"' {
                        if bytes.get(end + 1) == Some(&b'"') {
                            end += 2;
                            continue;
                        }
                        break;
                    }
                    end += line[end..].chars().next().map_or(1, char::len_utf8);
                }
                emitter.push_id(end - pos, style_id);
                pos = end;
            }
        } else if state.at_field_start && bytes[pos] == b'"' {
            emitter.push_id(1, ids.punct);
            pos += 1;
            state.in_quotes = true;
            state.at_field_start = false;
        } else if bytes[pos] == delim {
            emitter.push_id(1, ids.punct);
            pos += 1;
            state.col_idx += 1;
            state.at_field_start = true;
        } else {
            let style_id = csv_cell_style_id(ids, state.col_idx, state.is_header);
            let mut end = pos;
            while end < bytes.len() {
                if bytes[end] == delim {
                    break;
                }
                end += line[end..].chars().next().map_or(1, char::len_utf8);
            }
            emitter.push_id(end - pos, style_id);
            pos = end;
            state.at_field_start = false;
        }
    }

    if !nl.is_empty() {
        emitter.push_id(nl.len(), ids.base);
        if !state.in_quotes {
            state.is_header = false;
            state.col_idx = 0;
            state.at_field_start = true;
        }
    }
}

#[cfg(test)]
pub(crate) mod test_helpers {
    use crate::model::{
        EditorColors, PopupColors, PreviewColors, RgbColor, ThemeMode, ThemePalette, UiColors,
    };

    pub fn dummy_palette() -> ThemePalette {
        let c = |r, g, b| RgbColor::rgb(r, g, b);
        ThemePalette {
            id: "test".to_owned(),
            name: "Test".to_owned(),
            mode: ThemeMode::Dark,
            syntect_theme: "base16-ocean.dark".to_owned(),
            ui: UiColors {
                bg_app: c(20, 22, 26),
                bg_panel: c(26, 29, 35),
                bg_toolbar: c(30, 34, 40),
                bg_elevated: c(36, 40, 48),
                border: c(60, 66, 78),
                text_primary: c(220, 224, 232),
                text_muted: c(140, 148, 162),
                accent: c(97, 175, 239),
                accent_text: c(255, 255, 255),
                selection_bg: c(62, 68, 81),
                hover_bg: c(44, 49, 58),
                danger: c(224, 108, 117),
                success: c(152, 195, 121),
                warning: c(229, 192, 123),
            },
            editor: EditorColors {
                bg: c(24, 27, 32),
                gutter_bg: c(20, 23, 28),
                gutter_text: c(100, 108, 120),
                active_line_bg: c(34, 38, 46),
                text: c(212, 217, 226),
                heading: c(224, 108, 117),
                bold: c(229, 192, 123),
                italic: c(198, 120, 221),
                strikethrough: c(130, 137, 151),
                inline_code_fg: c(152, 195, 121),
                inline_code_bg: c(42, 47, 56),
                code_fence: c(86, 182, 194),
                link_text: c(97, 175, 239),
                link_url: c(130, 137, 151),
                blockquote: c(152, 160, 175),
                list_marker: c(209, 154, 102),
                punctuation: c(110, 118, 130),
                caret: c(97, 175, 239),
                selection: c(62, 68, 81),
            },
            preview: PreviewColors {
                bg: c(24, 27, 32),
                text: c(212, 217, 226),
                heading: c(255, 255, 255),
                link: c(97, 175, 239),
                inline_code_fg: c(152, 195, 121),
                inline_code_bg: c(42, 47, 56),
                code_block_bg: c(30, 34, 41),
                code_block_border: c(60, 66, 78),
                blockquote_border: c(97, 175, 239),
                blockquote_bg: c(30, 34, 42),
                table_header_bg: c(36, 40, 48),
                table_stripe_bg: c(28, 32, 39),
                table_border: c(60, 66, 78),
                hr: c(60, 66, 78),
                callout_note: c(97, 175, 239),
                callout_tip: c(152, 195, 121),
                callout_important: c(198, 120, 221),
                callout_warning: c(229, 192, 123),
                callout_caution: c(224, 108, 117),
            },
            popup: PopupColors {
                bg: c(32, 36, 44),
                border: c(68, 75, 88),
                selected_bg: c(54, 62, 76),
                text: c(220, 224, 232),
                detail_text: c(140, 148, 162),
                badge_snippet: c(198, 120, 221),
                badge_heading: c(224, 108, 117),
                badge_lang: c(86, 182, 194),
                badge_path: c(152, 195, 121),
                badge_emoji: c(229, 192, 123),
                badge_syntax: c(97, 175, 239),
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::test_helpers::dummy_palette;
    use super::*;

    fn assert_layout_job_contiguous(text: &str, job: &LayoutJob) {
        assert_eq!(job.text, text);
        job.debug_sanity_check();
        assert!(!job.sections.is_empty());
        let mut expected_start = 0usize;
        for section in &job.sections {
            assert_eq!(section.byte_range.start.0, expected_start);
            assert!(section.byte_range.end.0 >= section.byte_range.start.0);
            assert!(text.is_char_boundary(section.byte_range.start.0));
            assert!(text.is_char_boundary(section.byte_range.end.0));
            expected_start = section.byte_range.end.0;
        }
        assert_eq!(expected_start, text.len());
    }

    #[test]
    fn empty_text_produces_valid_layout_job() {
        let palette = dummy_palette();
        let job = build_markdown_layout_job("", 400.0, &palette, ZoomState::default());
        assert_layout_job_contiguous("", &job);
    }

    #[test]
    fn complex_markdown_with_utf8_emoji_and_cjk_is_contiguous() {
        let palette = dummy_palette();
        let md = "\
# 🚀 标题 One\n\
## Subheading **粗体** *斜体* ~~删除线~~ `code` [链接](https://example.com/a_(b))\n\
> 引用文本 *with italic* and ![图](pic/中文 🚀.png)\n\
- [x] 任务完成 🚀\n\
1. 有序列表 `inline_code`\n\
---\n\
```rust\n\
fn main() { println!(\"你好 🌍\"); }\n\
```\n\
~~~python\n\
print('unclosed fence')\n\
snake_case_identifier_not_italic and _italic_!\r\n\
Trailing line without newline";

        let job = build_markdown_layout_job(md, 640.0, &palette, ZoomState::new(1.2));
        assert_layout_job_contiguous(md, &job);
        assert!((job.wrap.max_width - 640.0).abs() < f32::EPSILON);
    }

    #[test]
    fn fenced_code_blocks_toggle_and_style_properly() {
        let palette = dummy_palette();
        let md = "```rust\n# not a heading\n```\n# real heading\n";
        let job = build_markdown_layout_job(md, 500.0, &palette, ZoomState::default());
        assert_layout_job_contiguous(md, &job);

        let not_heading_byte = md.find("# not a heading").unwrap();
        let not_heading_fmt = job.format_at_byte(egui::text::ByteIndex(not_heading_byte));
        assert_eq!(not_heading_fmt.color, palette.editor.inline_code_fg.to_color32());

        let real_heading_byte = md.find("real heading").unwrap();
        let real_heading_fmt = job.format_at_byte(egui::text::ByteIndex(real_heading_byte));
        assert_eq!(real_heading_fmt.color, palette.editor.heading.to_color32());
    }

    #[test]
    fn unclosed_inline_markers_and_partial_utf8_do_not_panic() {
        let palette = dummy_palette();
        let cases = [
            "**unclosed bold 🚀",
            "__unclosed __ 世界",
            "*unclosed italic",
            "_unclosed_word_测试",
            "~~unclosed strike",
            "`unclosed code `` backtick",
            "[unclosed link](https://foo",
            "![broken image](no_paren",
            "\\*escaped\\* `code` foo_bar_baz 🚀✨🎉",
            "***\n___\n---\n###\n> > nested quote\n123. item\n",
        ];
        for case in cases {
            let job = build_markdown_layout_job(case, 300.0, &palette, ZoomState::default());
            assert_layout_job_contiguous(case, &job);
        }
    }

    #[test]
    fn heading_levels_scale_above_base_for_h1_to_h3() {
        let palette = dummy_palette();
        let md = "# H1\n## H2\n### H3\n#### H4\n";
        let job = build_markdown_layout_job(md, 500.0, &palette, ZoomState::default());
        assert_layout_job_contiguous(md, &job);

        let s1 = job.format_at_byte(egui::text::ByteIndex(md.find("H1").unwrap())).font_id.size;
        let s2 = job.format_at_byte(egui::text::ByteIndex(md.find("H2").unwrap())).font_id.size;
        let s3 = job.format_at_byte(egui::text::ByteIndex(md.find("H3").unwrap())).font_id.size;
        let s4 = job.format_at_byte(egui::text::ByteIndex(md.find("H4").unwrap())).font_id.size;
        assert!(s1 > s2 && s2 > s3 && s3 > s4);
    }

    #[test]
    fn plain_text_layout_job_is_single_section_and_contiguous() {
        let palette = dummy_palette();
        for text in ["", "plain 🚀\r\n中文 lines\nlast"] {
            let job = build_layout_job(
                text,
                FileType::PlainText,
                CsvDelimiter::Auto,
                true,
                500.0,
                &palette,
                ZoomState::default(),
            );
            assert_layout_job_contiguous(text, &job);
            assert_eq!(job.sections.len(), 1);
            assert_eq!(job.sections[0].format.color, palette.editor.text.to_color32());
        }
    }

    #[test]
    fn json_layout_job_is_contiguous_and_handles_unicode_crlf_and_unclosed() {
        let palette = dummy_palette();
        let cases = [
            "",
            "{\"键 🚀\": \"值\\n\\u0041\", \"num\": -12.34e+5, \"ok\": true, \"no\": false, \"nil\": null}\r\n",
            "{\"unclosed\": \"hello 世界 🚀 \\\"escaped",
            "{ invalid_ident: trueish, bad: @#$ 🚀 - . 12. 1e+ }",
        ];
        for case in cases {
            let job = build_layout_job(
                case,
                FileType::Json,
                CsvDelimiter::Auto,
                true,
                500.0,
                &palette,
                ZoomState::default(),
            );
            assert_layout_job_contiguous(case, &job);
        }
    }

    #[test]
    fn json_highlights_keys_values_escapes_primitives_and_errors_distinctly() {
        let palette = dummy_palette();
        let json = "{\"name\": \"hi\\n\\u1234\", \"count\": -42.5, \"flag\": true, \"off\": false, \"empty\": null, \"err\": oops}";
        let job = build_layout_job(
            json,
            FileType::Json,
            CsvDelimiter::Auto,
            true,
            800.0,
            &palette,
            ZoomState::default(),
        );
        assert_layout_job_contiguous(json, &job);

        let key_fmt = job.format_at_byte(egui::text::ByteIndex(json.find("\"name\"").unwrap()));
        assert_eq!(key_fmt.color, palette.editor.heading.to_color32());
        assert_eq!(key_fmt.coords, bold_coords());

        let val_fmt = job.format_at_byte(egui::text::ByteIndex(json.find("hi").unwrap()));
        assert_eq!(val_fmt.color, palette.editor.inline_code_fg.to_color32());

        let esc_n_fmt = job.format_at_byte(egui::text::ByteIndex(json.find("\\n").unwrap()));
        assert_eq!(esc_n_fmt.color, palette.editor.code_fence.to_color32());

        let esc_u_fmt = job.format_at_byte(egui::text::ByteIndex(json.find("\\u1234").unwrap()));
        assert_eq!(esc_u_fmt.color, palette.editor.code_fence.to_color32());

        let num_fmt = job.format_at_byte(egui::text::ByteIndex(json.find("-42.5").unwrap()));
        assert_eq!(num_fmt.color, palette.editor.list_marker.to_color32());

        let true_fmt = job.format_at_byte(egui::text::ByteIndex(json.find("true").unwrap()));
        assert_eq!(true_fmt.color, palette.editor.italic.to_color32());
        assert!(!true_fmt.italics);

        let false_fmt = job.format_at_byte(egui::text::ByteIndex(json.find("false").unwrap()));
        assert_eq!(false_fmt.color, palette.editor.italic.to_color32());
        assert!(!false_fmt.italics);

        let null_fmt = job.format_at_byte(egui::text::ByteIndex(json.find("null").unwrap()));
        assert_eq!(null_fmt.color, palette.editor.bold.to_color32());

        let err_fmt = job.format_at_byte(egui::text::ByteIndex(json.find("oops").unwrap()));
        assert_eq!(err_fmt.color, palette.ui.danger.to_color32());
        assert_eq!(err_fmt.underline.color, palette.ui.danger.to_color32());

        let brace_fmt = job.format_at_byte(egui::text::ByteIndex(0));
        assert_eq!(brace_fmt.color, palette.editor.punctuation.to_color32());
    }

    #[test]
    fn xml_layout_job_is_contiguous_and_handles_multiline_unicode_and_unclosed() {
        let palette = dummy_palette();
        let cases = [
            "",
            "<?xml version=\"1.0\"?>\r\n<!DOCTYPE note>\n<!-- multi\nline 🚀 comment -->\n<note id=\"1\" label='中文 &amp; 🚀'>\n  <![CDATA[raw <tag> 世界]]>\n  Hello &lt;&#123;&#x1F;&amp;\n</note>",
            "<!-- unclosed comment 🚀\nnext line",
            "<![CDATA[unclosed cdata 世界",
            "<unclosed attr=\"multiline\nval &amp; end",
        ];
        for case in cases {
            let job = build_layout_job(
                case,
                FileType::Xml,
                CsvDelimiter::Auto,
                true,
                600.0,
                &palette,
                ZoomState::default(),
            );
            assert_layout_job_contiguous(case, &job);
        }
    }

    #[test]
    fn xml_highlights_tags_attrs_values_comments_cdata_and_entities() {
        let palette = dummy_palette();
        let xml = "<?xml version=\"1.0\"?>\n<!DOCTYPE doc>\n<!-- note\ncomment -->\n<item id=\"42\" tip='a&amp;b'>Hi &#x1F; <![CDATA[raw]]></item>";
        let job = build_layout_job(
            xml,
            FileType::Xml,
            CsvDelimiter::Auto,
            true,
            800.0,
            &palette,
            ZoomState::default(),
        );
        assert_layout_job_contiguous(xml, &job);

        let pi_fmt = job.format_at_byte(egui::text::ByteIndex(xml.find("<?xml").unwrap()));
        assert_eq!(pi_fmt.color, palette.editor.italic.to_color32());

        let decl_fmt = job.format_at_byte(egui::text::ByteIndex(xml.find("<!DOCTYPE").unwrap()));
        assert_eq!(decl_fmt.color, palette.editor.code_fence.to_color32());

        let comment_fmt = job.format_at_byte(egui::text::ByteIndex(xml.find("comment").unwrap()));
        assert_eq!(comment_fmt.color, palette.editor.blockquote.to_color32());
        assert!(comment_fmt.italics);

        let tag_fmt = job.format_at_byte(egui::text::ByteIndex(xml.find("item").unwrap()));
        assert_eq!(tag_fmt.color, palette.editor.heading.to_color32());
        assert_eq!(tag_fmt.coords, bold_coords());

        let attr_name_fmt = job.format_at_byte(egui::text::ByteIndex(xml.find("id").unwrap()));
        assert_eq!(attr_name_fmt.color, palette.editor.bold.to_color32());

        let attr_val_fmt = job.format_at_byte(egui::text::ByteIndex(xml.find("\"42\"").unwrap()));
        assert_eq!(attr_val_fmt.color, palette.editor.inline_code_fg.to_color32());

        let attr_ent_fmt = job.format_at_byte(egui::text::ByteIndex(xml.find("&amp;").unwrap()));
        assert_eq!(attr_ent_fmt.color, palette.editor.code_fence.to_color32());

        let text_fmt = job.format_at_byte(egui::text::ByteIndex(xml.find("Hi").unwrap()));
        assert_eq!(text_fmt.color, palette.editor.text.to_color32());

        let out_ent_fmt = job.format_at_byte(egui::text::ByteIndex(xml.find("&#x1F;").unwrap()));
        assert_eq!(out_ent_fmt.color, palette.editor.code_fence.to_color32());

        let cdata_fmt = job.format_at_byte(egui::text::ByteIndex(xml.find("raw").unwrap()));
        assert_eq!(cdata_fmt.color, palette.editor.code_fence.to_color32());
    }

    #[test]
    fn csv_layout_job_is_contiguous_and_handles_rainbow_headers_and_multiline_quotes() {
        let palette = dummy_palette();
        let csv = "c0,c1,c2,c3,c4,c5,c6\r\nv0,\"lineA\nlineB,still_c1 \"\"q\"\"\",v2,v3,v4,🚀中文,v6\n\"unclosed";
        let job = build_layout_job(
            csv,
            FileType::Csv,
            CsvDelimiter::Comma,
            true,
            800.0,
            &palette,
            ZoomState::default(),
        );
        assert_layout_job_contiguous(csv, &job);

        // Header row is bold; body row is not bold
        let h0 = job.format_at_byte(egui::text::ByteIndex(csv.find("c0").unwrap()));
        let h1 = job.format_at_byte(egui::text::ByteIndex(csv.find("c1").unwrap()));
        let h2 = job.format_at_byte(egui::text::ByteIndex(csv.find("c2").unwrap()));
        let h3 = job.format_at_byte(egui::text::ByteIndex(csv.find("c3").unwrap()));
        let h4 = job.format_at_byte(egui::text::ByteIndex(csv.find("c4").unwrap()));
        let h5 = job.format_at_byte(egui::text::ByteIndex(csv.find("c5").unwrap()));
        let h6 = job.format_at_byte(egui::text::ByteIndex(csv.find("c6").unwrap()));

        assert_eq!(h0.coords, bold_coords());
        assert_eq!(h1.coords, bold_coords());
        assert_eq!(h0.color, palette.editor.text.to_color32());
        assert_eq!(h1.color, palette.editor.link_text.to_color32());
        assert_eq!(h2.color, palette.editor.inline_code_fg.to_color32());
        assert_eq!(h3.color, palette.editor.bold.to_color32());
        assert_eq!(h4.color, palette.editor.italic.to_color32());
        assert_eq!(h5.color, palette.editor.code_fence.to_color32());
        // Column 6 wraps back to column 0 color
        assert_eq!(h6.color, palette.editor.text.to_color32());

        let b0 = job.format_at_byte(egui::text::ByteIndex(csv.find("v0").unwrap()));
        assert_ne!(b0.coords, bold_coords());
        assert_eq!(b0.color, palette.editor.text.to_color32());

        // Multi-line quoted cell keeps col_idx == 1 across embedded `\n` and `,`
        let line_a = job.format_at_byte(egui::text::ByteIndex(csv.find("lineA").unwrap()));
        let line_b = job.format_at_byte(egui::text::ByteIndex(csv.find("lineB").unwrap()));
        let still_c1 = job.format_at_byte(egui::text::ByteIndex(csv.find("still_c1").unwrap()));
        assert_eq!(line_a.color, palette.editor.link_text.to_color32());
        assert_eq!(line_b.color, palette.editor.link_text.to_color32());
        assert_eq!(still_c1.color, palette.editor.link_text.to_color32());
        assert_ne!(line_b.coords, bold_coords());

        // Delimiter comma and opening quote are punctuation
        let comma_fmt = job.format_at_byte(egui::text::ByteIndex(csv.find(',').unwrap()));
        assert_eq!(comma_fmt.color, palette.editor.punctuation.to_color32());
        let open_q_fmt = job.format_at_byte(egui::text::ByteIndex(csv.find('"').unwrap()));
        assert_eq!(open_q_fmt.color, palette.editor.punctuation.to_color32());

        // When csv_has_header is false, row 0 is not bolded
        let no_hdr_job = build_layout_job(
            "a;b\n1;2",
            FileType::Csv,
            CsvDelimiter::Semicolon,
            false,
            800.0,
            &palette,
            ZoomState::default(),
        );
        assert_layout_job_contiguous("a;b\n1;2", &no_hdr_job);
        assert_ne!(
            no_hdr_job.format_at_byte(egui::text::ByteIndex(0)).coords,
            bold_coords()
        );
        assert_eq!(
            no_hdr_job.format_at_byte(egui::text::ByteIndex(1)).color,
            palette.editor.punctuation.to_color32()
        );
        assert_eq!(
            no_hdr_job.format_at_byte(egui::text::ByteIndex(2)).color,
            palette.editor.link_text.to_color32()
        );

        // Empty CSV
        let empty_job = build_layout_job(
            "",
            FileType::Csv,
            CsvDelimiter::Auto,
            true,
            400.0,
            &palette,
            ZoomState::default(),
        );
        assert_layout_job_contiguous("", &empty_job);
    }

    fn assert_jobs_equivalent(text: &str, incremental: &LayoutJob, full: &LayoutJob) {
        assert_layout_job_contiguous(text, incremental);
        assert_layout_job_contiguous(text, full);
        assert_eq!(incremental.sections, full.sections);
    }

    #[test]
    fn incremental_code_matches_full_lex_and_stays_local() {
        use crate::model::CodeLang;
        let palette = dummy_palette();
        let zoom = ZoomState::default();
        let build = |hl: &mut IncrementalHighlighter, text: &str, lang: CodeLang| {
            hl.build_layout_job(
                text,
                FileType::Code(lang),
                CsvDelimiter::Auto,
                true,
                600.0,
                &palette,
                zoom,
            )
        };

        // A plain edit re-lexes one line; opening a comment propagates to the end.
        let mut hl = IncrementalHighlighter::new();
        let mut lines = vec!["let x = \"é\"; // 🚀\r\n".to_owned(); 200];
        build(&mut hl, &lines.concat(), CodeLang::Rust);
        lines[100] = "let y = 2;\r\n".to_owned();
        build(&mut hl, &lines.concat(), CodeLang::Rust);
        assert_eq!(hl.last_stats().relexed_lines, 1);
        lines[100] = "/* open\r\n".to_owned();
        build(&mut hl, &lines.concat(), CodeLang::Rust);
        assert_eq!(hl.last_stats().relexed_lines, 100);

        // Switching language must not reuse the previous language's spans.
        let text = "# fn def\n";
        let as_rust = build(&mut hl, text, CodeLang::Rust);
        let as_python = build(&mut hl, text, CodeLang::Python);
        assert_ne!(as_rust.sections, as_python.sections);

        // Random edits always converge to what a full lex produces.
        let pieces = [
            "/*", "*/", "\"", "'", "`", "\"\"\"", "r#\"", "\"#", "<<E", "E", "<!--", "-->",
            "<script>", "</script>", "<#", "#>", "@\"", "\n", "\n", "\r\n", "é", "x ", "#", "\\",
        ];
        let mut seed = 7u32;
        let mut next = |n: usize| {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (seed >> 16) as usize % n
        };
        for &lang in CodeLang::ALL {
            let mut hl = IncrementalHighlighter::new();
            let mut tokens: Vec<&str> = Vec::new();
            for _ in 0..120 {
                let at = next(tokens.len() + 1);
                if tokens.len() > 30 || (at < tokens.len() && next(3) == 0) {
                    tokens.remove(at.min(tokens.len() - 1));
                } else {
                    tokens.insert(at, pieces[next(pieces.len())]);
                }
                let text = tokens.concat();
                if text.is_empty() {
                    continue;
                }
                let incremental = build(&mut hl, &text, lang);
                let full = build(&mut IncrementalHighlighter::new(), &text, lang);
                assert_jobs_equivalent(&text, &incremental, &full);
            }
        }
    }

    #[test]
    fn incremental_markdown_relexes_only_dirty_and_propagated_lines() {
        let palette = dummy_palette();
        let zoom = ZoomState::default();
        let mut hl = IncrementalHighlighter::new();

        let mut lines: Vec<String> = (0..200)
            .map(|i| format!("Line {i}: **bold** and `code_{i}` 🚀\n"))
            .collect();
        let text0: String = lines.concat();
        let job0 = hl.build_layout_job(
            &text0,
            FileType::Markdown,
            CsvDelimiter::Auto,
            true,
            600.0,
            &palette,
            zoom,
        );
        assert_eq!(hl.last_stats().total_lines, 200);
        assert_eq!(hl.last_stats().relexed_lines, 200);
        assert!(!hl.last_stats().was_incremental);
        assert_layout_job_contiguous(&text0, &job0);

        // Wrap-width-only change re-lexes 0 lines.
        let job_wrap = hl.build_layout_job(
            &text0,
            FileType::Markdown,
            CsvDelimiter::Auto,
            true,
            900.0,
            &palette,
            zoom,
        );
        assert_eq!(hl.last_stats().relexed_lines, 0);
        assert!(hl.last_stats().was_incremental);
        assert!((job_wrap.wrap.max_width - 900.0).abs() < f32::EPSILON);

        // Single-line edit in the middle re-lexes only 1 line.
        lines[100] = "Line 100: **edited** *italic* [link](https://example.com) 中文\n".to_owned();
        let text1: String = lines.concat();
        let job1 = hl.build_layout_job(
            &text1,
            FileType::Markdown,
            CsvDelimiter::Auto,
            true,
            900.0,
            &palette,
            zoom,
        );
        let full1 = build_markdown_layout_job(&text1, 900.0, &palette, zoom);
        assert_eq!(hl.last_stats().relexed_lines, 1);
        assert!(hl.last_stats().was_incremental);
        assert_jobs_equivalent(&text1, &job1, &full1);

        // Splitting a line with `\n` re-lexes only 2 lines.
        lines[50] = "Split first half\nSplit second half\n".to_owned();
        let text2: String = lines.concat();
        let job2 = hl.build_layout_job(
            &text2,
            FileType::Markdown,
            CsvDelimiter::Auto,
            true,
            900.0,
            &palette,
            zoom,
        );
        let full2 = build_markdown_layout_job(&text2, 900.0, &palette, zoom);
        assert_eq!(hl.last_stats().relexed_lines, 2);
        assert_jobs_equivalent(&text2, &job2, &full2);

        // Joining two lines (deleting `\n`) re-lexes only 1 line.
        lines[50] = "Split first halfSplit second half\n".to_owned();
        let text3: String = lines.concat();
        let job3 = hl.build_layout_job(
            &text3,
            FileType::Markdown,
            CsvDelimiter::Auto,
            true,
            900.0,
            &palette,
            zoom,
        );
        let full3 = build_markdown_layout_job(&text3, 900.0, &palette, zoom);
        assert_eq!(hl.last_stats().relexed_lines, 1);
        assert_jobs_equivalent(&text3, &job3, &full3);

        // Opening and closing a fenced code block propagates only through the closing fence.
        lines[20] = "```rust\n".to_owned();
        lines[25] = "```\n".to_owned();
        let text4: String = lines.concat();
        let job4 = hl.build_layout_job(
            &text4,
            FileType::Markdown,
            CsvDelimiter::Auto,
            true,
            900.0,
            &palette,
            zoom,
        );
        let full4 = build_markdown_layout_job(&text4, 900.0, &palette, zoom);
        assert_eq!(hl.last_stats().relexed_lines, 6);
        assert_jobs_equivalent(&text4, &job4, &full4);

        // Toggling the opening fence off propagates ONLY lines 20..=25 (6 lines), not lines 26..200.
        lines[20] = "plain line 20\n".to_owned();
        let text5: String = lines.concat();
        let job5 = hl.build_layout_job(
            &text5,
            FileType::Markdown,
            CsvDelimiter::Auto,
            true,
            900.0,
            &palette,
            zoom,
        );
        let full5 = build_markdown_layout_job(&text5, 900.0, &palette, zoom);
        // Line 25 is now an opening fence (` ``` `), so state diverges onward from 25; restore 25 too:
        assert_jobs_equivalent(&text5, &job5, &full5);

        lines[25] = "plain line 25\n".to_owned();
        let text6: String = lines.concat();
        let job6 = hl.build_layout_job(
            &text6,
            FileType::Markdown,
            CsvDelimiter::Auto,
            true,
            900.0,
            &palette,
            zoom,
        );
        let full6 = build_markdown_layout_job(&text6, 900.0, &palette, zoom);
        assert_jobs_equivalent(&text6, &job6, &full6);

        // Put back a bounded fence on 20..=25, then delete a line inside it -> at most 1 line
        // re-lexed (0 when the removed line doesn't share a prefix with the next line).
        lines[20] = "```rust\n".to_owned();
        lines[22] = "fn unique_body() {}\n".to_owned();
        lines[25] = "```\n".to_owned();
        let text7: String = lines.concat();
        let _ = hl.build_layout_job(
            &text7,
            FileType::Markdown,
            CsvDelimiter::Auto,
            true,
            900.0,
            &palette,
            zoom,
        );
        lines.remove(22);
        let text8: String = lines.concat();
        let job8 = hl.build_layout_job(
            &text8,
            FileType::Markdown,
            CsvDelimiter::Auto,
            true,
            900.0,
            &palette,
            zoom,
        );
        let full8 = build_markdown_layout_job(&text8, 900.0, &palette, zoom);
        assert_eq!(hl.last_stats().relexed_lines, 0);
        assert_jobs_equivalent(&text8, &job8, &full8);
    }

    #[test]
    fn incremental_xml_json_csv_match_full_across_multiline_state_and_edge_edits() {
        let palette = dummy_palette();
        let zoom = ZoomState::default();

        // --- XML ---
        let mut xml_hl = IncrementalHighlighter::new();
        let xml_steps = [
            "<root>\n  <a id=\"1\">one</a>\n  <b>two</b>\n  <c>three</c>\n</root>",
            "<root>\n  <!-- <a id=\"1\">one</a>\n  <b>two</b>\n  <c>three</c> -->\n</root>",
            "<root>\n  <!-- <a id=\"1\">one</a>\n  <b>edited</b>\n  <c>three</c> -->\n</root>",
            "<root>\n  <a id=\"1\">one</a>\n  <b>edited</b>\n  <c>three</c>\n</root>",
            "<root>\r\n  <tag attr=\"multi\r\nline &amp; 🚀\"/>\r\n</root>",
            "<root>\n  <tag attr=\"single &amp; 🚀\"/>\n</root>",
            "",
            "<a/>",
        ];
        for (idx, step) in xml_steps.iter().enumerate() {
            let inc = xml_hl.build_layout_job(
                step,
                FileType::Xml,
                CsvDelimiter::Auto,
                true,
                700.0,
                &palette,
                zoom,
            );
            let full = build_layout_job(
                step,
                FileType::Xml,
                CsvDelimiter::Auto,
                true,
                700.0,
                &palette,
                zoom,
            );
            assert_jobs_equivalent(step, &inc, &full);
            if idx == 2 {
                assert_eq!(xml_hl.last_stats().relexed_lines, 1);
            }
        }

        // --- JSON (including cross-line `"key"\n:` lookahead and multiline unclosed strings) ---
        let mut json_hl = IncrementalHighlighter::new();
        let json_steps = [
            "{\n  \"a\": 1,\n  \"b\"\n  : true,\n  \"c\": \"hi\"\n}",
            // Remove `:` on line 3 -> line 2 (`"b"`) must turn from key to string!
            "{\n  \"a\": 1,\n  \"b\"\n  , true,\n  \"c\": \"hi\"\n}",
            // Put `:` back -> line 2 (`"b"`) must turn back into key!
            "{\n  \"a\": 1,\n  \"b\"\n  : true,\n  \"c\": \"hi\"\n}",
            // Edit inside line 4 only -> re-lexes only 1 line.
            "{\n  \"a\": 1,\n  \"b\"\n  : true,\n  \"c\": \"hello\\n🚀\"\n}",
            // Unclosed multiline string with escaped EOL.
            "{\n  \"a\": \"open\\\nstill string\"\n}",
            // Close the string on line 1.
            "{\n  \"a\": \"closed\",\n  \"b\": null\n}",
        ];
        for (idx, step) in json_steps.iter().enumerate() {
            let inc = json_hl.build_layout_job(
                step,
                FileType::Json,
                CsvDelimiter::Auto,
                true,
                700.0,
                &palette,
                zoom,
            );
            let full = build_layout_job(
                step,
                FileType::Json,
                CsvDelimiter::Auto,
                true,
                700.0,
                &palette,
                zoom,
            );
            assert_jobs_equivalent(step, &inc, &full);
            if idx == 3 {
                assert_eq!(json_hl.last_stats().relexed_lines, 1);
            }
        }

        // --- CSV (including multiline quoted cell propagation and CRLF/EOF edits) ---
        let mut csv_hl = IncrementalHighlighter::new();
        let csv_steps = [
            "h0,h1,h2\r\na,b,c\r\nd,e,f\r\ng,h,i",
            "h0,h1,h2\r\na,\"b\r\nd,e\",f\r\ng,h,i",
            "h0,h1,h2\r\na,\"b\r\nd,e\",f\r\ng,edited,i",
            "h0,h1,h2\r\na,\"b\r\nd,e\",f\r\ng,edited,i_tail",
            "h0;h1;h2\n1;2;3\n4;5;6",
        ];
        for (idx, step) in csv_steps.iter().enumerate() {
            let inc = csv_hl.build_layout_job(
                step,
                FileType::Csv,
                CsvDelimiter::Auto,
                true,
                700.0,
                &palette,
                zoom,
            );
            let full = build_layout_job(
                step,
                FileType::Csv,
                CsvDelimiter::Auto,
                true,
                700.0,
                &palette,
                zoom,
            );
            assert_jobs_equivalent(step, &inc, &full);
            if idx == 2 || idx == 3 {
                assert_eq!(csv_hl.last_stats().relexed_lines, 1);
            }
        }
    }

    #[test]
    fn incremental_highlighter_propagates_custom_editor_font_family() {
        let palette = test_helpers::dummy_palette();
        let zoom = ZoomState::default();
        let custom_family = crate::fonts::editor_font_family();

        let mut hl = IncrementalHighlighter::new();
        hl.set_font_family(custom_family.clone());

        for (ft, sample) in [
            (FileType::Markdown, "# Title\nSome **bold** and `code` text.\n"),
            (FileType::Json, "{\"key\": 42, \"ok\": true}\n"),
            (FileType::Code(crate::model::CodeLang::Rust), "fn main() { let x = 1; }\n"),
            (FileType::PlainText, "plain text line\n"),
        ] {
            let job = hl.build_layout_job(
                sample,
                ft,
                CsvDelimiter::Auto,
                true,
                800.0,
                &palette,
                zoom,
            );
            assert!(!job.sections.is_empty(), "expected sections for {ft:?}");
            for section in &job.sections {
                assert_eq!(
                    section.format.font_id.family, custom_family,
                    "all editor sections for {ft:?} must use the configured editor font family"
                );
            }
        }
    }

    #[test]
    fn bracket_data_skips_strings_and_comments_and_follows_edits() {
        use crate::model::CodeLang;
        let palette = dummy_palette();
        let zoom = ZoomState::default();
        let lex = |hl: &mut IncrementalHighlighter, text: &str, ft: FileType| {
            hl.build_layout_job(text, ft, CsvDelimiter::Auto, true, 600.0, &palette, zoom);
        };
        let rust = FileType::Code(CodeLang::Rust);

        let mut hl = IncrementalHighlighter::new();
        let text = "fn a() {\n    let s = \"}\"; // }\n    /* { */\n}\n";
        lex(&mut hl, text, rust);
        let open = text.find('{').unwrap();
        let got = hl.bracket_highlight(text, open).unwrap();
        assert_eq!(got.pair, Some((open, text.rfind('}').unwrap())));
        // Text the highlighter has not seen gives nothing rather than wrong offsets.
        assert_eq!(hl.bracket_highlight("fn b() {}", 0), None);

        // After an incremental edit turns the comment into code, the outer `{` is unmatched.
        let edited = text.replace("/* { */", "{ /* */");
        lex(&mut hl, &edited, rust);
        assert!(hl.last_stats().was_incremental);
        let got = hl.bracket_highlight(&edited, open).unwrap();
        assert_eq!(got.unmatched, Some(open));
        assert_eq!(hl.bracket_jump_target(&edited, open), None);
    }

    #[test]
    fn bracket_data_for_json_python_and_unsupported_types() {
        use crate::model::CodeLang;
        let palette = dummy_palette();
        let zoom = ZoomState::default();
        let lex = |hl: &mut IncrementalHighlighter, text: &str, ft: FileType| {
            hl.build_layout_job(text, ft, CsvDelimiter::Auto, true, 600.0, &palette, zoom);
        };

        let mut hl = IncrementalHighlighter::new();
        let json = "{\"a\": \"[}\", \"b\": [1, 2]}";
        lex(&mut hl, json, FileType::Json);
        let got = hl.bracket_highlight(json, 0).unwrap();
        assert_eq!(got.pair, Some((0, json.len() - 1)));

        let py = "def f():\n    x = (1,\n         2)\n    y\n";
        lex(&mut hl, py, FileType::Code(CodeLang::Python));
        assert!(hl.uses_indent_blocks());
        let caret = py.find("    y").unwrap() + 5;
        let scope = hl.bracket_highlight(py, caret).unwrap().scope.unwrap();
        assert_eq!(scope.top, 0);
        assert!(scope.include_bottom_line);

        let html = "<div>(x)</div>";
        lex(&mut hl, html, FileType::Code(CodeLang::Html));
        assert_eq!(hl.bracket_highlight(html, 5), None);
        let md = "(x)";
        lex(&mut hl, md, FileType::Markdown);
        assert_eq!(hl.bracket_highlight(md, 0), None);
    }
}
