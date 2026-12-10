use std::collections::HashSet;

use crate::model::{
    CompletionItem, CompletionKind, CompletionRequest, CompletionResult, HeadingAnchor,
    byte_to_char, char_to_byte,
};

use super::paths::{is_markdown_or_text_path, scan_relative_paths};
use super::snippets::{
    CALLOUT_KINDS, CODE_LANGUAGES, EMOJI_SHORTCODES, EXPLICIT_EXTRA_SNIPPETS, SLASH_SNIPPETS,
};

const MAX_COMPLETION_ITEMS: usize = 25;

/// Extract unique footnote labels from `[^label]:` definitions in document order.
pub fn extract_footnotes(text: &str) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut labels = Vec::new();
    let mut active_fence: Option<(char, usize)> = None;

    for raw_line in text.lines() {
        let line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
        let trimmed = line.trim_start_matches([' ', '\t']);

        if let Some((fence_ch, fence_len)) = active_fence {
            if is_closing_fence(trimmed, fence_ch, fence_len) {
                active_fence = None;
            }
            continue;
        } else if let Some((fence_ch, fence_len)) = parse_opening_fence(trimmed) {
            active_fence = Some((fence_ch, fence_len));
            continue;
        }

        if let Some(rest) = trimmed.strip_prefix("[^")
            && let Some(close_idx) = rest.find("]:")
        {
            let label = &rest[..close_idx];
            if !label.is_empty()
                && !label
                    .chars()
                    .any(|c| c.is_whitespace() || c == '[' || c == ']')
                && seen.insert(label.to_owned())
            {
                labels.push(label.to_owned());
            }
        }
    }

    labels
}

/// Compute context-aware IntelliSense completions at `req.cursor_char`.
pub fn compute_completions(req: &CompletionRequest<'_>) -> Option<CompletionResult> {
    let cursor_byte = char_to_byte(req.text, req.cursor_char);
    let cursor_char = byte_to_char(req.text, cursor_byte);
    let before_cursor = &req.text[..cursor_byte];
    let after_cursor = &req.text[cursor_byte..];

    let line_start_byte = before_cursor.rfind('\n').map_or(0, |idx| idx + 1);
    let line_before = &req.text[line_start_byte..cursor_byte];
    let line_start_char = byte_to_char(req.text, line_start_byte);

    // 0. Wikilink: [[prefix  (completes note names; closes with `]]`)
    if let Some((open_rel_byte, prefix)) = parse_wikilink_trigger(line_before) {
        let replace_start_char = byte_to_char(req.text, line_start_byte + open_rel_byte + 2);
        let close = !after_cursor.starts_with("]]");
        let mut items = Vec::new();
        for note in req.wiki_notes {
            let score = fuzzy_score(&note.label, prefix)
                .into_iter()
                .chain(fuzzy_score(&note.insert, prefix).map(|s| s - 1))
                .max();
            let Some(score) = score else { continue };
            let insert_text = if close {
                format!("{}]]", note.insert)
            } else {
                note.insert.clone()
            };
            let cursor_offset_chars = insert_text.chars().count();
            items.push(CompletionItem {
                label: note.label.clone(),
                detail: note.detail.clone(),
                kind: CompletionKind::Note,
                insert_text,
                replace_start_char,
                replace_end_char: cursor_char,
                cursor_offset_chars,
                score,
            });
        }
        return finalize_result(items, "[[");
    }

    // 1. Image link path: ![...](prefix
    // 2. Link path: [...](prefix
    if let Some((paren_rel_byte, is_image, prefix)) = parse_link_path_trigger(line_before) {
        if prefix.starts_with("http://")
            || prefix.starts_with("https://")
            || prefix.starts_with("data:")
        {
            return None;
        }
        let base_dir = req.base_dir?;
        let replace_start_char = byte_to_char(req.text, line_start_byte + paren_rel_byte + 2);
        let paths = scan_relative_paths(base_dir, prefix, is_image);
        let mut items = Vec::with_capacity(paths.len());

        for (rel_path, is_dir) in paths {
            let Some(base_score) = fuzzy_score(&rel_path, prefix) else {
                continue;
            };
            let priority_bonus = if is_dir {
                2
            } else if !is_image && is_markdown_or_text_path(&rel_path) {
                1
            } else {
                0
            };
            let detail = if is_dir {
                "Directory".to_owned()
            } else if is_image {
                "Image".to_owned()
            } else if is_markdown_or_text_path(&rel_path) {
                "Markdown / Text".to_owned()
            } else {
                "File".to_owned()
            };
            let cursor_offset_chars = rel_path.chars().count();
            items.push(CompletionItem {
                label: rel_path.clone(),
                detail,
                kind: CompletionKind::Path,
                insert_text: rel_path,
                replace_start_char,
                replace_end_char: cursor_char,
                cursor_offset_chars,
                score: base_score + priority_bonus,
            });
        }

        let trigger = if is_image { "![](" } else { "](" };
        return finalize_result(items, trigger);
    }

    // 3. Heading anchor: ](#prefix or [...](#prefix
    if let Some((anchor_rel_byte, prefix)) = parse_heading_anchor_trigger(line_before) {
        let replace_start_char = byte_to_char(req.text, line_start_byte + anchor_rel_byte + 3);
        let close_paren = !after_cursor.starts_with(')');
        let mut items = Vec::with_capacity(req.headings.len());

        for heading in req.headings {
            let Some(score) = score_heading(heading, prefix) else {
                continue;
            };
            let insert_text = if close_paren {
                format!("{})", heading.slug)
            } else {
                heading.slug.clone()
            };
            let cursor_offset_chars = insert_text.chars().count();
            items.push(CompletionItem {
                label: format!("#{}", heading.slug),
                detail: format!("H{} · {}", heading.level, heading.title),
                kind: CompletionKind::Heading,
                insert_text,
                replace_start_char,
                replace_end_char: cursor_char,
                cursor_offset_chars,
                score,
            });
        }

        return finalize_result(items, "](#");
    }

    // 4. Footnote ref: [^prefix
    if let Some((fn_rel_byte, prefix)) = parse_footnote_trigger(line_before) {
        let replace_start_char = byte_to_char(req.text, line_start_byte + fn_rel_byte + 2);
        let close_bracket = !after_cursor.starts_with(']');
        let footnotes = extract_footnotes(req.text);
        let mut items = Vec::with_capacity(footnotes.len());

        for label in footnotes {
            let Some(score) = fuzzy_score(&label, prefix) else {
                continue;
            };
            let insert_text = if close_bracket {
                format!("{label}]")
            } else {
                label.clone()
            };
            let cursor_offset_chars = insert_text.chars().count();
            items.push(CompletionItem {
                label: format!("[^{label}]"),
                detail: "Footnote reference".to_owned(),
                kind: CompletionKind::Footnote,
                insert_text,
                replace_start_char,
                replace_end_char: cursor_char,
                cursor_offset_chars,
                score,
            });
        }

        return finalize_result(items, "[^");
    }

    // 5. Fenced code block language: optional spaces + ```prefix
    if let Some((prefix_start_byte, prefix)) = parse_fence_language_trigger(line_before) {
        if !prefix.is_empty() || !is_inside_backtick_fence(&req.text[..line_start_byte]) {
            let replace_start_char = byte_to_char(req.text, line_start_byte + prefix_start_byte);
            let mut items = Vec::with_capacity(CODE_LANGUAGES.len());

            for lang in CODE_LANGUAGES {
                let Some(score) = fuzzy_score(lang.id, prefix) else {
                    continue;
                };
                items.push(CompletionItem {
                    label: lang.id.to_owned(),
                    detail: lang.description.to_owned(),
                    kind: CompletionKind::Language,
                    insert_text: lang.id.to_owned(),
                    replace_start_char,
                    replace_end_char: cursor_char,
                    cursor_offset_chars: lang.id.chars().count(),
                    score,
                });
            }

            return finalize_result(items, "```");
        }
    }

    // 6. GitHub callout: optional spaces + > [!prefix
    if let Some((prefix_start_byte, prefix)) = parse_callout_trigger(line_before) {
        let replace_start_char = byte_to_char(req.text, line_start_byte + prefix_start_byte);
        let mut items = Vec::with_capacity(CALLOUT_KINDS.len());

        for callout in CALLOUT_KINDS {
            let Some(score) = fuzzy_score(callout.kind, prefix) else {
                continue;
            };
            items.push(CompletionItem {
                label: callout.kind.to_owned(),
                detail: callout.description.to_owned(),
                kind: CompletionKind::Syntax,
                insert_text: callout.insert_text.to_owned(),
                replace_start_char,
                replace_end_char: cursor_char,
                cursor_offset_chars: callout.cursor_offset_chars,
                score,
            });
        }

        return finalize_result(items, "> [!");
    }

    // 7. Task checkbox: optional spaces + - [prefix or * [prefix
    if let Some((marker_rel_byte, marker, prefix)) = parse_task_checkbox_trigger(line_before) {
        let replace_start_char = byte_to_char(req.text, line_start_byte + marker_rel_byte);
        let unchecked = format!("{marker} [ ] ");
        let checked = format!("{marker} [x] ");
        let mut items = Vec::new();

        if prefix.is_empty() || prefix == " " {
            items.push(CompletionItem {
                label: unchecked.clone(),
                detail: "Unchecked task item".to_owned(),
                kind: CompletionKind::Syntax,
                cursor_offset_chars: unchecked.chars().count(),
                insert_text: unchecked,
                replace_start_char,
                replace_end_char: cursor_char,
                score: 1000,
            });
        }
        if prefix.is_empty() || prefix.eq_ignore_ascii_case("x") {
            items.push(CompletionItem {
                label: checked.clone(),
                detail: "Completed task item".to_owned(),
                kind: CompletionKind::Syntax,
                cursor_offset_chars: checked.chars().count(),
                insert_text: checked,
                replace_start_char,
                replace_end_char: cursor_char,
                score: 900,
            });
        }

        return finalize_result(items, if marker == '*' { "* [" } else { "- [" });
    }

    // 8. ATX Heading: line starts with # (1..=6 # chars, optional trailing space only if explicit)
    if let Some(hashes) = parse_atx_heading_trigger(line_before, req.explicit) {
        let mut items = Vec::with_capacity(6);
        for level in hashes..=6 {
            let prefix = "#".repeat(level);
            let insert_text = format!("{prefix} ");
            let score = 1000 - ((level - hashes) as i32) * 10;
            items.push(CompletionItem {
                label: insert_text.clone(),
                detail: format!("Heading level {level}"),
                kind: CompletionKind::Syntax,
                cursor_offset_chars: insert_text.chars().count(),
                insert_text,
                replace_start_char: line_start_char,
                replace_end_char: cursor_char,
                score,
            });
        }

        return finalize_result(items, "#");
    }

    // 9. Slash command: / at line start or immediately after whitespace
    if let Some((slash_rel_byte, query)) = parse_slash_trigger(line_before) {
        let replace_start_char = byte_to_char(req.text, line_start_byte + slash_rel_byte);
        let mut items = Vec::with_capacity(SLASH_SNIPPETS.len());

        for snippet in SLASH_SNIPPETS {
            let name = snippet.label.strip_prefix('/').unwrap_or(snippet.label);
            let Some(score) = fuzzy_score(name, query) else {
                continue;
            };
            items.push(CompletionItem {
                label: snippet.label.to_owned(),
                detail: snippet.detail.to_owned(),
                kind: CompletionKind::Snippet,
                insert_text: snippet.insert_text.to_owned(),
                replace_start_char,
                replace_end_char: cursor_char,
                cursor_offset_chars: snippet.cursor_offset_chars,
                score,
            });
        }

        return finalize_result(items, "/");
    }

    // 10. Emoji shortcode: : at line start or after whitespace
    if let Some((colon_rel_byte, query)) = parse_emoji_trigger(line_before, req.explicit) {
        let replace_start_char = byte_to_char(req.text, line_start_byte + colon_rel_byte);
        let mut items = Vec::with_capacity(EMOJI_SHORTCODES.len());

        for entry in EMOJI_SHORTCODES {
            let name = entry.shortcode.trim_matches(':');
            let Some(score) = fuzzy_score(name, query) else {
                continue;
            };
            items.push(CompletionItem {
                label: entry.shortcode.to_owned(),
                detail: format!("{}  {}", entry.emoji, entry.description),
                kind: CompletionKind::Emoji,
                insert_text: entry.emoji.to_owned(),
                replace_start_char,
                replace_end_char: cursor_char,
                cursor_offset_chars: entry.emoji.chars().count(),
                score,
            });
        }

        return finalize_result(items, ":");
    }

    // 11. Explicit fallback
    if req.explicit {
        let mut items = Vec::with_capacity(SLASH_SNIPPETS.len() + EXPLICIT_EXTRA_SNIPPETS.len());
        for (idx, snippet) in SLASH_SNIPPETS
            .iter()
            .chain(EXPLICIT_EXTRA_SNIPPETS.iter())
            .enumerate()
        {
            items.push(CompletionItem {
                label: snippet.label.to_owned(),
                detail: snippet.detail.to_owned(),
                kind: CompletionKind::Snippet,
                insert_text: snippet.insert_text.to_owned(),
                replace_start_char: cursor_char,
                replace_end_char: cursor_char,
                cursor_offset_chars: snippet.cursor_offset_chars,
                score: 500 - idx as i32,
            });
        }
        return finalize_result(items, "");
    }

    None
}

/// Apply a chosen `CompletionItem` to `text`, returning `(new_text, new_cursor_char)`.
pub fn apply_completion(text: &str, item: &CompletionItem) -> (String, usize) {
    let start_byte = char_to_byte(text, item.replace_start_char);
    let end_byte = char_to_byte(text, item.replace_end_char).max(start_byte);

    let mut new_text =
        String::with_capacity(text.len() - (end_byte - start_byte) + item.insert_text.len());
    new_text.push_str(&text[..start_byte]);
    new_text.push_str(&item.insert_text);
    new_text.push_str(&text[end_byte..]);

    let start_char = byte_to_char(text, start_byte);
    let total_chars = new_text.chars().count();
    let new_cursor = start_char
        .saturating_add(item.cursor_offset_chars)
        .min(total_chars);

    (new_text, new_cursor)
}

/// Fuzzy match `query` against `candidate`.
///
/// Precedence: exact match > exact prefix > case-insensitive prefix > substring > subsequence.
pub fn fuzzy_score(candidate: &str, query: &str) -> Option<i32> {
    if query.is_empty() {
        return Some(100);
    }

    if candidate == query {
        return Some(4000);
    }

    let cand_chars = candidate.chars().count() as i32;
    let len_penalty = cand_chars.min(400);

    if candidate.starts_with(query) {
        return Some(3000 - len_penalty);
    }

    let cand_lower = candidate.to_lowercase();
    let query_lower = query.to_lowercase();

    if cand_lower.starts_with(&query_lower) {
        return Some(2000 - len_penalty);
    }

    if let Some(byte_pos) = candidate.find(query) {
        let char_pos = byte_to_char(candidate, byte_pos) as i32;
        return Some(1400 - char_pos.min(150) - cand_chars.min(150));
    }

    if let Some(byte_pos) = cand_lower.find(&query_lower) {
        let char_pos = byte_to_char(&cand_lower, byte_pos) as i32;
        return Some(1050 - char_pos.min(150) - cand_chars.min(150));
    }

    subsequence_score(&cand_lower, &query_lower)
}

fn subsequence_score(cand_lower: &str, query_lower: &str) -> Option<i32> {
    let cand_vec: Vec<char> = cand_lower.chars().collect();
    let query_vec: Vec<char> = query_lower.chars().collect();
    if query_vec.is_empty() || query_vec.len() > cand_vec.len() {
        return None;
    }

    let mut q_idx = 0usize;
    let mut prev_match: Option<usize> = None;
    let mut contiguous_bonus = 0i32;
    let mut boundary_bonus = 0i32;
    let mut gap_penalty = 0i32;

    for (c_idx, &ch) in cand_vec.iter().enumerate() {
        if ch == query_vec[q_idx] {
            if let Some(prev) = prev_match {
                if c_idx == prev + 1 {
                    contiguous_bonus += 25;
                } else {
                    gap_penalty += ((c_idx - prev - 1) as i32).min(20);
                }
            }
            if c_idx == 0
                || matches!(
                    cand_vec[c_idx - 1],
                    '-' | '_' | '/' | '.' | ' '
                )
            {
                boundary_bonus += 15;
            }
            prev_match = Some(c_idx);
            q_idx += 1;
            if q_idx == query_vec.len() {
                break;
            }
        }
    }

    if q_idx != query_vec.len() {
        return None;
    }

    let raw = 300 + contiguous_bonus + boundary_bonus - gap_penalty - (cand_vec.len() as i32).min(100);
    Some(raw.clamp(1, 500))
}

/// `...[[prefix` with no closing `]]` yet. Returns (byte index of `[[` in the line, prefix).
fn parse_wikilink_trigger(line_before: &str) -> Option<(usize, &str)> {
    let open = line_before.rfind("[[")?;
    let prefix = &line_before[open + 2..];
    if prefix.contains(']') || prefix.contains('|') || prefix.contains('[') {
        return None;
    }
    Some((open, prefix))
}

fn finalize_result(mut items: Vec<CompletionItem>, trigger: &str) -> Option<CompletionResult> {
    if items.is_empty() {
        return None;
    }
    items.sort_by(|a, b| {
        b.score
            .cmp(&a.score)
            .then_with(|| a.label.cmp(&b.label))
    });
    items.truncate(MAX_COMPLETION_ITEMS);
    Some(CompletionResult {
        items,
        trigger: trigger.to_owned(),
    })
}

fn score_heading(heading: &HeadingAnchor, prefix: &str) -> Option<i32> {
    match (
        fuzzy_score(&heading.slug, prefix),
        fuzzy_score(&heading.title, prefix),
    ) {
        (Some(s1), Some(s2)) => Some(s1.max(s2 - 20)),
        (Some(s1), None) => Some(s1),
        (None, Some(s2)) => Some(s2 - 20),
        (None, None) => None,
    }
}

fn parse_link_path_trigger(line_before: &str) -> Option<(usize, bool, &str)> {
    let paren_rel = line_before.rfind("](")?;
    let prefix = &line_before[paren_rel + 2..];
    if prefix.contains(')') || prefix.starts_with('#') {
        return None;
    }

    let before_close = &line_before[..paren_rel];
    let open_bracket = before_close.rfind('[')?;
    if before_close[open_bracket + 1..].contains(']') {
        return None;
    }

    let is_image = before_close[..open_bracket].ends_with('!');
    Some((paren_rel, is_image, prefix))
}

fn parse_heading_anchor_trigger(line_before: &str) -> Option<(usize, &str)> {
    let anchor_rel = line_before.rfind("](#")?;
    let prefix = &line_before[anchor_rel + 3..];
    if prefix.contains(')') {
        return None;
    }
    Some((anchor_rel, prefix))
}

fn parse_footnote_trigger(line_before: &str) -> Option<(usize, &str)> {
    let fn_rel = line_before.rfind("[^")?;
    let prefix = &line_before[fn_rel + 2..];
    if prefix.contains(']') || prefix.chars().any(char::is_whitespace) {
        return None;
    }
    Some((fn_rel, prefix))
}

fn parse_fence_language_trigger(line_before: &str) -> Option<(usize, &str)> {
    let trimmed = line_before.trim_start_matches([' ', '\t']);
    let leading_len = line_before.len() - trimmed.len();
    let prefix = trimmed.strip_prefix("```")?;
    if prefix.contains(char::is_whitespace) || prefix.contains('`') {
        return None;
    }
    Some((leading_len + 3, prefix))
}

fn parse_callout_trigger(line_before: &str) -> Option<(usize, &str)> {
    let trimmed = line_before.trim_start_matches([' ', '\t']);
    let leading_len = line_before.len() - trimmed.len();
    let prefix = trimmed.strip_prefix("> [!")?;
    if prefix.contains(']') || prefix.contains(char::is_whitespace) {
        return None;
    }
    Some((leading_len + 4, prefix))
}

fn parse_task_checkbox_trigger(line_before: &str) -> Option<(usize, char, &str)> {
    let trimmed = line_before.trim_start_matches([' ', '\t']);
    let leading_len = line_before.len() - trimmed.len();
    let (marker, prefix) = if let Some(rest) = trimmed.strip_prefix("- [") {
        ('-', rest)
    } else if let Some(rest) = trimmed.strip_prefix("* [") {
        ('*', rest)
    } else {
        return None;
    };

    if prefix.contains(']') || prefix.chars().count() > 1 {
        return None;
    }
    Some((leading_len, marker, prefix))
}

fn parse_atx_heading_trigger(line_before: &str, explicit: bool) -> Option<usize> {
    let hashes = line_before.bytes().take_while(|&b| b == b'#').count();
    if !(1..=6).contains(&hashes) {
        return None;
    }
    let rest = &line_before[hashes..];
    if rest.is_empty() || (explicit && rest == " ") {
        Some(hashes)
    } else {
        None
    }
}

fn parse_slash_trigger(line_before: &str) -> Option<(usize, &str)> {
    let slash_rel = line_before.rfind('/')?;
    if slash_rel > 0
        && !line_before[..slash_rel]
            .chars()
            .next_back()
            .is_some_and(char::is_whitespace)
    {
        return None;
    }
    let query = &line_before[slash_rel + 1..];
    if !query
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
    {
        return None;
    }
    Some((slash_rel, query))
}

fn parse_emoji_trigger(line_before: &str, explicit: bool) -> Option<(usize, &str)> {
    let colon_rel = line_before.rfind(':')?;
    if colon_rel > 0
        && !line_before[..colon_rel]
            .chars()
            .next_back()
            .is_some_and(char::is_whitespace)
    {
        return None;
    }
    let query = &line_before[colon_rel + 1..];
    if !explicit && query.is_empty() {
        return None;
    }
    if !query
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '+' | '-'))
    {
        return None;
    }
    Some((colon_rel, query))
}

fn parse_opening_fence(trimmed: &str) -> Option<(char, usize)> {
    let first = trimmed.chars().next()?;
    if first != '`' && first != '~' {
        return None;
    }
    let count = trimmed.chars().take_while(|&c| c == first).count();
    if count >= 3 {
        if first == '`' && trimmed[count..].contains('`') {
            return None;
        }
        Some((first, count))
    } else {
        None
    }
}

fn is_closing_fence(trimmed: &str, fence_ch: char, fence_len: usize) -> bool {
    let count = trimmed.chars().take_while(|&c| c == fence_ch).count();
    count >= fence_len && trimmed[count..].trim().is_empty()
}

fn is_inside_backtick_fence(text_before_line: &str) -> bool {
    let mut active_fence: Option<(char, usize)> = None;
    for raw_line in text_before_line.lines() {
        let line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
        let trimmed = line.trim_start_matches([' ', '\t']);
        if let Some((fence_ch, fence_len)) = active_fence {
            if is_closing_fence(trimmed, fence_ch, fence_len) {
                active_fence = None;
            }
        } else if let Some((fence_ch, fence_len)) = parse_opening_fence(trimmed) {
            active_fence = Some((fence_ch, fence_len));
        }
    }
    matches!(active_fence, Some(('`', _)))
}
