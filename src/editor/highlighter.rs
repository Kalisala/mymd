use egui::epaint::text::VariationCoords;
use egui::text::{LayoutJob, TextFormat};
use egui::{Color32, FontId, Stroke};

use crate::model::{CsvDelimiter, FileType, ThemePalette, ZoomState};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct FenceState {
    ch: char,
    len: usize,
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

fn base_text_format(palette: &ThemePalette, font_size: f32) -> TextFormat {
    TextFormat {
        font_id: FontId::monospace(font_size),
        color: palette.editor.text.to_color32(),
        ..Default::default()
    }
}

fn punctuation_format(palette: &ThemePalette, font_size: f32) -> TextFormat {
    TextFormat {
        font_id: FontId::monospace(font_size),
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
    match file_type {
        FileType::Markdown => build_markdown_layout_job(text, wrap_width, palette, zoom),
        FileType::PlainText => build_plain_text_layout_job(text, wrap_width, palette, zoom),
        FileType::Json => build_json_layout_job(text, wrap_width, palette, zoom),
        FileType::Xml => build_xml_layout_job(text, wrap_width, palette, zoom),
        FileType::Csv => {
            build_csv_layout_job(text, csv_delimiter, csv_has_header, wrap_width, palette, zoom)
        }
    }
}

fn build_plain_text_layout_job(
    text: &str,
    wrap_width: f32,
    palette: &ThemePalette,
    zoom: ZoomState,
) -> LayoutJob {
    let base_size = base_font_size(zoom);
    let base_fmt = base_text_format(palette, base_size);
    let mut job = new_layout_job(wrap_width);
    job.append(text, 0.0, base_fmt);
    job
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
    let base_size = base_font_size(zoom);
    let base_fmt = base_text_format(palette, base_size);

    let mut job = new_layout_job(wrap_width);

    if text.is_empty() {
        job.append("", 0.0, base_fmt);
        return job;
    }

    let mut fence: Option<FenceState> = None;
    let mut line_start = 0usize;

    while line_start < text.len() {
        let line_end = match text[line_start..].find('\n') {
            Some(rel) => line_start + rel + 1,
            None => text.len(),
        };

        let full_line = &text[line_start..line_end];
        let (line, nl) = if let Some(without_nl) = full_line.strip_suffix('\n') {
            if let Some(without_crlf) = without_nl.strip_suffix('\r') {
                (without_crlf, "\r\n")
            } else {
                (without_nl, "\n")
            }
        } else {
            (full_line, "")
        };

        highlight_line(&mut job, line, &mut fence, palette, zoom, base_size, &base_fmt);

        if !nl.is_empty() {
            job.append(nl, 0.0, base_fmt.clone());
        }

        line_start = line_end;
    }

    job
}

fn highlight_line(
    job: &mut LayoutJob,
    line: &str,
    fence: &mut Option<FenceState>,
    palette: &ThemePalette,
    zoom: ZoomState,
    base_size: f32,
    base_fmt: &TextFormat,
) {
    if let Some(active_fence) = *fence {
        if is_closing_fence(line, active_fence) {
            let fence_fmt = TextFormat {
                font_id: FontId::monospace(base_size),
                color: palette.editor.code_fence.to_color32(),
                ..Default::default()
            };
            job.append(line, 0.0, fence_fmt);
            *fence = None;
        } else {
            let code_fmt = TextFormat {
                font_id: FontId::monospace(base_size),
                color: palette.editor.inline_code_fg.to_color32(),
                background: subtle_code_bg(palette),
                expand_bg: 1.0,
                ..Default::default()
            };
            job.append(line, 0.0, code_fmt);
        }
        return;
    }

    if let Some(opened) = parse_opening_fence(line) {
        let fence_fmt = TextFormat {
            font_id: FontId::monospace(base_size),
            color: palette.editor.code_fence.to_color32(),
            ..Default::default()
        };
        job.append(line, 0.0, fence_fmt);
        *fence = Some(opened);
        return;
    }

    if is_horizontal_rule(line) {
        job.append(line, 0.0, punctuation_format(palette, base_size));
        return;
    }

    if let Some((prefix_end, level)) = parse_atx_heading(line) {
        let heading_size = match level {
            1 => zoom.scaled(19.0).round().max(9.0),
            2 => zoom.scaled(17.0).round().max(9.0),
            3 => zoom.scaled(15.5).round().max(9.0),
            _ => base_size,
        };
        let hash_fmt = TextFormat {
            font_id: FontId::monospace(heading_size),
            color: palette.editor.punctuation.to_color32(),
            coords: bold_coords(),
            ..Default::default()
        };
        let heading_fmt = TextFormat {
            font_id: FontId::monospace(heading_size),
            color: palette.editor.heading.to_color32(),
            coords: bold_coords(),
            ..Default::default()
        };
        job.append(&line[..prefix_end], 0.0, hash_fmt);
        if prefix_end < line.len() {
            highlight_inline(job, &line[prefix_end..], &heading_fmt, palette);
        }
        return;
    }

    if let Some(prefix_end) = parse_blockquote_prefix(line) {
        let punct_fmt = punctuation_format(palette, base_size);
        let quote_fmt = TextFormat {
            font_id: FontId::monospace(base_size),
            color: palette.editor.blockquote.to_color32(),
            italics: true,
            ..Default::default()
        };
        job.append(&line[..prefix_end], 0.0, punct_fmt);
        if prefix_end < line.len() {
            highlight_inline(job, &line[prefix_end..], &quote_fmt, palette);
        }
        return;
    }

    if let Some((indent_end, marker_end, checkbox_end)) = parse_list_prefix(line) {
        if indent_end > 0 {
            job.append(&line[..indent_end], 0.0, base_fmt.clone());
        }
        let marker_fmt = TextFormat {
            font_id: FontId::monospace(base_size),
            color: palette.editor.list_marker.to_color32(),
            ..Default::default()
        };
        job.append(&line[indent_end..marker_end], 0.0, marker_fmt.clone());
        let content_start = if let Some(cb_end) = checkbox_end {
            job.append(&line[marker_end..cb_end], 0.0, marker_fmt);
            cb_end
        } else {
            marker_end
        };
        if content_start < line.len() {
            highlight_inline(job, &line[content_start..], base_fmt, palette);
        }
        return;
    }

    highlight_inline(job, line, base_fmt, palette);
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
    Some(FenceState { ch: first, len })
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
    job: &mut LayoutJob,
    s: &str,
    base_fmt: &TextFormat,
    palette: &ThemePalette,
) {
    let font_size = base_fmt.font_id.size;
    let punct_fmt = TextFormat {
        font_id: base_fmt.font_id.clone(),
        color: palette.editor.punctuation.to_color32(),
        ..base_fmt.clone()
    };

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
                    job.append(&s[plain_start..pos], 0.0, base_fmt.clone());
                }
                let code_bg = palette.editor.inline_code_bg.to_color32();
                let code_delim_fmt = TextFormat {
                    font_id: FontId::monospace(font_size),
                    color: palette.editor.punctuation.to_color32(),
                    background: code_bg,
                    expand_bg: 1.0,
                    ..Default::default()
                };
                let code_fg_fmt = TextFormat {
                    font_id: FontId::monospace(font_size),
                    color: palette.editor.inline_code_fg.to_color32(),
                    background: code_bg,
                    expand_bg: 1.0,
                    ..Default::default()
                };
                let content_start = pos + tick_len;
                let content_end = content_start + close_rel;
                let span_end = content_end + tick_len;

                job.append(&s[pos..content_start], 0.0, code_delim_fmt.clone());
                if content_start < content_end {
                    job.append(&s[content_start..content_end], 0.0, code_fg_fmt);
                }
                job.append(&s[content_end..span_end], 0.0, code_delim_fmt);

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
                    job.append(&s[plain_start..pos], 0.0, base_fmt.clone());
                }
                let link_text_fmt = TextFormat {
                    font_id: base_fmt.font_id.clone(),
                    color: palette.editor.link_text.to_color32(),
                    underline: Stroke::new(1.0, palette.editor.link_text.to_color32()),
                    ..base_fmt.clone()
                };
                let link_url_fmt = TextFormat {
                    font_id: base_fmt.font_id.clone(),
                    color: palette.editor.link_url.to_color32(),
                    ..base_fmt.clone()
                };

                let open_end = pos + link.open_len;
                let text_end = pos + link.text_end;
                let url_start = pos + link.url_start;
                let url_end = pos + link.url_end;
                let total_end = pos + link.total_len;

                job.append(&s[pos..open_end], 0.0, punct_fmt.clone());
                if open_end < text_end {
                    job.append(&s[open_end..text_end], 0.0, link_text_fmt);
                }
                job.append(&s[text_end..url_start], 0.0, punct_fmt.clone());
                if url_start < url_end {
                    job.append(&s[url_start..url_end], 0.0, link_url_fmt);
                }
                job.append(&s[url_end..total_end], 0.0, punct_fmt.clone());

                pos = total_end;
                plain_start = pos;
                continue;
            }
        }

        // Strikethrough: ~~text~~
        if rest.starts_with("~~") {
            if let Some(close_rel) = find_delimited_span(&rest[2..], "~~", false) {
                if plain_start < pos {
                    job.append(&s[plain_start..pos], 0.0, base_fmt.clone());
                }
                let strike_color = palette.editor.strikethrough.to_color32();
                let strike_fmt = TextFormat {
                    font_id: base_fmt.font_id.clone(),
                    color: strike_color,
                    strikethrough: Stroke::new(1.0, strike_color),
                    ..base_fmt.clone()
                };
                let inner_start = pos + 2;
                let inner_end = inner_start + close_rel;
                let span_end = inner_end + 2;

                job.append(&s[pos..inner_start], 0.0, punct_fmt.clone());
                job.append(&s[inner_start..inner_end], 0.0, strike_fmt);
                job.append(&s[inner_end..span_end], 0.0, punct_fmt.clone());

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
                    job.append(&s[plain_start..pos], 0.0, base_fmt.clone());
                }
                let bold_fmt = TextFormat {
                    font_id: base_fmt.font_id.clone(),
                    color: palette.editor.bold.to_color32(),
                    coords: bold_coords(),
                    ..base_fmt.clone()
                };
                let inner_start = pos + 2;
                let inner_end = inner_start + close_rel;
                let span_end = inner_end + 2;

                job.append(&s[pos..inner_start], 0.0, punct_fmt.clone());
                job.append(&s[inner_start..inner_end], 0.0, bold_fmt);
                job.append(&s[inner_end..span_end], 0.0, punct_fmt.clone());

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
                    job.append(&s[plain_start..pos], 0.0, base_fmt.clone());
                }
                let italic_fmt = TextFormat {
                    font_id: base_fmt.font_id.clone(),
                    color: palette.editor.italic.to_color32(),
                    italics: true,
                    ..base_fmt.clone()
                };
                let inner_start = pos + 1;
                let inner_end = inner_start + close_rel;
                let span_end = inner_end + 1;

                job.append(&s[pos..inner_start], 0.0, punct_fmt.clone());
                job.append(&s[inner_start..inner_end], 0.0, italic_fmt);
                job.append(&s[inner_end..span_end], 0.0, punct_fmt.clone());

                pos = span_end;
                plain_start = pos;
                continue;
            }
        }

        pos += rest.chars().next().map_or(1, char::len_utf8);
    }

    if plain_start < s.len() {
        job.append(&s[plain_start..], 0.0, base_fmt.clone());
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

fn build_json_layout_job(
    text: &str,
    wrap_width: f32,
    palette: &ThemePalette,
    zoom: ZoomState,
) -> LayoutJob {
    let base_size = base_font_size(zoom);
    let base_fmt = base_text_format(palette, base_size);
    let mut job = new_layout_job(wrap_width);

    if text.is_empty() {
        job.append("", 0.0, base_fmt);
        return job;
    }

    let punct_fmt = punctuation_format(palette, base_size);
    let key_fmt = TextFormat {
        font_id: FontId::monospace(base_size),
        color: palette.editor.heading.to_color32(),
        coords: bold_coords(),
        ..Default::default()
    };
    let str_fmt = TextFormat {
        font_id: FontId::monospace(base_size),
        color: palette.editor.inline_code_fg.to_color32(),
        ..Default::default()
    };
    let escape_fmt = TextFormat {
        font_id: FontId::monospace(base_size),
        color: palette.editor.code_fence.to_color32(),
        ..Default::default()
    };
    let num_fmt = TextFormat {
        font_id: FontId::monospace(base_size),
        color: palette.editor.list_marker.to_color32(),
        ..Default::default()
    };
    let bool_fmt = TextFormat {
        font_id: FontId::monospace(base_size),
        color: palette.editor.italic.to_color32(),
        italics: false,
        ..Default::default()
    };
    let null_fmt = TextFormat {
        font_id: FontId::monospace(base_size),
        color: palette.editor.bold.to_color32(),
        ..Default::default()
    };
    let danger_color = palette.ui.danger.to_color32();
    let error_fmt = TextFormat {
        font_id: FontId::monospace(base_size),
        color: danger_color,
        underline: Stroke::new(1.0, danger_color),
        ..Default::default()
    };

    let bytes = text.as_bytes();
    let mut pos = 0usize;

    while pos < bytes.len() {
        let b = bytes[pos];

        if b.is_ascii_whitespace() {
            let mut end = pos + 1;
            while end < bytes.len() && bytes[end].is_ascii_whitespace() {
                end += 1;
            }
            job.append(&text[pos..end], 0.0, base_fmt.clone());
            pos = end;
            continue;
        }

        if matches!(b, b'{' | b'}' | b'[' | b']' | b':' | b',') {
            job.append(&text[pos..pos + 1], 0.0, punct_fmt.clone());
            pos += 1;
            continue;
        }

        if b == b'"' {
            let (token_end, is_closed) = scan_json_string(text, pos);
            let is_key = if is_closed {
                let mut look = token_end;
                while look < bytes.len() && bytes[look].is_ascii_whitespace() {
                    look += 1;
                }
                bytes.get(look) == Some(&b':')
            } else {
                false
            };

            let body_fmt = if is_key { &key_fmt } else { &str_fmt };
            let content_end = if is_closed { token_end - 1 } else { token_end };

            job.append(&text[pos..pos + 1], 0.0, body_fmt.clone());
            let mut i = pos + 1;
            let mut seg_start = i;
            while i < content_end {
                if bytes[i] == b'\\' {
                    if seg_start < i {
                        job.append(&text[seg_start..i], 0.0, body_fmt.clone());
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
                    job.append(&text[i..i + esc_len], 0.0, escape_fmt.clone());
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
                job.append(&text[seg_start..content_end], 0.0, body_fmt.clone());
            }
            if is_closed {
                job.append(&text[content_end..token_end], 0.0, body_fmt.clone());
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
            job.append(&text[pos..end], 0.0, num_fmt.clone());
            pos = end;
            continue;
        }

        if let Some(ch) = text[pos..].chars().next() {
            if is_json_ident_char(ch) {
                let prev_is_ident = pos > 0
                    && text[..pos]
                        .chars()
                        .next_back()
                        .is_some_and(is_json_ident_char);
                let mut end = pos + ch.len_utf8();
                while let Some(next_ch) = text[end..].chars().next() {
                    if is_json_ident_char(next_ch) {
                        end += next_ch.len_utf8();
                    } else {
                        break;
                    }
                }
                let ident = &text[pos..end];
                if !prev_is_ident && (ident == "true" || ident == "false") {
                    job.append(ident, 0.0, bool_fmt.clone());
                } else if !prev_is_ident && ident == "null" {
                    job.append(ident, 0.0, null_fmt.clone());
                } else {
                    job.append(ident, 0.0, error_fmt.clone());
                }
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
                let Some(next_ch) = text[end..].chars().next() else {
                    break;
                };
                if is_json_ident_char(next_ch) {
                    break;
                }
                end += next_ch.len_utf8();
            }
            job.append(&text[pos..end], 0.0, error_fmt.clone());
            pos = end;
        }
    }

    job
}

fn is_json_ident_char(ch: char) -> bool {
    ch.is_alphanumeric() || ch == '_'
}

fn scan_json_string(text: &str, start: usize) -> (usize, bool) {
    let bytes = text.as_bytes();
    let mut i = start + 1;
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

struct XmlFormats {
    base: TextFormat,
    punct: TextFormat,
    comment: TextFormat,
    code_fence: TextFormat,
    pi: TextFormat,
    tag_name: TextFormat,
    attr_name: TextFormat,
    attr_val: TextFormat,
}

fn build_xml_layout_job(
    text: &str,
    wrap_width: f32,
    palette: &ThemePalette,
    zoom: ZoomState,
) -> LayoutJob {
    let base_size = base_font_size(zoom);
    let base_fmt = base_text_format(palette, base_size);
    let mut job = new_layout_job(wrap_width);

    if text.is_empty() {
        job.append("", 0.0, base_fmt);
        return job;
    }

    let fmts = XmlFormats {
        base: base_fmt.clone(),
        punct: punctuation_format(palette, base_size),
        comment: TextFormat {
            font_id: FontId::monospace(base_size),
            color: palette.editor.blockquote.to_color32(),
            italics: true,
            ..Default::default()
        },
        code_fence: TextFormat {
            font_id: FontId::monospace(base_size),
            color: palette.editor.code_fence.to_color32(),
            ..Default::default()
        },
        pi: TextFormat {
            font_id: FontId::monospace(base_size),
            color: palette.editor.italic.to_color32(),
            ..Default::default()
        },
        tag_name: TextFormat {
            font_id: FontId::monospace(base_size),
            color: palette.editor.heading.to_color32(),
            coords: bold_coords(),
            ..Default::default()
        },
        attr_name: TextFormat {
            font_id: FontId::monospace(base_size),
            color: palette.editor.bold.to_color32(),
            ..Default::default()
        },
        attr_val: TextFormat {
            font_id: FontId::monospace(base_size),
            color: palette.editor.inline_code_fg.to_color32(),
            ..Default::default()
        },
    };

    let mut state = XmlState::Outside;
    let mut line_start = 0usize;

    while line_start < text.len() {
        let line_end = match text[line_start..].find('\n') {
            Some(rel) => line_start + rel + 1,
            None => text.len(),
        };

        let full_line = &text[line_start..line_end];
        let (line, nl) = if let Some(without_nl) = full_line.strip_suffix('\n') {
            if let Some(without_crlf) = without_nl.strip_suffix('\r') {
                (without_crlf, "\r\n")
            } else {
                (without_nl, "\n")
            }
        } else {
            (full_line, "")
        };

        highlight_xml_line(&mut job, line, &mut state, &fmts);

        if !nl.is_empty() {
            job.append(nl, 0.0, base_fmt.clone());
        }

        line_start = line_end;
    }

    job
}

fn highlight_xml_line(
    job: &mut LayoutJob,
    line: &str,
    state: &mut XmlState,
    fmts: &XmlFormats,
) {
    let bytes = line.as_bytes();
    let mut pos = 0usize;

    while pos < bytes.len() {
        let rest = &line[pos..];
        match *state {
            XmlState::Comment => {
                if let Some(rel) = rest.find("-->") {
                    let end = pos + rel + 3;
                    job.append(&line[pos..end], 0.0, fmts.comment.clone());
                    pos = end;
                    *state = XmlState::Outside;
                } else {
                    job.append(rest, 0.0, fmts.comment.clone());
                    pos = bytes.len();
                }
            }
            XmlState::CData => {
                if let Some(rel) = rest.find("]]>") {
                    if rel > 0 {
                        job.append(&rest[..rel], 0.0, fmts.code_fence.clone());
                    }
                    job.append(&rest[rel..rel + 3], 0.0, fmts.punct.clone());
                    pos += rel + 3;
                    *state = XmlState::Outside;
                } else {
                    job.append(rest, 0.0, fmts.code_fence.clone());
                    pos = bytes.len();
                }
            }
            XmlState::ProcessingInstruction => {
                if let Some(rel) = rest.find("?>") {
                    let end = pos + rel + 2;
                    job.append(&line[pos..end], 0.0, fmts.pi.clone());
                    pos = end;
                    *state = XmlState::Outside;
                } else {
                    job.append(rest, 0.0, fmts.pi.clone());
                    pos = bytes.len();
                }
            }
            XmlState::Declaration => {
                if let Some(rel) = rest.find('>') {
                    let end = pos + rel + 1;
                    job.append(&line[pos..end], 0.0, fmts.code_fence.clone());
                    pos = end;
                    *state = XmlState::Outside;
                } else {
                    job.append(rest, 0.0, fmts.code_fence.clone());
                    pos = bytes.len();
                }
            }
            XmlState::Outside => {
                if rest.starts_with("<!--") {
                    job.append(&line[pos..pos + 4], 0.0, fmts.comment.clone());
                    pos += 4;
                    *state = XmlState::Comment;
                } else if rest.starts_with("<![CDATA[") {
                    job.append(&line[pos..pos + 9], 0.0, fmts.punct.clone());
                    pos += 9;
                    *state = XmlState::CData;
                } else if rest.starts_with("<?") {
                    job.append(&line[pos..pos + 2], 0.0, fmts.pi.clone());
                    pos += 2;
                    *state = XmlState::ProcessingInstruction;
                } else if rest.starts_with("<!") {
                    job.append(&line[pos..pos + 2], 0.0, fmts.code_fence.clone());
                    pos += 2;
                    *state = XmlState::Declaration;
                } else if rest.starts_with("</") {
                    job.append(&line[pos..pos + 2], 0.0, fmts.punct.clone());
                    pos += 2;
                    *state = XmlState::InTag {
                        need_name: true,
                        attr_quote: None,
                    };
                } else if bytes[pos] == b'<' {
                    job.append(&line[pos..pos + 1], 0.0, fmts.punct.clone());
                    pos += 1;
                    *state = XmlState::InTag {
                        need_name: true,
                        attr_quote: None,
                    };
                } else if bytes[pos] == b'&' {
                    if let Some(ent_len) = parse_xml_entity(rest) {
                        job.append(&line[pos..pos + ent_len], 0.0, fmts.code_fence.clone());
                        pos += ent_len;
                    } else {
                        let mut end = pos + 1;
                        while end < bytes.len() && bytes[end] != b'<' && bytes[end] != b'&' {
                            end += line[end..].chars().next().map_or(1, char::len_utf8);
                        }
                        job.append(&line[pos..end], 0.0, fmts.base.clone());
                        pos = end;
                    }
                } else {
                    let mut end = pos;
                    while end < bytes.len() && bytes[end] != b'<' && bytes[end] != b'&' {
                        end += line[end..].chars().next().map_or(1, char::len_utf8);
                    }
                    job.append(&line[pos..end], 0.0, fmts.base.clone());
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
                            job.append(&line[seg_start..i], 0.0, fmts.attr_val.clone());
                        }
                        job.append(&line[i..i + 1], 0.0, fmts.attr_val.clone());
                        i += 1;
                        closed = true;
                        break;
                    }
                    if bytes[i] == b'&' {
                        if let Some(ent_len) = parse_xml_entity(&line[i..]) {
                            if seg_start < i {
                                job.append(&line[seg_start..i], 0.0, fmts.attr_val.clone());
                            }
                            job.append(&line[i..i + ent_len], 0.0, fmts.code_fence.clone());
                            i += ent_len;
                            seg_start = i;
                            continue;
                        }
                    }
                    i += line[i..].chars().next().map_or(1, char::len_utf8);
                }
                if !closed && seg_start < i {
                    job.append(&line[seg_start..i], 0.0, fmts.attr_val.clone());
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
                    job.append(&line[pos..end], 0.0, fmts.base.clone());
                    pos = end;
                } else if rest.starts_with("/>") {
                    job.append(&line[pos..pos + 2], 0.0, fmts.punct.clone());
                    pos += 2;
                    *state = XmlState::Outside;
                } else if bytes[pos] == b'>' {
                    job.append(&line[pos..pos + 1], 0.0, fmts.punct.clone());
                    pos += 1;
                    *state = XmlState::Outside;
                } else if bytes[pos] == b'=' {
                    job.append(&line[pos..pos + 1], 0.0, fmts.punct.clone());
                    pos += 1;
                    *state = XmlState::InTag {
                        need_name: false,
                        attr_quote: None,
                    };
                } else if bytes[pos] == b'"' || bytes[pos] == b'\'' {
                    let q = bytes[pos];
                    job.append(&line[pos..pos + 1], 0.0, fmts.attr_val.clone());
                    pos += 1;
                    *state = XmlState::InTag {
                        need_name: false,
                        attr_quote: Some(q),
                    };
                } else if bytes[pos] == b'<' {
                    // Unclosed tag followed by a new `<` — recover cleanly.
                    *state = XmlState::Outside;
                } else if bytes[pos] == b'/' {
                    job.append(&line[pos..pos + 1], 0.0, fmts.punct.clone());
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
                    let fmt = if need_name {
                        &fmts.tag_name
                    } else {
                        &fmts.attr_name
                    };
                    job.append(&line[pos..end], 0.0, fmt.clone());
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
    col_idx: usize,
    is_header: bool,
) -> TextFormat {
    let mut fmt = TextFormat {
        font_id: FontId::monospace(base_size),
        color: csv_column_color(palette, col_idx),
        ..Default::default()
    };
    if is_header {
        fmt.coords = bold_coords();
    }
    fmt
}

fn build_csv_layout_job(
    text: &str,
    csv_delimiter: CsvDelimiter,
    csv_has_header: bool,
    wrap_width: f32,
    palette: &ThemePalette,
    zoom: ZoomState,
) -> LayoutJob {
    let base_size = base_font_size(zoom);
    let base_fmt = base_text_format(palette, base_size);
    let punct_fmt = punctuation_format(palette, base_size);
    let mut job = new_layout_job(wrap_width);

    if text.is_empty() {
        job.append("", 0.0, base_fmt);
        return job;
    }

    let delim = csv_delimiter
        .as_byte()
        .unwrap_or_else(|| crate::structured::csv::detect_csv_delimiter(text));
    let bytes = text.as_bytes();
    let mut pos = 0usize;
    let mut row_idx = 0usize;
    let mut col_idx = 0usize;
    let mut in_quotes = false;
    let mut at_field_start = true;

    while pos < bytes.len() {
        if in_quotes {
            if bytes[pos] == b'"' {
                if bytes.get(pos + 1) == Some(&b'"') {
                    // Escaped `""` inside quoted field -> scan full quoted text run including `""`
                    let fmt =
                        csv_cell_format(palette, base_size, col_idx, csv_has_header && row_idx == 0);
                    let mut end = pos + 2;
                    while end < bytes.len() {
                        if bytes[end] == b'"' {
                            if bytes.get(end + 1) == Some(&b'"') {
                                end += 2;
                                continue;
                            }
                            break;
                        }
                        if bytes[end] == b'\n'
                            || (bytes[end] == b'\r' && bytes.get(end + 1) == Some(&b'\n'))
                        {
                            break;
                        }
                        end += text[end..].chars().next().map_or(1, char::len_utf8);
                    }
                    job.append(&text[pos..end], 0.0, fmt);
                    pos = end;
                } else {
                    job.append(&text[pos..pos + 1], 0.0, punct_fmt.clone());
                    pos += 1;
                    in_quotes = false;
                }
            } else if bytes[pos] == b'\r' && bytes.get(pos + 1) == Some(&b'\n') {
                job.append(&text[pos..pos + 2], 0.0, base_fmt.clone());
                pos += 2;
            } else if bytes[pos] == b'\n' {
                job.append(&text[pos..pos + 1], 0.0, base_fmt.clone());
                pos += 1;
            } else {
                let fmt =
                    csv_cell_format(palette, base_size, col_idx, csv_has_header && row_idx == 0);
                let mut end = pos;
                while end < bytes.len() {
                    if bytes[end] == b'"' {
                        if bytes.get(end + 1) == Some(&b'"') {
                            end += 2;
                            continue;
                        }
                        break;
                    }
                    if bytes[end] == b'\n'
                        || (bytes[end] == b'\r' && bytes.get(end + 1) == Some(&b'\n'))
                    {
                        break;
                    }
                    end += text[end..].chars().next().map_or(1, char::len_utf8);
                }
                job.append(&text[pos..end], 0.0, fmt);
                pos = end;
            }
        } else if at_field_start && bytes[pos] == b'"' {
            job.append(&text[pos..pos + 1], 0.0, punct_fmt.clone());
            pos += 1;
            in_quotes = true;
            at_field_start = false;
        } else if bytes[pos] == delim {
            job.append(&text[pos..pos + 1], 0.0, punct_fmt.clone());
            pos += 1;
            col_idx += 1;
            at_field_start = true;
        } else if bytes[pos] == b'\r' && bytes.get(pos + 1) == Some(&b'\n') {
            job.append(&text[pos..pos + 2], 0.0, base_fmt.clone());
            pos += 2;
            row_idx += 1;
            col_idx = 0;
            at_field_start = true;
        } else if bytes[pos] == b'\n' {
            job.append(&text[pos..pos + 1], 0.0, base_fmt.clone());
            pos += 1;
            row_idx += 1;
            col_idx = 0;
            at_field_start = true;
        } else {
            let fmt = csv_cell_format(palette, base_size, col_idx, csv_has_header && row_idx == 0);
            let mut end = pos;
            while end < bytes.len() {
                if bytes[end] == delim
                    || bytes[end] == b'\n'
                    || (bytes[end] == b'\r' && bytes.get(end + 1) == Some(&b'\n'))
                {
                    break;
                }
                end += text[end..].chars().next().map_or(1, char::len_utf8);
            }
            job.append(&text[pos..end], 0.0, fmt);
            pos = end;
            at_field_start = false;
        }
    }

    job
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
}
