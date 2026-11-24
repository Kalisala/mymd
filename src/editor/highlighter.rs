use egui::epaint::text::VariationCoords;
use egui::text::{LayoutJob, TextFormat};
use egui::{Color32, FontId, Stroke};

use crate::model::{ThemePalette, ZoomState};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct FenceState {
    ch: char,
    len: usize,
}

fn bold_coords() -> VariationCoords {
    VariationCoords::new([(b"wght", 700.0)])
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
    let base_size = zoom.scaled(14.5);
    let base_fmt = base_text_format(palette, base_size);

    let mut job = LayoutJob::default();
    job.wrap.max_width = wrap_width;
    job.break_on_newline = true;
    job.keep_trailing_whitespace = true;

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
            1 => zoom.scaled(19.0),
            2 => zoom.scaled(17.0),
            3 => zoom.scaled(15.5),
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
}
