use std::collections::HashMap;
use std::hash::{Hash, Hasher};

use egui::Color32;

use crate::model::ThemePalette;
use crate::preview::code_lexer::{CodeState, CodeTokenKind, LangKind, scan_code_line};

const MAX_CACHE_ENTRIES: usize = 256;

pub type HighlightedLine = Vec<(Color32, String)>;

#[derive(Debug, Clone, Copy)]
struct CodeColors {
    plain: Color32,
    keyword: Color32,
    ty: Color32,
    string: Color32,
    number: Color32,
    comment: Color32,
    func: Color32,
    punct: Color32,
}

impl CodeColors {
    fn from_palette(palette: &ThemePalette) -> Self {
        Self {
            plain: palette.preview.text.to_color32(),
            keyword: palette.editor.italic.to_color32(),
            ty: palette.editor.heading.to_color32(),
            string: palette.editor.inline_code_fg.to_color32(),
            number: palette.editor.list_marker.to_color32(),
            comment: palette.editor.blockquote.to_color32(),
            func: palette.editor.link_text.to_color32(),
            punct: palette.editor.punctuation.to_color32(),
        }
    }

    fn get(self, kind: CodeTokenKind) -> Color32 {
        match kind {
            CodeTokenKind::Plain => self.plain,
            CodeTokenKind::Keyword => self.keyword,
            CodeTokenKind::Type => self.ty,
            CodeTokenKind::String => self.string,
            CodeTokenKind::Number => self.number,
            CodeTokenKind::Comment => self.comment,
            CodeTokenKind::Func => self.func,
            CodeTokenKind::Punct => self.punct,
        }
    }

    fn from_theme_name(name: &str) -> Self {
        let lower = name.to_ascii_lowercase();
        let is_light = lower.contains("light") || lower.contains("github");
        if is_light {
            Self {
                plain: Color32::from_rgb(0x1f, 0x23, 0x28),
                keyword: Color32::from_rgb(0x82, 0x50, 0xdf),
                ty: Color32::from_rgb(0x05, 0x50, 0xae),
                string: Color32::from_rgb(0x0a, 0x30, 0x69),
                number: Color32::from_rgb(0x9a, 0x67, 0x00),
                comment: Color32::from_rgb(0x65, 0x6d, 0x76),
                func: Color32::from_rgb(0x09, 0x69, 0xda),
                punct: Color32::from_rgb(0x6e, 0x77, 0x81),
            }
        } else {
            Self {
                plain: Color32::from_rgb(0xcd, 0xd3, 0xde),
                keyword: Color32::from_rgb(0xc6, 0x78, 0xdd),
                ty: Color32::from_rgb(0xe0, 0x6c, 0x75),
                string: Color32::from_rgb(0x98, 0xc3, 0x79),
                number: Color32::from_rgb(0xe5, 0xc0, 0x7b),
                comment: Color32::from_rgb(0x7f, 0x84, 0x8e),
                func: Color32::from_rgb(0x61, 0xaf, 0xef),
                punct: Color32::from_rgb(0x63, 0x6d, 0x83),
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum MermaidTokenKind {
    Plain,
    Comment,
    Directive,
    Header,
    Keyword,
    Direction,
    Arrow,
    String,
    Number,
    Bracket,
}

#[derive(Debug, Default)]
pub struct SyntaxHighlighter {
    cache: HashMap<(u64, Option<String>, String), Vec<HighlightedLine>>,
}

impl SyntaxHighlighter {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn highlight_lines(
        &mut self,
        code: &str,
        lang: Option<&str>,
        theme_key: &str,
    ) -> &[HighlightedLine] {
        let colors = CodeColors::from_theme_name(theme_key);
        self.highlight_lines_inner(code, lang, theme_key, colors)
    }

    pub fn highlight_lines_with_palette(
        &mut self,
        code: &str,
        lang: Option<&str>,
        palette: &ThemePalette,
    ) -> &[HighlightedLine] {
        let colors = CodeColors::from_palette(palette);
        self.highlight_lines_inner(code, lang, &palette.id, colors)
    }

    fn highlight_lines_inner(
        &mut self,
        code: &str,
        lang: Option<&str>,
        theme_key: &str,
        colors: CodeColors,
    ) -> &[HighlightedLine] {
        let normalized_lang = lang
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_ascii_lowercase);
        let code_hash = hash_str(code);
        let key = (code_hash, normalized_lang.clone(), theme_key.to_owned());

        if !self.cache.contains_key(&key) {
            if self.cache.len() >= MAX_CACHE_ENTRIES {
                self.cache.clear();
            }
            let kind = LangKind::from_tag(normalized_lang.as_deref());
            let highlighted = compute_highlighted_lines(code, kind, colors);
            self.cache.insert(key.clone(), highlighted);
        }

        self.cache.get(&key).map(Vec::as_slice).unwrap_or(&[])
    }
}

fn push_span(spans: &mut HighlightedLine, color: Color32, text: &str) {
    if text.is_empty() {
        return;
    }
    if let Some((last_color, last_text)) = spans.last_mut()
        && *last_color == color
    {
        last_text.push_str(text);
        return;
    }
    spans.push((color, text.to_owned()));
}

fn compute_highlighted_lines(
    code: &str,
    lang: LangKind,
    colors: CodeColors,
) -> Vec<HighlightedLine> {
    let mut lines = Vec::new();
    let mut state = CodeState::default();

    for raw_line in code.split('\n') {
        let line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
        let mut spans = Vec::new();
        if lang == LangKind::Plain {
            push_span(&mut spans, colors.plain, line);
        } else if lang == LangKind::Mermaid {
            highlight_mermaid_line(line, colors, &mut spans);
        } else {
            let mut offset = 0usize;
            scan_code_line(line, lang, &mut state, |len, kind| {
                push_span(&mut spans, colors.get(kind), &line[offset..offset + len]);
                offset += len;
            });
        }
        lines.push(spans);
    }

    if lines.is_empty() {
        lines.push(Vec::new());
    }

    lines
}

fn highlight_mermaid_line(line: &str, colors: CodeColors, spans: &mut HighlightedLine) {
    let mut offset = 0usize;
    scan_mermaid_tokens(line, |len, kind| {
        let color = match kind {
            MermaidTokenKind::Plain => colors.plain,
            MermaidTokenKind::Comment => colors.comment,
            MermaidTokenKind::Directive => colors.func,
            MermaidTokenKind::Header => colors.ty,
            MermaidTokenKind::Keyword => colors.keyword,
            MermaidTokenKind::Direction => colors.func,
            MermaidTokenKind::Arrow => colors.keyword,
            MermaidTokenKind::String => colors.string,
            MermaidTokenKind::Number => colors.number,
            MermaidTokenKind::Bracket => colors.punct,
        };
        push_span(spans, color, &line[offset..offset + len]);
        offset += len;
    });
}

fn is_mermaid_header(word: &str) -> bool {
    matches!(
        word,
        "flowchart"
            | "flowchart-elk"
            | "flowchart-v2"
            | "graph"
            | "sequenceDiagram"
            | "classDiagram"
            | "classDiagram-v2"
            | "stateDiagram"
            | "stateDiagram-v2"
            | "erDiagram"
            | "gantt"
            | "pie"
            | "gitGraph"
            | "journey"
            | "timeline"
            | "mindmap"
            | "sankey-beta"
            | "sankey"
            | "quadrantChart"
            | "xychart-beta"
            | "xychart"
            | "radar-beta"
            | "radar"
            | "packet-beta"
            | "packet"
            | "requirementDiagram"
            | "C4Context"
            | "C4Container"
            | "C4Component"
            | "C4Dynamic"
            | "C4Deployment"
            | "block-beta"
            | "block"
            | "architecture-beta"
            | "architecture"
            | "kanban"
            | "treemap-beta"
            | "treemap"
            | "ishikawa-beta"
            | "ishikawa"
            | "treeView-beta"
            | "treeView"
            | "treeview-beta"
            | "treeview"
            | "zenuml"
    )
}

fn is_mermaid_keyword(word: &str) -> bool {
    matches!(
        word,
        "subgraph"
            | "end"
            | "direction"
            | "participant"
            | "actor"
            | "create"
            | "destroy"
            | "activate"
            | "deactivate"
            | "note"
            | "Note"
            | "over"
            | "left"
            | "right"
            | "of"
            | "loop"
            | "alt"
            | "else"
            | "opt"
            | "par"
            | "and"
            | "critical"
            | "option"
            | "break"
            | "rect"
            | "autonumber"
            | "box"
            | "class"
            | "classDef"
            | "style"
            | "linkStyle"
            | "click"
            | "state"
            | "section"
            | "title"
            | "dateFormat"
            | "axisFormat"
            | "excludes"
            | "includes"
            | "tickInterval"
            | "commit"
            | "branch"
            | "checkout"
            | "merge"
            | "cherry-pick"
            | "accTitle"
            | "accDescr"
            | "as"
            | "showData"
            | "x-axis"
            | "y-axis"
            | "bar"
            | "line"
            | "namespace"
            | "service"
            | "group"
            | "junction"
            | "columns"
            | "space"
            | "Person"
            | "System"
            | "Container"
            | "Component"
            | "Boundary"
            | "Rel"
    )
}

fn is_mermaid_direction(word: &str) -> bool {
    matches!(word, "TD" | "TB" | "BT" | "LR" | "RL")
}

fn match_mermaid_arrow(rest: &str) -> Option<usize> {
    const ARROWS: &[&str] = &[
        "||--o{", "}o--||", "||--|{", "}|--||", "||--||", "|o--o|", "}|..|{", "|o..o|",
        "-.->", "<-->", "<==>", "o--o", "x--x", "-->>", "<|--", "--|>", "..|>", "<|..",
        "-.-", "-->", "---", "==>", "===", "--o", "--x", "o--", "x--", "->>", "--)",
        "..", ":::", "*--", "--*", "->", "-x", "-)", "<-",
    ];
    for arrow in ARROWS {
        if rest.starts_with(arrow) {
            return Some(arrow.len());
        }
    }
    None
}

/// Tokenize a single Mermaid line into contiguous byte spans covering `0..line.len()`.
pub(crate) fn scan_mermaid_tokens(line: &str, mut emit: impl FnMut(usize, MermaidTokenKind)) {
    let bytes = line.as_bytes();
    let mut i = 0usize;

    while i < bytes.len() {
        let b = bytes[i];

        if b.is_ascii_whitespace() {
            let start = i;
            while i < bytes.len() && bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            emit(i - start, MermaidTokenKind::Plain);
            continue;
        }

        // Mermaid directive `%%{ ... }%%` or comment `%% ...`
        if b == b'%' && bytes.get(i + 1) == Some(&b'%') {
            if bytes.get(i + 2) == Some(&b'{') {
                if let Some(rel_end) = line[i + 3..].find("}%%") {
                    let end = i + 3 + rel_end + 3;
                    emit(end - i, MermaidTokenKind::Directive);
                    i = end;
                    continue;
                }
                emit(bytes.len() - i, MermaidTokenKind::Directive);
                break;
            }
            emit(bytes.len() - i, MermaidTokenKind::Comment);
            break;
        }

        // Quoted string literal
        if b == b'"' || b == b'\'' || b == b'`' {
            let quote = b;
            let start = i;
            i += 1;
            while i < bytes.len() {
                if bytes[i] == b'\\' && i + 1 < bytes.len() {
                    i += 1 + line[i + 1..].chars().next().map_or(1, char::len_utf8);
                    continue;
                }
                if bytes[i] == quote {
                    i += 1;
                    break;
                }
                i += line[i..].chars().next().map_or(1, char::len_utf8);
            }
            emit(i - start, MermaidTokenKind::String);
            continue;
        }

        // Hex color literal like `#ff9900`
        if b == b'#'
            && bytes.get(i + 1).is_some_and(u8::is_ascii_hexdigit)
        {
            let start = i;
            i += 1;
            while i < bytes.len() && bytes[i].is_ascii_hexdigit() {
                i += 1;
            }
            emit(i - start, MermaidTokenKind::Number);
            continue;
        }

        // Multi-character Mermaid arrows / relation operators
        if let Some(arrow_len) = match_mermaid_arrow(&line[i..]) {
            emit(arrow_len, MermaidTokenKind::Arrow);
            i += arrow_len;
            continue;
        }

        // Numbers (including percentages and decimal/date fragments)
        if b.is_ascii_digit() {
            let start = i;
            i += 1;
            while i < bytes.len()
                && (bytes[i].is_ascii_digit() || matches!(bytes[i], b'.' | b'%'))
            {
                i += 1;
            }
            emit(i - start, MermaidTokenKind::Number);
            continue;
        }

        // Words (allow internal hyphens for diagram names like `stateDiagram-v2`, `x-axis`)
        if b.is_ascii_alphabetic() || b == b'_' {
            let start = i;
            i += 1;
            while i < bytes.len() {
                let c = bytes[i];
                if c.is_ascii_alphanumeric() || c == b'_' {
                    i += 1;
                } else if c == b'-'
                    && bytes.get(i + 1).is_some_and(|n| n.is_ascii_alphanumeric())
                    && !line[i..].starts_with("-->")
                    && !line[i..].starts_with("---")
                    && !line[i..].starts_with("-.->")
                    && !line[i..].starts_with("->>")
                    && !line[i..].starts_with("-->>")
                {
                    i += 1;
                } else {
                    break;
                }
            }
            let word = &line[start..i];
            let kind = if is_mermaid_header(word) {
                MermaidTokenKind::Header
            } else if is_mermaid_direction(word) {
                MermaidTokenKind::Direction
            } else if is_mermaid_keyword(word) {
                MermaidTokenKind::Keyword
            } else {
                MermaidTokenKind::Plain
            };
            emit(i - start, kind);
            continue;
        }

        // Brackets / delimiters / punctuation
        if matches!(
            b,
            b'[' | b']' | b'(' | b')' | b'{' | b'}' | b'|' | b':' | b';' | b',' | b'<' | b'>'
        ) {
            emit(1, MermaidTokenKind::Bracket);
            i += 1;
            continue;
        }

        if b.is_ascii_punctuation() {
            emit(1, MermaidTokenKind::Bracket);
            i += 1;
        } else {
            let step = line[i..].chars().next().map_or(1, char::len_utf8);
            emit(step, MermaidTokenKind::Plain);
            i += step;
        }
    }
}

fn hash_str(s: &str) -> u64 {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    s.hash(&mut hasher);
    hasher.finish()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn highlights_rust_code_into_multiple_colored_spans() {
        let mut hl = SyntaxHighlighter::new();
        let code = "pub fn answer() -> u32 {\n    42 // life\n}";
        let lines = hl.highlight_lines(code, Some("rust"), "base16-ocean.dark");

        assert_eq!(lines.len(), 3);
        assert!(lines[0].len() >= 2, "expected multiple tokens on first line");
        let combined_line_0: String = lines[0].iter().map(|(_, t)| t.as_str()).collect();
        assert_eq!(combined_line_0, "pub fn answer() -> u32 {");

        let unique_colors: std::collections::HashSet<Color32> = lines
            .iter()
            .flat_map(|l| l.iter().map(|(c, _)| *c))
            .collect();
        assert!(
            unique_colors.len() >= 2,
            "expected distinct syntax colors, got {unique_colors:?}"
        );
    }

    #[test]
    fn unknown_theme_and_language_fall_back_gracefully() {
        let mut hl = SyntaxHighlighter::new();
        let lines = hl.highlight_lines("hello world", Some("nonexistentlang"), "nonexistent-theme");
        assert_eq!(lines.len(), 1);
        let text: String = lines[0].iter().map(|(_, t)| t.as_str()).collect();
        assert_eq!(text, "hello world");
    }

    #[test]
    fn cache_bounds_memory_at_max_entries() {
        let mut hl = SyntaxHighlighter::new();
        for i in 0..=MAX_CACHE_ENTRIES + 5 {
            let snippet = format!("let v{i} = {i};");
            let _ = hl.highlight_lines(&snippet, Some("rs"), "base16-ocean.dark");
        }
        assert!(hl.cache.len() <= MAX_CACHE_ENTRIES);
    }
}
