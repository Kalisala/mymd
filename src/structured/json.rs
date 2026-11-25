use std::collections::{HashSet, VecDeque};

use crate::model::{FileType, StructuredViewMode};
use crate::structured::model::{
    DiagramBadgeKind, DiagramEdge, DiagramGraph, DiagramNode, DiagramProp, ParseDiagnostic,
    StructuredDocument, StructuredParseOutcome, TableColumn, TableDataset, TreeNode, ValueKind,
};

const MAX_DEPTH: usize = 128;
const MAX_DIAGRAM_NODES: usize = 50_000;
const MAX_PREVIEW_CHARS: usize = 80;

#[derive(Debug, Clone)]
struct JsonKey {
    value: String,
    offset: usize,
}

#[derive(Debug, Clone)]
enum JsonValue<'a> {
    Null { offset: usize, end: usize },
    Bool { value: bool, offset: usize, end: usize },
    Number { raw: &'a str, offset: usize, end: usize },
    String { value: String, offset: usize, end: usize },
    Array { items: Vec<JsonValue<'a>>, offset: usize, end: usize },
    Object { entries: Vec<(JsonKey, JsonValue<'a>)>, offset: usize, end: usize },
}

impl<'a> JsonValue<'a> {
    fn offset(&self) -> usize {
        match self {
            Self::Null { offset, .. }
            | Self::Bool { offset, .. }
            | Self::Number { offset, .. }
            | Self::String { offset, .. }
            | Self::Array { offset, .. }
            | Self::Object { offset, .. } => *offset,
        }
    }

    fn end(&self) -> usize {
        match self {
            Self::Null { end, .. }
            | Self::Bool { end, .. }
            | Self::Number { end, .. }
            | Self::String { end, .. }
            | Self::Array { end, .. }
            | Self::Object { end, .. } => *end,
        }
    }

    fn kind(&self) -> ValueKind {
        match self {
            Self::Null { .. } => ValueKind::Null,
            Self::Bool { .. } => ValueKind::Bool,
            Self::Number { .. } => ValueKind::Number,
            Self::String { .. } => ValueKind::String,
            Self::Array { .. } => ValueKind::Array,
            Self::Object { .. } => ValueKind::Object,
        }
    }

    fn is_container(&self) -> bool {
        matches!(self, Self::Array { .. } | Self::Object { .. })
    }
}

pub fn parse_json(text: &str) -> StructuredParseOutcome {
    parse_json_with_mode(text, None)
}

pub fn parse_json_for_mode(text: &str, mode: StructuredViewMode) -> StructuredParseOutcome {
    parse_json_with_mode(text, Some(mode))
}

fn parse_json_with_mode(text: &str, only_mode: Option<StructuredViewMode>) -> StructuredParseOutcome {
    match parse_root(text) {
        Ok(root) => {
            let doc = build_document(&root, only_mode);
            StructuredParseOutcome {
                document: Some(doc),
                diagnostics: Vec::new(),
            }
        }
        Err(diag) => StructuredParseOutcome {
            document: None,
            diagnostics: vec![diag],
        },
    }
}

pub fn format_json(text: &str, pretty: bool) -> Result<String, ParseDiagnostic> {
    let root = parse_root(text)?;
    let mut out = String::with_capacity(text.len());
    write_json_value(&root, pretty, 0, &mut out);
    Ok(out)
}

pub fn validate_json(text: &str) -> Result<String, ParseDiagnostic> {
    let root = parse_root(text)?;
    Ok(format!("Valid {}", describe_root(&root)))
}

fn describe_root(root: &JsonValue<'_>) -> String {
    match root {
        JsonValue::Object { entries, .. } => {
            let n = entries.len();
            format!("JSON · object ({n} {})", if n == 1 { "key" } else { "keys" })
        }
        JsonValue::Array { items, .. } => {
            let n = items.len();
            format!(
                "JSON · array ({n} {})",
                if n == 1 { "item" } else { "items" }
            )
        }
        JsonValue::String { .. } => "JSON · string".to_owned(),
        JsonValue::Number { .. } => "JSON · number".to_owned(),
        JsonValue::Bool { .. } => "JSON · boolean".to_owned(),
        JsonValue::Null { .. } => "JSON · null".to_owned(),
    }
}

struct JsonParser<'a> {
    text: &'a str,
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> JsonParser<'a> {
    fn new(text: &'a str) -> Self {
        Self {
            text,
            bytes: text.as_bytes(),
            pos: 0,
        }
    }

    fn skip_ws(&mut self) {
        while self.pos < self.bytes.len() {
            match self.bytes[self.pos] {
                b' ' | b'\t' | b'\n' | b'\r' => self.pos += 1,
                _ => break,
            }
        }
    }

    fn err(&self, offset: usize, message: impl Into<String>) -> ParseDiagnostic {
        let (line, col) = line_col_at(self.text, offset);
        ParseDiagnostic {
            line,
            col,
            byte_offset: offset.min(self.text.len()),
            message: message.into(),
        }
    }

    fn parse_document(&mut self) -> Result<JsonValue<'a>, ParseDiagnostic> {
        self.skip_ws();
        if self.pos >= self.bytes.len() {
            return Err(self.err(self.pos, "Empty JSON input"));
        }
        let value = self.parse_value(0)?;
        self.skip_ws();
        if self.pos < self.bytes.len() {
            return Err(self.err(self.pos, "Unexpected trailing characters after JSON value"));
        }
        Ok(value)
    }

    fn parse_value(&mut self, depth: usize) -> Result<JsonValue<'a>, ParseDiagnostic> {
        self.skip_ws();
        if self.pos >= self.bytes.len() {
            return Err(self.err(self.pos, "Unexpected end of JSON input"));
        }
        match self.bytes[self.pos] {
            b'{' => self.parse_object(depth + 1),
            b'[' => self.parse_array(depth + 1),
            b'"' => {
                let offset = self.pos;
                let value = self.parse_string()?;
                Ok(JsonValue::String {
                    value,
                    offset,
                    end: self.pos,
                })
            }
            b't' => self.parse_literal(b"true", true),
            b'f' => self.parse_literal(b"false", false),
            b'n' => self.parse_null(),
            b'-' | b'0'..=b'9' => self.parse_number(),
            _ => Err(self.err(self.pos, "Unexpected character while parsing JSON value")),
        }
    }

    fn parse_literal(&mut self, lit: &[u8], value: bool) -> Result<JsonValue<'a>, ParseDiagnostic> {
        let offset = self.pos;
        if self.bytes[self.pos..].starts_with(lit) {
            self.pos += lit.len();
            Ok(JsonValue::Bool {
                value,
                offset,
                end: self.pos,
            })
        } else {
            Err(self.err(offset, format!("Expected '{}'", std::str::from_utf8(lit).unwrap_or(""))))
        }
    }

    fn parse_null(&mut self) -> Result<JsonValue<'a>, ParseDiagnostic> {
        let offset = self.pos;
        if self.bytes[self.pos..].starts_with(b"null") {
            self.pos += 4;
            Ok(JsonValue::Null {
                offset,
                end: self.pos,
            })
        } else {
            Err(self.err(offset, "Expected 'null'"))
        }
    }

    fn parse_array(&mut self, next_depth: usize) -> Result<JsonValue<'a>, ParseDiagnostic> {
        if next_depth > MAX_DEPTH {
            return Err(self.err(self.pos, format!("Maximum JSON nesting depth ({MAX_DEPTH}) exceeded")));
        }
        let offset = self.pos;
        self.pos += 1; // consume '['
        self.skip_ws();

        let mut items = Vec::new();
        if self.pos < self.bytes.len() && self.bytes[self.pos] == b']' {
            self.pos += 1;
            return Ok(JsonValue::Array {
                items,
                offset,
                end: self.pos,
            });
        }

        loop {
            self.skip_ws();
            if self.pos >= self.bytes.len() {
                return Err(self.err(self.pos, "Unterminated JSON array"));
            }
            let item = self.parse_value(next_depth)?;
            items.push(item);

            self.skip_ws();
            if self.pos >= self.bytes.len() {
                return Err(self.err(self.pos, "Unterminated JSON array"));
            }
            match self.bytes[self.pos] {
                b',' => {
                    self.pos += 1;
                    self.skip_ws();
                    if self.pos < self.bytes.len() && self.bytes[self.pos] == b']' {
                        return Err(self.err(self.pos, "Trailing comma in JSON array"));
                    }
                }
                b']' => {
                    self.pos += 1;
                    return Ok(JsonValue::Array {
                        items,
                        offset,
                        end: self.pos,
                    });
                }
                _ => {
                    return Err(self.err(self.pos, "Expected ',' or ']' in JSON array"));
                }
            }
        }
    }

    fn parse_object(&mut self, next_depth: usize) -> Result<JsonValue<'a>, ParseDiagnostic> {
        if next_depth > MAX_DEPTH {
            return Err(self.err(self.pos, format!("Maximum JSON nesting depth ({MAX_DEPTH}) exceeded")));
        }
        let offset = self.pos;
        self.pos += 1; // consume '{'
        self.skip_ws();

        let mut entries = Vec::new();
        if self.pos < self.bytes.len() && self.bytes[self.pos] == b'}' {
            self.pos += 1;
            return Ok(JsonValue::Object {
                entries,
                offset,
                end: self.pos,
            });
        }

        loop {
            self.skip_ws();
            if self.pos >= self.bytes.len() {
                return Err(self.err(self.pos, "Unterminated JSON object"));
            }
            if self.bytes[self.pos] != b'"' {
                return Err(self.err(self.pos, "Expected string key in JSON object"));
            }
            let key_offset = self.pos;
            let key_str = self.parse_string()?;
            self.skip_ws();
            if self.pos >= self.bytes.len() || self.bytes[self.pos] != b':' {
                return Err(self.err(self.pos, "Expected ':' after JSON object key"));
            }
            self.pos += 1; // consume ':'

            let val = self.parse_value(next_depth)?;
            entries.push((
                JsonKey {
                    value: key_str,
                    offset: key_offset,
                },
                val,
            ));

            self.skip_ws();
            if self.pos >= self.bytes.len() {
                return Err(self.err(self.pos, "Unterminated JSON object"));
            }
            match self.bytes[self.pos] {
                b',' => {
                    self.pos += 1;
                    self.skip_ws();
                    if self.pos < self.bytes.len() && self.bytes[self.pos] == b'}' {
                        return Err(self.err(self.pos, "Trailing comma in JSON object"));
                    }
                }
                b'}' => {
                    self.pos += 1;
                    return Ok(JsonValue::Object {
                        entries,
                        offset,
                        end: self.pos,
                    });
                }
                _ => {
                    return Err(self.err(self.pos, "Expected ',' or '}' in JSON object"));
                }
            }
        }
    }

    fn parse_string(&mut self) -> Result<String, ParseDiagnostic> {
        // Caller verified bytes[pos] == b'"'
        self.pos += 1;
        let mut out = String::new();
        let mut chunk_start = self.pos;

        while self.pos < self.bytes.len() {
            let b = self.bytes[self.pos];
            if b == b'"' {
                if chunk_start < self.pos {
                    out.push_str(&self.text[chunk_start..self.pos]);
                }
                self.pos += 1;
                return Ok(out);
            }
            if b == b'\\' {
                if chunk_start < self.pos {
                    out.push_str(&self.text[chunk_start..self.pos]);
                }
                self.pos += 1;
                if self.pos >= self.bytes.len() {
                    return Err(self.err(self.pos, "Unterminated escape sequence in JSON string"));
                }
                match self.bytes[self.pos] {
                    b'"' => {
                        out.push('"');
                        self.pos += 1;
                    }
                    b'\\' => {
                        out.push('\\');
                        self.pos += 1;
                    }
                    b'/' => {
                        out.push('/');
                        self.pos += 1;
                    }
                    b'b' => {
                        out.push('\u{0008}');
                        self.pos += 1;
                    }
                    b'f' => {
                        out.push('\u{000C}');
                        self.pos += 1;
                    }
                    b'n' => {
                        out.push('\n');
                        self.pos += 1;
                    }
                    b'r' => {
                        out.push('\r');
                        self.pos += 1;
                    }
                    b't' => {
                        out.push('\t');
                        self.pos += 1;
                    }
                    b'u' => {
                        let esc_offset = self.pos - 1;
                        self.pos += 1;
                        let code = self.parse_hex4(esc_offset)?;
                        if (0xD800..=0xDBFF).contains(&code) {
                            if !self.bytes[self.pos..].starts_with(b"\\u") {
                                return Err(self.err(esc_offset, "Lone high surrogate in JSON string"));
                            }
                            let low_offset = self.pos;
                            self.pos += 2;
                            let low = self.parse_hex4(low_offset)?;
                            if !(0xDC00..=0xDFFF).contains(&low) {
                                return Err(self.err(low_offset, "Invalid low surrogate in JSON string"));
                            }
                            let scalar =
                                0x10000 + (((code as u32 - 0xD800) << 10) | (low as u32 - 0xDC00));
                            let ch = char::from_u32(scalar)
                                .ok_or_else(|| self.err(esc_offset, "Invalid Unicode surrogate pair"))?;
                            out.push(ch);
                        } else if (0xDC00..=0xDFFF).contains(&code) {
                            return Err(self.err(esc_offset, "Lone low surrogate in JSON string"));
                        } else {
                            let ch = char::from_u32(code as u32)
                                .ok_or_else(|| self.err(esc_offset, "Invalid Unicode code point"))?;
                            out.push(ch);
                        }
                    }
                    _ => {
                        return Err(self.err(self.pos - 1, "Invalid escape sequence in JSON string"));
                    }
                }
                chunk_start = self.pos;
                continue;
            }
            if b < 0x20 {
                return Err(self.err(self.pos, "Unescaped control character in JSON string"));
            }
            // Advance by UTF-8 char length (or 1 for ASCII)
            if b < 0x80 {
                self.pos += 1;
            } else {
                let ch_len = self.text[self.pos..]
                    .chars()
                    .next()
                    .map(char::len_utf8)
                    .unwrap_or(1);
                self.pos += ch_len;
            }
        }

        Err(self.err(self.pos, "Unterminated JSON string"))
    }

    fn parse_hex4(&mut self, err_offset: usize) -> Result<u16, ParseDiagnostic> {
        if self.pos + 4 > self.bytes.len() {
            return Err(self.err(err_offset, "Incomplete \\uXXXX escape in JSON string"));
        }
        let mut val = 0u16;
        for i in 0..4 {
            let b = self.bytes[self.pos + i];
            let digit = match b {
                b'0'..=b'9' => (b - b'0') as u16,
                b'a'..=b'f' => (b - b'a' + 10) as u16,
                b'A'..=b'F' => (b - b'A' + 10) as u16,
                _ => {
                    return Err(self.err(
                        self.pos + i,
                        "Invalid hex digit in \\uXXXX escape",
                    ));
                }
            };
            val = (val << 4) | digit;
        }
        self.pos += 4;
        Ok(val)
    }

    fn parse_number(&mut self) -> Result<JsonValue<'a>, ParseDiagnostic> {
        let offset = self.pos;
        if self.bytes[self.pos] == b'-' {
            self.pos += 1;
            if self.pos >= self.bytes.len() {
                return Err(self.err(offset, "Invalid JSON number: trailing '-'"));
            }
        }

        match self.bytes[self.pos] {
            b'0' => {
                self.pos += 1;
                if self.pos < self.bytes.len() && self.bytes[self.pos].is_ascii_digit() {
                    return Err(self.err(self.pos, "Leading zeros are not allowed in JSON numbers"));
                }
            }
            b'1'..=b'9' => {
                self.pos += 1;
                while self.pos < self.bytes.len() && self.bytes[self.pos].is_ascii_digit() {
                    self.pos += 1;
                }
            }
            _ => {
                return Err(self.err(self.pos, "Invalid JSON number"));
            }
        }

        if self.pos < self.bytes.len() && self.bytes[self.pos] == b'.' {
            self.pos += 1;
            if self.pos >= self.bytes.len() || !self.bytes[self.pos].is_ascii_digit() {
                return Err(self.err(self.pos, "Expected digit after decimal point in JSON number"));
            }
            while self.pos < self.bytes.len() && self.bytes[self.pos].is_ascii_digit() {
                self.pos += 1;
            }
        }

        if self.pos < self.bytes.len() && matches!(self.bytes[self.pos], b'e' | b'E') {
            self.pos += 1;
            if self.pos < self.bytes.len() && matches!(self.bytes[self.pos], b'+' | b'-') {
                self.pos += 1;
            }
            if self.pos >= self.bytes.len() || !self.bytes[self.pos].is_ascii_digit() {
                return Err(self.err(self.pos, "Expected digit in JSON number exponent"));
            }
            while self.pos < self.bytes.len() && self.bytes[self.pos].is_ascii_digit() {
                self.pos += 1;
            }
        }

        Ok(JsonValue::Number {
            raw: &self.text[offset..self.pos],
            offset,
            end: self.pos,
        })
    }
}

fn parse_root(text: &str) -> Result<JsonValue<'_>, ParseDiagnostic> {
    JsonParser::new(text).parse_document()
}

fn line_col_at(text: &str, byte_offset: usize) -> (usize, usize) {
    let mut end = byte_offset.min(text.len());
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    let mut line = 1usize;
    let mut col = 1usize;
    for ch in text[..end].chars() {
        if ch == '\n' {
            line += 1;
            col = 1;
        } else {
            col += 1;
        }
    }
    (line, col)
}

fn write_json_string(s: &str, out: &mut String) {
    use std::fmt::Write as _;
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\u{0008}' => out.push_str("\\b"),
            '\u{000C}' => out.push_str("\\f"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

fn push_indent(out: &mut String, indent: usize) {
    for _ in 0..indent {
        out.push_str("  ");
    }
}

fn write_json_value(val: &JsonValue<'_>, pretty: bool, indent: usize, out: &mut String) {
    match val {
        JsonValue::Null { .. } => out.push_str("null"),
        JsonValue::Bool { value, .. } => {
            out.push_str(if *value { "true" } else { "false" });
        }
        JsonValue::Number { raw, .. } => out.push_str(raw),
        JsonValue::String { value, .. } => write_json_string(value, out),
        JsonValue::Array { items, .. } => {
            if items.is_empty() {
                out.push_str("[]");
                return;
            }
            out.push('[');
            for (idx, item) in items.iter().enumerate() {
                if idx > 0 {
                    out.push(',');
                }
                if pretty {
                    out.push('\n');
                    push_indent(out, indent + 1);
                }
                write_json_value(item, pretty, indent + 1, out);
            }
            if pretty {
                out.push('\n');
                push_indent(out, indent);
            }
            out.push(']');
        }
        JsonValue::Object { entries, .. } => {
            if entries.is_empty() {
                out.push_str("{}");
                return;
            }
            out.push('{');
            for (idx, (key, child)) in entries.iter().enumerate() {
                if idx > 0 {
                    out.push(',');
                }
                if pretty {
                    out.push('\n');
                    push_indent(out, indent + 1);
                }
                write_json_string(&key.value, out);
                out.push(':');
                if pretty {
                    out.push(' ');
                }
                write_json_value(child, pretty, indent + 1, out);
            }
            if pretty {
                out.push('\n');
                push_indent(out, indent);
            }
            out.push('}');
        }
    }
}

fn format_compact(val: &JsonValue<'_>) -> String {
    let mut out = String::new();
    write_json_value(val, false, 0, &mut out);
    out
}

fn build_document(root: &JsonValue<'_>, only_mode: Option<StructuredViewMode>) -> StructuredDocument {
    let tree = if only_mode.is_none_or(|m| m == StructuredViewMode::Tree) {
        let mut next_tree_id = 0usize;
        Some(build_tree_node(root, None, "$", "$", &mut next_tree_id))
    } else {
        None
    };
    let diagram = if only_mode.is_none_or(|m| m == StructuredViewMode::Diagram) {
        build_diagram(root)
    } else {
        DiagramGraph::default()
    };
    let tables = if only_mode.is_none_or(|m| m == StructuredViewMode::Table) {
        build_tables(root)
    } else {
        Vec::new()
    };

    StructuredDocument {
        file_type: FileType::Json,
        summary: describe_root(root),
        detected_csv_delimiter: None,
        tree,
        diagram,
        tables,
    }
}

fn json_path_member(parent_path: &str, key: &str) -> String {
    let is_simple = !key.is_empty()
        && !key.as_bytes()[0].is_ascii_digit()
        && key
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_');
    if is_simple {
        format!("{parent_path}.{key}")
    } else {
        let mut escaped = String::new();
        write_json_string(key, &mut escaped);
        format!("{parent_path}[{escaped}]")
    }
}

fn truncate_str(s: &str, max_chars: usize) -> String {
    let mut chars = s.chars();
    let prefix: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        format!("{prefix}…")
    } else {
        prefix
    }
}

fn scalar_preview(val: &JsonValue<'_>) -> String {
    match val {
        JsonValue::Null { .. } => "null".to_owned(),
        JsonValue::Bool { value, .. } => if *value { "true" } else { "false" }.to_owned(),
        JsonValue::Number { raw, .. } => truncate_str(raw, MAX_PREVIEW_CHARS),
        JsonValue::String { value, .. } => {
            let mut quoted = String::new();
            write_json_string(value, &mut quoted);
            truncate_str(&quoted, MAX_PREVIEW_CHARS)
        }
        JsonValue::Array { items, .. } => {
            let n = items.len();
            format!("[{n} {}]", if n == 1 { "item" } else { "items" })
        }
        JsonValue::Object { entries, .. } => {
            let n = entries.len();
            format!("{{{n} {}}}", if n == 1 { "key" } else { "keys" })
        }
    }
}

fn build_tree_node(
    val: &JsonValue<'_>,
    key: Option<&str>,
    display_label: &str,
    path: &str,
    next_id: &mut usize,
) -> TreeNode {
    let id = *next_id;
    *next_id += 1;

    let (value_preview, badge, copy_value, children) = match val {
        JsonValue::Object { entries, .. } => {
            let children = entries
                .iter()
                .map(|(k, v)| {
                    let child_path = json_path_member(path, &k.value);
                    build_tree_node(v, Some(&k.value), &k.value, &child_path, next_id)
                })
                .collect();
            (
                None,
                Some(format!("{{{}}}", entries.len())),
                format_compact(val),
                children,
            )
        }
        JsonValue::Array { items, .. } => {
            let children = items
                .iter()
                .enumerate()
                .map(|(i, v)| {
                    let label = format!("[{i}]");
                    let child_path = format!("{path}[{i}]");
                    build_tree_node(v, None, &label, &child_path, next_id)
                })
                .collect();
            (
                None,
                Some(format!("[{}]", items.len())),
                format_compact(val),
                children,
            )
        }
        JsonValue::String { value, .. } => (
            Some(scalar_preview(val)),
            None,
            value.clone(),
            Vec::new(),
        ),
        JsonValue::Number { raw, .. } => (
            Some(scalar_preview(val)),
            None,
            (*raw).to_owned(),
            Vec::new(),
        ),
        JsonValue::Bool { value, .. } => {
            let s = if *value { "true" } else { "false" };
            (Some(s.to_owned()), None, s.to_owned(), Vec::new())
        }
        JsonValue::Null { .. } => (
            Some("null".to_owned()),
            None,
            "null".to_owned(),
            Vec::new(),
        ),
    };

    TreeNode {
        id,
        key: key.map(str::to_owned),
        display_label: display_label.to_owned(),
        value_preview,
        kind: val.kind(),
        path: path.to_owned(),
        copy_value,
        byte_offset: val.offset(),
        byte_end: val.end(),
        badge,
        children,
    }
}

fn count_source_diagram_nodes(val: &JsonValue<'_>) -> usize {
    match val {
        JsonValue::Object { entries, .. } => {
            1 + entries
                .iter()
                .map(|(_, v)| {
                    if v.is_container() {
                        count_source_diagram_nodes(v)
                    } else {
                        0
                    }
                })
                .sum::<usize>()
        }
        JsonValue::Array { items, .. } => {
            1 + items
                .iter()
                .map(|v| {
                    if v.is_container() {
                        count_source_diagram_nodes(v)
                    } else {
                        0
                    }
                })
                .sum::<usize>()
        }
        _ => 1,
    }
}

fn build_diagram(root: &JsonValue<'_>) -> DiagramGraph {
    if !root.is_container() {
        let badge = match root.kind() {
            ValueKind::String => "string",
            ValueKind::Number => "number",
            ValueKind::Bool => "boolean",
            ValueKind::Null => "null",
            _ => "value",
        };
        let node = DiagramNode {
            id: 0,
            title: "$".to_owned(),
            badge: badge.to_owned(),
            badge_kind: DiagramBadgeKind::Primitive,
            path: "$".to_owned(),
            byte_offset: root.offset(),
            byte_end: root.end(),
            props: vec![DiagramProp {
                key: "value".to_owned(),
                value: scalar_preview(root),
                kind: root.kind(),
                child_node_id: None,
                byte_offset: root.offset(),
                byte_end: root.end(),
            }],
            children: Vec::new(),
        };
        return DiagramGraph {
            root: Some(0),
            nodes: vec![node],
            edges: Vec::new(),
            truncated: false,
            total_source_nodes: 1,
        };
    }

    let total_source_nodes = count_source_diagram_nodes(root);
    let mut nodes: Vec<DiagramNode> = Vec::new();
    let mut edges: Vec<DiagramEdge> = Vec::new();

    struct Pending<'a, 'b> {
        val: &'a JsonValue<'b>,
        title: String,
        path: String,
        parent: Option<(usize, usize)>,
    }

    let mut queue: VecDeque<Pending<'_, '_>> = VecDeque::new();
    queue.push_back(Pending {
        val: root,
        title: "$".to_owned(),
        path: "$".to_owned(),
        parent: None,
    });

    while let Some(item) = queue.pop_front() {
        if nodes.len() >= MAX_DIAGRAM_NODES {
            break;
        }
        let node_id = nodes.len();
        if let Some((parent_id, prop_idx)) = item.parent {
            if let Some(prop) = nodes[parent_id].props.get_mut(prop_idx) {
                prop.child_node_id = Some(node_id);
            }
            nodes[parent_id].children.push(node_id);
            edges.push(DiagramEdge {
                from_node: parent_id,
                from_prop_idx: Some(prop_idx),
                to_node: node_id,
                label: None,
            });
        }

        let (badge, badge_kind, props, child_items) = match item.val {
            JsonValue::Object { entries, .. } => {
                let mut props = Vec::with_capacity(entries.len());
                let mut children_to_queue = Vec::new();
                for (prop_idx, (k, v)) in entries.iter().enumerate() {
                    let child_path = json_path_member(&item.path, &k.value);
                    props.push(DiagramProp {
                        key: k.value.clone(),
                        value: scalar_preview(v),
                        kind: v.kind(),
                        child_node_id: None,
                        byte_offset: k.offset,
                        byte_end: v.end(),
                    });
                    if v.is_container() {
                        children_to_queue.push(Pending {
                            val: v,
                            title: k.value.clone(),
                            path: child_path,
                            parent: Some((node_id, prop_idx)),
                        });
                    }
                }
                (
                    format!("{{{}}}", entries.len()),
                    DiagramBadgeKind::Object,
                    props,
                    children_to_queue,
                )
            }
            JsonValue::Array { items, .. } => {
                let mut props = Vec::with_capacity(items.len());
                let mut children_to_queue = Vec::new();
                for (i, v) in items.iter().enumerate() {
                    let key_label = format!("[{i}]");
                    let child_path = format!("{}[{i}]", item.path);
                    props.push(DiagramProp {
                        key: key_label.clone(),
                        value: scalar_preview(v),
                        kind: v.kind(),
                        child_node_id: None,
                        byte_offset: v.offset(),
                        byte_end: v.end(),
                    });
                    if v.is_container() {
                        children_to_queue.push(Pending {
                            val: v,
                            title: key_label,
                            path: child_path,
                            parent: Some((node_id, i)),
                        });
                    }
                }
                (
                    format!("[{}]", items.len()),
                    DiagramBadgeKind::Array,
                    props,
                    children_to_queue,
                )
            }
            _ => unreachable!("only container nodes are queued"),
        };

        nodes.push(DiagramNode {
            id: node_id,
            title: item.title,
            badge,
            badge_kind,
            path: item.path,
            byte_offset: item.val.offset(),
            byte_end: item.val.end(),
            props,
            children: Vec::new(),
        });

        for child in child_items {
            queue.push_back(child);
        }
    }

    DiagramGraph {
        root: Some(0),
        nodes,
        edges,
        truncated: total_source_nodes > MAX_DIAGRAM_NODES,
        total_source_nodes,
    }
}

fn cell_text(val: &JsonValue<'_>) -> String {
    match val {
        JsonValue::String { value, .. } => value.clone(),
        JsonValue::Number { raw, .. } => (*raw).to_owned(),
        JsonValue::Bool { value, .. } => if *value { "true" } else { "false" }.to_owned(),
        JsonValue::Null { .. } => "null".to_owned(),
        JsonValue::Array { .. } | JsonValue::Object { .. } => format_compact(val),
    }
}

fn is_numeric_column(rows: &[Vec<String>], col_idx: usize) -> bool {
    let mut saw_non_empty = false;
    for row in rows {
        let cell = row.get(col_idx).map(String::as_str).unwrap_or("").trim();
        if cell.is_empty() {
            continue;
        }
        saw_non_empty = true;
        if !cell.parse::<f64>().is_ok_and(f64::is_finite) {
            return false;
        }
    }
    saw_non_empty
}

fn build_object_array_table(id: String, label: String, items: &[JsonValue<'_>]) -> TableDataset {
    let mut col_names: Vec<String> = Vec::new();
    let mut col_offsets: Vec<usize> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    let mut has_non_object = false;

    for item in items {
        if let JsonValue::Object { entries, .. } = item {
            for (k, _) in entries {
                if seen.insert(k.value.clone()) {
                    col_names.push(k.value.clone());
                    col_offsets.push(k.offset);
                }
            }
        } else {
            has_non_object = true;
        }
    }

    if has_non_object && seen.insert("value".to_owned()) {
        col_names.push("value".to_owned());
        col_offsets.push(items.first().map_or(0, JsonValue::offset));
    }

    let col_index_map: std::collections::HashMap<&str, usize> = col_names
        .iter()
        .enumerate()
        .map(|(i, name)| (name.as_str(), i))
        .collect();

    let mut rows = Vec::with_capacity(items.len());
    let mut row_byte_offsets = Vec::with_capacity(items.len());
    let mut row_byte_ends = Vec::with_capacity(items.len());
    let mut cell_byte_ranges = Vec::with_capacity(items.len());

    for item in items {
        row_byte_offsets.push(item.offset());
        row_byte_ends.push(item.end());
        let mut row = vec![String::new(); col_names.len()];
        let mut ranges = vec![(item.offset(), item.offset()); col_names.len()];
        match item {
            JsonValue::Object { entries, .. } => {
                for (k, v) in entries {
                    if let Some(&idx) = col_index_map.get(k.value.as_str()) {
                        row[idx] = cell_text(v);
                        ranges[idx] = (k.offset, v.end());
                    }
                }
            }
            other => {
                if let Some(&idx) = col_index_map.get("value") {
                    row[idx] = cell_text(other);
                    ranges[idx] = (other.offset(), other.end());
                }
            }
        }
        rows.push(row);
        cell_byte_ranges.push(ranges);
    }

    let columns = col_names
        .into_iter()
        .zip(col_offsets)
        .enumerate()
        .map(|(i, (name, byte_offset))| TableColumn {
            name,
            numeric: is_numeric_column(&rows, i),
            byte_offset,
        })
        .collect();

    TableDataset {
        id,
        label,
        columns,
        rows,
        row_byte_offsets,
        row_byte_ends,
        cell_byte_ranges,
    }
}

fn build_properties_table(entries: &[(JsonKey, JsonValue<'_>)]) -> TableDataset {
    let first_offset = entries.first().map_or(0, |(k, _)| k.offset);
    let columns = vec![
        TableColumn {
            name: "Key".to_owned(),
            numeric: false,
            byte_offset: first_offset,
        },
        TableColumn {
            name: "Type".to_owned(),
            numeric: false,
            byte_offset: first_offset,
        },
        TableColumn {
            name: "Value".to_owned(),
            numeric: false,
            byte_offset: first_offset,
        },
    ];

    let mut rows = Vec::with_capacity(entries.len());
    let mut row_byte_offsets = Vec::with_capacity(entries.len());
    let mut row_byte_ends = Vec::with_capacity(entries.len());
    let mut cell_byte_ranges = Vec::with_capacity(entries.len());

    for (k, v) in entries {
        row_byte_offsets.push(k.offset);
        row_byte_ends.push(v.end());
        let type_name = match v {
            JsonValue::Object { .. } => "object",
            JsonValue::Array { .. } => "array",
            JsonValue::String { .. } => "string",
            JsonValue::Number { .. } => "number",
            JsonValue::Bool { .. } => "boolean",
            JsonValue::Null { .. } => "null",
        };
        rows.push(vec![
            k.value.clone(),
            type_name.to_owned(),
            cell_text(v),
        ]);
        cell_byte_ranges.push(vec![
            (k.offset, v.offset()),
            (v.offset(), v.offset()),
            (v.offset(), v.end()),
        ]);
    }

    TableDataset {
        id: "properties".to_owned(),
        label: format!("Properties ({} keys)", entries.len()),
        columns,
        rows,
        row_byte_offsets,
        row_byte_ends,
        cell_byte_ranges,
    }
}

fn array_has_object(items: &[JsonValue<'_>]) -> bool {
    items
        .iter()
        .any(|v| matches!(v, JsonValue::Object { .. }))
}

fn build_tables(root: &JsonValue<'_>) -> Vec<TableDataset> {
    let mut tables = Vec::new();

    match root {
        JsonValue::Array { items, .. } => {
            if array_has_object(items) {
                tables.push(build_object_array_table(
                    "root".to_owned(),
                    format!("Root Array ({} rows)", items.len()),
                    items,
                ));
            } else if items.iter().any(|v| matches!(v, JsonValue::Array { .. })) {
                let max_cols = items
                    .iter()
                    .map(|v| match v {
                        JsonValue::Array { items: inner, .. } => inner.len(),
                        _ => 1,
                    })
                    .max()
                    .unwrap_or(0);
                let mut rows = Vec::with_capacity(items.len());
                let mut row_byte_offsets = Vec::with_capacity(items.len());
                let mut row_byte_ends = Vec::with_capacity(items.len());
                let mut cell_byte_ranges = Vec::with_capacity(items.len());
                for item in items {
                    row_byte_offsets.push(item.offset());
                    row_byte_ends.push(item.end());
                    let mut row = vec![String::new(); max_cols];
                    let mut ranges = vec![(item.offset(), item.offset()); max_cols];
                    match item {
                        JsonValue::Array { items: inner, .. } => {
                            for (i, v) in inner.iter().enumerate() {
                                row[i] = cell_text(v);
                                ranges[i] = (v.offset(), v.end());
                            }
                        }
                        other if max_cols > 0 => {
                            row[0] = cell_text(other);
                            ranges[0] = (other.offset(), other.end());
                        }
                        _ => {}
                    }
                    rows.push(row);
                    cell_byte_ranges.push(ranges);
                }
                let columns = (0..max_cols)
                    .map(|i| TableColumn {
                        name: format!("Col {}", i + 1),
                        numeric: is_numeric_column(&rows, i),
                        byte_offset: root.offset(),
                    })
                    .collect();
                tables.push(TableDataset {
                    id: "root".to_owned(),
                    label: format!("Root Array ({} rows)", items.len()),
                    columns,
                    rows,
                    row_byte_offsets,
                    row_byte_ends,
                    cell_byte_ranges,
                });
            } else {
                let mut rows = Vec::with_capacity(items.len());
                let mut row_byte_offsets = Vec::with_capacity(items.len());
                let mut row_byte_ends = Vec::with_capacity(items.len());
                let mut cell_byte_ranges = Vec::with_capacity(items.len());
                for (i, item) in items.iter().enumerate() {
                    row_byte_offsets.push(item.offset());
                    row_byte_ends.push(item.end());
                    rows.push(vec![(i + 1).to_string(), cell_text(item)]);
                    cell_byte_ranges.push(vec![
                        (item.offset(), item.offset()),
                        (item.offset(), item.end()),
                    ]);
                }
                let val_numeric = is_numeric_column(&rows, 1);
                tables.push(TableDataset {
                    id: "root".to_owned(),
                    label: format!("Root Array ({} rows)", items.len()),
                    columns: vec![
                        TableColumn {
                            name: "#".to_owned(),
                            numeric: !rows.is_empty(),
                            byte_offset: root.offset(),
                        },
                        TableColumn {
                            name: "Value".to_owned(),
                            numeric: val_numeric,
                            byte_offset: root.offset(),
                        },
                    ],
                    rows,
                    row_byte_offsets,
                    row_byte_ends,
                    cell_byte_ranges,
                });
            }
        }
        JsonValue::Object { entries, .. } => {
            // Scan top-level and 1-level nested objects for arrays containing >= 1 object.
            for (k, v) in entries {
                let path = json_path_member("$", &k.value);
                match v {
                    JsonValue::Array { items, .. } if array_has_object(items) => {
                        tables.push(build_object_array_table(
                            path.clone(),
                            format!("{path} ({} rows)", items.len()),
                            items,
                        ));
                    }
                    JsonValue::Object { entries: sub_entries, .. } => {
                        for (sk, sv) in sub_entries {
                            if let JsonValue::Array { items, .. } = sv
                                && array_has_object(items)
                            {
                                let sub_path = json_path_member(&path, &sk.value);
                                tables.push(build_object_array_table(
                                    sub_path.clone(),
                                    format!("{sub_path} ({} rows)", items.len()),
                                    items,
                                ));
                            }
                        }
                    }
                    _ => {}
                }
            }
            tables.push(build_properties_table(entries));
        }
        scalar => {
            let type_name = match scalar {
                JsonValue::String { .. } => "string",
                JsonValue::Number { .. } => "number",
                JsonValue::Bool { .. } => "boolean",
                JsonValue::Null { .. } => "null",
                _ => "value",
            };
            tables.push(TableDataset {
                id: "value".to_owned(),
                label: "Value".to_owned(),
                columns: vec![
                    TableColumn {
                        name: "Path".to_owned(),
                        numeric: false,
                        byte_offset: scalar.offset(),
                    },
                    TableColumn {
                        name: "Type".to_owned(),
                        numeric: false,
                        byte_offset: scalar.offset(),
                    },
                    TableColumn {
                        name: "Value".to_owned(),
                        numeric: matches!(scalar, JsonValue::Number { .. }),
                        byte_offset: scalar.offset(),
                    },
                ],
                rows: vec![vec![
                    "$".to_owned(),
                    type_name.to_owned(),
                    cell_text(scalar),
                ]],
                row_byte_offsets: vec![scalar.offset()],
                row_byte_ends: vec![scalar.end()],
                cell_byte_ranges: vec![vec![
                    (scalar.offset(), scalar.offset()),
                    (scalar.offset(), scalar.offset()),
                    (scalar.offset(), scalar.end()),
                ]],
            });
        }
    }

    tables
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn valid_cases_match_serde_json() {
        let samples = [
            "null",
            "true",
            "false",
            "0",
            "-0",
            "42",
            "-123.456e+7",
            "\"\"",
            "\"hello\\n\\t\\\"\\\\\\/\\b\\fworld\"",
            "[]",
            "{}",
            r#"{"z": 1, "a": [true, false, null, "ok"], "nested": {"k": 9007199254740993}}"#,
        ];

        for sample in samples {
            let serde_res: Result<serde_json::Value, _> = serde_json::from_str(sample);
            assert!(serde_res.is_ok(), "serde_json rejected valid sample: {sample}");
            let outcome = parse_json(sample);
            assert!(
                outcome.diagnostics.is_empty(),
                "our parser rejected valid sample {sample}: {:?}",
                outcome.diagnostics
            );
            assert!(outcome.document.is_some());
            assert!(validate_json(sample).is_ok());
        }
    }

    #[test]
    fn invalid_cases_match_serde_json_and_report_positions() {
        let invalids = [
            "",
            "   \n  ",
            "{\"a\": 1,}",
            "[1, 2,]",
            "{\"a\": 1} trailing",
            "\"unterminated",
            "\"bad\ncontrol\"",
            "\"bad\\xescape\"",
            "\"\\u123\"",
            "\"\\uD800\"",
            "\"\\uDC00\"",
            "\"\\uD800\\u0041\"",
            "01",
            "+1",
            ".5",
            "1.",
            "1e",
            "{key: 1}",
        ];

        for sample in invalids {
            let serde_res: Result<serde_json::Value, _> = serde_json::from_str(sample);
            assert!(serde_res.is_err(), "serde_json accepted invalid sample: {sample}");
            let outcome = parse_json(sample);
            assert!(outcome.document.is_none(), "expected failure for: {sample}");
            assert_eq!(outcome.diagnostics.len(), 1);
            let diag = &outcome.diagnostics[0];
            assert!(diag.line >= 1);
            assert!(diag.col >= 1);
            assert!(diag.byte_offset <= sample.len());
            assert!(validate_json(sample).is_err());
        }
    }

    #[test]
    fn rejects_depth_over_128() {
        let too_deep = format!("{}{}", "[".repeat(129), "]".repeat(129));
        let outcome = parse_json(&too_deep);
        assert!(outcome.document.is_none());
        assert_eq!(outcome.diagnostics.len(), 1);
        assert!(outcome.diagnostics[0].message.contains("128"));

        let ok_depth = format!("{}{}", "[".repeat(128), "]".repeat(128));
        assert!(parse_json(&ok_depth).document.is_some());
    }

    #[test]
    fn preserves_key_insertion_order_and_raw_numbers() {
        let src = r#"{"zeta": 1.00, "alpha": 1e+05, "beta": -0, "mu": 9007199254740993}"#;
        let pretty = format_json(src, true).unwrap();
        let z_pos = pretty.find("\"zeta\"").unwrap();
        let a_pos = pretty.find("\"alpha\"").unwrap();
        let b_pos = pretty.find("\"beta\"").unwrap();
        let m_pos = pretty.find("\"mu\"").unwrap();
        assert!(z_pos < a_pos && a_pos < b_pos && b_pos < m_pos);
        assert!(pretty.contains("1.00"));
        assert!(pretty.contains("1e+05"));
        assert!(pretty.contains("-0"));
        assert!(pretty.contains("9007199254740993"));

        let compact = format_json(&pretty, false).unwrap();
        assert_eq!(
            compact,
            r#"{"zeta":1.00,"alpha":1e+05,"beta":-0,"mu":9007199254740993}"#
        );
    }

    #[test]
    fn handles_cjk_emoji_and_surrogate_pairs_and_exact_offsets() {
        let src = "{\n  \"greeting\": \"你好 🚀 \\uD83D\\uDE80\",\n  \"num\": 42\n}";
        let outcome = parse_json(src);
        assert!(outcome.diagnostics.is_empty());
        let doc = outcome.document.unwrap();
        let tree = doc.tree.unwrap();
        assert_eq!(tree.children.len(), 2);

        let greeting = &tree.children[0];
        assert_eq!(greeting.copy_value, "你好 🚀 🚀");
        assert_eq!(greeting.path, "$.greeting");
        assert_eq!(&src[greeting.byte_offset..greeting.byte_offset + 1], "\"");

        let num = &tree.children[1];
        assert_eq!(num.path, "$.num");
        assert_eq!(&src[num.byte_offset..num.byte_offset + 2], "42");

        // Error column after CJK/emoji counts Unicode scalar chars (1-based)
        let bad = "{\n  \"🚀中文\": \n  }";
        let err = parse_json(bad).diagnostics.into_iter().next().unwrap();
        assert_eq!(err.line, 3);
        assert_eq!(err.col, 3);
        assert_eq!(&bad[err.byte_offset..err.byte_offset + 1], "}");
    }

    #[test]
    fn builds_diagram_edges_and_nested_array_tables() {
        let src = r#"{
            "meta": {"version": 1},
            "payload": {
                "users": [
                    {"id": 1, "name": "Ada", "score": 9.5},
                    {"id": 2, "name": "Linus", "extra": true}
                ]
            }
        }"#;
        let doc = parse_json(src).document.unwrap();

        // Diagram should have root ($), meta, payload, users, users[0], users[1] = 6 nodes, 5 edges
        assert!(!doc.diagram.truncated);
        assert_eq!(doc.diagram.total_source_nodes, 6);
        assert_eq!(doc.diagram.nodes.len(), 6);
        assert_eq!(doc.diagram.edges.len(), 5);
        assert_eq!(doc.diagram.nodes[0].badge_kind, DiagramBadgeKind::Object);

        // Tables should have $.payload.users (2 rows) + Properties fallback
        assert_eq!(doc.tables.len(), 2);
        let users_tbl = &doc.tables[0];
        assert_eq!(users_tbl.label, "$.payload.users (2 rows)");
        assert_eq!(
            users_tbl.columns.iter().map(|c| c.name.as_str()).collect::<Vec<_>>(),
            vec!["id", "name", "score", "extra"]
        );
        assert!(users_tbl.columns[0].numeric); // id
        assert!(!users_tbl.columns[1].numeric); // name
        assert!(users_tbl.columns[2].numeric); // score (9.5 and empty)
        assert!(!users_tbl.columns[3].numeric); // extra (true)
        assert_eq!(doc.tables[1].label, "Properties (2 keys)");
    }

    #[test]
    fn validate_summary_formats_cleanly() {
        assert_eq!(validate_json(r#"{"a":1,"b":2}"#).unwrap(), "Valid JSON · object (2 keys)");
        assert_eq!(validate_json(r#"[1,2,3]"#).unwrap(), "Valid JSON · array (3 items)");
    }
}
