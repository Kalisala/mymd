use std::borrow::Cow;
use std::collections::HashSet;
use std::fmt::Write as _;

use crate::editor::diff::{DiffOp, myers_diff_ops_with_limit, split_logical_lines};

/// Maximum Myers edit distance for explicit Compare mode.
const COMPARE_MAX_MYERS_D: usize = 4096;

/// Maximum Myers edit distance for intraline word/token diff on a modified line pair.
const INTRALINE_MAX_MYERS_D: usize = 128;

/// Skip intraline diffing on extremely long lines to stay responsive.
const INTRALINE_MAX_LINE_BYTES: usize = 2048;

/// Default number of unchanged context lines around each hunk when "Changes Only" is enabled.
pub const DEFAULT_CONTEXT_LINES: usize = 3;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CompareOptions {
    pub ignore_whitespace: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RowKind {
    Equal,
    Added,
    Deleted,
    Modified,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AlignedRow {
    pub left_line: Option<usize>,
    pub right_line: Option<usize>,
    pub kind: RowKind,
    /// Byte ranges within `left_line` that differ (only populated for `RowKind::Modified`).
    pub left_spans: Vec<(usize, usize)>,
    /// Byte ranges within `right_line` that differ (only populated for `RowKind::Modified`).
    pub right_spans: Vec<(usize, usize)>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DiffHunk {
    pub row_start: usize,
    pub row_end: usize,
    pub left_start: usize,
    pub left_count: usize,
    pub right_start: usize,
    pub right_count: usize,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DiffStats {
    pub added: usize,
    pub deleted: usize,
    pub modified: usize,
    pub hunks: usize,
}

impl DiffStats {
    pub fn is_identical(&self) -> bool {
        self.added == 0 && self.deleted == 0 && self.modified == 0
    }
}

#[derive(Debug, Clone, Default)]
pub struct CompareDiff {
    pub rows: Vec<AlignedRow>,
    pub hunks: Vec<DiffHunk>,
    pub stats: DiffStats,
    pub left_line_count: usize,
    pub right_line_count: usize,
    /// True if the diff exceeded `COMPARE_MAX_MYERS_D` and fell back to a single-hunk alignment.
    pub truncated: bool,
}

impl CompareDiff {
    pub fn is_identical(&self) -> bool {
        self.stats.is_identical()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SideBySideItem {
    Row(usize),
    Collapsed {
        start_row: usize,
        end_row: usize,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnifiedItem {
    Equal {
        row_idx: usize,
        left_line: usize,
        right_line: usize,
    },
    Deleted {
        row_idx: usize,
        left_line: usize,
        from_modified: bool,
    },
    Added {
        row_idx: usize,
        right_line: usize,
        from_modified: bool,
    },
    Collapsed {
        start_row: usize,
        end_row: usize,
    },
}

fn normalize_ws(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut prev_ws = false;
    for ch in line.trim().chars() {
        if ch.is_whitespace() {
            if !prev_ws {
                out.push(' ');
                prev_ws = true;
            }
        } else {
            out.push(ch);
            prev_ws = false;
        }
    }
    out
}

fn prepare_compare_lines<'a>(lines: &[&'a str], ignore_whitespace: bool) -> Vec<Cow<'a, str>> {
    if !ignore_whitespace {
        lines.iter().map(|&s| Cow::Borrowed(s)).collect()
    } else {
        lines.iter().map(|&s| Cow::Owned(normalize_ws(s))).collect()
    }
}

/// Split a line into alternating word, whitespace, and punctuation slices with byte offsets.
fn tokenize_intraline(line: &str) -> Vec<(usize, usize, &str)> {
    let mut tokens = Vec::new();
    let mut iter = line.char_indices().peekable();
    while let Some((start, ch)) = iter.next() {
        let mut end = start + ch.len_utf8();
        if ch.is_alphanumeric() || ch == '_' {
            while let Some(&(i, c)) = iter.peek() {
                if c.is_alphanumeric() || c == '_' {
                    end = i + c.len_utf8();
                    iter.next();
                } else {
                    break;
                }
            }
        } else if ch.is_whitespace() {
            while let Some(&(i, c)) = iter.peek() {
                if c.is_whitespace() {
                    end = i + c.len_utf8();
                    iter.next();
                } else {
                    break;
                }
            }
        }
        tokens.push((start, end, &line[start..end]));
    }
    tokens
}

fn push_merged_span(spans: &mut Vec<(usize, usize)>, start: usize, end: usize) {
    if start >= end {
        return;
    }
    if let Some(last) = spans.last_mut()
        && last.1 == start
    {
        last.1 = end;
        return;
    }
    spans.push((start, end));
}

/// Compute intraline changed byte spans `(left_spans, right_spans)` for a paired modified line.
pub fn compute_intraline_spans(
    left: &str,
    right: &str,
    ignore_whitespace: bool,
) -> (Vec<(usize, usize)>, Vec<(usize, usize)>) {
    if left.is_empty()
        || right.is_empty()
        || left.len() > INTRALINE_MAX_LINE_BYTES
        || right.len() > INTRALINE_MAX_LINE_BYTES
    {
        return (Vec::new(), Vec::new());
    }

    let left_toks = tokenize_intraline(left);
    let right_toks = tokenize_intraline(right);
    let a_strs: Vec<&str> = left_toks.iter().map(|t| t.2).collect();
    let b_strs: Vec<&str> = right_toks.iter().map(|t| t.2).collect();

    let Some(ops) = myers_diff_ops_with_limit(&a_strs, &b_strs, INTRALINE_MAX_MYERS_D) else {
        return (Vec::new(), Vec::new());
    };

    let mut left_spans = Vec::new();
    let mut right_spans = Vec::new();
    let mut li = 0usize;
    let mut ri = 0usize;
    for op in ops {
        match op {
            DiffOp::Equal => {
                li += 1;
                ri += 1;
            }
            DiffOp::Delete => {
                let (s, e, text) = left_toks[li];
                if !ignore_whitespace || !text.chars().all(char::is_whitespace) {
                    push_merged_span(&mut left_spans, s, e);
                }
                li += 1;
            }
            DiffOp::Insert => {
                let (s, e, text) = right_toks[ri];
                if !ignore_whitespace || !text.chars().all(char::is_whitespace) {
                    push_merged_span(&mut right_spans, s, e);
                }
                ri += 1;
            }
        }
    }

    (left_spans, right_spans)
}

fn push_change_block(
    rows: &mut Vec<AlignedRow>,
    hunks: &mut Vec<DiffHunk>,
    stats: &mut DiffStats,
    left_lines: &[&str],
    right_lines: &[&str],
    left_start: usize,
    del_count: usize,
    right_start: usize,
    ins_count: usize,
    ignore_whitespace: bool,
) {
    if del_count == 0 && ins_count == 0 {
        return;
    }

    let row_start = rows.len();
    let paired = del_count.min(ins_count);

    for k in 0..paired {
        let li = left_start + k;
        let ri = right_start + k;
        let (left_spans, right_spans) =
            compute_intraline_spans(left_lines[li], right_lines[ri], ignore_whitespace);
        rows.push(AlignedRow {
            left_line: Some(li),
            right_line: Some(ri),
            kind: RowKind::Modified,
            left_spans,
            right_spans,
        });
        stats.modified += 1;
    }

    if del_count > paired {
        for k in paired..del_count {
            rows.push(AlignedRow {
                left_line: Some(left_start + k),
                right_line: None,
                kind: RowKind::Deleted,
                left_spans: Vec::new(),
                right_spans: Vec::new(),
            });
            stats.deleted += 1;
        }
    }

    if ins_count > paired {
        for k in paired..ins_count {
            rows.push(AlignedRow {
                left_line: None,
                right_line: Some(right_start + k),
                kind: RowKind::Added,
                left_spans: Vec::new(),
                right_spans: Vec::new(),
            });
            stats.added += 1;
        }
    }

    let row_end = rows.len();
    hunks.push(DiffHunk {
        row_start,
        row_end,
        left_start,
        left_count: del_count,
        right_start,
        right_count: ins_count,
    });
    stats.hunks += 1;
}

/// Compute a full aligned side-by-side/unified diff between `left` and `right`.
pub fn compute_compare_diff(left: &str, right: &str, options: CompareOptions) -> CompareDiff {
    let left_lines: Vec<&str> = if left.is_empty() {
        Vec::new()
    } else {
        split_logical_lines(left)
    };
    let right_lines: Vec<&str> = if right.is_empty() {
        Vec::new()
    } else {
        split_logical_lines(right)
    };

    let left_line_count = left_lines.len();
    let right_line_count = right_lines.len();

    if left_lines.is_empty() && right_lines.is_empty() {
        return CompareDiff::default();
    }

    let left_cmp = prepare_compare_lines(&left_lines, options.ignore_whitespace);
    let right_cmp = prepare_compare_lines(&right_lines, options.ignore_whitespace);

    let min_len = left_cmp.len().min(right_cmp.len());
    let mut prefix = 0usize;
    while prefix < min_len && left_cmp[prefix] == right_cmp[prefix] {
        prefix += 1;
    }

    let mut suffix = 0usize;
    while suffix < min_len - prefix
        && left_cmp[left_cmp.len() - 1 - suffix] == right_cmp[right_cmp.len() - 1 - suffix]
    {
        suffix += 1;
    }

    let a_mid_cows = &left_cmp[prefix..left_cmp.len() - suffix];
    let b_mid_cows = &right_cmp[prefix..right_cmp.len() - suffix];

    let mut rows = Vec::with_capacity(left_line_count.max(right_line_count));
    let mut hunks = Vec::new();
    let mut stats = DiffStats::default();
    let mut truncated = false;

    for i in 0..prefix {
        rows.push(AlignedRow {
            left_line: Some(i),
            right_line: Some(i),
            kind: RowKind::Equal,
            left_spans: Vec::new(),
            right_spans: Vec::new(),
        });
    }

    if !a_mid_cows.is_empty() || !b_mid_cows.is_empty() {
        if a_mid_cows.is_empty() || b_mid_cows.is_empty() {
            push_change_block(
                &mut rows,
                &mut hunks,
                &mut stats,
                &left_lines,
                &right_lines,
                prefix,
                a_mid_cows.len(),
                prefix,
                b_mid_cows.len(),
                options.ignore_whitespace,
            );
        } else {
            let a_mid: Vec<&str> = a_mid_cows.iter().map(Cow::as_ref).collect();
            let b_mid: Vec<&str> = b_mid_cows.iter().map(Cow::as_ref).collect();

            if let Some(ops) = myers_diff_ops_with_limit(&a_mid, &b_mid, COMPARE_MAX_MYERS_D) {
                let mut cur_l = prefix;
                let mut cur_r = prefix;
                let mut idx = 0usize;
                while idx < ops.len() {
                    if ops[idx] == DiffOp::Equal {
                        rows.push(AlignedRow {
                            left_line: Some(cur_l),
                            right_line: Some(cur_r),
                            kind: RowKind::Equal,
                            left_spans: Vec::new(),
                            right_spans: Vec::new(),
                        });
                        cur_l += 1;
                        cur_r += 1;
                        idx += 1;
                        continue;
                    }
                    let start_l = cur_l;
                    let start_r = cur_r;
                    let mut del_count = 0usize;
                    let mut ins_count = 0usize;
                    while idx < ops.len() && ops[idx] != DiffOp::Equal {
                        match ops[idx] {
                            DiffOp::Delete => {
                                del_count += 1;
                                cur_l += 1;
                            }
                            DiffOp::Insert => {
                                ins_count += 1;
                                cur_r += 1;
                            }
                            DiffOp::Equal => unreachable!(),
                        }
                        idx += 1;
                    }
                    push_change_block(
                        &mut rows,
                        &mut hunks,
                        &mut stats,
                        &left_lines,
                        &right_lines,
                        start_l,
                        del_count,
                        start_r,
                        ins_count,
                        options.ignore_whitespace,
                    );
                }
            } else {
                truncated = true;
                push_change_block(
                    &mut rows,
                    &mut hunks,
                    &mut stats,
                    &left_lines,
                    &right_lines,
                    prefix,
                    a_mid.len(),
                    prefix,
                    b_mid.len(),
                    options.ignore_whitespace,
                );
            }
        }
    }

    let left_suffix_start = left_line_count - suffix;
    let right_suffix_start = right_line_count - suffix;
    for i in 0..suffix {
        rows.push(AlignedRow {
            left_line: Some(left_suffix_start + i),
            right_line: Some(right_suffix_start + i),
            kind: RowKind::Equal,
            left_spans: Vec::new(),
            right_spans: Vec::new(),
        });
    }

    CompareDiff {
        rows,
        hunks,
        stats,
        left_line_count,
        right_line_count,
        truncated,
    }
}

/// Build visible row ranges when `only_changes` is enabled, keeping `context` unchanged rows
/// around every hunk and honoring manually expanded collapsed ranges.
fn visible_row_mask(
    diff: &CompareDiff,
    only_changes: bool,
    context: usize,
    expanded_ranges: &HashSet<(usize, usize)>,
) -> Vec<bool> {
    let n = diff.rows.len();
    if !only_changes || diff.hunks.is_empty() {
        return vec![true; n];
    }

    let mut visible = vec![false; n];
    for hunk in &diff.hunks {
        let start = hunk.row_start.saturating_sub(context);
        let end = (hunk.row_end + context).min(n);
        for slot in &mut visible[start..end] {
            *slot = true;
        }
    }

    // Re-expand any collapsed region the user explicitly clicked.
    for &(s, e) in expanded_ranges {
        let start = s.min(n);
        let end = e.min(n);
        for slot in &mut visible[start..end] {
            *slot = true;
        }
    }

    visible
}

/// Build the virtualized display list for Side-by-Side mode.
pub fn build_side_by_side_items(
    diff: &CompareDiff,
    only_changes: bool,
    context: usize,
    expanded_ranges: &HashSet<(usize, usize)>,
) -> Vec<SideBySideItem> {
    let n = diff.rows.len();
    if !only_changes || diff.hunks.is_empty() {
        return (0..n).map(SideBySideItem::Row).collect();
    }

    let visible = visible_row_mask(diff, only_changes, context, expanded_ranges);
    let mut items = Vec::with_capacity(n);
    let mut i = 0usize;
    while i < n {
        if visible[i] {
            items.push(SideBySideItem::Row(i));
            i += 1;
        } else {
            let start = i;
            while i < n && !visible[i] {
                i += 1;
            }
            // Don't collapse a single line — showing the line itself is cleaner.
            if i - start <= 1 {
                items.push(SideBySideItem::Row(start));
            } else {
                items.push(SideBySideItem::Collapsed {
                    start_row: start,
                    end_row: i,
                });
            }
        }
    }
    items
}

/// Build the virtualized display list for Unified (inline) mode.
/// Within each hunk, deleted/modified-left lines are emitted first, followed by added/modified-right lines.
pub fn build_unified_items(
    diff: &CompareDiff,
    only_changes: bool,
    context: usize,
    expanded_ranges: &HashSet<(usize, usize)>,
) -> Vec<UnifiedItem> {
    let n = diff.rows.len();
    let visible = visible_row_mask(diff, only_changes, context, expanded_ranges);
    let mut items = Vec::with_capacity(n);
    let mut i = 0usize;
    while i < n {
        if !visible[i] {
            let start = i;
            while i < n && !visible[i] {
                i += 1;
            }
            if i - start <= 1 {
                let row = &diff.rows[start];
                if let (Some(l), Some(r)) = (row.left_line, row.right_line) {
                    items.push(UnifiedItem::Equal {
                        row_idx: start,
                        left_line: l,
                        right_line: r,
                    });
                }
            } else {
                items.push(UnifiedItem::Collapsed {
                    start_row: start,
                    end_row: i,
                });
            }
            continue;
        }

        let row = &diff.rows[i];
        if row.kind == RowKind::Equal {
            if let (Some(l), Some(r)) = (row.left_line, row.right_line) {
                items.push(UnifiedItem::Equal {
                    row_idx: i,
                    left_line: l,
                    right_line: r,
                });
            }
            i += 1;
            continue;
        }

        // Group contiguous non-equal rows so `-` lines appear together before `+` lines.
        let hunk_start = i;
        while i < n && visible[i] && diff.rows[i].kind != RowKind::Equal {
            i += 1;
        }
        for (offset, r) in diff.rows[hunk_start..i].iter().enumerate() {
            let row_idx = hunk_start + offset;
            if let Some(l) = r.left_line {
                items.push(UnifiedItem::Deleted {
                    row_idx,
                    left_line: l,
                    from_modified: r.kind == RowKind::Modified,
                });
            }
        }
        for (offset, r) in diff.rows[hunk_start..i].iter().enumerate() {
            let row_idx = hunk_start + offset;
            if let Some(ri) = r.right_line {
                items.push(UnifiedItem::Added {
                    row_idx,
                    right_line: ri,
                    from_modified: r.kind == RowKind::Modified,
                });
            }
        }
    }
    items
}

/// Apply a single hunk from `left_text` onto `right_text`, replacing the hunk's right-side
/// line range with the hunk's left-side lines.
pub fn apply_hunk_to_right(left_text: &str, right_text: &str, hunk: &DiffHunk) -> String {
    let left_lines: Vec<&str> = if left_text.is_empty() {
        Vec::new()
    } else {
        split_logical_lines(left_text)
    };
    let right_lines: Vec<&str> = if right_text.is_empty() {
        Vec::new()
    } else {
        split_logical_lines(right_text)
    };

    let l_start = hunk.left_start.min(left_lines.len());
    let l_end = (l_start + hunk.left_count).min(left_lines.len());
    let r_start = hunk.right_start.min(right_lines.len());
    let r_end = (r_start + hunk.right_count).min(right_lines.len());

    let mut out_lines: Vec<&str> =
        Vec::with_capacity(right_lines.len() - (r_end - r_start) + (l_end - l_start));
    out_lines.extend_from_slice(&right_lines[..r_start]);
    out_lines.extend_from_slice(&left_lines[l_start..l_end]);
    out_lines.extend_from_slice(&right_lines[r_end..]);

    out_lines.join("\n")
}

/// Format a standard unified diff (`.patch`) string from `CompareDiff`.
pub fn format_unified_patch(
    left_label: &str,
    right_label: &str,
    left_text: &str,
    right_text: &str,
    diff: &CompareDiff,
    context: usize,
) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "--- {left_label}");
    let _ = writeln!(out, "+++ {right_label}");

    if diff.hunks.is_empty() {
        return out;
    }

    let left_lines: Vec<&str> = if left_text.is_empty() {
        Vec::new()
    } else {
        split_logical_lines(left_text)
    };
    let right_lines: Vec<&str> = if right_text.is_empty() {
        Vec::new()
    } else {
        split_logical_lines(right_text)
    };

    // Merge hunks whose context windows overlap.
    let n = diff.rows.len();
    let mut groups: Vec<(usize, usize)> = Vec::new();
    for h in &diff.hunks {
        let s = h.row_start.saturating_sub(context);
        let e = (h.row_end + context).min(n);
        if let Some(last) = groups.last_mut()
            && s <= last.1
        {
            last.1 = last.1.max(e);
        } else {
            groups.push((s, e));
        }
    }

    for (g_start, g_end) in groups {
        let slice = &diff.rows[g_start..g_end];
        let mut l_first: Option<usize> = None;
        let mut r_first: Option<usize> = None;
        let mut l_cnt = 0usize;
        let mut r_cnt = 0usize;

        for row in slice {
            if let Some(l) = row.left_line {
                if l_first.is_none() {
                    l_first = Some(l);
                }
                l_cnt += 1;
            }
            if let Some(r) = row.right_line {
                if r_first.is_none() {
                    r_first = Some(r);
                }
                r_cnt += 1;
            }
        }

        let l_start_1 = if l_cnt == 0 {
            l_first.unwrap_or(0)
        } else {
            l_first.unwrap_or(0) + 1
        };
        let r_start_1 = if r_cnt == 0 {
            r_first.unwrap_or(0)
        } else {
            r_first.unwrap_or(0) + 1
        };

        let _ = writeln!(out, "@@ -{l_start_1},{l_cnt} +{r_start_1},{r_cnt} @@");

        let mut i = g_start;
        while i < g_end {
            let row = &diff.rows[i];
            if row.kind == RowKind::Equal {
                if let Some(l) = row.left_line {
                    let _ = writeln!(out, " {}", left_lines[l]);
                }
                i += 1;
                continue;
            }
            let block_start = i;
            while i < g_end && diff.rows[i].kind != RowKind::Equal {
                i += 1;
            }
            for r in &diff.rows[block_start..i] {
                if let Some(l) = r.left_line {
                    let _ = writeln!(out, "-{}", left_lines[l]);
                }
            }
            for r in &diff.rows[block_start..i] {
                if let Some(ri) = r.right_line {
                    let _ = writeln!(out, "+{}", right_lines[ri]);
                }
            }
        }
    }

    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identical_inputs_produce_zero_hunks() {
        let diff = compute_compare_diff("a\nb\nc", "a\r\nb\r\nc", CompareOptions::default());
        assert!(diff.is_identical());
        assert_eq!(diff.rows.len(), 3);
        assert!(diff.hunks.is_empty());
    }

    #[test]
    fn aligns_modified_added_and_deleted_lines() {
        let left = "line 1\nline 2\nline 3\nline 4\nline 5";
        let right = "line 1\nline 2 edited\nextra\nline 3\nline 5";
        let diff = compute_compare_diff(left, right, CompareOptions::default());

        assert_eq!(diff.stats.modified, 1);
        assert_eq!(diff.stats.added, 1);
        assert_eq!(diff.stats.deleted, 1);
        assert_eq!(diff.stats.hunks, 2);

        // Modified row has intraline spans highlighting " edited".
        let mod_row = &diff.rows[1];
        assert_eq!(mod_row.kind, RowKind::Modified);
        assert!(!mod_row.right_spans.is_empty());
    }

    #[test]
    fn ignore_whitespace_option_suppresses_ws_only_diffs() {
        let left = "  fn foo() {\n    let x = 1;\n}";
        let right = "fn foo() {\n  let   x = 1;\n}";
        let strict = compute_compare_diff(left, right, CompareOptions { ignore_whitespace: false });
        assert!(!strict.is_identical());

        let relaxed = compute_compare_diff(left, right, CompareOptions { ignore_whitespace: true });
        assert!(relaxed.is_identical());
    }

    #[test]
    fn context_folding_collapses_unchanged_middle_and_expands_on_demand() {
        let mut left_lines: Vec<String> = (1..=20).map(|i| format!("line {i}")).collect();
        let mut right_lines = left_lines.clone();
        right_lines[0] = "line 1 changed".into();
        right_lines[19] = "line 20 changed".into();

        let left = left_lines.join("\n");
        let right = right_lines.join("\n");
        let diff = compute_compare_diff(&left, &right, CompareOptions::default());

        let collapsed = build_side_by_side_items(&diff, true, 2, &HashSet::new());
        let collapsed_range = collapsed.iter().find_map(|item| match *item {
            SideBySideItem::Collapsed { start_row, end_row } => Some((start_row, end_row)),
            SideBySideItem::Row(_) => None,
        });
        assert!(collapsed_range.is_some());

        let mut expanded = HashSet::new();
        expanded.insert(collapsed_range.unwrap());
        let after_expand = build_side_by_side_items(&diff, true, 2, &expanded);
        assert!(
            after_expand
                .iter()
                .all(|item| matches!(item, SideBySideItem::Row(_)))
        );
        assert_eq!(after_expand.len(), diff.rows.len());

        // Silence unused mut warning cleanly
        left_lines.clear();
    }

    #[test]
    fn apply_hunk_to_right_roundtrips_back_to_left() {
        let left = "alpha\nbeta\ngamma\ndelta";
        let right = "alpha\nBETA\nextra\ndelta";
        let diff = compute_compare_diff(left, right, CompareOptions::default());
        assert_eq!(diff.hunks.len(), 1);

        let patched = apply_hunk_to_right(left, right, &diff.hunks[0]);
        assert_eq!(patched, left);
    }

    #[test]
    fn apply_hunk_handles_empty_documents() {
        let diff_add = compute_compare_diff("", "a\nb", CompareOptions::default());
        assert_eq!(apply_hunk_to_right("", "a\nb", &diff_add.hunks[0]), "");

        let diff_del = compute_compare_diff("a\nb", "", CompareOptions::default());
        assert_eq!(apply_hunk_to_right("a\nb", "", &diff_del.hunks[0]), "a\nb");
    }

    #[test]
    fn unified_patch_formats_headers_and_hunk_lines() {
        let left = "one\ntwo\nthree";
        let right = "one\nTWO\nthree\nfour";
        let diff = compute_compare_diff(left, right, CompareOptions::default());
        let patch = format_unified_patch("a.txt", "b.txt", left, right, &diff, 1);
        assert!(patch.contains("--- a.txt"));
        assert!(patch.contains("+++ b.txt"));
        assert!(patch.contains("-two"));
        assert!(patch.contains("+TWO"));
        assert!(patch.contains("+four"));
    }
}
