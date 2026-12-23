//! Dual-axis BiDi text layout and RTL chrome geometry foundation.
//!
//! Works around `epaint 0.37.0` + `harfrust 0.12.0` BiDi limitations:
//! - Resolves UAX #9 embedding levels and visual runs via `unicode-bidi` (honoring LRI/PDI isolates).
//! - Pre-wraps paragraphs in **logical** order before visual reordering so RTL lines read top-to-bottom.
//! - Keeps strong-RTL word tokens in logical character order in dedicated `LayoutSection`s so
//!   `harfrust` shapes cursive Arabic joins and Hebrew marks RTL, with `extra_letter_spacing = 0.0`
//!   forced on Arabic runs.
//! - Reverses and mirrors neutral/punctuation/bracket runs at odd UAX #9 levels via
//!   `unicode-bidi-mirroring` in separate `LayoutSection`s (zero double-mirroring, immune to
//!   font-fallback splits).
//! - Never calls `LayoutJob::append()` (which silently merges adjacent equal-format sections).

use std::ops::Range;
use std::sync::Arc;

use egui::text::{ByteIndex, LayoutJob, LayoutSection};
use egui::{Align, Align2, InnerResponse, Layout, Rect, TextFormat, Ui, pos2, vec2};
use serde::{Deserialize, Serialize};
use unicode_bidi::{BidiClass, BidiInfo, Level, bidi_class};
use unicode_bidi_mirroring::get_mirrored;

/// Resolved paragraph or UI direction.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum TextDir {
    #[default]
    Ltr,
    Rtl,
}

impl TextDir {
    pub fn is_rtl(self) -> bool {
        matches!(self, Self::Rtl)
    }

    fn level(self) -> Level {
        match self {
            Self::Ltr => Level::ltr(),
            Self::Rtl => Level::rtl(),
        }
    }
}

/// Explicit or automatic direction preference (e.g. HTML `dir="auto"|"ltr"|"rtl"` or tab override).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum DirHint {
    #[default]
    Auto,
    Ltr,
    Rtl,
}

/// One logical styled text span fed into the BiDi `LayoutJob` builder.
#[derive(Debug, Clone)]
pub struct StyledSpan {
    pub text: String,
    pub format: TextFormat,
}

impl StyledSpan {
    pub fn new(text: impl Into<String>, format: TextFormat) -> Self {
        Self {
            text: text.into(),
            format,
        }
    }
}

// ---------------------------------------------------------------------------
// Character classification & string helpers
// ---------------------------------------------------------------------------

#[inline]
fn is_arabic_char(ch: char) -> bool {
    matches!(
        ch as u32,
        0x0600..=0x06FF
            | 0x0750..=0x077F
            | 0x0870..=0x08FF
            | 0xFB50..=0xFDFF
            | 0xFE70..=0xFEFF
    )
}

#[inline]
fn is_rtl_script_block_char(ch: char) -> bool {
    is_arabic_char(ch)
        || matches!(
            ch as u32,
            0x0590..=0x05FF // Hebrew
                | 0x0700..=0x074F // Syriac
                | 0x0780..=0x07BF // Thaana
                | 0x07C0..=0x07FF // NKo
                | 0x0800..=0x086F // Samaritan / Mandaic / Syriac Supplement
                | 0xFB1D..=0xFB4F // Hebrew Presentation Forms
        )
}

/// Returns `true` if `ch` belongs to a right-to-left script block, including its combining marks
/// and digits, which are not strong RTL characters.
pub(crate) fn is_rtl_script_char(ch: char) -> bool {
    is_rtl_script_block_char(ch) || is_strong_rtl_char(ch)
}

#[inline]
pub(crate) fn is_bidi_control(ch: char) -> bool {
    matches!(
        ch,
        '\u{200E}' | '\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}'
    )
}

#[inline]
pub(crate) fn is_combining_mark(ch: char) -> bool {
    bidi_class(ch) == BidiClass::NSM
}

#[inline]
fn is_strong_rtl_char(ch: char) -> bool {
    matches!(bidi_class(ch), BidiClass::R | BidiClass::AL)
}

/// Returns `true` if `text` contains any strong RTL character (`BidiClass::R` or `BidiClass::AL`).
pub fn contains_rtl_char(text: &str) -> bool {
    text.chars().any(is_strong_rtl_char)
}

/// Arabic-Indic (`U+0660..=U+0669`) and Persian (`U+06F0..=U+06F9`) digits.
#[inline]
fn is_arabic_indic_digit(ch: char) -> bool {
    matches!(ch, '\u{0660}'..='\u{0669}' | '\u{06F0}'..='\u{06F9}')
}

/// Whether `harfrust` will shape `text` right to left: it takes the direction from the first
/// character that belongs to a script of its own.
pub(crate) fn shapes_rtl(text: &str) -> bool {
    text.chars()
        .find_map(|ch| {
            // Arabic punctuation and tatweel are shared between scripts, as marks are.
            if is_rtl_script_block_char(ch)
                && !matches!(ch, '\u{060C}' | '\u{061B}' | '\u{061F}' | '\u{0640}')
                && !is_combining_mark(ch)
            {
                Some(true)
            } else {
                ch.is_alphabetic().then_some(false)
            }
        })
        .unwrap_or(false)
}

/// Where each character of a BiDi job's `text`, which is in visual order, came from.
#[derive(Debug, Clone)]
pub struct SourceMap {
    /// The text in logical order.
    pub source: Arc<str>,
    /// One entry per `char` of the job's text: the byte offset of that character in `source`, or
    /// `None` for the line break of a soft wrap.
    pub chars: Vec<Option<u32>>,
}

/// Returns `true` if `text` must go through the BiDi builder to shape correctly: it has strong RTL
/// characters, or Arabic-Indic / Persian digits, which `harfrust` would otherwise paint backwards.
pub fn needs_rtl_shaping(text: &str) -> bool {
    text.chars()
        .any(|ch| is_strong_rtl_char(ch) || is_arabic_indic_digit(ch))
}

/// Returns `true` if `text` contains any Arabic-block character.
pub fn contains_arabic_char(text: &str) -> bool {
    text.chars().any(is_arabic_char)
}

/// Returns `true` if `text` contains any explicit BiDi control character
/// (`U+200E`, `U+200F`, `U+202A..=U+202E`, `U+2066..=U+2069`).
pub fn contains_bidi_control(text: &str) -> bool {
    text.chars().any(is_bidi_control)
}

/// Resolve paragraph direction according to `hint` and UAX #9 rules P2/P3 (first strong character,
/// skipping isolate pairs and non-strong punctuation/markup), falling back to `fallback`.
pub fn detect_paragraph_dir(text: &str, hint: DirHint, fallback: TextDir) -> TextDir {
    match hint {
        DirHint::Ltr => return TextDir::Ltr,
        DirHint::Rtl => return TextDir::Rtl,
        DirHint::Auto => {}
    }

    let mut isolate_depth = 0usize;
    for ch in text.chars() {
        match ch {
            '\u{2066}' | '\u{2067}' | '\u{2068}' => {
                isolate_depth += 1;
                continue;
            }
            '\u{2069}' => {
                isolate_depth = isolate_depth.saturating_sub(1);
                continue;
            }
            _ => {}
        }
        if isolate_depth > 0 {
            continue;
        }
        match bidi_class(ch) {
            BidiClass::L => return TextDir::Ltr,
            BidiClass::R | BidiClass::AL => return TextDir::Rtl,
            _ => {}
        }
    }
    fallback
}

/// Infer default UI text direction from a BCP-47 locale identifier (case-insensitive).
pub fn dir_from_locale_id(locale_id: &str) -> TextDir {
    let mut parts = locale_id
        .trim()
        .split(['-', '_'])
        .filter(|s| !s.is_empty());

    let Some(primary) = parts.next() else {
        return TextDir::Ltr;
    };

    const RTL_PRIMARY: &[&str] = &[
        "ar", "he", "iw", "fa", "ur", "yi", "ps", "sd", "ug", "dv", "ckb", "syr",
    ];
    if RTL_PRIMARY
        .iter()
        .any(|lang| primary.eq_ignore_ascii_case(lang))
    {
        return TextDir::Rtl;
    }

    for subtag in parts {
        if subtag.eq_ignore_ascii_case("arab") || subtag.eq_ignore_ascii_case("hebr") {
            return TextDir::Rtl;
        }
    }

    TextDir::Ltr
}

/// Wrap `s` in Unicode Left-to-Right Isolate (`U+2066`) and Pop Directional Isolate (`U+2069`).
pub fn ltr_isolate(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 6);
    out.push('\u{2066}');
    out.push_str(s);
    out.push('\u{2069}');
    out
}

/// Strip explicit BiDi control characters (`U+200E`, `U+200F`, `U+202A..=U+202E`, `U+2066..=U+2069`)
/// while preserving `U+200C` (ZWNJ) and `U+200D` (ZWJ).
pub fn strip_bidi_controls(s: &str) -> String {
    if !contains_bidi_control(s) {
        return s.to_owned();
    }
    s.chars().filter(|&ch| !is_bidi_control(ch)).collect()
}

/// Truncate `text` to at most `max_chars` base characters (grapheme clusters with combining marks)
/// without ever severing combining marks (Arabic harakat, Hebrew niqqud/cantillation, general NSM)
/// from their base character.
pub fn truncate_grapheme_safe(text: &str, max_chars: usize) -> &str {
    if max_chars == 0 || text.is_empty() {
        return "";
    }

    let mut clusters = 0usize;
    let mut iter = text.char_indices().peekable();
    let mut end_byte = 0usize;

    while let Some((idx, ch)) = iter.next() {
        if clusters == max_chars {
            return &text[..idx];
        }
        clusters += 1;
        end_byte = idx + ch.len_utf8();

        // Keep all trailing combining marks attached to this base character.
        while let Some(&(next_idx, next_ch)) = iter.peek() {
            if is_combining_mark(next_ch) {
                iter.next();
                end_byte = next_idx + next_ch.len_utf8();
            } else {
                break;
            }
        }
    }

    &text[..end_byte]
}

// ---------------------------------------------------------------------------
// Low-level epaint LayoutSection emission (never calls LayoutJob::append)
// ---------------------------------------------------------------------------

fn push_section(job: &mut LayoutJob, text: &str, mut format: TextFormat) {
    if text.is_empty() {
        return;
    }
    if contains_arabic_char(text) {
        format.extra_letter_spacing = 0.0;
    }
    let start = job.text.len();
    job.text.push_str(text);
    let end = job.text.len();
    job.sections.push(LayoutSection {
        leading_space: 0.0,
        byte_range: ByteIndex(start)..ByteIndex(end),
        format,
    });
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OddSubTokenKind {
    StrongRtl,
    Neutral,
}

/// Split an odd-level (RTL) slice into alternating strong-RTL word runs and neutral/punctuation/
/// whitespace/bracket runs. Strong-RTL tokens keep Arabic/Hebrew letters, combining marks,
/// tatweel (`U+0640`), and `ZWJ`/`ZWNJ` together so `harfrust` shapes cursive joins intact.
fn split_odd_level_subtokens(slice: &str) -> Vec<(OddSubTokenKind, &str)> {
    let mut out = Vec::new();
    let chars: Vec<(usize, char)> = slice.char_indices().collect();
    if chars.is_empty() {
        return out;
    }

    let mut i = 0usize;
    while i < chars.len() {
        let (start_byte, first_ch) = chars[i];
        let starts_strong = is_strong_rtl_char(first_ch)
            || (matches!(first_ch, '\u{200C}' | '\u{200D}')
                && chars
                    .get(i + 1)
                    .is_some_and(|&(_, next)| is_strong_rtl_char(next)));

        if starts_strong {
            let mut j = i + 1;
            while j < chars.len() {
                let ch = chars[j].1;
                if is_strong_rtl_char(ch)
                    || is_combining_mark(ch)
                    || ch == '\u{0640}'
                    || matches!(ch, '\u{200C}' | '\u{200D}')
                {
                    j += 1;
                } else {
                    break;
                }
            }
            let end_byte = chars.get(j).map_or(slice.len(), |&(b, _)| b);
            out.push((OddSubTokenKind::StrongRtl, &slice[start_byte..end_byte]));
            i = j;
        } else {
            let mut j = i + 1;
            while j < chars.len() {
                let ch = chars[j].1;
                let is_strong_next = is_strong_rtl_char(ch)
                    || (matches!(ch, '\u{200C}' | '\u{200D}')
                        && chars
                            .get(j + 1)
                            .is_some_and(|&(_, next)| is_strong_rtl_char(next)));
                if is_strong_next {
                    break;
                }
                j += 1;
            }
            let end_byte = chars.get(j).map_or(slice.len(), |&(b, _)| b);
            out.push((OddSubTokenKind::Neutral, &slice[start_byte..end_byte]));
            i = j;
        }
    }

    out
}

/// Reverse a neutral/punctuation run for visual LTR emission at an odd UAX #9 level:
/// - Keeps combining marks attached after their base character.
/// - Mirrors paired brackets via `unicode_bidi_mirroring::get_mirrored`.
/// - Isolates any RTL-script-block punctuation character (e.g. `U+066A` Arabic percent sign)
///   into its own piece so `harfrust` never flips `Direction::RightToLeft` on adjacent brackets.
fn emit_odd_neutral_sections(
    job: &mut LayoutJob,
    neutral: &str,
    origin: &[u32],
    format: &TextFormat,
    map: &mut Vec<Option<u32>>,
) {
    // Group into base + trailing combining marks so combining marks stay attached to their base.
    let mut clusters: Vec<String> = Vec::new();
    let mut origins: Vec<Vec<u32>> = Vec::new();
    for (ch, &at) in neutral.chars().zip(origin) {
        if is_combining_mark(ch) && !clusters.is_empty() {
            clusters.last_mut().unwrap().push(ch);
            origins.last_mut().unwrap().push(at);
        } else {
            let mapped = get_mirrored(ch).unwrap_or(ch);
            let mut s = String::with_capacity(mapped.len_utf8());
            s.push(mapped);
            clusters.push(s);
            origins.push(vec![at]);
        }
    }
    map.extend(origins.into_iter().rev().flatten().map(Some));

    clusters.reverse();

    // Flush consecutive safe-LTR clusters together, isolating any RTL-script-block punctuation
    // char into its own 1-cluster section so `harfrust` cannot guess RTL for surrounding brackets.
    let mut buf = String::new();
    for cluster in clusters {
        let has_rtl_script = cluster.chars().any(is_rtl_script_block_char);
        if has_rtl_script {
            if !buf.is_empty() {
                push_section(job, &buf, format.clone());
                buf.clear();
            }
            push_section(job, &cluster, format.clone());
        } else {
            buf.push_str(&cluster);
        }
    }
    if !buf.is_empty() {
        push_section(job, &buf, format.clone());
    }
}

/// Push a slice that reads left to right. `harfrust` guesses right-to-left for a section that
/// starts with an Arabic-script character, such as an Arabic-Indic digit or the Arabic percent sign,
/// so each of those gets its own section: a one-character run has nothing to reorder.
fn push_ltr_sections(job: &mut LayoutJob, text: &str, format: &TextFormat) {
    let mut plain_start = 0;
    for (start, ch) in text.char_indices() {
        if !is_rtl_script_block_char(ch) || is_combining_mark(ch) {
            continue;
        }
        let end = start + ch.len_utf8();
        if plain_start < start {
            push_section(job, &text[plain_start..start], format.clone());
        }
        push_section(job, &text[start..end], format.clone());
        plain_start = end;
    }
    if plain_start < text.len() {
        push_section(job, &text[plain_start..], format.clone());
    }
}

/// Reorder a single logical line (no `'\n'`) into visual left-to-right `LayoutSection`s pushed
/// directly into `job.sections` without merging adjacent sections.
pub fn push_visual_line_sections(
    job: &mut LayoutJob,
    line_spans: &[StyledSpan],
    base_dir: TextDir,
) {
    push_visual_line(job, line_spans, base_dir, 0, &mut Vec::new());
}

/// [`push_visual_line_sections`], also appending to `map` the source offset of every pushed char.
/// `line_start` is the offset of this line in the source.
fn push_visual_line(
    job: &mut LayoutJob,
    line_spans: &[StyledSpan],
    base_dir: TextDir,
    line_start: usize,
    map: &mut Vec<Option<u32>>,
) {
    if line_spans.is_empty() {
        return;
    }

    let total_len: usize = line_spans.iter().map(|s| s.text.len()).sum();
    if total_len == 0 {
        return;
    }

    let mut full_text = String::with_capacity(total_len);
    let mut span_ranges: Vec<(Range<usize>, &TextFormat)> = Vec::with_capacity(line_spans.len());
    for span in line_spans {
        if span.text.is_empty() {
            continue;
        }
        let start = full_text.len();
        full_text.push_str(&span.text);
        let end = full_text.len();
        span_ranges.push((start..end, &span.format));
    }

    if full_text.is_empty() {
        return;
    }

    let bidi_info = BidiInfo::new(&full_text, Some(base_dir.level()));
    for para in &bidi_info.paragraphs {
        let (levels, runs) = bidi_info.visual_runs(para, para.range.clone());
        for run in runs {
            if run.is_empty() {
                continue;
            }
            let is_rtl_run = levels[run.start].is_rtl();

            let mut overlaps: Vec<(Range<usize>, &TextFormat)> = Vec::new();
            for (span_range, fmt) in &span_ranges {
                if span_range.end <= run.start {
                    continue;
                }
                if span_range.start >= run.end {
                    break;
                }
                let start = span_range.start.max(run.start);
                let end = span_range.end.min(run.end);
                if start < end {
                    overlaps.push((start..end, *fmt));
                }
            }

            if is_rtl_run {
                for (range, fmt) in overlaps.into_iter().rev() {
                    let (cleaned, origin) =
                        strip_with_origin(&full_text[range.clone()], line_start + range.start);
                    if cleaned.is_empty() {
                        continue;
                    }
                    let mut subtokens = Vec::new();
                    let mut start = 0;
                    for (kind, sub) in split_odd_level_subtokens(&cleaned) {
                        let end = start + sub.chars().count();
                        subtokens.push((kind, sub, &origin[start..end]));
                        start = end;
                    }
                    for (kind, sub, origin) in subtokens.into_iter().rev() {
                        match kind {
                            OddSubTokenKind::StrongRtl => {
                                push_section(job, sub, fmt.clone());
                                map.extend(origin.iter().copied().map(Some));
                            }
                            OddSubTokenKind::Neutral => {
                                emit_odd_neutral_sections(job, sub, origin, fmt, map);
                            }
                        }
                    }
                }
            } else {
                for (range, fmt) in overlaps {
                    let (cleaned, origin) =
                        strip_with_origin(&full_text[range.clone()], line_start + range.start);
                    if cleaned.is_empty() {
                        continue;
                    }
                    push_ltr_sections(job, &cleaned, fmt);
                    map.extend(origin.into_iter().map(Some));
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Logical-order pre-wrapping + BiDi LayoutJob builder
// ---------------------------------------------------------------------------

/// [`strip_bidi_controls`], with the source offset of every character kept. `start` is the offset
/// of `text` in the source.
fn strip_with_origin(text: &str, start: usize) -> (String, Vec<u32>) {
    text.char_indices()
        .filter(|&(_, ch)| !is_bidi_control(ch))
        .map(|(at, ch)| (ch, (start + at) as u32))
        .unzip()
}

/// Split a slice of styled spans on `'\n'` into logical paragraphs (preserving empty lines).
fn split_spans_into_paragraphs(spans: &[StyledSpan]) -> Vec<Vec<StyledSpan>> {
    let mut paragraphs: Vec<Vec<StyledSpan>> = vec![Vec::new()];

    for span in spans {
        let mut first = true;
        for part in span.text.split('\n') {
            if !first {
                paragraphs.push(Vec::new());
            }
            first = false;
            if !part.is_empty() {
                paragraphs.last_mut().unwrap().push(StyledSpan {
                    text: part.to_owned(),
                    format: span.format.clone(),
                });
            }
        }
    }

    paragraphs
}

#[derive(Debug, Clone)]
struct WrapToken {
    is_whitespace: bool,
    spans: Vec<StyledSpan>,
}

/// Tokenize one logical paragraph (no `'\n'`) into alternating word and whitespace tokens,
/// preserving exact `StyledSpan` style boundaries across mid-word style changes.
fn tokenize_paragraph_for_wrap(para_spans: &[StyledSpan]) -> Vec<WrapToken> {
    let mut tokens: Vec<WrapToken> = Vec::new();

    for span in para_spans {
        let s = &span.text;
        let mut iter = s.char_indices().peekable();
        while let Some(&(start, ch)) = iter.peek() {
            let is_ws = ch.is_whitespace();
            let mut end = start;
            while let Some(&(idx, c)) = iter.peek() {
                if c.is_whitespace() == is_ws {
                    end = idx + c.len_utf8();
                    iter.next();
                } else {
                    break;
                }
            }
            let piece = &s[start..end];
            if let Some(last) = tokens.last_mut()
                && last.is_whitespace == is_ws
            {
                last.spans.push(StyledSpan {
                    text: piece.to_owned(),
                    format: span.format.clone(),
                });
            } else {
                tokens.push(WrapToken {
                    is_whitespace: is_ws,
                    spans: vec![StyledSpan {
                        text: piece.to_owned(),
                        format: span.format.clone(),
                    }],
                });
            }
        }
    }

    tokens
}

fn measure_span_width(fonts: &mut egui::epaint::text::FontsView<'_>, span: &StyledSpan) -> f32 {
    let cleaned = strip_bidi_controls(&span.text);
    if cleaned.is_empty() {
        return 0.0;
    }
    fonts
        .layout_no_wrap(cleaned, span.format.font_id.clone(), span.format.color)
        .size()
        .x
}

fn measure_spans_width(fonts: &mut egui::epaint::text::FontsView<'_>, spans: &[StyledSpan]) -> f32 {
    spans.iter().map(|s| measure_span_width(fonts, s)).sum()
}

/// Split a single over-wide word token into lines that fit within `wrap_width`, always advancing
/// by at least one base character + combining marks so wrapping never infinite-loops.
fn split_overwide_token(
    fonts: &mut egui::epaint::text::FontsView<'_>,
    token_spans: &[StyledSpan],
    wrap_width: f32,
) -> Vec<Vec<StyledSpan>> {
    // Flatten into (cluster_text, format) pieces so combining marks are never separated.
    let mut clusters: Vec<(String, TextFormat)> = Vec::new();
    for span in token_spans {
        let mut iter = span.text.chars().peekable();
        while let Some(ch) = iter.next() {
            let mut cluster = String::with_capacity(ch.len_utf8());
            cluster.push(ch);
            while let Some(&next_ch) = iter.peek() {
                if is_combining_mark(next_ch) {
                    cluster.push(iter.next().unwrap());
                } else {
                    break;
                }
            }
            clusters.push((cluster, span.format.clone()));
        }
    }

    let mut lines: Vec<Vec<StyledSpan>> = Vec::new();
    let mut cur_line: Vec<StyledSpan> = Vec::new();
    let mut cur_w = 0.0f32;

    for (cluster, fmt) in clusters {
        let piece = StyledSpan {
            text: cluster,
            format: fmt,
        };
        let w = measure_span_width(fonts, &piece);
        if !cur_line.is_empty() && cur_w + w > wrap_width {
            lines.push(cur_line);
            cur_line = vec![piece];
            cur_w = w;
        } else {
            append_or_merge_span(&mut cur_line, piece);
            cur_w += w;
        }
    }

    if !cur_line.is_empty() {
        lines.push(cur_line);
    }
    lines
}

fn append_or_merge_span(dst: &mut Vec<StyledSpan>, span: StyledSpan) {
    if span.text.is_empty() {
        return;
    }
    if let Some(last) = dst.last_mut()
        && last.format == span.format
    {
        last.text.push_str(&span.text);
    } else {
        dst.push(span);
    }
}

fn wrap_paragraph_logical(
    fonts: &mut egui::epaint::text::FontsView<'_>,
    para_spans: &[StyledSpan],
    wrap_width: f32,
) -> Vec<Vec<StyledSpan>> {
    if para_spans.is_empty() {
        return vec![Vec::new()];
    }
    if !wrap_width.is_finite() || wrap_width <= 0.0 {
        return vec![para_spans.to_vec()];
    }

    let tokens = tokenize_paragraph_for_wrap(para_spans);
    if tokens.is_empty() {
        return vec![Vec::new()];
    }

    let mut lines: Vec<Vec<StyledSpan>> = Vec::new();
    let mut cur_line: Vec<StyledSpan> = Vec::new();
    let mut cur_w = 0.0f32;
    let mut pending_ws: Option<(Vec<StyledSpan>, f32)> = None;

    for token in tokens {
        let tok_w = measure_spans_width(fonts, &token.spans);
        if token.is_whitespace {
            if cur_line.is_empty() && lines.is_empty() {
                // Preserve leading indentation on the first line of a paragraph.
                for s in token.spans {
                    append_or_merge_span(&mut cur_line, s);
                }
                cur_w += tok_w;
            } else if !cur_line.is_empty() {
                match &mut pending_ws {
                    Some((ws_spans, ws_w)) => {
                        for s in token.spans {
                            append_or_merge_span(ws_spans, s);
                        }
                        *ws_w += tok_w;
                    }
                    None => {
                        pending_ws = Some((token.spans, tok_w));
                    }
                }
            }
            continue;
        }

        let ws_w = pending_ws.as_ref().map_or(0.0, |(_, w)| *w);
        if !cur_line.is_empty() && cur_w + ws_w + tok_w > wrap_width {
            lines.push(std::mem::take(&mut cur_line));
            cur_w = 0.0;
            pending_ws = None;
        }

        if cur_line.is_empty() && tok_w > wrap_width {
            let mut split_lines = split_overwide_token(fonts, &token.spans, wrap_width);
            if let Some(last_piece) = split_lines.pop() {
                for full in split_lines {
                    lines.push(full);
                }
                cur_w = measure_spans_width(fonts, &last_piece);
                cur_line = last_piece;
            }
            pending_ws = None;
        } else {
            if let Some((ws_spans, w)) = pending_ws.take() {
                for s in ws_spans {
                    append_or_merge_span(&mut cur_line, s);
                }
                cur_w += w;
            }
            for s in token.spans {
                append_or_merge_span(&mut cur_line, s);
            }
            cur_w += tok_w;
        }
    }

    if !cur_line.is_empty() || lines.is_empty() {
        lines.push(cur_line);
    }

    lines
}

/// Build a complete BiDi-aware `LayoutJob` for multi-section styled text.
///
/// - **Fast path**: when `hint != DirHint::Rtl && fallback_dir == TextDir::Ltr` and no span
///   contains RTL characters or BiDi controls, emits a normal `LayoutJob` using native `epaint`
///   wrapping (`wrap.max_width = wrap_width`).
/// - **BiDi path**: splits spans on `'\n'` into logical paragraphs, detects each paragraph's
///   direction, wraps each paragraph in **logical** order against `wrap_width`, and emits visual
///   left-to-right `LayoutSection`s per wrapped line with `wrap.max_width = f32::INFINITY`.
pub fn build_bidi_layout_job(
    fonts: &mut egui::epaint::text::FontsView<'_>,
    spans: &[StyledSpan],
    wrap_width: f32,
    hint: DirHint,
    fallback_dir: TextDir,
    align_override: Option<Align>,
) -> LayoutJob {
    build_bidi_layout_job_mapped(
        fonts,
        spans,
        wrap_width,
        hint,
        fallback_dir,
        align_override,
    )
    .0
}

/// [`build_bidi_layout_job`], with the map back to logical order when the job was reordered. The
/// source is the text of `spans`, joined.
pub fn build_bidi_layout_job_mapped(
    fonts: &mut egui::epaint::text::FontsView<'_>,
    spans: &[StyledSpan],
    wrap_width: f32,
    hint: DirHint,
    fallback_dir: TextDir,
    align_override: Option<Align>,
) -> (LayoutJob, Option<SourceMap>) {
    let default_fmt = spans
        .first()
        .map(|s| s.format.clone())
        .unwrap_or_default();

    let needs_bidi = hint == DirHint::Rtl
        || fallback_dir == TextDir::Rtl
        || spans
            .iter()
            .any(|s| needs_rtl_shaping(&s.text) || contains_bidi_control(&s.text));

    if !needs_bidi {
        let mut job = LayoutJob::default();
        job.wrap.max_width = wrap_width;
        job.halign = align_override.unwrap_or(Align::LEFT);
        for span in spans {
            if !span.text.is_empty() {
                push_section(&mut job, &span.text, span.format.clone());
            }
        }
        return (job, None);
    }

    let paragraphs = split_spans_into_paragraphs(spans);
    let mut job = LayoutJob::default();
    job.wrap.max_width = f32::INFINITY;

    let mut first_dir: Option<TextDir> = None;
    let mut emitted_any_line = false;
    let mut map = Vec::new();
    let mut para_start = 0;

    for para_spans in &paragraphs {
        let para_text: String = para_spans.iter().map(|s| s.text.as_str()).collect();
        let para_dir = detect_paragraph_dir(&para_text, hint, fallback_dir);
        if first_dir.is_none() {
            first_dir = Some(para_dir);
        }

        let para_fmt = para_spans
            .first()
            .map(|s| s.format.clone())
            .unwrap_or_else(|| default_fmt.clone());

        let wrapped_lines = wrap_paragraph_logical(fonts, para_spans, wrap_width);
        // Wrapping only drops whitespace, so each line is found after the one before it.
        let mut line_end = 0;
        for (line_idx, line) in wrapped_lines.into_iter().enumerate() {
            if emitted_any_line {
                push_section(&mut job, "\n", para_fmt.clone());
                // Only a paragraph break is in the source.
                map.push((line_idx == 0).then(|| para_start as u32 - 1));
            }
            emitted_any_line = true;
            let line_text: String = line.iter().map(|s| s.text.as_str()).collect();
            let line_start = para_text[line_end..]
                .find(&line_text)
                .map_or(line_end, |at| line_end + at);
            line_end = line_start + line_text.len();
            push_visual_line(&mut job, &line, para_dir, para_start + line_start, &mut map);
        }
        para_start += para_text.len() + 1;
    }

    let resolved_dir = first_dir.unwrap_or(fallback_dir);
    job.halign = align_override.unwrap_or_else(|| start_align(resolved_dir.is_rtl()));
    let source: String = spans.iter().map(|s| s.text.as_str()).collect();
    let map = SourceMap {
        source: source.into(),
        chars: map,
    };
    (job, Some(map))
}

/// Single-line (or explicit-`\n` multi-line) helper for localized UI chrome labels, buttons,
/// menus, tooltips, and locale picker rows. Always strips BiDi controls cleanly.
pub fn layout_ui_text(text: &str, format: TextFormat, ui_dir: TextDir) -> LayoutJob {
    layout_ui_text_mapped(text, format, ui_dir).0
}

/// [`layout_ui_text`], with the map back to logical order.
pub fn layout_ui_text_mapped(
    text: &str,
    format: TextFormat,
    ui_dir: TextDir,
) -> (LayoutJob, SourceMap) {
    let mut map = SourceMap {
        source: text.into(),
        chars: Vec::new(),
    };
    let mut job = LayoutJob::default();
    job.wrap.max_width = f32::INFINITY;
    // Always LEFT, so the galley spans `0..width`: buttons, checkboxes, menu atoms, text-edit hints
    // and `painter.galley(left_top, ..)` call sites all position it by its left edge. `Label`
    // overrides this from its layout, so RTL labels still align to the right.
    job.halign = Align::LEFT;

    if text.is_empty() {
        return (job, map);
    }

    if !ui_dir.is_rtl() && !needs_rtl_shaping(text) {
        let (cleaned, origin) = strip_with_origin(text, 0);
        if !cleaned.is_empty() {
            push_section(&mut job, &cleaned, format);
        }
        map.chars = origin.into_iter().map(Some).collect();
        return (job, map);
    }

    let mut line_start = 0;
    for line in text.split('\n') {
        if line_start > 0 {
            push_section(&mut job, "\n", format.clone());
            map.chars.push(Some(line_start as u32 - 1));
        }
        if !line.is_empty() {
            let span = StyledSpan {
                text: line.to_owned(),
                format: format.clone(),
            };
            push_visual_line(&mut job, &[span], ui_dir, line_start, &mut map.chars);
        }
        line_start += line.len() + 1;
    }

    (job, map)
}

/// Reorder arbitrary inline items on a single wrapped line according to UAX #9 embedding levels.
///
/// Returns `(text, item, is_rtl_level)` in visual left-to-right order.
pub fn reorder_visual_items<T>(
    items: Vec<(String, T)>,
    base_dir: TextDir,
) -> Vec<(String, T, bool)> {
    if items.is_empty() {
        return Vec::new();
    }

    let needs_bidi = base_dir.is_rtl()
        || items
            .iter()
            .any(|(text, _)| contains_rtl_char(text) || contains_bidi_control(text));

    if !needs_bidi {
        return items.into_iter().map(|(s, item)| (s, item, false)).collect();
    }

    let mut full_text = String::new();
    let mut ranges: Vec<Range<usize>> = Vec::with_capacity(items.len());
    for (text, _) in &items {
        let start = full_text.len();
        if text.is_empty() {
            // Object Replacement Character keeps empty inline items (e.g. icons/images)
            // participating in UAX #9 neutral resolution between their neighbors.
            full_text.push('\u{FFFC}');
        } else {
            full_text.push_str(text);
        }
        let end = full_text.len();
        ranges.push(start..end);
    }

    let bidi_info = BidiInfo::new(&full_text, Some(base_dir.level()));
    let mut entries: Vec<(String, T, Level)> = Vec::with_capacity(items.len());

    for ((text, item), range) in items.into_iter().zip(ranges) {
        // Choose the resolved UAX #9 level of the first non-bidi-control character in this item,
        // falling back to `range.start` or `base_dir.level()`.
        let slice = &full_text[range.clone()];
        let resolved_level = slice
            .char_indices()
            .find(|&(_, ch)| !is_bidi_control(ch))
            .map(|(rel, _)| bidi_info.levels[range.start + rel])
            .unwrap_or_else(|| {
                bidi_info
                    .levels
                    .get(range.start)
                    .copied()
                    .unwrap_or_else(|| base_dir.level())
            });
        entries.push((text, item, resolved_level));
    }

    // Apply UAX #9 Rule L2: from the highest level down to the lowest odd level,
    // reverse every maximal contiguous sequence of items whose level >= current_level.
    let mut max_level = 0u8;
    let mut min_odd = u8::MAX;
    for (_, _, lvl) in &entries {
        let n = lvl.number();
        if n > max_level {
            max_level = n;
        }
        if n % 2 == 1 && n < min_odd {
            min_odd = n;
        }
    }

    if min_odd <= max_level {
        for level in (min_odd..=max_level).rev() {
            let mut i = 0usize;
            while i < entries.len() {
                if entries[i].2.number() >= level {
                    let start = i;
                    while i < entries.len() && entries[i].2.number() >= level {
                        i += 1;
                    }
                    entries[start..i].reverse();
                } else {
                    i += 1;
                }
            }
        }
    }

    entries
        .into_iter()
        .map(|(text, item, lvl)| (text, item, lvl.is_rtl()))
        .collect()
}

// ---------------------------------------------------------------------------
// Shared egui RTL chrome helpers (for Milestones 2B & 2C)
// ---------------------------------------------------------------------------

pub fn row_layout(rtl: bool) -> Layout {
    if rtl {
        Layout::right_to_left(Align::Center)
    } else {
        Layout::left_to_right(Align::Center)
    }
}

pub fn opposite_row_layout(rtl: bool) -> Layout {
    if rtl {
        Layout::left_to_right(Align::Center)
    } else {
        Layout::right_to_left(Align::Center)
    }
}

pub fn row_layout_top(rtl: bool) -> Layout {
    if rtl {
        Layout::right_to_left(Align::Min)
    } else {
        Layout::left_to_right(Align::Min)
    }
}

/// Allocate one row the way `Ui::horizontal` does: full remaining width, `interact_size.y` tall
/// (growing with content). A plain `ui.with_layout(..)` takes all remaining height instead.
fn allocate_row<R>(
    ui: &mut Ui,
    layout: Layout,
    add_contents: impl FnOnce(&mut Ui) -> R,
) -> InnerResponse<R> {
    let size = vec2(
        ui.available_size_before_wrap().x,
        ui.spacing().interact_size.y,
    );
    ui.allocate_ui_with_layout(size, layout, add_contents)
}

/// Direction-aware `Ui::horizontal`.
pub fn horizontal_row<R>(
    ui: &mut Ui,
    rtl: bool,
    add_contents: impl FnOnce(&mut Ui) -> R,
) -> InnerResponse<R> {
    allocate_row(ui, row_layout(rtl), add_contents)
}

/// Direction-aware `Ui::horizontal_wrapped`.
pub fn horizontal_wrapped_row<R>(
    ui: &mut Ui,
    rtl: bool,
    add_contents: impl FnOnce(&mut Ui) -> R,
) -> InnerResponse<R> {
    allocate_row(ui, row_layout(rtl).with_main_wrap(true), add_contents)
}

/// Direction-aware `Ui::horizontal_top`.
pub fn horizontal_top_row<R>(
    ui: &mut Ui,
    rtl: bool,
    add_contents: impl FnOnce(&mut Ui) -> R,
) -> InnerResponse<R> {
    let size = ui.available_size_before_wrap();
    ui.allocate_ui_with_layout(size, row_layout_top(rtl), add_contents)
}

pub fn start_align(rtl: bool) -> Align {
    if rtl { Align::RIGHT } else { Align::LEFT }
}

pub fn end_align(rtl: bool) -> Align {
    if rtl { Align::LEFT } else { Align::RIGHT }
}

pub fn start_align2(rtl: bool) -> Align2 {
    if rtl {
        Align2::RIGHT_CENTER
    } else {
        Align2::LEFT_CENTER
    }
}

pub fn end_align2(rtl: bool) -> Align2 {
    if rtl {
        Align2::LEFT_CENTER
    } else {
        Align2::RIGHT_CENTER
    }
}

pub fn inline_start_x(rect: Rect, offset: f32, rtl: bool) -> f32 {
    if rtl {
        rect.right() - offset
    } else {
        rect.left() + offset
    }
}

pub fn inline_end_x(rect: Rect, offset: f32, rtl: bool) -> f32 {
    if rtl {
        rect.left() + offset
    } else {
        rect.right() - offset
    }
}

pub fn top_corner_align2(rtl: bool, end: bool) -> Align2 {
    match (rtl, end) {
        (false, false) | (true, true) => Align2::LEFT_TOP,
        (false, true) | (true, false) => Align2::RIGHT_TOP,
    }
}

pub fn bottom_corner_align2(rtl: bool, end: bool) -> Align2 {
    match (rtl, end) {
        (false, false) | (true, true) => Align2::LEFT_BOTTOM,
        (false, true) | (true, false) => Align2::RIGHT_BOTTOM,
    }
}

pub fn mirror_rect_in(container: Rect, rect: Rect, rtl: bool) -> Rect {
    if !rtl {
        return rect;
    }
    let min_x = container.right() - (rect.right() - container.left());
    let max_x = container.right() - (rect.left() - container.left());
    Rect::from_min_max(pos2(min_x, rect.min.y), pos2(max_x, rect.max.y))
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{Color32, FontId};

    fn assert_contiguous_sections(job: &LayoutJob) {
        let mut cursor = 0usize;
        for sec in &job.sections {
            let start: usize = sec.byte_range.start.into();
            let end: usize = sec.byte_range.end.into();
            assert!(
                start < end,
                "Empty LayoutSection at {:?} in {:?}",
                sec.byte_range,
                job.text
            );
            assert_eq!(
                start, cursor,
                "Non-contiguous LayoutSection start {} != {} in {:?}",
                start, cursor, job.text
            );
            assert!(job.text.is_char_boundary(start));
            assert!(job.text.is_char_boundary(end));
            cursor = end;
        }
        assert_eq!(
            cursor,
            job.text.len(),
            "LayoutJob sections cover {} bytes, expected {}",
            cursor,
            job.text.len()
        );
    }

    fn section_texts(job: &LayoutJob) -> Vec<&str> {
        job.sections
            .iter()
            .map(|s| {
                let start: usize = s.byte_range.start.into();
                let end: usize = s.byte_range.end.into();
                &job.text[start..end]
            })
            .collect()
    }

    #[test]
    fn pure_arabic_and_hebrew_runs_preserve_logical_word_order_per_section() {
        let fmt = TextFormat::simple(FontId::proportional(14.0), Color32::WHITE);

        let mut ar_job = LayoutJob::default();
        push_visual_line_sections(
            &mut ar_job,
            &[StyledSpan::new("مرحبا عالم", fmt.clone())],
            TextDir::Rtl,
        );
        assert_contiguous_sections(&ar_job);
        // Visual order left-to-right: "عالم", " ", "مرحبا"
        assert_eq!(section_texts(&ar_job), vec!["عالم", " ", "مرحبا"]);

        let mut he_job = LayoutJob::default();
        push_visual_line_sections(
            &mut he_job,
            &[StyledSpan::new("שלום עולם", fmt)],
            TextDir::Rtl,
        );
        assert_contiguous_sections(&he_job);
        assert_eq!(section_texts(&he_job), vec!["עולם", " ", "שלום"]);
    }

    #[test]
    fn mixed_rtl_and_latin_runs_order_correctly() {
        let fmt = TextFormat::simple(FontId::proportional(14.0), Color32::WHITE);

        let mut job = LayoutJob::default();
        push_visual_line_sections(
            &mut job,
            &[StyledSpan::new("مرحبا Rust عالم", fmt.clone())],
            TextDir::Rtl,
        );
        assert_contiguous_sections(&job);
        assert_eq!(
            section_texts(&job),
            vec!["عالم", " ", "Rust", " ", "مرحبا"]
        );

        let mut ltr_job = LayoutJob::default();
        push_visual_line_sections(
            &mut ltr_job,
            &[StyledSpan::new("Hello שלום World", fmt)],
            TextDir::Ltr,
        );
        assert_contiguous_sections(&ltr_job);
        assert_eq!(
            section_texts(&ltr_job),
            vec!["Hello ", "שלום", " World"]
        );
    }

    #[test]
    fn lri_isolated_shortcut_preserves_plus_and_parentheses() {
        let fmt = TextFormat::simple(FontId::proportional(14.0), Color32::WHITE);
        let text = format!("حفظ ({})", ltr_isolate("Ctrl+S"));
        let job = layout_ui_text(&text, fmt, TextDir::Rtl);

        assert_contiguous_sections(&job);
        assert!(!contains_bidi_control(&job.text));
        assert_eq!(section_texts(&job), vec!["(", "Ctrl+S", ") ", "حفظ"]);
        assert_eq!(job.halign, Align::LEFT);
    }

    #[test]
    fn bracket_mirroring_at_odd_levels_without_double_mirroring() {
        let fmt = TextFormat::simple(FontId::proportional(14.0), Color32::WHITE);
        let mut job = LayoutJob::default();
        push_visual_line_sections(
            &mut job,
            &[StyledSpan::new("مرحبا، (عالم)!", fmt)],
            TextDir::Rtl,
        );

        assert_contiguous_sections(&job);
        // Strong RTL words stay in separate sections from mirrored brackets, and Arabic-block
        // punctuation (`،`) is isolated from ASCII brackets so harfrust never flips neutral
        // brackets to RTL (zero double-mirroring).
        assert_eq!(section_texts(&job), vec!["!(", "عالم", ") ", "،", "مرحبا"]);
    }

    #[test]
    fn multi_span_styled_rtl_preserves_formatting_boundaries() {
        let mut normal = TextFormat::simple(FontId::proportional(14.0), Color32::WHITE);
        normal.italics = false;
        let mut accent = TextFormat::simple(FontId::proportional(14.0), Color32::YELLOW);
        accent.italics = true;

        let mut job = LayoutJob::default();
        push_visual_line_sections(
            &mut job,
            &[
                StyledSpan::new("أول ", normal.clone()),
                StyledSpan::new("ثاني", accent.clone()),
                StyledSpan::new(" ثالث", normal.clone()),
            ],
            TextDir::Rtl,
        );

        assert_contiguous_sections(&job);
        assert_eq!(section_texts(&job), vec!["ثالث", " ", "ثاني", " ", "أول"]);
        assert_eq!(job.sections[0].format.color, Color32::WHITE);
        assert_eq!(job.sections[2].format.color, Color32::YELLOW);
        assert!(job.sections[2].format.italics);
        assert_eq!(job.sections[4].format.color, Color32::WHITE);
    }

    #[test]
    fn arabic_runs_force_zero_extra_letter_spacing() {
        let mut fmt = TextFormat::simple(FontId::proportional(14.0), Color32::WHITE);
        fmt.extra_letter_spacing = 2.5;

        let mut job = LayoutJob::default();
        push_visual_line_sections(
            &mut job,
            &[StyledSpan::new("مرحبا Hello", fmt)],
            TextDir::Rtl,
        );

        assert_contiguous_sections(&job);
        for sec in &job.sections {
            let start: usize = sec.byte_range.start.into();
            let end: usize = sec.byte_range.end.into();
            let slice = &job.text[start..end];
            if contains_arabic_char(slice) {
                assert_eq!(sec.format.extra_letter_spacing, 0.0);
            } else if slice == "Hello" {
                assert_eq!(sec.format.extra_letter_spacing, 2.5);
            }
        }
    }

    #[test]
    fn logical_order_line_wrapping_places_first_logical_word_on_line_one() {
        let ctx = egui::Context::default();
        let fmt = TextFormat::simple(FontId::proportional(14.0), Color32::WHITE);
        let spans = vec![StyledSpan::new(
            "الأولى الثانية الثالثة الرابعة",
            fmt,
        )];

        let mut job_out: Option<LayoutJob> = None;
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            ui.fonts_mut(|fonts| {
                // Measure two words so wrap_width fits roughly two words per line.
                let two_words_w = fonts
                    .layout_no_wrap(
                        "الأولى الثانية".to_owned(),
                        FontId::proportional(14.0),
                        Color32::WHITE,
                    )
                    .size()
                    .x;
                let wrap_w = (two_words_w + 8.0).max(20.0);
                let job = build_bidi_layout_job(
                    fonts,
                    &spans,
                    wrap_w,
                    DirHint::Auto,
                    TextDir::Ltr,
                    None,
                );
                job_out = Some(job);
            });
        });
        out.textures_delta.clear();

        let job = job_out.expect("job built");
        assert_contiguous_sections(&job);
        assert_eq!(job.wrap.max_width, f32::INFINITY);
        assert_eq!(job.halign, Align::RIGHT);

        let lines: Vec<&str> = job.text.split('\n').collect();
        assert!(
            lines.len() >= 2,
            "Expected multi-line wrap, got {:?}",
            lines
        );
        assert!(
            lines[0].contains("الأولى"),
            "First logical word must land on line 1, got {:?}",
            lines
        );
        assert!(
            lines.last().unwrap().contains("الرابعة"),
            "Last logical word must land on the last line, got {:?}",
            lines
        );
    }

    #[test]
    fn dir_from_locale_id_detects_bcp47_rtl_languages_and_scripts() {
        for rtl in [
            "ar", "ar-SA", "AR_eg", "he", "he-IL", "iw", "fa", "ur", "yi", "ps", "sd", "ug",
            "dv", "ckb", "syr", "sr-Arab", "az-Arab-IR", "lad-Hebr",
        ] {
            assert_eq!(dir_from_locale_id(rtl), TextDir::Rtl, "locale {rtl}");
        }
        for ltr in ["en", "en-US", "zh-TW", "zh-Hant", "ja", "de", "fr", "es", ""] {
            assert_eq!(dir_from_locale_id(ltr), TextDir::Ltr, "locale {ltr}");
        }
    }

    #[test]
    fn detect_paragraph_dir_handles_auto_overrides_and_markup() {
        assert_eq!(
            detect_paragraph_dir("Hello", DirHint::Rtl, TextDir::Ltr),
            TextDir::Rtl
        );
        assert_eq!(
            detect_paragraph_dir("مرحبا", DirHint::Ltr, TextDir::Rtl),
            TextDir::Ltr
        );
        assert_eq!(
            detect_paragraph_dir("**123.** مرحبا", DirHint::Auto, TextDir::Ltr),
            TextDir::Rtl
        );
        assert_eq!(
            detect_paragraph_dir("123. שלום", DirHint::Auto, TextDir::Ltr),
            TextDir::Rtl
        );
        assert_eq!(
            detect_paragraph_dir(
                &format!("{} حفظ", ltr_isolate("Ctrl+S")),
                DirHint::Auto,
                TextDir::Ltr
            ),
            TextDir::Rtl
        );
        assert_eq!(
            detect_paragraph_dir("12345 !!!", DirHint::Auto, TextDir::Rtl),
            TextDir::Rtl
        );
        assert_eq!(
            detect_paragraph_dir("12345 !!!", DirHint::Auto, TextDir::Ltr),
            TextDir::Ltr
        );
    }

    #[test]
    fn truncate_grapheme_safe_keeps_combining_marks_attached() {
        // Arabic with fatha & kasra harakat
        let ar = "مَرحَباً";
        assert_eq!(truncate_grapheme_safe(ar, 0), "");
        assert_eq!(truncate_grapheme_safe(ar, 1), "مَ");
        assert_eq!(truncate_grapheme_safe(ar, 2), "مَر");
        assert_eq!(truncate_grapheme_safe(ar, 3), "مَرحَ");
        assert_eq!(truncate_grapheme_safe(ar, 10), ar);

        // Hebrew with niqqud & shin dot (ש + qamats + shin dot = 3 codepoints, 1 cluster)
        let he = "שָׁלוֹם";
        assert_eq!(truncate_grapheme_safe(he, 1), "שָׁ");
        assert_eq!(truncate_grapheme_safe(he, 2), "שָׁל");
        assert_eq!(truncate_grapheme_safe(he, 3), "שָׁלוֹ");
        assert_eq!(truncate_grapheme_safe(he, 4), he);

        // Latin combining acute accent
        let latin = "e\u{0301}cole";
        assert_eq!(truncate_grapheme_safe(latin, 1), "e\u{0301}");
        assert_eq!(truncate_grapheme_safe(latin, 2), "e\u{0301}c");
    }

    #[test]
    fn reorder_visual_items_follows_uax9_levels() {
        let items = vec![
            ("رابط ".to_owned(), 0usize),
            ("GitHub".to_owned(), 1),
            (" ".to_owned(), 2),
            ("Docs".to_owned(), 3),
            (" هنا".to_owned(), 4),
        ];
        let reordered = reorder_visual_items(items, TextDir::Rtl);
        let ids: Vec<(usize, bool)> = reordered.iter().map(|(_, id, rtl)| (*id, *rtl)).collect();
        assert_eq!(
            ids,
            vec![(4, true), (1, false), (2, false), (3, false), (0, true)]
        );
    }

    #[test]
    fn strip_bidi_controls_preserves_zwj_and_zwnj() {
        let s = "\u{2066}A\u{200C}B\u{200D}C\u{2069}\u{200E}\u{200F}";
        assert_eq!(strip_bidi_controls(s), "A\u{200C}B\u{200D}C");
    }

    #[test]
    fn chrome_geometry_helpers_mirror_cleanly() {
        let container = Rect::from_min_max(pos2(10.0, 0.0), pos2(110.0, 40.0));
        let inner = Rect::from_min_max(pos2(15.0, 5.0), pos2(35.0, 25.0));
        assert_eq!(mirror_rect_in(container, inner, false), inner);
        let mirrored = mirror_rect_in(container, inner, true);
        assert_eq!(mirrored, Rect::from_min_max(pos2(85.0, 5.0), pos2(105.0, 25.0)));
        assert_eq!(mirror_rect_in(container, mirrored, true), inner);

        assert_eq!(inline_start_x(container, 8.0, false), 18.0);
        assert_eq!(inline_start_x(container, 8.0, true), 102.0);
        assert_eq!(inline_end_x(container, 8.0, false), 102.0);
        assert_eq!(inline_end_x(container, 8.0, true), 18.0);

        assert_eq!(top_corner_align2(false, true), Align2::RIGHT_TOP);
        assert_eq!(top_corner_align2(true, true), Align2::LEFT_TOP);
        assert_eq!(bottom_corner_align2(false, true), Align2::RIGHT_BOTTOM);
        assert_eq!(bottom_corner_align2(true, true), Align2::LEFT_BOTTOM);
    }
}
