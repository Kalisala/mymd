use std::collections::{HashMap, HashSet};

use crate::model::{CsvDelimiter, FileType, StructuredViewMode};
use crate::structured::model::{
    DiagramBadgeKind, DiagramEdge, DiagramGraph, DiagramNode, DiagramProp, ParseDiagnostic,
    StructuredDocument, StructuredParseOutcome, TableColumn, TableDataset, TreeNode, ValueKind,
};

const MAX_CSV_TREE_ROWS: usize = 5000;
const MAX_SAMPLE_CHARS: usize = 32;
const MAX_PREVIEW_CHARS: usize = 80;

#[derive(Debug, Clone)]
struct CsvField {
    value: String,
    byte_offset: usize,
    byte_end: usize,
}

#[derive(Debug, Clone)]
struct CsvRowData {
    fields: Vec<CsvField>,
    byte_offset: usize,
    byte_end: usize,
}

pub fn detect_csv_delimiter(text: &str) -> u8 {
    let base_offset = if text.starts_with('\u{FEFF}') {
        '\u{FEFF}'.len_utf8()
    } else {
        0
    };
    let body = &text[base_offset..];
    if body.is_empty() {
        return b',';
    }

    let candidates = [b',', b'\t', b';', b'|'];
    let mut best_delim = b',';
    let mut best_score = 0i64;

    for delim in candidates {
        let counts = sample_row_column_counts(body, delim, 25);
        if counts.is_empty() {
            continue;
        }
        let max_cols = counts.iter().copied().max().unwrap_or(0);
        if max_cols < 2 {
            continue;
        }

        // Find mode column count >= 2
        let mut freq: HashMap<usize, usize> = HashMap::new();
        for &c in &counts {
            if c >= 2 {
                *freq.entry(c).or_insert(0) += 1;
            }
        }
        let Some((mode_cols, mode_count)) = freq
            .into_iter()
            .max_by_key(|&(cols, count)| (count, cols))
        else {
            continue;
        };

        let total_rows = counts.len();
        let all_consistent = mode_count == total_rows && total_rows >= 2;
        let mismatch_penalty: i64 = counts
            .iter()
            .filter(|&&c| c != mode_cols)
            .map(|_| 400)
            .sum();

        let score = (mode_count as i64) * 1000
            + if all_consistent { 5000 } else { 0 }
            + (mode_cols as i64) * 10
            - mismatch_penalty;

        if score > best_score {
            best_score = score;
            best_delim = delim;
        }
    }

    best_delim
}

pub fn parse_csv(
    text: &str,
    delimiter: CsvDelimiter,
    has_header: bool,
) -> StructuredParseOutcome {
    parse_csv_with_mode(text, delimiter, has_header, None)
}

pub fn parse_csv_for_mode(
    text: &str,
    delimiter: CsvDelimiter,
    has_header: bool,
    mode: StructuredViewMode,
) -> StructuredParseOutcome {
    parse_csv_with_mode(text, delimiter, has_header, Some(mode))
}

fn parse_csv_with_mode(
    text: &str,
    delimiter: CsvDelimiter,
    has_header: bool,
    only_mode: Option<StructuredViewMode>,
) -> StructuredParseOutcome {
    let delim = delimiter
        .as_byte()
        .unwrap_or_else(|| detect_csv_delimiter(text));

    match scan_csv(text, delim) {
        Ok(rows) => {
            let doc = build_document(text, delim, has_header, &rows, only_mode);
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

pub fn validate_csv(
    text: &str,
    delimiter: CsvDelimiter,
    has_header: bool,
) -> Result<String, ParseDiagnostic> {
    let delim = delimiter
        .as_byte()
        .unwrap_or_else(|| detect_csv_delimiter(text));
    let rows = scan_csv(text, delim)?;
    let delim_name = delimiter_display_name(delim);

    if rows.is_empty() {
        return Ok(format!(
            "Valid CSV · 0 rows × 0 cols (delimiter: {delim_name})"
        ));
    }

    let expected_cols = rows[0].fields.len();
    for (idx, row) in rows.iter().enumerate().skip(1) {
        if row.fields.len() != expected_cols {
            let (line, col) = line_col_at(text, row.byte_offset);
            return Err(ParseDiagnostic {
                line,
                col,
                byte_offset: row.byte_offset,
                message: format!(
                    "Row {} has {} columns, expected {expected_cols}",
                    idx + 1,
                    row.fields.len()
                ),
            });
        }
    }

    let data_rows = if has_header {
        rows.len().saturating_sub(1)
    } else {
        rows.len()
    };

    Ok(format!(
        "Valid CSV · {data_rows} rows × {expected_cols} cols (delimiter: {delim_name})"
    ))
}

fn delimiter_display_name(delim: u8) -> &'static str {
    match delim {
        b',' => "comma",
        b'\t' => "tab",
        b';' => "semicolon",
        b'|' => "pipe",
        _ => "custom",
    }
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

fn sample_row_column_counts(body: &str, delim: u8, max_rows: usize) -> Vec<usize> {
    let bytes = body.as_bytes();
    let mut pos = 0usize;
    let mut counts = Vec::new();

    while pos < bytes.len() && counts.len() < max_rows {
        let row_start = pos;
        let mut cols = 1usize;
        let mut in_quotes = false;
        let mut saw_non_ws = false;

        while pos < bytes.len() {
            let b = bytes[pos];
            if in_quotes {
                if b == b'"' {
                    if pos + 1 < bytes.len() && bytes[pos + 1] == b'"' {
                        pos += 2;
                        continue;
                    }
                    in_quotes = false;
                }
                pos += 1;
            } else if b == b'"' && (pos == row_start || bytes[pos - 1] == delim || bytes[pos - 1] == b'\n') {
                in_quotes = true;
                saw_non_ws = true;
                pos += 1;
            } else if b == delim {
                cols += 1;
                saw_non_ws = true;
                pos += 1;
            } else if b == b'\r' {
                pos += 1;
                if pos < bytes.len() && bytes[pos] == b'\n' {
                    pos += 1;
                }
                break;
            } else if b == b'\n' {
                pos += 1;
                break;
            } else {
                if !b.is_ascii_whitespace() {
                    saw_non_ws = true;
                }
                pos += 1;
            }
        }

        if saw_non_ws || cols > 1 {
            counts.push(cols);
        }
    }

    counts
}

fn scan_csv(text: &str, delim: u8) -> Result<Vec<CsvRowData>, ParseDiagnostic> {
    let base_offset = if text.starts_with('\u{FEFF}') {
        '\u{FEFF}'.len_utf8()
    } else {
        0
    };
    let body = &text[base_offset..];
    let bytes = body.as_bytes();
    let mut pos = 0usize;
    let mut rows = Vec::new();

    while pos < bytes.len() {
        let row_byte_offset = base_offset + pos;
        let mut fields = Vec::new();

        loop {
            let field_byte_offset = base_offset + pos;
            if pos < bytes.len() && bytes[pos] == b'"' {
                let quote_offset = base_offset + pos;
                pos += 1; // opening quote
                let mut value = String::new();
                let mut chunk_start = pos;
                let mut closed = false;

                while pos < bytes.len() {
                    let b = bytes[pos];
                    if b == b'"' {
                        if chunk_start < pos {
                            value.push_str(&body[chunk_start..pos]);
                        }
                        if pos + 1 < bytes.len() && bytes[pos + 1] == b'"' {
                            value.push('"');
                            pos += 2;
                            chunk_start = pos;
                        } else {
                            pos += 1; // closing quote
                            closed = true;
                            break;
                        }
                    } else if b < 0x80 {
                        pos += 1;
                    } else {
                        let ch_len = body[pos..].chars().next().map(char::len_utf8).unwrap_or(1);
                        pos += ch_len;
                    }
                }

                if !closed {
                    let (line, col) = line_col_at(text, quote_offset);
                    return Err(ParseDiagnostic {
                        line,
                        col,
                        byte_offset: quote_offset,
                        message: "Unclosed quoted field in CSV".to_owned(),
                    });
                }

                // Consume anything up to next delimiter or line ending
                while pos < bytes.len()
                    && bytes[pos] != delim
                    && bytes[pos] != b'\r'
                    && bytes[pos] != b'\n'
                {
                    if bytes[pos] != b' ' && bytes[pos] != b'\t' {
                        let ch_len = body[pos..].chars().next().map(char::len_utf8).unwrap_or(1);
                        value.push_str(&body[pos..pos + ch_len]);
                        pos += ch_len;
                    } else {
                        pos += 1;
                    }
                }

                fields.push(CsvField {
                    value,
                    byte_offset: field_byte_offset,
                    byte_end: base_offset + pos,
                });
            } else {
                let start = pos;
                while pos < bytes.len()
                    && bytes[pos] != delim
                    && bytes[pos] != b'\r'
                    && bytes[pos] != b'\n'
                {
                    pos += 1;
                }
                fields.push(CsvField {
                    value: body[start..pos].to_owned(),
                    byte_offset: field_byte_offset,
                    byte_end: base_offset + pos,
                });
            }

            if pos < bytes.len() && bytes[pos] == delim {
                pos += 1;
                continue;
            }
            let row_byte_end = base_offset + pos;
            if pos < bytes.len() && bytes[pos] == b'\r' {
                pos += 1;
                if pos < bytes.len() && bytes[pos] == b'\n' {
                    pos += 1;
                }
            } else if pos < bytes.len() && bytes[pos] == b'\n' {
                pos += 1;
            }
            rows.push(CsvRowData {
                fields,
                byte_offset: row_byte_offset,
                byte_end: row_byte_end,
            });
            break;
        }
    }

    Ok(rows)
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

fn is_iso_date(s: &str) -> bool {
    // Accepts YYYY-MM-DD, YYYY/MM/DD, and ISO-8601 date-times starting with YYYY-MM-DD[T ]HH:MM
    let b = s.as_bytes();
    if b.len() < 10 {
        return false;
    }
    let sep = b[4];
    if (sep != b'-' && sep != b'/') || b[7] != sep {
        return false;
    }
    let digits = |slice: &[u8]| slice.iter().all(u8::is_ascii_digit);
    if !digits(&b[0..4]) || !digits(&b[5..7]) || !digits(&b[8..10]) {
        return false;
    }
    let month: u8 = s[5..7].parse().unwrap_or(0);
    let day: u8 = s[8..10].parse().unwrap_or(0);
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return false;
    }
    if b.len() == 10 {
        return true;
    }
    matches!(b[10], b'T' | b't' | b' ') && b.len() >= 16 && b[13] == b':'
}

fn is_bool_literal(s: &str) -> bool {
    matches!(
        s.to_ascii_lowercase().as_str(),
        "true" | "false" | "yes" | "no"
    )
}

#[derive(Debug, Clone)]
struct ColumnStats {
    inferred_type: &'static str,
    non_empty: usize,
    total: usize,
    distinct: usize,
    range: Option<String>,
    sample: Option<String>,
}

fn analyze_column(rows: &[Vec<String>], col_idx: usize) -> ColumnStats {
    let total = rows.len();
    let mut non_empty = 0usize;
    let mut distinct_set: HashSet<&str> = HashSet::new();
    let mut samples: Vec<String> = Vec::new();

    let mut all_int = true;
    let mut all_num = true;
    let mut all_bool = true;
    let mut all_date = true;

    let mut saw_typed = false;
    let mut saw_plain_string = false;

    let mut min_i = i64::MAX;
    let mut max_i = i64::MIN;
    let mut min_f = f64::INFINITY;
    let mut max_f = f64::NEG_INFINITY;

    for row in rows {
        let raw = row.get(col_idx).map(String::as_str).unwrap_or("");
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        non_empty += 1;
        if distinct_set.insert(raw) && samples.len() < 2 {
            samples.push(truncate_str(raw, MAX_SAMPLE_CHARS));
        }

        let is_int = trimmed.parse::<i64>().is_ok();
        let is_num = trimmed.parse::<f64>().is_ok_and(f64::is_finite);
        let is_bool = is_bool_literal(trimmed);
        let is_date = is_iso_date(trimmed);

        if is_int {
            let v: i64 = trimmed.parse().unwrap_or(0);
            min_i = min_i.min(v);
            max_i = max_i.max(v);
        } else {
            all_int = false;
        }

        if is_num {
            let v: f64 = trimmed.parse().unwrap_or(0.0);
            min_f = min_f.min(v);
            max_f = max_f.max(v);
        } else {
            all_num = false;
        }

        if !is_bool {
            all_bool = false;
        }
        if !is_date {
            all_date = false;
        }

        if is_num || is_bool || is_date {
            saw_typed = true;
        } else {
            saw_plain_string = true;
        }
    }

    let inferred_type = if non_empty == 0 {
        "Empty"
    } else if all_int {
        "Int"
    } else if all_num {
        "Number"
    } else if all_bool {
        "Bool"
    } else if all_date {
        "Date"
    } else if saw_typed && saw_plain_string {
        "Mixed"
    } else if saw_typed {
        // Different non-string types combined (e.g. number + bool or number + date)
        "Mixed"
    } else {
        "String"
    };

    let range = match inferred_type {
        "Int" => Some(format!("{min_i} .. {max_i}")),
        "Number" => Some(format!("{min_f} .. {max_f}")),
        _ => None,
    };

    let sample = if samples.is_empty() {
        None
    } else {
        Some(samples.join(", "))
    };

    ColumnStats {
        inferred_type,
        non_empty,
        total,
        distinct: distinct_set.len(),
        range,
        sample,
    }
}

fn value_kind_for_csv_type(inferred: &str) -> ValueKind {
    match inferred {
        "Int" | "Number" => ValueKind::Number,
        "Bool" => ValueKind::Bool,
        "Empty" => ValueKind::Null,
        _ => ValueKind::String,
    }
}

fn build_document(
    _text: &str,
    delim: u8,
    has_header: bool,
    rows: &[CsvRowData],
    only_mode: Option<StructuredViewMode>,
) -> StructuredDocument {
    let want_tree = only_mode.is_none_or(|m| m == StructuredViewMode::Tree);
    let want_diagram = only_mode.is_none_or(|m| m == StructuredViewMode::Diagram);
    let want_table = only_mode.is_none_or(|m| m == StructuredViewMode::Table);
    let delim_name = delimiter_display_name(delim);

    if rows.is_empty() {
        let root_tree = if want_tree {
            Some(TreeNode {
                id: 0,
                key: None,
                display_label: "CSV Dataset".to_owned(),
                value_preview: Some("0 rows × 0 cols".to_owned()),
                kind: ValueKind::CsvRoot,
                path: "$".to_owned(),
                copy_value: String::new(),
                byte_offset: 0,
                byte_end: 0,
                badge: Some("0 rows".to_owned()),
                children: Vec::new(),
            })
        } else {
            None
        };
        let diagram = if want_diagram {
            DiagramGraph {
                root: Some(0),
                nodes: vec![DiagramNode {
                    id: 0,
                    title: "CSV Schema".to_owned(),
                    badge: "CSV".to_owned(),
                    badge_kind: DiagramBadgeKind::CsvDataset,
                    path: "$".to_owned(),
                    byte_offset: 0,
                    byte_end: 0,
                    props: vec![
                        DiagramProp {
                            key: "rows".to_owned(),
                            value: "0".to_owned(),
                            kind: ValueKind::Number,
                            child_node_id: None,
                            byte_offset: 0,
                            byte_end: 0,
                        },
                        DiagramProp {
                            key: "columns".to_owned(),
                            value: "0".to_owned(),
                            kind: ValueKind::Number,
                            child_node_id: None,
                            byte_offset: 0,
                            byte_end: 0,
                        },
                        DiagramProp {
                            key: "delimiter".to_owned(),
                            value: delim_name.to_owned(),
                            kind: ValueKind::String,
                            child_node_id: None,
                            byte_offset: 0,
                            byte_end: 0,
                        },
                        DiagramProp {
                            key: "header".to_owned(),
                            value: if has_header { "row 1" } else { "synthetic" }.to_owned(),
                            kind: ValueKind::String,
                            child_node_id: None,
                            byte_offset: 0,
                            byte_end: 0,
                        },
                    ],
                    children: Vec::new(),
                }],
                edges: Vec::new(),
                truncated: false,
                total_source_nodes: 1,
            }
        } else {
            DiagramGraph::default()
        };
        let tables = if want_table {
            vec![TableDataset {
                id: "csv".to_owned(),
                label: "CSV Data (0 rows)".to_owned(),
                columns: Vec::new(),
                rows: Vec::new(),
                row_byte_offsets: Vec::new(),
                row_byte_ends: Vec::new(),
                cell_byte_ranges: Vec::new(),
            }]
        } else {
            Vec::new()
        };
        return StructuredDocument {
            file_type: FileType::Csv,
            summary: format!("CSV · 0 rows × 0 cols ({delim_name})"),
            detected_csv_delimiter: Some(delim),
            tree: root_tree,
            diagram,
            tables,
        };
    }

    let doc_end = rows.last().map_or(0, |r| r.byte_end);
    let max_cols = rows.iter().map(|r| r.fields.len()).max().unwrap_or(0);
    let data_slice = if has_header { &rows[1..] } else { rows };

    let mut col_names = Vec::with_capacity(max_cols);
    let mut col_offsets = Vec::with_capacity(max_cols);
    let mut col_ends = Vec::with_capacity(max_cols);
    for c in 0..max_cols {
        let name = if has_header {
            rows[0]
                .fields
                .get(c)
                .map(|f| f.value.trim())
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .unwrap_or_else(|| format!("Col {}", c + 1))
        } else {
            format!("Col {}", c + 1)
        };
        let (offset, end) = rows[0]
            .fields
            .get(c)
            .map(|f| (f.byte_offset, f.byte_end))
            .unwrap_or((rows[0].byte_offset, rows[0].byte_end));
        col_names.push(name);
        col_offsets.push(offset);
        col_ends.push(end);
    }

    let need_table_rows = want_table || want_diagram;
    let mut table_rows = if need_table_rows {
        Vec::with_capacity(data_slice.len())
    } else {
        Vec::new()
    };
    let mut row_byte_offsets = if want_table {
        Vec::with_capacity(data_slice.len())
    } else {
        Vec::new()
    };
    let mut row_byte_ends = if want_table {
        Vec::with_capacity(data_slice.len())
    } else {
        Vec::new()
    };
    let mut cell_byte_ranges = if want_table {
        Vec::with_capacity(data_slice.len())
    } else {
        Vec::new()
    };
    if need_table_rows {
        for r in data_slice {
            if want_table {
                row_byte_offsets.push(r.byte_offset);
                row_byte_ends.push(r.byte_end);
                let mut ranges = vec![(r.byte_offset, r.byte_offset); max_cols];
                for (c, field) in r.fields.iter().enumerate() {
                    ranges[c] = (field.byte_offset, field.byte_end);
                }
                cell_byte_ranges.push(ranges);
            }
            let mut vals = vec![String::new(); max_cols];
            for (c, field) in r.fields.iter().enumerate() {
                vals[c] = field.value.clone();
            }
            table_rows.push(vals);
        }
    }

    // Build Tree only when requested
    let tree_truncated = want_tree && data_slice.len() > MAX_CSV_TREE_ROWS;
    let tree = if want_tree {
        let mut next_tree_id = 1usize;
        let mut row_nodes = Vec::with_capacity(data_slice.len().min(MAX_CSV_TREE_ROWS));
        for (idx, r) in data_slice.iter().take(MAX_CSV_TREE_ROWS).enumerate() {
            let row_num = idx + 1;
            let row_id = next_tree_id;
            next_tree_id += 1;

            let mut cell_nodes = Vec::with_capacity(max_cols);
            let mut row_copy = String::new();
            for c in 0..max_cols {
                let cell_id = next_tree_id;
                next_tree_id += 1;
                let col_name = &col_names[c];
                let cell_val = r.fields.get(c).map(|f| f.value.as_str()).unwrap_or("");
                if c > 0 {
                    row_copy.push(',');
                }
                row_copy.push_str(cell_val);
                let (cell_offset, cell_end) = r
                    .fields
                    .get(c)
                    .map(|f| (f.byte_offset, f.byte_end))
                    .unwrap_or((r.byte_offset, r.byte_offset));
                cell_nodes.push(TreeNode {
                    id: cell_id,
                    key: Some(col_name.clone()),
                    display_label: col_name.clone(),
                    value_preview: Some(truncate_str(cell_val, MAX_PREVIEW_CHARS)),
                    kind: ValueKind::CsvCell,
                    path: format!("row[{row_num}].{col_name}"),
                    copy_value: cell_val.to_owned(),
                    byte_offset: cell_offset,
                    byte_end: cell_end,
                    badge: None,
                    children: Vec::new(),
                });
            }

            row_nodes.push(TreeNode {
                id: row_id,
                key: None,
                display_label: format!("Row {row_num}"),
                value_preview: None,
                kind: ValueKind::CsvRow,
                path: format!("row[{row_num}]"),
                copy_value: row_copy,
                byte_offset: r.byte_offset,
                byte_end: r.byte_end,
                badge: Some(format!("{max_cols} cols")),
                children: cell_nodes,
            });
        }

        Some(TreeNode {
            id: 0,
            key: None,
            display_label: "CSV Dataset".to_owned(),
            value_preview: Some(if tree_truncated {
                format!(
                    "{} rows × {} cols (tree capped at {MAX_CSV_TREE_ROWS} rows)",
                    data_slice.len(),
                    max_cols
                )
            } else {
                format!("{} rows × {} cols", data_slice.len(), max_cols)
            }),
            kind: ValueKind::CsvRoot,
            path: "$".to_owned(),
            copy_value: String::new(),
            byte_offset: 0,
            byte_end: doc_end,
            badge: Some(format!("{} rows", data_slice.len())),
            children: row_nodes,
        })
    } else {
        None
    };

    // Build CSV Schema Diagram only when requested
    let diagram = if want_diagram {
        let mut root_props = vec![
            DiagramProp {
                key: "rows".to_owned(),
                value: data_slice.len().to_string(),
                kind: ValueKind::Number,
                child_node_id: None,
                byte_offset: 0,
                byte_end: 0,
            },
            DiagramProp {
                key: "columns".to_owned(),
                value: max_cols.to_string(),
                kind: ValueKind::Number,
                child_node_id: None,
                byte_offset: 0,
                byte_end: 0,
            },
            DiagramProp {
                key: "delimiter".to_owned(),
                value: delim_name.to_owned(),
                kind: ValueKind::String,
                child_node_id: None,
                byte_offset: 0,
                byte_end: 0,
            },
            DiagramProp {
                key: "header".to_owned(),
                value: if has_header { "row 1" } else { "synthetic" }.to_owned(),
                kind: ValueKind::String,
                child_node_id: None,
                byte_offset: 0,
                byte_end: 0,
            },
        ];

        let mut diagram_nodes = Vec::with_capacity(1 + max_cols);
        let mut diagram_edges = Vec::with_capacity(max_cols);
        let mut root_children = Vec::with_capacity(max_cols);

        diagram_nodes.push(DiagramNode {
            id: 0,
            title: "CSV Schema".to_owned(),
            badge: "CSV".to_owned(),
            badge_kind: DiagramBadgeKind::CsvDataset,
            path: "$".to_owned(),
            byte_offset: 0,
            byte_end: doc_end,
            props: Vec::new(),
            children: Vec::new(),
        });

        for c in 0..max_cols {
            let stats = analyze_column(&table_rows, c);
            let col_node_id = 1 + c;
            let prop_idx = root_props.len();
            root_props.push(DiagramProp {
                key: col_names[c].clone(),
                value: stats.inferred_type.to_owned(),
                kind: value_kind_for_csv_type(stats.inferred_type),
                child_node_id: Some(col_node_id),
                byte_offset: col_offsets[c],
                byte_end: col_ends[c],
            });
            root_children.push(col_node_id);
            diagram_edges.push(DiagramEdge {
                from_node: 0,
                from_prop_idx: Some(prop_idx),
                to_node: col_node_id,
                label: None,
            });

            let pct = if stats.total == 0 {
                0
            } else {
                (stats.non_empty * 100) / stats.total
            };
            let distinct_val = if stats.distinct == stats.non_empty && stats.non_empty > 0 {
                format!("{} (unique)", stats.distinct)
            } else {
                stats.distinct.to_string()
            };

            let mut col_props = vec![
                DiagramProp {
                    key: "type".to_owned(),
                    value: stats.inferred_type.to_owned(),
                    kind: value_kind_for_csv_type(stats.inferred_type),
                    child_node_id: None,
                    byte_offset: col_offsets[c],
                    byte_end: col_ends[c],
                },
                DiagramProp {
                    key: "non-empty".to_owned(),
                    value: format!("{}/{} ({pct}%)", stats.non_empty, stats.total),
                    kind: ValueKind::String,
                    child_node_id: None,
                    byte_offset: col_offsets[c],
                    byte_end: col_ends[c],
                },
                DiagramProp {
                    key: "distinct".to_owned(),
                    value: distinct_val,
                    kind: ValueKind::String,
                    child_node_id: None,
                    byte_offset: col_offsets[c],
                    byte_end: col_ends[c],
                },
            ];
            if let Some(range) = stats.range {
                col_props.push(DiagramProp {
                    key: "range".to_owned(),
                    value: range,
                    kind: ValueKind::Number,
                    child_node_id: None,
                    byte_offset: col_offsets[c],
                    byte_end: col_ends[c],
                });
            }
            if let Some(sample) = stats.sample {
                col_props.push(DiagramProp {
                    key: "sample".to_owned(),
                    value: sample,
                    kind: ValueKind::String,
                    child_node_id: None,
                    byte_offset: col_offsets[c],
                    byte_end: col_ends[c],
                });
            }

            diagram_nodes.push(DiagramNode {
                id: col_node_id,
                title: col_names[c].clone(),
                badge: stats.inferred_type.to_owned(),
                badge_kind: DiagramBadgeKind::CsvColumn,
                path: format!("$.{}", col_names[c]),
                byte_offset: col_offsets[c],
                byte_end: col_ends[c],
                props: col_props,
                children: Vec::new(),
            });
        }

        diagram_nodes[0].props = root_props;
        diagram_nodes[0].children = root_children;

        DiagramGraph {
            root: Some(0),
            nodes: diagram_nodes,
            edges: diagram_edges,
            truncated: false,
            total_source_nodes: 1 + max_cols,
        }
    } else {
        DiagramGraph::default()
    };

    // Build Table only when requested (move table_rows directly without cloning!)
    let tables = if want_table {
        let table_columns: Vec<TableColumn> = col_names
            .iter()
            .zip(col_offsets.iter())
            .enumerate()
            .map(|(c, (name, &byte_offset))| TableColumn {
                name: name.clone(),
                numeric: is_numeric_column(&table_rows, c),
                byte_offset,
            })
            .collect();
        vec![TableDataset {
            id: "csv".to_owned(),
            label: format!("CSV Data ({} rows)", data_slice.len()),
            columns: table_columns,
            rows: table_rows,
            row_byte_offsets,
            row_byte_ends,
            cell_byte_ranges,
        }]
    } else {
        Vec::new()
    };

    let summary = if tree_truncated {
        format!(
            "CSV · {} rows × {} cols ({delim_name}; tree capped at {MAX_CSV_TREE_ROWS})",
            data_slice.len(),
            max_cols
        )
    } else {
        format!("CSV · {} rows × {} cols ({delim_name})", data_slice.len(), max_cols)
    };

    StructuredDocument {
        file_type: FileType::Csv,
        summary,
        detected_csv_delimiter: Some(delim),
        tree,
        diagram,
        tables,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_delimiters_correctly() {
        assert_eq!(detect_csv_delimiter("a,b,c\n1,2,3\n4,5,6\n"), b',');
        assert_eq!(detect_csv_delimiter("a;b;c\n1;2;3\n4;5;6\n"), b';');
        assert_eq!(detect_csv_delimiter("a\tb\tc\n1\t2\t3\n4\t5\t6\n"), b'\t');
        assert_eq!(detect_csv_delimiter("a|b|c\n1|2|3\n4|5|6\n"), b'|');
        assert_eq!(detect_csv_delimiter("single_col\nrow1\nrow2\n"), b',');
    }

    #[test]
    fn parses_rfc4180_quotes_escapes_multiline_crlf_and_bom() {
        let csv = "\u{FEFF}id,notes,city\r\n1,\"Hello, \"\"World\"\"\",\"New\nYork\"\r\n2,plain,Tokyo\r\n";
        let outcome = parse_csv(csv, CsvDelimiter::Auto, true);
        assert!(outcome.diagnostics.is_empty());
        let doc = outcome.document.unwrap();
        assert_eq!(doc.detected_csv_delimiter, Some(b','));

        let table = &doc.tables[0];
        assert_eq!(table.label, "CSV Data (2 rows)");
        assert_eq!(table.columns.len(), 3);
        assert!(table.columns[0].numeric);
        assert_eq!(table.rows[0], vec!["1", "Hello, \"World\"", "New\nYork"]);
        assert_eq!(table.rows[1], vec!["2", "plain", "Tokyo"]);

        // BOM stripped while keeping byte_offsets valid in original `csv`
        assert_eq!(table.columns[0].byte_offset, 3);
        assert_eq!(&csv[table.columns[0].byte_offset..table.columns[0].byte_offset + 2], "id");
        assert_eq!(
            &csv[table.row_byte_offsets[0]..table.row_byte_offsets[0] + 1],
            "1"
        );
    }

    #[test]
    fn handles_has_header_false_and_empty_input() {
        let csv = "10,Alice\n20,Bob\n";
        let doc = parse_csv(csv, CsvDelimiter::Comma, false).document.unwrap();
        let table = &doc.tables[0];
        assert_eq!(table.columns[0].name, "Col 1");
        assert_eq!(table.columns[1].name, "Col 2");
        assert_eq!(table.rows.len(), 2);

        let empty_doc = parse_csv("", CsvDelimiter::Auto, true).document.unwrap();
        assert_eq!(empty_doc.tables[0].rows.len(), 0);
        assert_eq!(empty_doc.tables[0].columns.len(), 0);
        assert!(validate_csv("", CsvDelimiter::Auto, true).is_ok());
    }

    #[test]
    fn validates_ragged_and_unclosed_quotes_and_parses_ragged_leniently() {
        let ragged = "a,b,c\n1,2\n3,4,5,6\n";
        let err = validate_csv(ragged, CsvDelimiter::Comma, true).unwrap_err();
        assert_eq!(err.line, 2);
        assert_eq!(err.col, 1);

        // parse_csv pads/expands ragged rows cleanly
        let doc = parse_csv(ragged, CsvDelimiter::Comma, true).document.unwrap();
        assert_eq!(doc.tables[0].columns.len(), 4);
        assert_eq!(doc.tables[0].columns[3].name, "Col 4");
        assert_eq!(doc.tables[0].rows[0], vec!["1", "2", "", ""]);
        assert_eq!(doc.tables[0].rows[1], vec!["3", "4", "5", "6"]);

        let unclosed = "a,b\n1,\"unterminated\n2,3";
        let err2 = validate_csv(unclosed, CsvDelimiter::Comma, true).unwrap_err();
        assert_eq!(err2.line, 2);
        assert_eq!(err2.col, 3);
        assert_eq!(&unclosed[err2.byte_offset..err2.byte_offset + 1], "\"");
        assert!(parse_csv(unclosed, CsvDelimiter::Comma, true).document.is_none());

        assert_eq!(
            validate_csv("a;b\n1;2\n3;4\n", CsvDelimiter::Auto, true).unwrap(),
            "Valid CSV · 2 rows × 2 cols (delimiter: semicolon)"
        );
    }

    #[test]
    fn builds_csv_tree_and_schema_diagram_type_inference() {
        let csv = concat!(
            "id,score,active,joined,name,mixed,empty\n",
            "1,9.5,true,2024-01-15,Ada,10,\n",
            "2,8.25,false,2024-02-20,Grace,N/A,\n",
            "3,9.5,true,2024-03-01,Linus,20,\n",
        );
        let doc = parse_csv(csv, CsvDelimiter::Comma, true).document.unwrap();

        // Tree check
        let tree = doc.tree.unwrap();
        assert_eq!(tree.kind, ValueKind::CsvRoot);
        assert_eq!(tree.children.len(), 3);
        assert_eq!(tree.children[0].kind, ValueKind::CsvRow);
        assert_eq!(tree.children[0].display_label, "Row 1");
        assert_eq!(tree.children[0].children[4].kind, ValueKind::CsvCell);
        assert_eq!(tree.children[0].children[4].path, "row[1].name");
        assert_eq!(tree.children[0].children[4].copy_value, "Ada");

        // Diagram Schema check
        let diag = &doc.diagram;
        assert_eq!(diag.root, Some(0));
        assert_eq!(diag.nodes.len(), 8); // root + 7 columns
        assert_eq!(diag.edges.len(), 7);
        assert_eq!(diag.nodes[0].badge_kind, DiagramBadgeKind::CsvDataset);
        assert_eq!(diag.nodes[0].title, "CSV Schema");

        let types: Vec<&str> = diag.nodes[1..].iter().map(|n| n.badge.as_str()).collect();
        assert_eq!(
            types,
            vec!["Int", "Number", "Bool", "Date", "String", "Mixed", "Empty"]
        );

        // Int column checks: unique + range
        let id_node = &diag.nodes[1];
        assert_eq!(id_node.badge_kind, DiagramBadgeKind::CsvColumn);
        assert_eq!(id_node.props[2].value, "3 (unique)");
        assert_eq!(id_node.props[3].key, "range");
        assert_eq!(id_node.props[3].value, "1 .. 3");

        // Number column checks: non-unique + range
        let score_node = &diag.nodes[2];
        assert_eq!(score_node.props[2].value, "2");
        assert_eq!(score_node.props[3].value, "8.25 .. 9.5");
    }
}
