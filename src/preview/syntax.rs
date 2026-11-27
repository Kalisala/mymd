use std::collections::HashMap;
use std::hash::{Hash, Hasher};

use egui::Color32;

use crate::model::ThemePalette;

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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LangKind {
    Rust,
    JsTs,
    Python,
    Go,
    CStyle,
    Json,
    XmlHtml,
    Sql,
    Shell,
    YamlToml,
    Css,
    Mermaid,
    Plain,
}

impl LangKind {
    fn from_tag(lang: Option<&str>) -> Self {
        match lang {
            Some("rs" | "rust") => Self::Rust,
            Some("js" | "jsx" | "ts" | "tsx" | "javascript" | "typescript" | "mjs" | "cjs") => {
                Self::JsTs
            }
            Some("py" | "python" | "py3") => Self::Python,
            Some("go" | "golang") => Self::Go,
            Some("c" | "h" | "cpp" | "cc" | "cxx" | "hpp" | "java" | "cs" | "csharp" | "kt" | "swift") => {
                Self::CStyle
            }
            Some("json" | "jsonc" | "geojson") => Self::Json,
            Some("xml" | "html" | "htm" | "svg" | "xaml" | "xhtml") => Self::XmlHtml,
            Some("sql" | "postgres" | "postgresql" | "sqlite" | "mysql") => Self::Sql,
            Some("sh" | "bash" | "zsh" | "shell" | "ps1" | "powershell" | "pwsh" | "bat" | "cmd") => {
                Self::Shell
            }
            Some("yaml" | "yml" | "toml" | "ini" | "conf") => Self::YamlToml,
            Some("css" | "scss" | "less") => Self::Css,
            Some("mermaid" | "mmd") => Self::Mermaid,
            _ => Self::Plain,
        }
    }

    fn supports_slash_comments(self) -> bool {
        matches!(
            self,
            Self::Rust | Self::JsTs | Self::Go | Self::CStyle | Self::Css | Self::Json
        )
    }

    fn supports_hash_comments(self) -> bool {
        matches!(self, Self::Python | Self::Shell | Self::YamlToml)
    }

    fn supports_dash_comments(self) -> bool {
        matches!(self, Self::Sql)
    }

    fn supports_block_comments(self) -> bool {
        matches!(
            self,
            Self::Rust | Self::JsTs | Self::Go | Self::CStyle | Self::Css | Self::Sql
        )
    }

    fn is_keyword(self, word: &str) -> bool {
        match self {
            Self::Rust => matches!(
                word,
                "as" | "async"
                    | "await"
                    | "break"
                    | "const"
                    | "continue"
                    | "crate"
                    | "dyn"
                    | "else"
                    | "enum"
                    | "extern"
                    | "false"
                    | "fn"
                    | "for"
                    | "if"
                    | "impl"
                    | "in"
                    | "let"
                    | "loop"
                    | "match"
                    | "mod"
                    | "move"
                    | "mut"
                    | "pub"
                    | "ref"
                    | "return"
                    | "self"
                    | "Self"
                    | "static"
                    | "struct"
                    | "super"
                    | "trait"
                    | "true"
                    | "type"
                    | "unsafe"
                    | "use"
                    | "where"
                    | "while"
            ),
            Self::JsTs => matches!(
                word,
                "as" | "async"
                    | "await"
                    | "break"
                    | "case"
                    | "catch"
                    | "class"
                    | "const"
                    | "continue"
                    | "default"
                    | "delete"
                    | "do"
                    | "else"
                    | "enum"
                    | "export"
                    | "extends"
                    | "false"
                    | "finally"
                    | "for"
                    | "from"
                    | "function"
                    | "if"
                    | "implements"
                    | "import"
                    | "in"
                    | "instanceof"
                    | "interface"
                    | "let"
                    | "new"
                    | "null"
                    | "of"
                    | "private"
                    | "protected"
                    | "public"
                    | "readonly"
                    | "return"
                    | "static"
                    | "super"
                    | "switch"
                    | "this"
                    | "throw"
                    | "true"
                    | "try"
                    | "type"
                    | "typeof"
                    | "undefined"
                    | "var"
                    | "void"
                    | "while"
                    | "yield"
            ),
            Self::Python => matches!(
                word,
                "and" | "as"
                    | "assert"
                    | "async"
                    | "await"
                    | "break"
                    | "class"
                    | "continue"
                    | "def"
                    | "del"
                    | "elif"
                    | "else"
                    | "except"
                    | "False"
                    | "finally"
                    | "for"
                    | "from"
                    | "global"
                    | "if"
                    | "import"
                    | "in"
                    | "is"
                    | "lambda"
                    | "None"
                    | "nonlocal"
                    | "not"
                    | "or"
                    | "pass"
                    | "raise"
                    | "return"
                    | "True"
                    | "try"
                    | "while"
                    | "with"
                    | "yield"
            ),
            Self::Go => matches!(
                word,
                "break" | "case"
                    | "chan"
                    | "const"
                    | "continue"
                    | "default"
                    | "defer"
                    | "else"
                    | "fallthrough"
                    | "false"
                    | "for"
                    | "func"
                    | "go"
                    | "goto"
                    | "if"
                    | "import"
                    | "interface"
                    | "map"
                    | "nil"
                    | "package"
                    | "range"
                    | "return"
                    | "select"
                    | "struct"
                    | "switch"
                    | "true"
                    | "type"
                    | "var"
            ),
            Self::CStyle => matches!(
                word,
                "auto" | "bool"
                    | "break"
                    | "case"
                    | "catch"
                    | "class"
                    | "const"
                    | "continue"
                    | "default"
                    | "delete"
                    | "do"
                    | "else"
                    | "enum"
                    | "explicit"
                    | "extern"
                    | "false"
                    | "final"
                    | "finally"
                    | "for"
                    | "if"
                    | "implements"
                    | "import"
                    | "inline"
                    | "interface"
                    | "namespace"
                    | "new"
                    | "null"
                    | "nullptr"
                    | "override"
                    | "package"
                    | "private"
                    | "protected"
                    | "public"
                    | "return"
                    | "sizeof"
                    | "static"
                    | "struct"
                    | "switch"
                    | "template"
                    | "this"
                    | "throw"
                    | "true"
                    | "try"
                    | "typedef"
                    | "typename"
                    | "using"
                    | "virtual"
                    | "void"
                    | "volatile"
                    | "while"
            ),
            Self::Json => matches!(word, "true" | "false" | "null"),
            Self::Sql => matches!(
                word.to_ascii_uppercase().as_str(),
                "SELECT"
                    | "FROM"
                    | "WHERE"
                    | "INSERT"
                    | "INTO"
                    | "VALUES"
                    | "UPDATE"
                    | "SET"
                    | "DELETE"
                    | "CREATE"
                    | "TABLE"
                    | "DROP"
                    | "ALTER"
                    | "JOIN"
                    | "LEFT"
                    | "RIGHT"
                    | "INNER"
                    | "OUTER"
                    | "ON"
                    | "AS"
                    | "AND"
                    | "OR"
                    | "NOT"
                    | "NULL"
                    | "IS"
                    | "IN"
                    | "ORDER"
                    | "BY"
                    | "GROUP"
                    | "HAVING"
                    | "LIMIT"
                    | "OFFSET"
                    | "DISTINCT"
                    | "ASC"
                    | "DESC"
                    | "PRIMARY"
                    | "KEY"
                    | "TRUE"
                    | "FALSE"
            ),
            Self::Shell => matches!(
                word,
                "if" | "then"
                    | "else"
                    | "elif"
                    | "fi"
                    | "for"
                    | "in"
                    | "do"
                    | "done"
                    | "while"
                    | "case"
                    | "esac"
                    | "function"
                    | "return"
                    | "exit"
                    | "export"
                    | "local"
                    | "true"
                    | "false"
            ),
            Self::YamlToml => matches!(word, "true" | "false" | "null" | "yes" | "no"),
            Self::Css => matches!(
                word,
                "important" | "none" | "auto" | "inherit" | "initial" | "flex" | "grid" | "block"
                    | "inline" | "solid" | "relative" | "absolute" | "fixed"
            ),
            Self::XmlHtml | Self::Mermaid | Self::Plain => false,
        }
    }

    fn is_primitive_type(self, word: &str) -> bool {
        match self {
            Self::Rust => matches!(
                word,
                "bool" | "char"
                    | "str"
                    | "u8"
                    | "u16"
                    | "u32"
                    | "u64"
                    | "u128"
                    | "usize"
                    | "i8"
                    | "i16"
                    | "i32"
                    | "i64"
                    | "i128"
                    | "isize"
                    | "f32"
                    | "f64"
                    | "String"
                    | "Vec"
                    | "Option"
                    | "Result"
                    | "Box"
                    | "Arc"
            ),
            Self::JsTs => matches!(
                word,
                "string" | "number" | "boolean" | "any" | "unknown" | "never" | "object" | "Promise"
                    | "Array"
                    | "Record"
            ),
            Self::Go => matches!(
                word,
                "bool" | "byte"
                    | "error"
                    | "float32"
                    | "float64"
                    | "int"
                    | "int8"
                    | "int16"
                    | "int32"
                    | "int64"
                    | "rune"
                    | "string"
                    | "uint"
                    | "uint8"
                    | "uint16"
                    | "uint32"
                    | "uint64"
                    | "uintptr"
            ),
            Self::CStyle => matches!(
                word,
                "int" | "long" | "short" | "char" | "float" | "double" | "unsigned" | "signed"
                    | "size_t"
                    | "uint32_t"
                    | "int32_t"
                    | "string"
                    | "String"
            ),
            Self::Python => matches!(
                word,
                "int" | "float" | "str" | "bool" | "list" | "dict" | "set" | "tuple" | "bytes"
            ),
            _ => false,
        }
    }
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
    let mut in_block_comment = false;

    for raw_line in code.split('\n') {
        let line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
        let mut spans = Vec::new();
        if lang == LangKind::Plain {
            push_span(&mut spans, colors.plain, line);
        } else if lang == LangKind::XmlHtml {
            highlight_xml_line(line, colors, &mut in_block_comment, &mut spans);
        } else if lang == LangKind::Mermaid {
            highlight_mermaid_line(line, colors, &mut spans);
        } else {
            highlight_code_line(line, lang, colors, &mut in_block_comment, &mut spans);
        }
        lines.push(spans);
    }

    if lines.is_empty() {
        lines.push(Vec::new());
    }

    lines
}

fn highlight_xml_line(
    line: &str,
    colors: CodeColors,
    in_comment: &mut bool,
    spans: &mut HighlightedLine,
) {
    let bytes = line.as_bytes();
    let mut i = 0usize;

    while i < bytes.len() {
        if *in_comment {
            if let Some(rel) = line[i..].find("-->") {
                let end = i + rel + 3;
                push_span(spans, colors.comment, &line[i..end]);
                i = end;
                *in_comment = false;
            } else {
                push_span(spans, colors.comment, &line[i..]);
                break;
            }
            continue;
        }

        if line[i..].starts_with("<!--") {
            if let Some(rel) = line[i + 4..].find("-->") {
                let end = i + 4 + rel + 3;
                push_span(spans, colors.comment, &line[i..end]);
                i = end;
            } else {
                push_span(spans, colors.comment, &line[i..]);
                *in_comment = true;
                break;
            }
            continue;
        }

        if bytes[i] == b'<' {
            let start = i;
            i += 1;
            if i < bytes.len() && matches!(bytes[i], b'/' | b'?' | b'!') {
                i += 1;
            }
            push_span(spans, colors.punct, &line[start..i]);

            let name_start = i;
            while i < bytes.len()
                && !bytes[i].is_ascii_whitespace()
                && !matches!(bytes[i], b'>' | b'/' | b'?')
            {
                i += line[i..].chars().next().map_or(1, char::len_utf8);
            }
            push_span(spans, colors.ty, &line[name_start..i]);

            while i < bytes.len() {
                if bytes[i] == b'>' {
                    push_span(spans, colors.punct, ">");
                    i += 1;
                    break;
                }
                if (bytes[i] == b'/' || bytes[i] == b'?') && bytes.get(i + 1) == Some(&b'>') {
                    push_span(spans, colors.punct, &line[i..i + 2]);
                    i += 2;
                    break;
                }
                if bytes[i] == b'"' || bytes[i] == b'\'' {
                    let q = bytes[i];
                    let s_start = i;
                    i += 1;
                    while i < bytes.len() && bytes[i] != q {
                        i += line[i..].chars().next().map_or(1, char::len_utf8);
                    }
                    if i < bytes.len() {
                        i += 1;
                    }
                    push_span(spans, colors.string, &line[s_start..i]);
                    continue;
                }
                if bytes[i] == b'=' {
                    push_span(spans, colors.punct, "=");
                    i += 1;
                    continue;
                }
                if bytes[i].is_ascii_whitespace() {
                    let ws_start = i;
                    while i < bytes.len() && bytes[i].is_ascii_whitespace() {
                        i += 1;
                    }
                    push_span(spans, colors.plain, &line[ws_start..i]);
                    continue;
                }
                let attr_start = i;
                while i < bytes.len()
                    && !bytes[i].is_ascii_whitespace()
                    && !matches!(bytes[i], b'=' | b'>' | b'/' | b'?')
                {
                    i += line[i..].chars().next().map_or(1, char::len_utf8);
                }
                push_span(spans, colors.number, &line[attr_start..i]);
            }
            continue;
        }

        let text_start = i;
        while i < bytes.len() && bytes[i] != b'<' {
            i += line[i..].chars().next().map_or(1, char::len_utf8);
        }
        push_span(spans, colors.plain, &line[text_start..i]);
    }
}

fn highlight_code_line(
    line: &str,
    lang: LangKind,
    colors: CodeColors,
    in_block_comment: &mut bool,
    spans: &mut HighlightedLine,
) {
    let bytes = line.as_bytes();
    let mut i = 0usize;

    while i < bytes.len() {
        if *in_block_comment {
            if let Some(rel) = line[i..].find("*/") {
                let end = i + rel + 2;
                push_span(spans, colors.comment, &line[i..end]);
                i = end;
                *in_block_comment = false;
            } else {
                push_span(spans, colors.comment, &line[i..]);
                break;
            }
            continue;
        }

        let b = bytes[i];

        if b.is_ascii_whitespace() {
            let start = i;
            while i < bytes.len() && bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            push_span(spans, colors.plain, &line[start..i]);
            continue;
        }

        if lang.supports_block_comments() && line[i..].starts_with("/*") {
            if let Some(rel) = line[i + 2..].find("*/") {
                let end = i + 2 + rel + 2;
                push_span(spans, colors.comment, &line[i..end]);
                i = end;
            } else {
                push_span(spans, colors.comment, &line[i..]);
                *in_block_comment = true;
                break;
            }
            continue;
        }

        if (lang.supports_slash_comments() && line[i..].starts_with("//"))
            || (lang.supports_hash_comments() && b == b'#')
            || (lang.supports_dash_comments() && line[i..].starts_with("--"))
        {
            push_span(spans, colors.comment, &line[i..]);
            break;
        }

        // String / char / backtick literals
        if b == b'"' || b == b'\'' || (b == b'`' && matches!(lang, LangKind::JsTs | LangKind::Go | LangKind::Shell)) {
            // In Rust, single quote before an identifier without closing quote is a lifetime `'a`
            if lang == LangKind::Rust && b == b'\'' {
                let is_char_lit = (bytes.get(i + 1) == Some(&b'\\')
                    && line[i + 2..].contains('\''))
                    || (bytes.get(i + 1).is_some()
                        && line[i + 1..]
                            .chars()
                            .next()
                            .is_some_and(|ch| bytes.get(i + 1 + ch.len_utf8()) == Some(&b'\'')));
                if !is_char_lit {
                    let start = i;
                    i += 1;
                    while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                        i += 1;
                    }
                    push_span(spans, colors.ty, &line[start..i]);
                    continue;
                }
            }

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
            let str_color = if lang == LangKind::Json
                && line[i..].trim_start().starts_with(':')
            {
                colors.ty
            } else {
                colors.string
            };
            push_span(spans, str_color, &line[start..i]);
            continue;
        }

        // Numbers
        if b.is_ascii_digit()
            || (b == b'-' && bytes.get(i + 1).is_some_and(u8::is_ascii_digit) && lang == LangKind::Json)
        {
            let start = i;
            i += 1;
            while i < bytes.len()
                && (bytes[i].is_ascii_alphanumeric()
                    || matches!(bytes[i], b'.' | b'_'))
            {
                i += 1;
            }
            push_span(spans, colors.number, &line[start..i]);
            continue;
        }

        // Identifiers, keywords, types, functions, macros
        if b.is_ascii_alphabetic() || b == b'_' || (b == b'$' && matches!(lang, LangKind::Shell | LangKind::JsTs)) {
            let start = i;
            i += 1;
            while i < bytes.len()
                && (bytes[i].is_ascii_alphanumeric()
                    || bytes[i] == b'_'
                    || (lang == LangKind::Css && bytes[i] == b'-'))
            {
                i += 1;
            }
            let word = &line[start..i];
            let is_macro = lang == LangKind::Rust && bytes.get(i) == Some(&b'!');
            if is_macro {
                i += 1;
                push_span(spans, colors.func, &line[start..i]);
                continue;
            }

            let next_non_ws = line[i..].bytes().find(|c| !c.is_ascii_whitespace());
            let color = if lang == LangKind::YamlToml && next_non_ws == Some(b':' | b'=') {
                colors.ty
            } else if lang.is_keyword(word) {
                colors.keyword
            } else if lang.is_primitive_type(word) {
                colors.ty
            } else if next_non_ws == Some(b'(') {
                colors.func
            } else if word.as_bytes()[0].is_ascii_uppercase()
                && word.bytes().any(|c| c.is_ascii_lowercase())
            {
                colors.ty
            } else {
                colors.plain
            };
            push_span(spans, color, word);
            continue;
        }

        // Punctuation vs other UTF-8 chars
        if b.is_ascii_punctuation() {
            push_span(spans, colors.punct, &line[i..i + 1]);
            i += 1;
        } else {
            let step = line[i..].chars().next().map_or(1, char::len_utf8);
            push_span(spans, colors.plain, &line[i..i + step]);
            i += step;
        }
    }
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
