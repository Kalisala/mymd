use std::collections::hash_map::DefaultHasher;
use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::ops::Range;
use std::path::{Path, PathBuf};

use egui::epaint::text::VariationCoords;
use egui::text::{LayoutJob, TextFormat};
use egui::{Align, Color32, CornerRadius, CursorIcon, FontFamily, FontId, Margin, Sense, Stroke, Vec2};

use crate::editor::diff::{
    LineDiffKind, SourceDiffIndex, blend_diff_bg, diff_bg_pattern_shape, paint_diff_bar,
    paint_diff_deletion_ribbon,
};
use crate::i18n::I18n;
use crate::model::{path_to_file_uri, FileType, PreviewAction, ThemeMode, ThemePalette, ZoomState};
use crate::preview::ast::{
    Alignment, Block, CalloutKind, FootnoteDef, HtmlImage, Inline, ListItem,
    collect_blocks_plain_text, lookup_footnote,
};
use crate::preview::math::{
    is_math_lang, measure_inline_math_width, render_display_math_block, render_inline_math,
};
use crate::preview::mermaid::{MermaidRenderCache, is_mermaid_lang, render_mermaid_block};
use crate::preview::syntax::SyntaxHighlighter;
use crate::preview::PreviewContextTarget;

#[inline]
fn scaled_font(zoom: ZoomState, base: f32) -> f32 {
    zoom.scaled(base).round().max(8.0)
}

fn hash_value<T: Hash>(val: &T) -> u64 {
    let mut hasher = DefaultHasher::new();
    val.hash(&mut hasher);
    hasher.finish()
}

fn align_tag(align: Align) -> u8 {
    match align {
        Align::Min => 0,
        Align::Center => 1,
        Align::Max => 2,
    }
}

fn has_interactive_inlines(inlines: &[Inline]) -> bool {
    inlines.iter().any(|inline| match inline {
        Inline::Link { .. }
        | Inline::Image { .. }
        | Inline::HtmlImage(_)
        | Inline::InlineMath(_)
        | Inline::DisplayMath(_)
        | Inline::FootnoteRef(_) => true,
        Inline::Strong(children) | Inline::Emphasis(children) | Inline::Strikethrough(children) => {
            has_interactive_inlines(children)
        }
        Inline::Text(_)
        | Inline::Code(_)
        | Inline::SoftBreak
        | Inline::HardBreak
        | Inline::HtmlInline(_) => false,
    })
}

/// Result of resolving a clicked Markdown link target.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResolvedLink {
    /// Open this normalized URL or `file://` URI in the system browser.
    ExternalUrl(String),
    /// Open this existing local Markdown document directly in MyMD.
    OpenLocalFile(PathBuf),
    /// Target is empty, uses a blocked scheme, or is an unresolvable/missing relative path.
    Invalid,
}

fn extract_url_scheme(s: &str) -> Option<&str> {
    let colon = s.find(':')?;
    // Single-letter prefixes (e.g. `C:\...`) are Windows drive letters, not URL schemes.
    if colon < 2 {
        return None;
    }
    let scheme = &s[..colon];
    let mut bytes = scheme.bytes();
    if !bytes.next()?.is_ascii_alphabetic() {
        return None;
    }
    if bytes.all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'.')) {
        Some(scheme)
    } else {
        None
    }
}

fn percent_decode_path(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(hi), Some(lo)) = (hex_nibble(bytes[i + 1]), hex_nibble(bytes[i + 2]))
        {
            out.push((hi << 4) | lo);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8(out).unwrap_or_else(|_| raw.to_owned())
}

fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn looks_like_www_url(s: &str) -> bool {
    if !s
        .as_bytes()
        .get(..4)
        .is_some_and(|b| b.eq_ignore_ascii_case(b"www."))
    {
        return false;
    }
    let host = s[4..].split(['/', '?', '#']).next().unwrap_or("");
    let Some(dot) = host.find('.') else {
        return false;
    };
    dot > 0 && dot + 1 < host.len() && !host.ends_with('.')
}

/// Resolve and validate a Markdown link target before opening it.
///
/// Prevents raw relative placeholders (such as `"url"`) from falling through to
/// the OS URL opener, which resolves relative paths against `std::env::current_dir()`
/// (often `C:\WINDOWS\system32` when launched from Windows Explorer).
pub fn resolve_link_target(raw_url: &str, base_dir: Option<&Path>) -> ResolvedLink {
    let trimmed = raw_url.trim();
    if trimmed.is_empty() {
        return ResolvedLink::Invalid;
    }

    if let Some(scheme) = extract_url_scheme(trimmed) {
        let lower = scheme.to_ascii_lowercase();
        match lower.as_str() {
            "http" | "https" | "ftp" | "ftps" => {
                let after = &trimmed[scheme.len() + 1..];
                let Some(rest) = after.strip_prefix("//") else {
                    return ResolvedLink::Invalid;
                };
                let host = rest.split(['/', '?', '#']).next().unwrap_or("");
                if host.is_empty() {
                    return ResolvedLink::Invalid;
                }
                return ResolvedLink::ExternalUrl(trimmed.to_owned());
            }
            "mailto" | "tel" | "file" => {
                if trimmed.len() <= scheme.len() + 1 {
                    return ResolvedLink::Invalid;
                }
                return ResolvedLink::ExternalUrl(trimmed.to_owned());
            }
            _ => return ResolvedLink::Invalid,
        }
    }

    if let Some(rest) = trimmed.strip_prefix("//") {
        let host = rest.split(['/', '?', '#']).next().unwrap_or("");
        if !host.is_empty() {
            return ResolvedLink::ExternalUrl(format!("https:{trimmed}"));
        }
        return ResolvedLink::Invalid;
    }

    if looks_like_www_url(trimmed) {
        return ResolvedLink::ExternalUrl(format!("https://{trimmed}"));
    }

    // Separate path portion from optional query/fragment for filesystem lookup.
    let split_idx = trimmed.find(['?', '#']).unwrap_or(trimmed.len());
    let path_part = &trimmed[..split_idx];
    let suffix = &trimmed[split_idx..];
    if path_part.is_empty() {
        return ResolvedLink::Invalid;
    }

    let decoded_path = percent_decode_path(path_part);
    let candidate = Path::new(&decoded_path);
    let resolved_path = if candidate.is_absolute() {
        candidate.to_path_buf()
    } else if let Some(dir) = base_dir {
        dir.join(candidate)
    } else {
        return ResolvedLink::Invalid;
    };

    if !resolved_path.is_file() {
        return ResolvedLink::Invalid;
    }

    if FileType::from_path(Some(&resolved_path)) == FileType::Markdown {
        ResolvedLink::OpenLocalFile(resolved_path)
    } else {
        let mut uri = path_to_file_uri(&resolved_path);
        uri.push_str(suffix);
        ResolvedLink::ExternalUrl(uri)
    }
}

/// Resolve a Markdown image URL against an optional document base directory.
pub fn resolve_image_uri(url: &str, base_dir: Option<&Path>) -> String {
    let trimmed = url.trim();
    let unquoted = trimmed
        .strip_prefix('<')
        .and_then(|s| s.strip_suffix('>'))
        .or_else(|| trimmed.strip_prefix('"').and_then(|s| s.strip_suffix('"')))
        .or_else(|| trimmed.strip_prefix('\'').and_then(|s| s.strip_suffix('\'')))
        .map(str::trim)
        .unwrap_or(trimmed);

    let lower = unquoted.to_ascii_lowercase();
    if lower.starts_with("http://")
        || lower.starts_with("https://")
        || lower.starts_with("file://")
        || lower.starts_with("data:")
    {
        return unquoted.to_owned();
    }

    let raw_path = Path::new(unquoted);
    let candidate = if raw_path.is_absolute() {
        raw_path.to_path_buf()
    } else if let Some(dir) = base_dir {
        dir.join(raw_path)
    } else {
        raw_path.to_path_buf()
    };

    if !candidate.exists() && unquoted.contains('%') {
        let decoded = percent_decode_path(unquoted);
        let decoded_path = Path::new(&decoded);
        let decoded_candidate = if decoded_path.is_absolute() {
            decoded_path.to_path_buf()
        } else if let Some(dir) = base_dir {
            dir.join(decoded_path)
        } else {
            decoded_path.to_path_buf()
        };
        if decoded_candidate.exists() {
            return path_to_file_uri(&decoded_candidate);
        }
    }

    path_to_file_uri(&candidate)
}

pub(crate) struct RenderContext<'a> {
    pub base_dir: Option<&'a Path>,
    pub palette: &'a ThemePalette,
    pub i18n: &'a I18n,
    pub zoom: ZoomState,
    pub preview_font_family: &'a FontFamily,
    pub preview_bold_font_family: &'a FontFamily,
    pub inline_code_scale: f32,
    pub syntax: &'a mut SyntaxHighlighter,
    pub mermaid: &'a mut MermaidRenderCache,
    pub heading_offsets: &'a mut HashMap<String, f32>,
    pub heading_byte_offsets: &'a HashMap<String, usize>,
    pub footnote_defs: &'a HashMap<String, FootnoteDef>,
    pub footnote_ref_blocks: &'a HashMap<String, (usize, usize)>,
    pub last_clicked_footnote_ref: &'a mut HashMap<String, (usize, usize)>,
    pub footnote_offsets: &'a mut HashMap<String, f32>,
    pub block_ranges: &'a [Range<usize>],
    pub origin_top: f32,
    pub actions: &'a mut Vec<PreviewAction>,
    pub block_heights: &'a mut Vec<Option<f32>>,
    pub block_y_offsets: &'a mut Vec<Option<f32>>,
    pub block_jobs: &'a mut HashMap<u64, LayoutJob>,
    pub table_base_metrics: &'a mut HashMap<usize, (Vec<f32>, Vec<f32>)>,
    pub highlighted_block: Option<usize>,
    pub force_measure_through: Option<usize>,
    pub active_block_idx: Option<usize>,
    pub active_block_byte_offset: Option<usize>,
    pub hovered_target: &'a mut PreviewContextTarget,
    pub diff: Option<&'a SourceDiffIndex>,
    /// Whether `http(s)` images are fetched; when off they show as a placeholder.
    pub load_remote_images: bool,
}

fn paint_preview_deletion_line(
    painter: &egui::Painter,
    left_x: f32,
    right_x: f32,
    y: f32,
    tri_x: f32,
    palette: &ThemePalette,
) {
    paint_diff_deletion_ribbon(painter, left_x, right_x, y, Some(tri_x), palette);
}

pub(crate) fn render_blocks(ui: &mut egui::Ui, blocks: &[Block], ctx: &mut RenderContext<'_>) {
    let avail_w = ui.available_width().max(1.0);
    let left_x = ui.cursor().left();
    ui.set_min_width(avail_w);
    let clip = ui.clip_rect();
    let cull_top = clip.top() - 250.0;
    let cull_bottom = clip.bottom() + 250.0;
    let inter_block_space = ctx.zoom.scaled(11.0).round();
    let pointer_pos = ui.input(|i| i.pointer.hover_pos().or_else(|| i.pointer.interact_pos()));

    let mut nearest_block_offset: Option<usize> = None;
    let mut prev_block_end_line: Option<usize> = None;

    for (block_idx, block) in blocks.iter().enumerate() {
        let gap_top = ui.cursor().top();
        if block_idx > 0 {
            ui.add_space(inter_block_space);
        }

        let block_top = ui.cursor().top();
        if let Some(y_slot) = ctx.block_y_offsets.get_mut(block_idx) {
            *y_slot = Some((block_top - ctx.origin_top).max(0.0));
        }
        let block_range = ctx.block_ranges.get(block_idx).cloned();
        let block_byte_offset = block_range.as_ref().map(|r| r.start);
        if let (Some(pos), Some(off)) = (pointer_pos, block_byte_offset)
            && block_top <= pos.y
        {
            nearest_block_offset = Some(off);
        }

        // Paint red deletion hairline between previous block and this block (or at top of doc).
        if let (Some(diff), Some(range)) = (ctx.diff, block_range.as_ref()) {
            let (cur_start_line, cur_end_line) = diff.line_span_for_bytes(range.start, range.end);
            let check_start = prev_block_end_line.map_or(0, |prev_end| prev_end + 1);
            if diff.has_deletion_in_line_range(check_start, cur_start_line)
                && block_top >= cull_top
                && block_top <= cull_bottom
            {
                let del_y = if block_idx > 0 {
                    (gap_top + block_top) * 0.5
                } else {
                    (block_top - 3.0).max(ctx.origin_top)
                };
                paint_preview_deletion_line(
                    ui.painter(),
                    left_x,
                    left_x + avail_w,
                    del_y,
                    left_x - 10.5,
                    ctx.palette,
                );
            }
            prev_block_end_line = Some(cur_end_line);
        }

        if let Block::Heading { level, slug, .. } = block {
            let extra_pad = if block_top > ctx.origin_top + 1.0 {
                ctx.zoom.scaled(match level {
                    1 => 22.0,
                    2 => 18.0,
                    _ => 12.0,
                })
            } else {
                0.0
            };
            ctx.heading_offsets
                .entry(slug.clone())
                .or_insert((block_top + extra_pad - ctx.origin_top).max(0.0));
        }

        if let Block::FootnoteDefinition { label, .. } = block {
            ctx.footnote_offsets
                .entry(label.clone())
                .or_insert((block_top - ctx.origin_top).max(0.0));
        }

        let must_measure = ctx
            .force_measure_through
            .is_some_and(|target_idx| block_idx <= target_idx);
        if !must_measure
            && let Some(Some(cached_h)) = ctx.block_heights.get(block_idx).copied()
        {
            if block_top + cached_h < cull_top || block_top > cull_bottom {
                ui.add_space(cached_h);
                continue;
            }
        }

        // Lists and Tables highlight at per-item / per-row granularity; all other blocks highlight
        // at the block level with a background tint reserved BEHIND the rendered block.
        let use_block_diff_highlight = !matches!(block, Block::List { .. } | Block::Table { .. });
        let diff_bg_idx = if use_block_diff_highlight && ctx.diff.is_some() {
            Some(ui.painter().add(egui::Shape::Noop))
        } else {
            None
        };

        ctx.active_block_idx = Some(block_idx);
        ctx.active_block_byte_offset = block_byte_offset;
        render_block(ui, block, block_idx, ctx, 0);
        let block_bottom = ui.cursor().top();
        let measured_h = (block_bottom - block_top).max(0.0);
        if let Some(slot) = ctx.block_heights.get_mut(block_idx) {
            *slot = Some(measured_h);
        }

        let block_rect = egui::Rect::from_min_max(
            egui::pos2(left_x, block_top),
            egui::pos2(left_x + avail_w, block_bottom.max(block_top + 1.0)),
        );

        if use_block_diff_highlight
            && let (Some(diff), Some(range)) = (ctx.diff, block_range.as_ref())
        {
            let status = diff.status_for_byte_range(range.start, range.end);
            let anchor = egui::pos2(left_x, ctx.origin_top);
            if status.kind != LineDiffKind::Unchanged
                && let Some(bg_idx) = diff_bg_idx
            {
                let bg_rect = block_rect.expand2(Vec2::new(4.0, 2.0));
                if let Some(shape) =
                    diff_bg_pattern_shape(ui.ctx(), bg_rect, anchor, status.kind, ctx.palette)
                {
                    ui.painter().set(bg_idx, shape);
                }
            }
            if status.kind != LineDiffKind::Unchanged {
                let bar_left = if ctx.highlighted_block == Some(block_idx) {
                    left_x - 16.0
                } else {
                    left_x - 11.0
                };
                let bar = egui::Rect::from_min_max(
                    egui::pos2(bar_left, block_top),
                    egui::pos2(bar_left + 5.0, block_bottom.max(block_top + 4.0)),
                );
                paint_diff_bar(ui.painter(), bar, anchor, status.kind, ctx.palette);
            }
            if status.has_deleted {
                let del_y = block_bottom.max(block_top + 4.0);
                paint_preview_deletion_line(
                    ui.painter(),
                    left_x,
                    left_x + avail_w,
                    del_y,
                    left_x - 11.5,
                    ctx.palette,
                );
            }
        }

        if ctx.highlighted_block == Some(block_idx) {
            let bar = egui::Rect::from_min_max(
                egui::pos2(left_x - 10.0, block_top),
                egui::pos2(left_x - 6.0, block_bottom.max(block_top + 4.0)),
            );
            ui.painter().rect_filled(
                bar,
                CornerRadius::same(2),
                ctx.palette.ui.accent.to_color32(),
            );
        }

        if let Some(pos) = pointer_pos
            && block_rect.contains(pos)
            && matches!(*ctx.hovered_target, PreviewContextTarget::General)
            && let Some(off) = block_byte_offset
        {
            *ctx.hovered_target = PreviewContextTarget::Block { byte_offset: off };
        }
    }

    // Paint trailing red deletion line if lines were deleted after the final block (or entire doc deleted).
    if let Some(diff) = ctx.diff {
        let after_line = prev_block_end_line.map_or(0, |end| end + 1);
        if diff.has_deletion_at_or_after(after_line) {
            let del_y = ui.cursor().top() + 3.0;
            if del_y >= cull_top && del_y <= cull_bottom {
                paint_preview_deletion_line(
                    ui.painter(),
                    left_x,
                    left_x + avail_w,
                    del_y,
                    left_x - 10.5,
                    ctx.palette,
                );
            }
        }
    }

    if matches!(*ctx.hovered_target, PreviewContextTarget::General)
        && let Some(off) = nearest_block_offset.or_else(|| ctx.block_ranges.first().map(|r| r.start))
    {
        *ctx.hovered_target = PreviewContextTarget::Block { byte_offset: off };
    }
    ctx.active_block_idx = None;
    ctx.active_block_byte_offset = None;
}

fn render_block(
    ui: &mut egui::Ui,
    block: &Block,
    block_idx: usize,
    ctx: &mut RenderContext<'_>,
    depth: usize,
) {
    match block {
        Block::Heading {
            level,
            slug,
            inlines,
        } => {
            if ui.cursor().top() > ctx.origin_top + 1.0 {
                let top_pad = match level {
                    1 => 22.0,
                    2 => 18.0,
                    _ => 12.0,
                };
                ui.add_space(ctx.zoom.scaled(top_pad));
            }

            let offset = (ui.cursor().top() - ctx.origin_top).max(0.0);
            ctx.heading_offsets.insert(slug.clone(), offset);

            let base_size = match level {
                1 => 28.0,
                2 => 22.0,
                3 => 18.0,
                4 => 16.0,
                _ => 15.0,
            };
            let style = InlineStyle {
                font_size: scaled_font(ctx.zoom, base_size),
                color: ctx.palette.preview.heading.to_color32(),
                bold: true,
                ..InlineStyle::default()
            };
            let cache_key = (depth == 0).then(|| hash_value(&(0x4845_u64, block_idx)));
            render_inlines(ui, inlines, style, cache_key, ctx);

            if *level <= 2 {
                ui.add_space(ctx.zoom.scaled(3.0));
                draw_horizontal_rule(
                    ui,
                    ctx.palette.preview.hr.to_color32(),
                    ctx.zoom.scaled(1.0).max(1.0),
                );
            }
        }
        Block::Paragraph(inlines) => {
            // If a paragraph is solely a standalone image or display math block, render it directly cleanly.
            match inlines.as_slice() {
                [Inline::Image { url, alt, title }] => {
                    render_image(ui, &ImageRun::markdown(url, alt, title), None, ctx);
                    return;
                }
                [Inline::HtmlImage(img)] => {
                    render_image(ui, &ImageRun::html(img), None, ctx);
                    return;
                }
                _ => {}
            }
            if let [Inline::DisplayMath(latex)] = inlines.as_slice() {
                render_display_math(ui, block_idx, latex, ctx);
                return;
            }
            let style = base_body_style(ctx);
            let cache_key = (depth == 0).then(|| hash_value(&(0x5041_u64, block_idx)));
            render_inlines(ui, inlines, style, cache_key, ctx);
        }
        Block::List { start, items } => {
            render_list(ui, *start, items, block_idx, ctx, depth);
        }
        Block::BlockQuote(inner) => {
            render_blockquote(
                ui,
                inner,
                block_idx,
                ctx.palette.preview.blockquote_border.to_color32(),
                ctx.palette.preview.blockquote_bg.to_color32(),
                None,
                ctx,
                depth,
            );
        }
        Block::Callout { kind, blocks } => {
            let accent = callout_color(*kind, ctx.palette);
            let bg = blend_color(
                ctx.palette.preview.bg.to_color32(),
                accent,
                if ctx.palette.mode == ThemeMode::Dark { 0.12 } else { 0.09 },
            );
            render_blockquote(ui, blocks, block_idx, accent, bg, Some(*kind), ctx, depth);
        }
        Block::CodeBlock { lang, code } => {
            if is_mermaid_lang(lang.as_deref()) {
                render_mermaid_block(ui, block_idx, code, ctx);
            } else if is_math_lang(lang.as_deref()) {
                render_display_math(ui, block_idx, code, ctx);
            } else {
                render_code_block(ui, block_idx, lang.as_deref(), code, ctx);
            }
        }
        Block::Table {
            alignments,
            headers,
            rows,
            header_byte_range,
            row_byte_ranges,
        } => {
            render_table(
                ui,
                block_idx,
                alignments,
                headers,
                rows,
                header_byte_range.as_ref(),
                row_byte_ranges,
                ctx,
            );
        }
        Block::HorizontalRule => {
            ui.add_space(ctx.zoom.scaled(6.0));
            draw_horizontal_rule(
                ui,
                ctx.palette.preview.hr.to_color32(),
                ctx.zoom.scaled(1.5).max(1.0),
            );
            ui.add_space(ctx.zoom.scaled(6.0));
        }
        Block::FootnoteDefinition { label, blocks } => {
            let offset = (ui.cursor().top() - ctx.origin_top).max(0.0);
            ctx.footnote_offsets.insert(label.clone(), offset);

            let ref_target = lookup_footnote(ctx.last_clicked_footnote_ref, label)
                .or_else(|| lookup_footnote(ctx.footnote_ref_blocks, label))
                .copied();
            let link_color = ctx.palette.preview.link.to_color32();
            let muted = ctx.palette.ui.text_muted.to_color32();
            let label_size = scaled_font(ctx.zoom, 13.5);

            ui.horizontal_top(|ui| {
                if let Some((ref_block_idx, ref_byte_offset)) = ref_target {
                    let lbl_resp = ui.add(
                        egui::Label::new(
                            egui::RichText::new(format!("[{label}]:"))
                                .size(label_size)
                                .color(link_color)
                                .strong(),
                        )
                        .sense(Sense::click()),
                    );
                    if lbl_resp.hovered() {
                        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                        ui.painter().hline(
                            lbl_resp.rect.left()..=lbl_resp.rect.right(),
                            lbl_resp.rect.bottom() - 1.0,
                            Stroke::new(1.0, link_color),
                        );
                    }
                    let lbl_resp = lbl_resp.on_hover_text(ctx.i18n.t("preview.back_to_reference"));
                    if lbl_resp.clicked() {
                        ctx.actions.push(PreviewAction::JumpToBlock {
                            block_idx: ref_block_idx,
                            byte_offset: ref_byte_offset,
                        });
                    }
                } else {
                    ui.label(
                        egui::RichText::new(format!("[{label}]:"))
                            .size(label_size)
                            .color(muted)
                            .strong(),
                    );
                }
                ui.vertical(|ui| {
                    for (i, inner) in blocks.iter().enumerate() {
                        if i > 0 {
                            ui.add_space(ctx.zoom.scaled(4.0));
                        }
                        let sub_id = hash_value(&(block_idx, depth, i)) as usize;
                        render_block(ui, inner, sub_id, ctx, depth + 1);
                    }
                });
            });
        }
        Block::Aligned { align, blocks } => {
            let cross = match align {
                Alignment::Center => Align::Center,
                Alignment::Right => Align::Max,
                Alignment::None | Alignment::Left => Align::Min,
            };
            ui.with_layout(egui::Layout::top_down(cross), |ui| {
                for (i, inner) in blocks.iter().enumerate() {
                    if i > 0 {
                        ui.add_space(ctx.zoom.scaled(8.0).round());
                    }
                    let sub_id = hash_value(&(0x414c_u64, block_idx, depth, i)) as usize;
                    render_block(ui, inner, sub_id, ctx, depth + 1);
                }
            });
        }
        Block::HtmlBlock(html) => {
            let trimmed = html.trim();
            if !trimmed.is_empty() {
                egui::Frame::NONE
                    .fill(ctx.palette.preview.code_block_bg.to_color32())
                    .stroke(Stroke::new(
                        1.0,
                        ctx.palette.preview.code_block_border.to_color32(),
                    ))
                    .corner_radius(CornerRadius::same(ctx.zoom.scaled(4.0) as u8))
                    .inner_margin(Margin::same(ctx.zoom.scaled(8.0) as i8))
                    .show(ui, |ui| {
                        ui.label(
                            egui::RichText::new(trimmed)
                                .font(FontId::monospace(scaled_font(ctx.zoom, 14.0)))
                                .color(ctx.palette.ui.text_muted.to_color32()),
                        );
                    });
            }
        }
    }
}

fn base_body_style(ctx: &RenderContext<'_>) -> InlineStyle {
    InlineStyle {
        font_size: scaled_font(ctx.zoom, 15.0),
        color: ctx.palette.preview.text.to_color32(),
        ..InlineStyle::default()
    }
}

fn list_item_own_byte_range(item: &ListItem) -> Range<usize> {
    let mut end = item.byte_range.end;
    for block in &item.blocks {
        if let Block::List { items, .. } = block
            && let Some(first) = items.first()
            && first.byte_range.start > item.byte_range.start
        {
            end = end.min(first.byte_range.start);
        }
    }
    item.byte_range.start..end
}

fn render_list(
    ui: &mut egui::Ui,
    start: Option<u64>,
    items: &[ListItem],
    block_idx: usize,
    ctx: &mut RenderContext<'_>,
    depth: usize,
) {
    let indent = ctx.zoom.scaled(18.0);
    let body_size = scaled_font(ctx.zoom, 15.0);
    let marker_color = ctx.palette.ui.text_muted.to_color32();
    let list_left = ui.cursor().left();
    let list_w = ui.available_width().max(1.0);

    ui.vertical(|ui| {
        let mut prev_item_end_line: Option<usize> = None;

        for (idx, item) in items.iter().enumerate() {
            let gap_top = ui.cursor().top();
            if idx > 0 {
                ui.add_space(ctx.zoom.scaled(4.0));
            }
            let item_top = ui.cursor().top();

            if let Some(diff) = ctx.diff {
                let (item_start_line, item_end_line) =
                    diff.line_span_for_bytes(item.byte_range.start, item.byte_range.end);
                if let Some(prev_end) = prev_item_end_line
                    && diff.has_deletion_in_line_range(prev_end + 1, item_start_line)
                {
                    let del_y = (gap_top + item_top) * 0.5;
                    let pad_x = indent * (depth.min(1) as f32 + 0.35);
                    paint_preview_deletion_line(
                        ui.painter(),
                        list_left + pad_x,
                        list_left + list_w,
                        del_y,
                        list_left + pad_x - 8.0,
                        ctx.palette,
                    );
                }
                prev_item_end_line = Some(item_end_line);
            }

            let own_range = list_item_own_byte_range(item);
            let item_status = ctx
                .diff
                .map(|d| d.status_for_byte_range(own_range.start, own_range.end));
            let diff_bg_idx = if item_status.is_some_and(|s| s.kind != LineDiffKind::Unchanged) {
                Some(ui.painter().add(egui::Shape::Noop))
            } else {
                None
            };

            let mut own_content_bottom = item_top;
            let pad_x = indent * (depth.min(1) as f32 + 0.35);
            ui.horizontal_top(|ui| {
                ui.add_space(pad_x);
                if let Some(checked) = item.checked {
                    let mut value = checked;
                    let response = ui.add(egui::Checkbox::without_text(&mut value));
                    if response.changed()
                        && let Some(byte_offset) = item.task_byte_offset
                    {
                        ctx.actions.push(PreviewAction::ToggleTask { byte_offset });
                    }
                } else {
                    let marker = match start {
                        Some(n) => format!("{}.", n + idx as u64),
                        None => match depth % 3 {
                            0 => "•".to_owned(),
                            1 => "◦".to_owned(),
                            _ => "▪".to_owned(),
                        },
                    };
                    ui.label(
                        egui::RichText::new(marker)
                            .size(body_size)
                            .color(marker_color),
                    );
                }

                ui.vertical(|ui| {
                    for (b_idx, block) in item.blocks.iter().enumerate() {
                        if b_idx > 0 {
                            ui.add_space(ctx.zoom.scaled(4.0));
                        }
                        let is_nested_list = matches!(block, Block::List { .. });
                        let sub_id = hash_value(&(block_idx, depth, idx, b_idx)) as usize;
                        render_block(ui, block, sub_id, ctx, depth + 1);
                        if !is_nested_list {
                            own_content_bottom = own_content_bottom.max(ui.cursor().top());
                        }
                    }
                });
            });

            let item_bottom = if own_content_bottom > item_top {
                own_content_bottom
            } else {
                ui.cursor().top()
            };

            if let Some(status) = item_status {
                let anchor = egui::pos2(list_left, ctx.origin_top);
                if status.kind != LineDiffKind::Unchanged {
                    if let Some(bg_idx) = diff_bg_idx {
                        let bg_rect = egui::Rect::from_min_max(
                            egui::pos2(list_left + pad_x - 4.0, item_top - 1.0),
                            egui::pos2(list_left + list_w, item_bottom + 1.0),
                        );
                        if let Some(shape) =
                            diff_bg_pattern_shape(ui.ctx(), bg_rect, anchor, status.kind, ctx.palette)
                        {
                            ui.painter().set(bg_idx, shape);
                        }
                    }
                    let bar = egui::Rect::from_min_max(
                        egui::pos2(list_left + pad_x - 9.5, item_top),
                        egui::pos2(list_left + pad_x - 5.0, item_bottom.max(item_top + 4.0)),
                    );
                    paint_diff_bar(ui.painter(), bar, anchor, status.kind, ctx.palette);
                }
                if status.has_deleted {
                    paint_preview_deletion_line(
                        ui.painter(),
                        list_left + pad_x,
                        list_left + list_w,
                        item_bottom.max(item_top + 4.0),
                        list_left + pad_x - 9.5,
                        ctx.palette,
                    );
                }
            }
        }
    });
}

#[allow(clippy::too_many_arguments)]
fn render_blockquote(
    ui: &mut egui::Ui,
    blocks: &[Block],
    block_idx: usize,
    accent_color: Color32,
    bg_color: Color32,
    callout: Option<CalloutKind>,
    ctx: &mut RenderContext<'_>,
    depth: usize,
) {
    let radius = ctx.zoom.scaled(4.0).round() as u8;
    let pad_h = ctx.zoom.scaled(14.0).round() as i8;
    let pad_v = ctx.zoom.scaled(10.0).round() as i8;
    let bar_width = ctx.zoom.scaled(4.0).max(2.0);

    let frame_resp = egui::Frame::NONE
        .fill(bg_color)
        .corner_radius(CornerRadius::same(radius))
        .inner_margin(Margin {
            left: pad_h + bar_width as i8,
            right: pad_h,
            top: pad_v,
            bottom: pad_v,
        })
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            if let Some(kind) = callout {
                ui.label(
                    egui::RichText::new(kind.localized_label(ctx.i18n))
                        .size(scaled_font(ctx.zoom, 14.0))
                        .color(accent_color)
                        .strong(),
                );
                if !blocks.is_empty() {
                    ui.add_space(ctx.zoom.scaled(4.0));
                }
            }
            for (i, block) in blocks.iter().enumerate() {
                if i > 0 {
                    ui.add_space(ctx.zoom.scaled(6.0));
                }
                let sub_id = hash_value(&(block_idx, depth, i)) as usize;
                render_block(ui, block, sub_id, ctx, depth + 1);
            }
        });

    let rect = frame_resp.response.rect;
    let bar_rect = egui::Rect::from_min_max(
        rect.left_top(),
        egui::pos2(rect.left() + bar_width, rect.bottom()),
    );
    ui.painter()
        .rect_filled(bar_rect, CornerRadius::same(radius), accent_color);
}

fn render_code_block(
    ui: &mut egui::Ui,
    block_idx: usize,
    lang: Option<&str>,
    code: &str,
    ctx: &mut RenderContext<'_>,
) {
    let bg = ctx.palette.preview.code_block_bg.to_color32();
    let border = ctx.palette.preview.code_block_border.to_color32();
    let radius = ctx.zoom.scaled(6.0).round() as u8;
    let pad = ctx.zoom.scaled(10.0).round() as i8;
    let code_font = FontId::monospace(scaled_font(ctx.zoom, 14.0));

    let frame_resp = egui::Frame::NONE
        .fill(bg)
        .stroke(Stroke::new(1.0, border))
        .corner_radius(CornerRadius::same(radius))
        .inner_margin(Margin::same(pad))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());

            ui.horizontal(|ui| {
                let label = lang.unwrap_or("text");
                ui.label(
                    egui::RichText::new(label)
                        .size(scaled_font(ctx.zoom, 12.0))
                        .color(ctx.palette.ui.text_muted.to_color32())
                        .monospace(),
                );
                ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                    let copy_btn = ui.add(
                        egui::Button::new(
                            egui::RichText::new(ctx.i18n.t("preview.copy_button"))
                                .size(scaled_font(ctx.zoom, 12.0))
                                .color(ctx.palette.ui.text_primary.to_color32()),
                        )
                        .fill(ctx.palette.ui.bg_elevated.to_color32())
                        .stroke(Stroke::new(1.0, border)),
                    );
                    if copy_btn.clicked() {
                        ctx.actions.push(PreviewAction::CopyCode(code.to_owned()));
                    }
                });
            });

            ui.add_space(ctx.zoom.scaled(4.0));
            draw_horizontal_rule(ui, border, 1.0);
            ui.add_space(ctx.zoom.scaled(6.0));

            let code_key = hash_value(&(0xC0DE_u64, block_idx, code));
            let galley = if let Some(cached_job) = ctx.block_jobs.get(&code_key) {
                ui.fonts_mut(|f| f.layout_job(cached_job.clone()))
            } else {
                let highlighted =
                    ctx.syntax
                        .highlight_lines_with_palette(code, lang, ctx.palette);

                let mut job = LayoutJob::default();
                job.wrap.max_width = f32::INFINITY;
                for (line_idx, spans) in highlighted.iter().enumerate() {
                    if line_idx > 0 {
                        job.append(
                            "\n",
                            0.0,
                            TextFormat {
                                font_id: code_font.clone(),
                                color: ctx.palette.preview.text.to_color32(),
                                ..Default::default()
                            },
                        );
                    }
                    if spans.is_empty() {
                        job.append(
                            " ",
                            0.0,
                            TextFormat {
                                font_id: code_font.clone(),
                                color: ctx.palette.preview.text.to_color32(),
                                ..Default::default()
                            },
                        );
                    } else {
                        for (color, text) in spans {
                            job.append(
                                text,
                                0.0,
                                TextFormat {
                                    font_id: code_font.clone(),
                                    color: *color,
                                    ..Default::default()
                                },
                            );
                        }
                    }
                }

                ctx.block_jobs.insert(code_key, job.clone());
                ui.fonts_mut(|f| f.layout_job(job))
            };

            egui::ScrollArea::horizontal()
                .id_salt(("mymd_code_scroll", block_idx))
                .show(ui, |ui| {
                    ui.add(egui::Label::new(egui::WidgetText::Galley(galley)).selectable(true));
                });
        });

    if ui.rect_contains_pointer(frame_resp.response.rect) {
        *ctx.hovered_target = PreviewContextTarget::CodeBlock {
            lang: lang.map(str::to_owned),
            code: code.to_owned(),
            block_byte_offset: ctx.active_block_byte_offset,
        };
    }
}

fn render_display_math(
    ui: &mut egui::Ui,
    block_idx: usize,
    latex: &str,
    ctx: &mut RenderContext<'_>,
) {
    let font_size = scaled_font(ctx.zoom, 18.0);
    let resp = render_display_math_block(
        ui,
        block_idx,
        latex,
        font_size,
        ctx.palette,
        ctx.zoom.factor,
    );
    if ui.rect_contains_pointer(resp.rect) {
        *ctx.hovered_target = PreviewContextTarget::CodeBlock {
            lang: Some("math".to_owned()),
            code: latex.to_owned(),
            block_byte_offset: ctx.active_block_byte_offset,
        };
    }
}

/// Returns an interlaced zebra-stripe row background with guaranteed perceptible contrast
/// against `base` (respecting the theme's `stripe` color when it is already clearly distinct,
/// and darkening/lightening custom themes whose `table_stripe_bg` is nearly identical to `bg`).
pub(crate) fn effective_table_stripe_bg(
    base: Color32,
    stripe: Color32,
    mode: ThemeMode,
) -> Color32 {
    let max_delta = base
        .r()
        .abs_diff(stripe.r())
        .max(base.g().abs_diff(stripe.g()))
        .max(base.b().abs_diff(stripe.b()));
    if max_delta >= 9 {
        return stripe;
    }
    match mode {
        ThemeMode::Light => blend_color(base, Color32::BLACK, 0.055),
        ThemeMode::Dark => {
            let luma = (base.r() as u16 + base.g() as u16 + base.b() as u16) / 3;
            if luma > 34 {
                blend_color(base, Color32::BLACK, 0.16)
            } else {
                blend_color(base, Color32::WHITE, 0.07)
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn render_table(
    ui: &mut egui::Ui,
    block_idx: usize,
    alignments: &[Alignment],
    headers: &[Vec<Inline>],
    rows: &[Vec<Vec<Inline>>],
    header_byte_range: Option<&Range<usize>>,
    row_byte_ranges: &[Range<usize>],
    ctx: &mut RenderContext<'_>,
) {
    let border_color = ctx.palette.preview.table_border.to_color32();
    let header_bg = ctx.palette.preview.table_header_bg.to_color32();
    let base_bg = ctx.palette.preview.bg.to_color32();
    let stripe_bg = effective_table_stripe_bg(
        base_bg,
        ctx.palette.preview.table_stripe_bg.to_color32(),
        ctx.palette.mode,
    );

    let cell_pad_x = ctx.zoom.scaled(12.0);
    let cell_pad_y = ctx.zoom.scaled(7.0);
    let min_row_height = ctx.zoom.scaled(28.0);
    let col_count = headers
        .len()
        .max(rows.iter().map(Vec::len).max().unwrap_or(0));

    if col_count == 0 {
        return;
    }

    let avail_w = (ui.available_width() - 2.0).max(120.0);
    let corner_r = ctx.zoom.scaled(4.0).round() as u8;
    let col_widths = compute_table_column_widths(
        ui,
        block_idx,
        col_count,
        headers,
        rows,
        avail_w,
        cell_pad_x,
        ctx,
    );
    let table_w: f32 = col_widths.iter().sum();

    let mut col_x = Vec::with_capacity(col_count);
    let mut acc_x = 0.0_f32;
    for &w in &col_widths {
        col_x.push(acc_x);
        acc_x += w;
    }

    let total_rows = usize::from(!headers.is_empty()) + rows.len();

    egui::ScrollArea::horizontal()
        .id_salt(("mymd_table_scroll", block_idx))
        .auto_shrink([false, true])
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing = Vec2::ZERO;
            let table_left = ui.cursor().left();
            let table_top = ui.cursor().top();
            let mut row_bottoms: Vec<f32> = Vec::with_capacity(total_rows);
            let mut row_diff_bars: Vec<(f32, f32, LineDiffKind)> = Vec::new();
            let mut row_del_ys: Vec<f32> = Vec::new();
            let mut visual_row_idx = 0usize;
            let mut prev_row_end_line: Option<usize> = None;

            if !headers.is_empty() {
                let row_top = ui.cursor().top();
                let hdr_status = ctx.diff.and_then(|d| {
                    header_byte_range.map(|r| {
                        let (_, end_l) = d.line_span_for_bytes(r.start, r.end);
                        prev_row_end_line = Some(end_l);
                        d.status_for_byte_range(r.start, r.end)
                    })
                });
                let eff_header_bg = hdr_status
                    .map(|s| blend_diff_bg(header_bg, s.kind, ctx.palette, 0.22))
                    .unwrap_or(header_bg);
                let bottom = render_table_row(
                    ui,
                    visual_row_idx,
                    table_left,
                    &col_x,
                    &col_widths,
                    alignments,
                    headers,
                    eff_header_bg,
                    cell_pad_x,
                    cell_pad_y,
                    min_row_height,
                    corner_r,
                    true,
                    visual_row_idx + 1 == total_rows,
                    true,
                    ctx,
                );
                if let Some(s) = hdr_status
                    && s.kind != LineDiffKind::Unchanged
                {
                    row_diff_bars.push((row_top, bottom, s.kind));
                }
                row_bottoms.push(bottom);
                visual_row_idx += 1;
            }

            for (row_idx, row) in rows.iter().enumerate() {
                let row_top = ui.cursor().top();
                let base_row_bg = if row_idx % 2 == 1 { stripe_bg } else { base_bg };
                let row_status = ctx.diff.and_then(|d| {
                    row_byte_ranges.get(row_idx).map(|r| {
                        let (start_l, end_l) = d.line_span_for_bytes(r.start, r.end);
                        if let Some(prev_end) = prev_row_end_line
                            && d.has_deletion_in_line_range(prev_end + 1, start_l)
                        {
                            row_del_ys.push(row_top);
                        }
                        prev_row_end_line = Some(end_l);
                        d.status_for_byte_range(r.start, r.end)
                    })
                });
                let eff_row_bg = row_status
                    .map(|s| blend_diff_bg(base_row_bg, s.kind, ctx.palette, 0.20))
                    .unwrap_or(base_row_bg);
                let bottom = render_table_row(
                    ui,
                    visual_row_idx,
                    table_left,
                    &col_x,
                    &col_widths,
                    alignments,
                    row,
                    eff_row_bg,
                    cell_pad_x,
                    cell_pad_y,
                    min_row_height,
                    corner_r,
                    visual_row_idx == 0,
                    visual_row_idx + 1 == total_rows,
                    false,
                    ctx,
                );
                if let Some(s) = row_status
                    && s.kind != LineDiffKind::Unchanged
                {
                    row_diff_bars.push((row_top, bottom, s.kind));
                }
                row_bottoms.push(bottom);
                visual_row_idx += 1;
            }

            let table_bottom = row_bottoms.last().copied().unwrap_or(table_top);
            let table_rect = egui::Rect::from_min_max(
                egui::pos2(table_left, table_top),
                egui::pos2(table_left + table_w, table_bottom),
            );
            let grid_stroke = Stroke::new(1.0, border_color);
            let header_stroke = Stroke::new(1.5, border_color);

            // Internal horizontal row dividers
            for (div_idx, &y) in row_bottoms
                .iter()
                .take(row_bottoms.len().saturating_sub(1))
                .enumerate()
            {
                let stroke = if !headers.is_empty() && div_idx == 0 {
                    header_stroke
                } else {
                    grid_stroke
                };
                ui.painter()
                    .hline(table_rect.left()..=table_rect.right(), y, stroke);
            }

            // Paint per-row duo-tone patterned diff overlays, accent bars & crimson deletion ribbons.
            let table_anchor = egui::pos2(table_left, table_top);
            for (y0, y1, kind) in row_diff_bars {
                let row_overlay = egui::Rect::from_min_max(
                    egui::pos2(table_left, y0),
                    egui::pos2(table_left + table_w, y1),
                );
                if let Some(shape) =
                    diff_bg_pattern_shape(ui.ctx(), row_overlay, table_anchor, kind, ctx.palette)
                {
                    ui.painter().add(shape);
                }
                let bar_rect = egui::Rect::from_min_max(
                    egui::pos2(table_left, y0),
                    egui::pos2(table_left + 4.5, y1),
                );
                paint_diff_bar(ui.painter(), bar_rect, table_anchor, kind, ctx.palette);
            }
            for del_y in row_del_ys {
                paint_diff_deletion_ribbon(
                    ui.painter(),
                    table_rect.left(),
                    table_rect.right(),
                    del_y,
                    None,
                    ctx.palette,
                );
            }

            // Internal vertical column dividers
            for &offset_x in col_x.iter().skip(1) {
                let x = table_left + offset_x;
                ui.painter()
                    .vline(x, table_rect.top()..=table_rect.bottom(), grid_stroke);
            }

            // Outer table border
            ui.painter().rect_stroke(
                table_rect,
                CornerRadius::same(corner_r),
                grid_stroke,
                egui::StrokeKind::Inside,
            );
        });
}

#[allow(clippy::too_many_arguments)]
fn compute_table_column_widths(
    ui: &egui::Ui,
    table_id: usize,
    col_count: usize,
    headers: &[Vec<Inline>],
    rows: &[Vec<Vec<Inline>>],
    avail_w: f32,
    cell_pad_x: f32,
    ctx: &mut RenderContext<'_>,
) -> Vec<f32> {
    let slack = ctx.zoom.scaled(8.0);
    let min_fallback = ctx.zoom.scaled(56.0);
    let max_min_cap = ctx.zoom.scaled(160.0);

    if !ctx.table_base_metrics.contains_key(&table_id) {
        let mut base_lines = vec![0.0_f32; col_count];
        let mut base_words = vec![0.0_f32; col_count];

        let base_header_style = InlineStyle {
            font_size: 15.0,
            color: ctx.palette.preview.heading.to_color32(),
            bold: true,
            ..InlineStyle::default()
        };
        let base_cell_style = InlineStyle {
            font_size: 15.0,
            color: ctx.palette.preview.text.to_color32(),
            ..InlineStyle::default()
        };

        for col in 0..col_count {
            let mut max_line_w = 0.0_f32;
            let mut max_word_w = 0.0_f32;

            if let Some(cell) = headers.get(col) {
                let (line_w, word_w) = measure_inlines_widths(ui, cell, base_header_style, ctx);
                max_line_w = max_line_w.max(line_w);
                max_word_w = max_word_w.max(word_w);
            }

            for row in rows {
                if let Some(cell) = row.get(col) {
                    let (line_w, word_w) = measure_inlines_widths(ui, cell, base_cell_style, ctx);
                    max_line_w = max_line_w.max(line_w);
                    max_word_w = max_word_w.max(word_w);
                }
            }

            base_lines[col] = max_line_w;
            base_words[col] = max_word_w;
        }

        ctx.table_base_metrics
            .insert(table_id, (base_lines, base_words));
    }

    let (base_lines, base_words) = ctx
        .table_base_metrics
        .get(&table_id)
        .expect("table base metrics populated above");

    let mut natural = vec![min_fallback; col_count];
    let mut min_col = vec![min_fallback; col_count];

    for col in 0..col_count {
        let max_line_w = base_lines[col] * ctx.zoom.factor;
        let max_word_w = base_words[col] * ctx.zoom.factor;
        let nat_w = (max_line_w + 2.0 * cell_pad_x + slack).max(min_fallback);
        let floor_w = (max_word_w + 2.0 * cell_pad_x + slack)
            .max(ctx.zoom.scaled(72.0))
            .min(max_min_cap)
            .min(nat_w);
        natural[col] = nat_w;
        min_col[col] = floor_w;
    }

    distribute_column_widths(&natural, &min_col, avail_w)
}

fn distribute_column_widths(natural: &[f32], min_col: &[f32], avail_w: f32) -> Vec<f32> {
    if natural.is_empty() {
        return Vec::new();
    }

    let total_nat: f32 = natural.iter().sum();
    if total_nat <= avail_w {
        let extra = avail_w - total_nat;
        let denom = total_nat.max(1.0);
        natural
            .iter()
            .map(|&w| w + extra * (w / denom))
            .collect()
    } else {
        let excess = total_nat - avail_w;
        let shrinkable: Vec<f32> = natural
            .iter()
            .zip(min_col.iter())
            .map(|(&n, &m)| (n - m).max(0.0))
            .collect();
        let total_shrinkable: f32 = shrinkable.iter().sum();
        if total_shrinkable > 0.0 {
            let ratio = (excess / total_shrinkable).min(1.0);
            natural
                .iter()
                .zip(shrinkable.iter())
                .map(|(&n, &s)| n - s * ratio)
                .collect()
        } else {
            natural.to_vec()
        }
    }
}

fn measure_inlines_widths(
    ui: &egui::Ui,
    inlines: &[Inline],
    base_style: InlineStyle,
    ctx: &RenderContext<'_>,
) -> (f32, f32) {
    if inlines.is_empty() {
        return (0.0, 0.0);
    }

    let mut runs = Vec::new();
    flatten_inlines(inlines, base_style, None, "", &mut runs);

    let mut line_job = LayoutJob::default();
    line_job.wrap.max_width = f32::INFINITY;
    let mut max_word_w = 0.0_f32;
    let mut extra_line_w = 0.0_f32;

    for run in &runs {
        if let Some((latex, is_display)) = &run.math {
            let fs = if *is_display {
                run.style.font_size * 1.15
            } else {
                run.style.font_size
            };
            let mw = measure_inline_math_width(ui, latex, fs, run.style.color, ctx.palette.mode);
            extra_line_w += mw;
            max_word_w = max_word_w.max(mw);
            continue;
        }
        if run.hard_break {
            line_job.append("\n", 0.0, text_format_for_style(run.style, false, ctx));
            continue;
        }
        if run.text.is_empty() {
            continue;
        }
        let mut run_style = run.style;
        let is_link = run.link_url.is_some() || run.footnote_ref.is_some();
        if run.footnote_ref.is_some() {
            run_style.font_size = (run_style.font_size * 0.72).round().max(8.0);
        }
        let fmt = text_format_for_style(run_style, is_link, ctx);
        line_job.append(&run.text, 0.0, fmt.clone());

        for word in run.text.split_whitespace() {
            let mut word_job = LayoutJob::default();
            word_job.wrap.max_width = f32::INFINITY;
            word_job.append(word, 0.0, fmt.clone());
            let w = ui.fonts_mut(|f| f.layout_job(word_job)).size().x;
            max_word_w = max_word_w.max(w);
        }
    }

    let line_w = extra_line_w
        + if line_job.text.is_empty() {
            0.0
        } else {
            ui.fonts_mut(|f| f.layout_job(line_job)).size().x
        };

    (line_w, max_word_w)
}

#[allow(clippy::too_many_arguments)]
fn render_table_row(
    ui: &mut egui::Ui,
    row_idx: usize,
    table_left: f32,
    col_x: &[f32],
    col_widths: &[f32],
    alignments: &[Alignment],
    cells: &[Vec<Inline>],
    row_bg: Color32,
    pad_x: f32,
    pad_y: f32,
    min_row_height: f32,
    corner_r: u8,
    is_first_row: bool,
    is_last_row: bool,
    is_header: bool,
    ctx: &mut RenderContext<'_>,
) -> f32 {
    let row_top = ui.cursor().top();
    let table_w: f32 = col_widths.iter().sum();

    // Reserve background shape slots before rendering cell text so fills sit underneath.
    let bg_shapes: Vec<_> = (0..col_widths.len())
        .map(|_| ui.painter().add(egui::Shape::Noop))
        .collect();

    let mut max_content_bottom = row_top + (min_row_height - 2.0 * pad_y).max(0.0);

    for col in 0..col_widths.len() {
        let cell_left = table_left + col_x[col];
        let cell_w = col_widths[col];
        let inner_w = (cell_w - 2.0 * pad_x).max(16.0);
        let align = alignments.get(col).copied().unwrap_or(Alignment::None);
        let egui_align = match align {
            Alignment::None | Alignment::Left => Align::LEFT,
            Alignment::Center => Align::Center,
            Alignment::Right => Align::RIGHT,
        };

        let inner_max_rect = egui::Rect::from_min_max(
            egui::pos2(cell_left + pad_x, row_top + pad_y),
            egui::pos2(cell_left + pad_x + inner_w, row_top + 10_000.0),
        );

        let mut cell_ui = ui.new_child(
            egui::UiBuilder::new()
                .id_salt(("mymd_table_cell", row_idx, col))
                .max_rect(inner_max_rect)
                .layout(egui::Layout::top_down(egui_align)),
        );
        cell_ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Wrap);
        let col_clip = egui::Rect::from_min_max(
            egui::pos2(cell_left, row_top),
            egui::pos2(cell_left + cell_w, row_top + 10_000.0),
        );
        cell_ui.set_clip_rect(ui.clip_rect().intersect(col_clip));
        cell_ui.set_min_width(inner_w);
        cell_ui.set_max_width(inner_w);

        let cell_inlines = cells.get(col).map(Vec::as_slice).unwrap_or(&[]);
        let mut style = base_body_style(ctx);
        if is_header {
            style.bold = true;
            style.color = ctx.palette.preview.heading.to_color32();
        }
        render_inlines(&mut cell_ui, cell_inlines, style, None, ctx);

        max_content_bottom = max_content_bottom.max(cell_ui.min_rect().bottom());
    }

    let row_bottom = max_content_bottom + pad_y;
    let last_col = col_widths.len().saturating_sub(1);
    for (col, shape_idx) in bg_shapes.into_iter().enumerate() {
        let cell_rect = egui::Rect::from_min_max(
            egui::pos2(table_left + col_x[col], row_top),
            egui::pos2(table_left + col_x[col] + col_widths[col], row_bottom),
        );
        let cell_rounding = CornerRadius {
            nw: if is_first_row && col == 0 { corner_r } else { 0 },
            ne: if is_first_row && col == last_col {
                corner_r
            } else {
                0
            },
            sw: if is_last_row && col == 0 { corner_r } else { 0 },
            se: if is_last_row && col == last_col {
                corner_r
            } else {
                0
            },
        };
        ui.painter().set(
            shape_idx,
            egui::Shape::rect_filled(cell_rect, cell_rounding, row_bg),
        );
    }

    let row_rect = egui::Rect::from_min_max(
        egui::pos2(table_left, row_top),
        egui::pos2(table_left + table_w, row_bottom),
    );
    ui.advance_cursor_after_rect(row_rect);

    row_bottom
}

/// An image to draw: a Markdown image (captioned with its alt text) or an HTML `<img>`
/// (optionally sized, never captioned).
#[derive(Debug, Clone)]
struct ImageRun {
    url: String,
    alt: String,
    title: String,
    width: Option<u32>,
    height: Option<u32>,
    caption: bool,
}

impl ImageRun {
    fn markdown(url: &str, alt: &str, title: &str) -> Self {
        Self {
            url: url.to_owned(),
            alt: alt.to_owned(),
            title: title.to_owned(),
            width: None,
            height: None,
            caption: true,
        }
    }

    fn html(img: &HtmlImage) -> Self {
        Self {
            url: img.url.clone(),
            alt: img.alt.clone(),
            title: img.title.clone(),
            width: img.width,
            height: img.height,
            caption: false,
        }
    }
}

fn render_image(
    ui: &mut egui::Ui,
    image: &ImageRun,
    link_url: Option<&str>,
    ctx: &mut RenderContext<'_>,
) {
    let uri = resolve_image_uri(&image.url, ctx.base_dir);
    if crate::remote_images::is_remote_uri(&uri) && !ctx.load_remote_images {
        render_remote_image_placeholder(ui, image, link_url, ctx);
        return;
    }

    let max_w = ui.available_width().min(ctx.zoom.scaled(760.0)).max(40.0);
    let mut img = egui::Image::new(uri)
        .corner_radius(CornerRadius::same(ctx.zoom.scaled(4.0).round() as u8));
    img = if image.width.is_none() && image.height.is_none() {
        img.fit_to_original_size(ctx.zoom.factor)
    } else {
        // `inf` on an axis lets the other one set the size, keeping the aspect ratio.
        let points = |px: Option<u32>| px.map_or(f32::INFINITY, |px| ctx.zoom.scaled(px as f32));
        img.fit_to_exact_size(Vec2::new(points(image.width), points(image.height)))
    }
    .max_width(max_w);
    if !image.alt.is_empty() {
        img = img.alt_text(&image.alt);
    }
    if link_url.is_some() {
        img = img.sense(Sense::click());
    }
    let resp = ui.add(img);
    finish_image_response(ui, resp, image, link_url, ctx);

    if image.caption && !image.alt.is_empty() {
        ui.label(
            egui::RichText::new(&image.alt)
                .size(scaled_font(ctx.zoom, 12.0))
                .italics()
                .color(ctx.palette.ui.text_muted.to_color32()),
        );
    }
}

/// Hover target, tooltip and link click shared by loaded images and their placeholders.
fn finish_image_response(
    ui: &egui::Ui,
    resp: egui::Response,
    image: &ImageRun,
    link_url: Option<&str>,
    ctx: &mut RenderContext<'_>,
) {
    if ui.rect_contains_pointer(resp.rect) {
        *ctx.hovered_target = PreviewContextTarget::Image {
            url: image.url.clone(),
            alt: image.alt.clone(),
            block_byte_offset: ctx.active_block_byte_offset,
        };
    }
    if link_url.is_some() && resp.hovered() {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    let hover = [image.title.as_str(), image.alt.as_str(), link_url.unwrap_or("")]
        .into_iter()
        .find(|s| !s.is_empty());
    let resp = match hover {
        Some(text) => resp.on_hover_text(text),
        None => resp,
    };
    if let Some(url) = link_url
        && resp.clicked()
    {
        emit_link_action(url, ctx);
    }
}

/// A remote image while remote loading is off: a small framed chip with the alt text.
fn render_remote_image_placeholder(
    ui: &mut egui::Ui,
    image: &ImageRun,
    link_url: Option<&str>,
    ctx: &mut RenderContext<'_>,
) {
    let label = if image.alt.is_empty() {
        ctx.i18n.t("preview.remote_image").to_owned()
    } else {
        image.alt.clone()
    };
    let muted = ctx.palette.ui.text_muted.to_color32();
    let resp = egui::Frame::NONE
        .stroke(Stroke::new(1.0, ctx.palette.preview.code_block_border.to_color32()))
        .corner_radius(CornerRadius::same(ctx.zoom.scaled(3.0).round() as u8))
        .inner_margin(Margin::symmetric(
            ctx.zoom.scaled(5.0).round() as i8,
            ctx.zoom.scaled(1.0).round() as i8,
        ))
        .show(ui, |ui| {
            ui.label(
                egui::RichText::new(label)
                    .size(scaled_font(ctx.zoom, 12.0))
                    .color(muted),
            );
        })
        .response;
    // Clicking any placeholder turns remote images on (the link, if any, opens once loaded).
    let resp = ui.interact(resp.rect, resp.id.with("remote_image"), Sense::click());
    if ui.rect_contains_pointer(resp.rect) {
        *ctx.hovered_target = PreviewContextTarget::Image {
            url: image.url.clone(),
            alt: image.alt.clone(),
            block_byte_offset: ctx.active_block_byte_offset,
        };
    }
    if resp.hovered() {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    let blocked = ctx.i18n.t("preview.remote_image_blocked");
    let tip = match link_url {
        Some(url) => format!("{blocked}\n{url}"),
        None => blocked.to_owned(),
    };
    if resp.on_hover_text(tip).clicked() {
        ctx.actions.push(PreviewAction::EnableRemoteImages);
    }
}

#[derive(Debug, Clone, Copy)]
struct InlineStyle {
    font_size: f32,
    color: Color32,
    bold: bool,
    italic: bool,
    strikethrough: bool,
    code: bool,
}

impl Default for InlineStyle {
    fn default() -> Self {
        Self {
            font_size: 15.0,
            color: Color32::WHITE,
            bold: false,
            italic: false,
            strikethrough: false,
            code: false,
        }
    }
}

#[derive(Debug, Clone)]
struct InlineRun {
    text: String,
    style: InlineStyle,
    link_url: Option<String>,
    link_title: String,
    hard_break: bool,
    image: Option<ImageRun>,
    math: Option<(String, bool)>,
    footnote_ref: Option<String>,
}

fn render_inlines(
    ui: &mut egui::Ui,
    inlines: &[Inline],
    base_style: InlineStyle,
    cache_key: Option<u64>,
    ctx: &mut RenderContext<'_>,
) {
    if inlines.is_empty() {
        return;
    }

    if let Some(base_key) = cache_key {
        if !has_interactive_inlines(inlines) {
            let halign = ui.layout().horizontal_placement();
            let avail_w = ui.available_width().max(1.0);
            let full_key = hash_value(&(base_key, avail_w.round() as u32, align_tag(halign)));
            if let Some(cached_job) = ctx.block_jobs.get(&full_key) {
                let galley = ui.fonts_mut(|f| f.layout_job(cached_job.clone()));
                ui.add(
                    egui::Label::new(egui::WidgetText::Galley(galley))
                        .selectable(true),
                );
                return;
            }
        }
    }

    let mut runs = Vec::new();
    flatten_inlines(inlines, base_style, None, "", &mut runs);

    let has_interactive = runs.iter().any(|r| {
        r.link_url.is_some()
            || r.image.is_some()
            || r.math.is_some()
            || r.footnote_ref.is_some()
    });

    if !has_interactive {
        let halign = ui.layout().horizontal_placement();
        let avail_w = ui.available_width().max(1.0);
        let mut job = LayoutJob {
            halign,
            ..Default::default()
        };
        job.wrap.max_width = avail_w;
        for run in &runs {
            if run.hard_break {
                job.append("\n", 0.0, text_format_for_style(run.style, false, ctx));
            } else if !run.text.is_empty() {
                job.append(&run.text, 0.0, text_format_for_style(run.style, false, ctx));
            }
        }
        if !job.text.is_empty() {
            if let Some(base_key) = cache_key {
                let full_key = hash_value(&(base_key, avail_w.round() as u32, align_tag(halign)));
                ctx.block_jobs.insert(full_key, job.clone());
                let galley = ui.fonts_mut(|f| f.layout_job(job));
                ui.add(egui::Label::new(egui::WidgetText::Galley(galley)).selectable(true));
            } else {
                ui.add(
                    egui::Label::new(job)
                        .halign(halign)
                        .wrap()
                        .selectable(true),
                );
            }
        }
        return;
    }

    // Split into lines on HardBreak so each line wraps cleanly inside `horizontal_wrapped`.
    let mut line_start = 0;
    for idx in 0..=runs.len() {
        let at_break = idx == runs.len() || runs[idx].hard_break;
        if !at_break {
            continue;
        }
        let line_runs = &runs[line_start..idx];
        render_inline_line_wrapped(ui, line_runs, ctx);
        line_start = idx + 1;
    }
}

fn render_inline_line_wrapped(
    ui: &mut egui::Ui,
    runs: &[InlineRun],
    ctx: &mut RenderContext<'_>,
) {
    if runs.is_empty() {
        ui.add_space(ctx.zoom.scaled(8.0));
        return;
    }

    // `horizontal_wrapped` always starts rows at the left edge. Inside centered or right-aligned
    // HTML, indent the row by the slack measured on the previous frame. A row that wraps fills
    // the width, so it gets no indent.
    let halign = ui.layout().horizontal_placement();
    let measure_id = (halign != Align::Min)
        .then(|| ui.scope_id().with(("mymd_aligned_line", line_fingerprint(runs))));
    let avail_w = ui.available_width();
    let lead = measure_id
        .and_then(|id| ui.ctx().data(|d| d.get_temp::<f32>(id)))
        .map_or(0.0, |content_w| {
            let slack = (avail_w - content_w).max(0.0);
            if halign == Align::Center {
                (slack * 0.5).floor()
            } else {
                slack.floor()
            }
        });

    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = Vec2::new(0.0, ctx.zoom.scaled(3.0));
        if lead > 0.0 {
            ui.add_space(lead);
        }
        render_inline_runs(ui, runs, ctx);
        if let Some(id) = measure_id {
            let content_w = ui.min_rect().width() - lead;
            let prev = ui.ctx().data(|d| d.get_temp::<f32>(id));
            if prev.is_none_or(|p| (p - content_w).abs() > 0.5) {
                ui.ctx().data_mut(|d| d.insert_temp(id, content_w));
                ui.ctx().request_repaint();
            }
        }
    });
}

fn line_fingerprint(runs: &[InlineRun]) -> u64 {
    let mut hasher = DefaultHasher::new();
    for run in runs {
        run.text.hash(&mut hasher);
        if let Some(image) = &run.image {
            image.url.hash(&mut hasher);
        }
    }
    hasher.finish()
}

fn render_inline_runs(ui: &mut egui::Ui, runs: &[InlineRun], ctx: &mut RenderContext<'_>) {
    {
        for run in runs {
            if let Some(image) = &run.image {
                render_image(ui, image, run.link_url.as_deref(), ctx);
                continue;
            }
            if let Some((latex, is_display)) = &run.math {
                let fs = if *is_display {
                    run.style.font_size * 1.15
                } else {
                    run.style.font_size
                };
                render_inline_math(ui, latex, fs, run.style.color, ctx.palette);
                continue;
            }
            if let Some(label) = &run.footnote_ref {
                render_footnote_ref(ui, label, run.style, ctx);
                continue;
            }
            if run.text.is_empty() {
                continue;
            }
            for token in split_preserving_trailing_space(&run.text) {
                let mut job = LayoutJob::default();
                let is_link = run.link_url.is_some();
                job.append(token, 0.0, text_format_for_style(run.style, is_link, ctx));

                if let Some(url) = &run.link_url {
                    let resp = ui.add(egui::Label::new(job).sense(Sense::click()));
                    let hovered = resp.hovered();
                    if hovered {
                        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                        *ctx.hovered_target = PreviewContextTarget::Link {
                            url: url.clone(),
                            block_byte_offset: ctx.active_block_byte_offset,
                        };
                    }
                    let resp = if !run.link_title.is_empty() {
                        resp.on_hover_text(&run.link_title)
                    } else {
                        resp.on_hover_text(url)
                    };
                    if resp.clicked() {
                        emit_link_action(url, ctx);
                    }
                } else {
                    ui.add(egui::Label::new(job).selectable(true));
                }
            }
        }
    }
}

fn render_footnote_ref(
    ui: &mut egui::Ui,
    label: &str,
    style: InlineStyle,
    ctx: &mut RenderContext<'_>,
) {
    let def = lookup_footnote(ctx.footnote_defs, label).cloned();
    let has_def = def.is_some();

    let base_font_size = style.font_size.round().max(8.0);
    let normal_line_h = ui.fonts_mut(|f| {
        f.row_height(&FontId::new(base_font_size, ctx.preview_font_family.clone()))
    });
    let sup_font_size = (style.font_size * 0.72).round().max(8.0);

    let link_color = if has_def {
        ctx.palette.preview.link.to_color32()
    } else {
        blend_color(
            ctx.palette.preview.link.to_color32(),
            ctx.palette.ui.text_muted.to_color32(),
            0.5,
        )
    };

    let display = format!("[{label}]");
    let sup_fmt = TextFormat {
        font_id: FontId::new(sup_font_size, ctx.preview_font_family.clone()),
        color: link_color,
        extra_letter_spacing: 0.15,
        ..Default::default()
    };
    let mut job = LayoutJob::default();
    job.append(&display, 0.0, sup_fmt);
    let galley = ui.fonts_mut(|f| f.layout_job(job));
    let sup_size = galley.size();

    let pad_left = ctx.zoom.scaled(1.0).max(1.0);
    let pad_right = ctx.zoom.scaled(0.5).max(0.5);
    let alloc_size = Vec2::new(
        sup_size.x + pad_left + pad_right,
        normal_line_h.max(sup_size.y),
    );
    let (rect, resp) = ui.allocate_exact_size(alloc_size, Sense::click());

    let lift = (style.font_size * 0.06).round();
    let text_pos = egui::pos2(rect.left() + pad_left, rect.top() - lift);
    let sup_rect = egui::Rect::from_min_size(text_pos, sup_size);

    if resp.hovered() {
        if has_def {
            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
        }
        *ctx.hovered_target = PreviewContextTarget::Footnote {
            label: label.to_owned(),
            block_byte_offset: ctx.active_block_byte_offset,
        };
        let hover_bg = Color32::from_rgba_unmultiplied(
            link_color.r(),
            link_color.g(),
            link_color.b(),
            32,
        );
        ui.painter().rect_filled(
            sup_rect.expand2(Vec2::new(1.5, 0.5)),
            CornerRadius::same(2),
            hover_bg,
        );
    }

    ui.painter().galley(text_pos, galley, link_color);

    let underline_y = sup_rect.bottom() - 1.0;
    let underline_color = if resp.hovered() {
        link_color
    } else {
        Color32::from_rgba_unmultiplied(link_color.r(), link_color.g(), link_color.b(), 150)
    };
    let underline_w = if resp.hovered() { 1.2 } else { 0.8 };
    ui.painter().hline(
        sup_rect.left()..=sup_rect.right(),
        underline_y,
        Stroke::new(underline_w, underline_color),
    );

    let palette = ctx.palette;
    let zoom = ctx.zoom;
    let i18n = ctx.i18n;
    let resp = resp.on_hover_ui(|ui| {
        render_footnote_tooltip(ui, label, def.as_ref(), palette, zoom, i18n);
    });

    if resp.clicked()
        && let Some(def) = def
    {
        if let (Some(block_idx), Some(block_byte_offset)) =
            (ctx.active_block_idx, ctx.active_block_byte_offset)
        {
            ctx.last_clicked_footnote_ref
                .insert(label.to_owned(), (block_idx, block_byte_offset));
        }
        ctx.actions.push(PreviewAction::JumpToFootnote {
            label: label.to_owned(),
            byte_offset: def.byte_offset,
        });
    }
}

fn take_chars_budget<'a>(text: &'a str, budget: &mut usize, truncated: &mut bool) -> &'a str {
    if *budget == 0 {
        if !text.is_empty() {
            *truncated = true;
        }
        return "";
    }
    let mut count = 0usize;
    for (byte_idx, _) in text.char_indices() {
        if count == *budget {
            *budget = 0;
            *truncated = true;
            return &text[..byte_idx];
        }
        count += 1;
    }
    *budget -= count;
    text
}

fn append_tooltip_inlines(
    job: &mut LayoutJob,
    inlines: &[Inline],
    base_style: InlineStyle,
    palette: &ThemePalette,
    budget: &mut usize,
    truncated: &mut bool,
) {
    let mut runs = Vec::new();
    flatten_inlines(inlines, base_style, None, "", &mut runs);
    for run in &runs {
        if *budget == 0 {
            *truncated = true;
            break;
        }
        if run.hard_break {
            job.append(
                "\n",
                0.0,
                text_format_for_palette(run.style, false, palette),
            );
            continue;
        }
        if let Some((latex, _)) = &run.math {
            let slice = take_chars_budget(latex, budget, truncated);
            if !slice.is_empty() {
                let mut math_style = run.style;
                math_style.code = true;
                job.append(
                    slice,
                    0.0,
                    text_format_for_palette(math_style, false, palette),
                );
            }
            continue;
        }
        if let Some(image) = &run.image {
            let label = if image.alt.is_empty() {
                "[image]"
            } else {
                image.alt.as_str()
            };
            let slice = take_chars_budget(label, budget, truncated);
            if !slice.is_empty() {
                let mut img_style = run.style;
                img_style.italic = true;
                job.append(
                    slice,
                    0.0,
                    text_format_for_palette(img_style, false, palette),
                );
            }
            continue;
        }
        if run.text.is_empty() {
            continue;
        }
        let slice = take_chars_budget(&run.text, budget, truncated);
        if slice.is_empty() {
            continue;
        }
        let mut style = run.style;
        let is_link = run.link_url.is_some() || run.footnote_ref.is_some();
        if run.footnote_ref.is_some() {
            style.font_size = (style.font_size * 0.80).round().max(8.0);
        }
        job.append(slice, 0.0, text_format_for_palette(style, is_link, palette));
    }
}

#[allow(clippy::too_many_arguments)]
fn render_tooltip_blocks(
    ui: &mut egui::Ui,
    blocks: &[Block],
    body_style: InlineStyle,
    max_w: f32,
    palette: &ThemePalette,
    zoom: ZoomState,
    budget: &mut usize,
    truncated: &mut bool,
) {
    for block in blocks {
        if *budget == 0 {
            *truncated = true;
            break;
        }
        match block {
            Block::Paragraph(inlines) => {
                let mut job = LayoutJob::default();
                job.wrap.max_width = max_w;
                append_tooltip_inlines(&mut job, inlines, body_style, palette, budget, truncated);
                if !job.text.is_empty() {
                    ui.add(egui::Label::new(job).wrap());
                }
            }
            Block::Heading { inlines, .. } => {
                let mut h_style = body_style;
                h_style.bold = true;
                h_style.color = palette.preview.heading.to_color32();
                let mut job = LayoutJob::default();
                job.wrap.max_width = max_w;
                append_tooltip_inlines(&mut job, inlines, h_style, palette, budget, truncated);
                if !job.text.is_empty() {
                    ui.add(egui::Label::new(job).wrap());
                }
            }
            Block::List { start, items } => {
                for (idx, item) in items.iter().enumerate() {
                    if *budget == 0 {
                        *truncated = true;
                        break;
                    }
                    let prefix = match start {
                        Some(n) => format!("{}. ", n + idx as u64),
                        None => "• ".to_owned(),
                    };
                    let item_text = collect_blocks_plain_text(&item.blocks);
                    let line = format!("{prefix}{item_text}");
                    let slice = take_chars_budget(&line, budget, truncated);
                    if !slice.is_empty() {
                        ui.add(
                            egui::Label::new(
                                egui::RichText::new(slice)
                                    .size(body_style.font_size)
                                    .color(body_style.color),
                            )
                            .wrap(),
                        );
                    }
                }
            }
            Block::Aligned { blocks: inner, .. } => {
                render_tooltip_blocks(
                    ui, inner, body_style, max_w, palette, zoom, budget, truncated,
                );
            }
            Block::BlockQuote(inner) | Block::Callout { blocks: inner, .. } => {
                let mut quote_style = body_style;
                quote_style.italic = true;
                quote_style.color = palette.ui.text_muted.to_color32();
                render_tooltip_blocks(
                    ui,
                    inner,
                    quote_style,
                    max_w,
                    palette,
                    zoom,
                    budget,
                    truncated,
                );
            }
            Block::CodeBlock { code, .. } => {
                let slice = take_chars_budget(code.trim(), budget, truncated);
                if !slice.is_empty() {
                    let mut job = LayoutJob::default();
                    job.wrap.max_width = max_w;
                    let mut code_style = body_style;
                    code_style.code = true;
                    job.append(
                        slice,
                        0.0,
                        text_format_for_palette(code_style, false, palette),
                    );
                    ui.add(egui::Label::new(job).wrap());
                }
            }
            Block::Table { .. }
            | Block::HorizontalRule
            | Block::FootnoteDefinition { .. }
            | Block::HtmlBlock(_) => {
                let plain = collect_blocks_plain_text(std::slice::from_ref(block));
                let slice = take_chars_budget(&plain, budget, truncated);
                if !slice.is_empty() {
                    ui.add(
                        egui::Label::new(
                            egui::RichText::new(slice)
                                .size(body_style.font_size)
                                .color(body_style.color),
                        )
                        .wrap(),
                    );
                }
            }
        }
    }
}

fn render_footnote_tooltip(
    ui: &mut egui::Ui,
    label: &str,
    def: Option<&FootnoteDef>,
    palette: &ThemePalette,
    zoom: ZoomState,
    i18n: &I18n,
) {
    let max_w = zoom.scaled(380.0).max(200.0);
    ui.set_max_width(max_w);
    ui.spacing_mut().item_spacing.y = zoom.scaled(4.0);

    let link_color = palette.preview.link.to_color32();
    let text_color = palette.preview.text.to_color32();
    let muted_color = palette.ui.text_muted.to_color32();

    ui.label(
        egui::RichText::new(format!("[^{label}]"))
            .size(scaled_font(zoom, 11.5))
            .color(link_color)
            .strong(),
    );

    let Some(def) = def else {
        ui.add(
            egui::Label::new(
                egui::RichText::new(i18n.tf("preview.footnote_undefined", &[("label", label)]))
                    .size(scaled_font(zoom, 12.5))
                    .italics()
                    .color(muted_color),
            )
            .wrap(),
        );
        return;
    };

    if def.blocks.is_empty() && def.preview_text.is_empty() {
        return;
    }

    let body_style = InlineStyle {
        font_size: scaled_font(zoom, 13.0),
        color: text_color,
        ..InlineStyle::default()
    };

    let mut budget = 600usize;
    let mut truncated = false;
    render_tooltip_blocks(
        ui,
        &def.blocks,
        body_style,
        max_w,
        palette,
        zoom,
        &mut budget,
        &mut truncated,
    );
    if truncated {
        ui.label(
            egui::RichText::new("…")
                .size(scaled_font(zoom, 12.5))
                .color(muted_color),
        );
    }
}

fn emit_link_action(url: &str, ctx: &mut RenderContext<'_>) {
    if let Some(slug) = url.strip_prefix('#') {
        let byte_offset = ctx.heading_byte_offsets.get(slug).copied().unwrap_or(0);
        ctx.actions.push(PreviewAction::JumpToHeading {
            slug: slug.to_owned(),
            byte_offset,
        });
    } else {
        ctx.actions.push(PreviewAction::OpenUrl(url.to_owned()));
    }
}

fn split_preserving_trailing_space(text: &str) -> Vec<&str> {
    let mut tokens = Vec::new();
    let mut start = 0;
    let bytes = text.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b' ' {
            while i < bytes.len() && bytes[i] == b' ' {
                i += 1;
            }
            tokens.push(&text[start..i]);
            start = i;
        } else {
            i += 1;
        }
    }
    if start < bytes.len() {
        tokens.push(&text[start..]);
    }
    tokens
}

fn flatten_inlines(
    inlines: &[Inline],
    style: InlineStyle,
    link_url: Option<&str>,
    link_title: &str,
    out: &mut Vec<InlineRun>,
) {
    for inline in inlines {
        match inline {
            Inline::Text(text) => out.push(InlineRun {
                text: text.clone(),
                style,
                link_url: link_url.map(str::to_owned),
                link_title: link_title.to_owned(),
                hard_break: false,
                image: None,
                math: None,
                footnote_ref: None,
            }),
            Inline::Strong(children) => {
                let mut next = style;
                next.bold = true;
                flatten_inlines(children, next, link_url, link_title, out);
            }
            Inline::Emphasis(children) => {
                let mut next = style;
                next.italic = true;
                flatten_inlines(children, next, link_url, link_title, out);
            }
            Inline::Strikethrough(children) => {
                let mut next = style;
                next.strikethrough = true;
                flatten_inlines(children, next, link_url, link_title, out);
            }
            Inline::Code(code) => {
                let mut next = style;
                next.code = true;
                out.push(InlineRun {
                    text: code.clone(),
                    style: next,
                    link_url: link_url.map(str::to_owned),
                    link_title: link_title.to_owned(),
                    hard_break: false,
                    image: None,
                    math: None,
                    footnote_ref: None,
                });
            }
            Inline::InlineMath(latex) => {
                out.push(InlineRun {
                    text: String::new(),
                    style,
                    link_url: None,
                    link_title: String::new(),
                    hard_break: false,
                    image: None,
                    math: Some((latex.clone(), false)),
                    footnote_ref: None,
                });
            }
            Inline::DisplayMath(latex) => {
                out.push(InlineRun {
                    text: String::new(),
                    style,
                    link_url: None,
                    link_title: String::new(),
                    hard_break: false,
                    image: None,
                    math: Some((latex.clone(), true)),
                    footnote_ref: None,
                });
            }
            Inline::Link {
                url,
                title,
                inlines: children,
            } => {
                flatten_inlines(children, style, Some(url.as_str()), title, out);
            }
            Inline::Image { url, alt, title } => {
                out.push(InlineRun {
                    text: String::new(),
                    style,
                    link_url: link_url.map(str::to_owned),
                    link_title: link_title.to_owned(),
                    hard_break: false,
                    image: Some(ImageRun::markdown(url, alt, title)),
                    math: None,
                    footnote_ref: None,
                });
            }
            Inline::HtmlImage(img) => {
                out.push(InlineRun {
                    text: String::new(),
                    style,
                    link_url: link_url.map(str::to_owned),
                    link_title: link_title.to_owned(),
                    hard_break: false,
                    image: Some(ImageRun::html(img)),
                    math: None,
                    footnote_ref: None,
                });
            }
            Inline::SoftBreak => out.push(InlineRun {
                text: " ".to_owned(),
                style,
                link_url: link_url.map(str::to_owned),
                link_title: link_title.to_owned(),
                hard_break: false,
                image: None,
                math: None,
                footnote_ref: None,
            }),
            Inline::HardBreak => out.push(InlineRun {
                text: String::new(),
                style,
                link_url: None,
                link_title: String::new(),
                hard_break: true,
                image: None,
                math: None,
                footnote_ref: None,
            }),
            Inline::FootnoteRef(label) => out.push(InlineRun {
                text: format!("[{label}]"),
                style,
                link_url: None,
                link_title: String::new(),
                hard_break: false,
                image: None,
                math: None,
                footnote_ref: Some(label.clone()),
            }),
            Inline::HtmlInline(html) => {
                if html.eq_ignore_ascii_case("<br>")
                    || html.eq_ignore_ascii_case("<br/>")
                    || html.eq_ignore_ascii_case("<br />")
                {
                    out.push(InlineRun {
                        text: String::new(),
                        style,
                        link_url: None,
                        link_title: String::new(),
                        hard_break: true,
                        image: None,
                        math: None,
                        footnote_ref: None,
                    });
                }
            }
        }
    }
}

fn text_format_for_style(
    style: InlineStyle,
    is_link: bool,
    ctx: &RenderContext<'_>,
) -> TextFormat {
    text_format_for_fonts(
        style,
        is_link,
        ctx.palette,
        ctx.preview_font_family,
        ctx.preview_bold_font_family,
        ctx.inline_code_scale,
    )
}

fn text_format_for_palette(
    style: InlineStyle,
    is_link: bool,
    palette: &ThemePalette,
) -> TextFormat {
    text_format_for_fonts(
        style,
        is_link,
        palette,
        &FontFamily::Proportional,
        &FontFamily::Proportional,
        crate::fonts::DEFAULT_INLINE_CODE_SCALE,
    )
}

fn text_format_for_fonts(
    style: InlineStyle,
    is_link: bool,
    palette: &ThemePalette,
    regular_family: &FontFamily,
    bold_family: &FontFamily,
    inline_code_scale: f32,
) -> TextFormat {
    let mut color = if is_link {
        palette.preview.link.to_color32()
    } else if style.code {
        palette.preview.inline_code_fg.to_color32()
    } else if style.bold {
        emphasize_color(style.color, palette.mode)
    } else {
        style.color
    };

    if style.strikethrough && !is_link {
        color = blend_color(color, palette.preview.bg.to_color32(), 0.3);
    }

    let font_id = if style.code {
        FontId::new(
            (style.font_size * inline_code_scale).round().max(8.0),
            FontFamily::Monospace,
        )
    } else if style.bold {
        FontId::new(style.font_size.round().max(8.0), bold_family.clone())
    } else {
        FontId::new(style.font_size.round().max(8.0), regular_family.clone())
    };

    let background = if style.code {
        palette.preview.inline_code_bg.to_color32()
    } else {
        Color32::TRANSPARENT
    };

    let underline = if is_link {
        Stroke::new(1.0, color)
    } else {
        Stroke::NONE
    };

    let strikethrough = if style.strikethrough {
        Stroke::new(1.2, color)
    } else {
        Stroke::NONE
    };

    let coords = if style.bold && !style.code && *bold_family != FontFamily::Proportional {
        VariationCoords::new([(b"wght", 700.0)])
    } else {
        VariationCoords::default()
    };

    let line_height_mult = if style.font_size >= 18.0 { 1.32 } else { 1.55 };

    TextFormat {
        font_id,
        color,
        background,
        italics: style.italic,
        underline,
        strikethrough,
        extra_letter_spacing: if style.bold && !style.code { 0.15 } else { 0.0 },
        line_height: Some((style.font_size * line_height_mult).round()),
        coords,
        ..Default::default()
    }
}

fn callout_color(kind: CalloutKind, palette: &ThemePalette) -> Color32 {
    match kind {
        CalloutKind::Note => palette.preview.callout_note.to_color32(),
        CalloutKind::Tip => palette.preview.callout_tip.to_color32(),
        CalloutKind::Important => palette.preview.callout_important.to_color32(),
        CalloutKind::Warning => palette.preview.callout_warning.to_color32(),
        CalloutKind::Caution => palette.preview.callout_caution.to_color32(),
    }
}

fn emphasize_color(base: Color32, mode: ThemeMode) -> Color32 {
    let target = match mode {
        ThemeMode::Dark => Color32::WHITE,
        ThemeMode::Light => Color32::BLACK,
    };
    blend_color(base, target, 0.22)
}

fn blend_color(a: Color32, b: Color32, t: f32) -> Color32 {
    let t = t.clamp(0.0, 1.0);
    let inv = 1.0 - t;
    Color32::from_rgba_unmultiplied(
        (a.r() as f32 * inv + b.r() as f32 * t).round() as u8,
        (a.g() as f32 * inv + b.g() as f32 * t).round() as u8,
        (a.b() as f32 * inv + b.b() as f32 * t).round() as u8,
        a.a(),
    )
}

fn draw_horizontal_rule(ui: &mut egui::Ui, color: Color32, thickness: f32) {
    let width = ui.available_width();
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, thickness.max(1.0)), Sense::hover());
    ui.painter().hline(
        rect.left()..=rect.right(),
        rect.center().y,
        Stroke::new(thickness, color),
    );
}

#[cfg(test)]
mod tests {
    use super::{distribute_column_widths, resolve_link_target, ResolvedLink};
    use std::fs;

    #[test]
    fn resolve_link_target_rejects_placeholders_and_resolves_valid_targets() {
        let dir = tempfile::tempdir().expect("temp dir");
        let note_md = dir.path().join("other note.md");
        let report_html = dir.path().join("report.html");
        fs::write(&note_md, "# Other").unwrap();
        fs::write(&report_html, "<h1>Hi</h1>").unwrap();

        // Placeholder "url" must NEVER resolve to CWD / system32
        assert_eq!(resolve_link_target("url", None), ResolvedLink::Invalid);
        assert_eq!(
            resolve_link_target("url", Some(dir.path())),
            ResolvedLink::Invalid
        );
        assert_eq!(resolve_link_target("   ", Some(dir.path())), ResolvedLink::Invalid);
        assert_eq!(
            resolve_link_target("javascript:alert(1)", Some(dir.path())),
            ResolvedLink::Invalid
        );
        assert_eq!(
            resolve_link_target("https://", Some(dir.path())),
            ResolvedLink::Invalid
        );

        // External web URLs & bare www / protocol-relative URLs
        assert_eq!(
            resolve_link_target("https://www.miniatur-wunderland.de/", Some(dir.path())),
            ResolvedLink::ExternalUrl("https://www.miniatur-wunderland.de/".to_owned())
        );
        assert_eq!(
            resolve_link_target("www.miniatur-wunderland.de/", Some(dir.path())),
            ResolvedLink::ExternalUrl("https://www.miniatur-wunderland.de/".to_owned())
        );
        assert_eq!(
            resolve_link_target("//example.com/docs", None),
            ResolvedLink::ExternalUrl("https://example.com/docs".to_owned())
        );
        assert_eq!(
            resolve_link_target("mailto:hello@example.com", None),
            ResolvedLink::ExternalUrl("mailto:hello@example.com".to_owned())
        );

        // Relative Markdown file opens locally in MyMD (including percent-encoded spaces)
        assert_eq!(
            resolve_link_target("other%20note.md#top", Some(dir.path())),
            ResolvedLink::OpenLocalFile(note_md)
        );

        // Relative non-Markdown file resolves against document base_dir as file:// URI
        match resolve_link_target("report.html#summary", Some(dir.path())) {
            ResolvedLink::ExternalUrl(uri) => {
                assert!(uri.starts_with("file:///"));
                assert!(uri.ends_with("report.html#summary"));
            }
            other => panic!("expected ExternalUrl file URI, got {other:?}"),
        }
    }

    #[test]
    fn resolve_image_uri_handles_quoted_windows_paths_and_percent_encoded_spaces() {
        use super::resolve_image_uri;

        let dir = tempfile::tempdir().expect("temp dir");
        let pic = dir.path().join("Screenshot 2026-06-10 165603.png");
        fs::write(&pic, b"png").unwrap();

        let quoted = format!("\"{}\"", pic.display());
        let uri_from_quoted = resolve_image_uri(&quoted, None);
        assert!(uri_from_quoted.starts_with("file:///"));
        assert!(uri_from_quoted.ends_with("Screenshot%202026-06-10%20165603.png"));
        assert!(!uri_from_quoted.contains("%2520"));

        let encoded_rel = resolve_image_uri("Screenshot%202026-06-10%20165603.png", Some(dir.path()));
        assert!(encoded_rel.ends_with("Screenshot%202026-06-10%20165603.png"));
        assert!(!encoded_rel.contains("%2520"));
    }

    #[test]
    fn image_sizing_does_not_collapse_when_available_height_is_zero_or_single_line() {
        let img = egui::Image::new("file:///dummy.png")
            .fit_to_original_size(1.0)
            .max_width(500.0);
        let source_size = Some(egui::vec2(1600.0, 900.0));

        // Standalone image below initial viewport in a vertical ScrollArea (available_size.y == 0)
        let standalone_size = img.calc_size(egui::vec2(500.0, 0.0), source_size);
        assert!((standalone_size.x - 500.0).abs() < 1e-2);
        assert!((standalone_size.y - 281.25).abs() < 1e-2);

        // Inline image inside horizontal_wrapped (available_size.y == 18.0)
        let inline_size = img.calc_size(egui::vec2(500.0, 18.0), source_size);
        assert!((inline_size.x - 500.0).abs() < 1e-2);
        assert!((inline_size.y - 281.25).abs() < 1e-2);
    }

    #[test]
    fn table_columns_expand_proportionally_when_natural_fits_avail_width() {
        let natural = [100.0, 200.0, 100.0];
        let min_col = [72.0, 72.0, 72.0];
        let widths = distribute_column_widths(&natural, &min_col, 600.0);

        let sum: f32 = widths.iter().sum();
        assert!((sum - 600.0).abs() < 1e-3);
        assert!((widths[0] - 150.0).abs() < 1e-3);
        assert!((widths[1] - 300.0).abs() < 1e-3);
        assert!((widths[2] - 150.0).abs() < 1e-3);
    }

    #[test]
    fn table_columns_shrink_proportionally_without_breaching_word_floors() {
        let natural = [190.0, 240.0, 290.0];
        let min_col = [122.0, 127.0, 107.0];
        let avail_w = 512.0;
        let widths = distribute_column_widths(&natural, &min_col, avail_w);

        let sum: f32 = widths.iter().sum();
        assert!((sum - avail_w).abs() < 1e-3);
        for (&w, &min) in widths.iter().zip(min_col.iter()) {
            assert!(w >= min - 1e-4, "column width {w} fell below floor {min}");
        }
    }

    #[test]
    fn table_columns_keep_word_floors_when_viewport_narrower_than_minimums() {
        let natural = [180.0, 220.0, 260.0];
        let min_col = [120.0, 130.0, 140.0];
        let widths = distribute_column_widths(&natural, &min_col, 250.0);

        for (&w, &min) in widths.iter().zip(min_col.iter()) {
            assert!(
                (w - min).abs() < 1e-3,
                "expected column to clamp at word floor {min}, got {w}"
            );
        }
    }

    #[test]
    fn table_stripe_bg_has_perceptible_contrast_for_builtin_and_flat_custom_themes() {
        use super::effective_table_stripe_bg;
        use crate::model::ThemeMode;
        use crate::theme::ThemeRegistry;

        let registry = ThemeRegistry::new_with_builtins();
        for theme in registry.all() {
            let base = theme.preview.bg.to_color32();
            let stripe = effective_table_stripe_bg(
                base,
                theme.preview.table_stripe_bg.to_color32(),
                theme.mode,
            );
            let delta = base
                .r()
                .abs_diff(stripe.r())
                .max(base.g().abs_diff(stripe.g()))
                .max(base.b().abs_diff(stripe.b()));
            assert!(
                delta >= 9,
                "theme {} has weak table stripe contrast (delta={delta})",
                theme.id
            );
        }

        // Even a custom theme whose stripe color equals bg gets visible interlacing.
        let white = egui::Color32::from_rgb(255, 255, 255);
        let light_stripe = effective_table_stripe_bg(white, white, ThemeMode::Light);
        assert!(light_stripe.r() < white.r() - 8);

        let dark = egui::Color32::from_rgb(40, 44, 52);
        let dark_stripe = effective_table_stripe_bg(dark, dark, ThemeMode::Dark);
        assert_ne!(dark_stripe, dark);
    }

    #[test]
    fn headless_preview_renders_inline_display_math_and_interlaced_table_cleanly() {
        use crate::i18n::I18n;
        use crate::model::ZoomState;
        use crate::preview::PreviewCache;
        use crate::theme::ThemeRegistry;

        let md = "\
# Math & Tables

Inline Euler's identity $e^{i\\pi} + 1 = 0$ and quadratic $x = \\frac{-b \\pm \\sqrt{b^2 - 4ac}}{2a}$.

$$
\\int_{-\\infty}^{\\infty} e^{-x^2}\\,dx = \\sqrt{\\pi}
$$

```math
\\begin{pmatrix} a & b \\\\ c & d \\end{pmatrix}
```

| Formula | Meaning | Value |
| :--- | :---: | ---: |
| $\\pi$ | Circle ratio | $3.14159$ |
| $\\sum_{k=1}^{n} k$ | Triangular sum | $\\frac{n(n+1)}{2}$ |
| $\\sqrt{2}$ | Diagonal | $1.41421$ |
";
        let ctx = egui::Context::default();
        let mut cache = PreviewCache::new();
        let i18n = I18n::default();
        let registry = ThemeRegistry::new_with_builtins();
        let palette = registry.get("github_light");

        let mut out = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::pos2(0.0, 0.0),
                    egui::vec2(760.0, 900.0),
                )),
                ..Default::default()
            },
            |ui| {
                cache.render(ui, md, 1, None, None, palette, ZoomState::default(), &i18n);
            },
        );
        out.textures_delta.clear();
        assert!(!out.shapes.is_empty());
    }

    #[test]
    fn footnote_ref_renders_as_clickable_superscript_link_with_hover_tooltip_and_jump() {
        use crate::i18n::I18n;
        use crate::model::{PreviewAction, ZoomState};
        use crate::preview::PreviewCache;
        use crate::theme::ThemeRegistry;

        let md = "\
Markdown was created in 2004[^1].

[^1]: John Gruber and Aaron Swartz collaborated on the original syntax.
";
        let ctx = egui::Context::default();
        let mut cache = PreviewCache::new();
        let i18n = I18n::default();
        let registry = ThemeRegistry::new_with_builtins();
        let palette = registry.get("github_light");
        let link_color = palette.preview.link.to_color32();
        let screen = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(760.0, 600.0));

        // Frame 1: Initial render to measure text positions and superscript layout.
        let mut out = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(screen),
                time: Some(0.0),
                ..Default::default()
            },
            |ui| {
                cache.render(ui, md, 1, None, None, palette, ZoomState::default(), &i18n);
            },
        );
        out.textures_delta.clear();

        let mut body_2004_rect: Option<(egui::Rect, f32)> = None;
        let mut sup_1_rect: Option<(egui::Rect, f32, egui::Color32)> = None;
        let mut def_1_rect: Option<egui::Rect> = None;

        for cs in &out.shapes {
            if let egui::Shape::Text(ts) = &cs.shape {
                let text = ts.galley.text();
                let rect = egui::Rect::from_min_size(ts.pos, ts.galley.size());
                let font_size = ts
                    .galley
                    .job
                    .sections
                    .first()
                    .map_or(0.0, |s| s.format.font_id.size);
                let color = ts
                    .galley
                    .job
                    .sections
                    .first()
                    .map_or(egui::Color32::TRANSPARENT, |s| s.format.color);
                if text == "2004" {
                    body_2004_rect = Some((rect, font_size));
                } else if text == "[1]" {
                    sup_1_rect = Some((rect, font_size, color));
                } else if text == "[1]:" {
                    def_1_rect = Some(rect);
                }
            }
        }

        let (body_rect, body_fs) = body_2004_rect.expect("expected '2004' text shape");
        let (sup_rect, sup_fs, sup_color) = sup_1_rect.expect("expected '[1]' superscript shape");
        let def_rect = def_1_rect.expect("expected '[1]:' footnote definition label shape");

        assert!(
            sup_fs < body_fs,
            "superscript font size ({sup_fs}) must be smaller than body ({body_fs})"
        );
        assert!(
            sup_rect.bottom() < body_rect.bottom(),
            "superscript bottom ({}) must sit above body baseline/bottom ({})",
            sup_rect.bottom(),
            body_rect.bottom()
        );
        assert!(
            sup_rect.left() >= body_rect.right() - 1.0,
            "superscript ({:?}) should follow '2004' ({:?})",
            sup_rect,
            body_rect
        );
        assert_eq!(sup_color, link_color, "footnote ref should use link color");
        assert!(
            cache.footnote_offset("1").is_some_and(|y| y > 0.0),
            "footnote definition offset should be recorded"
        );

        // Frame 2 & 3: Move pointer onto the superscript link, then hold still so tooltip appears.
        let sup_center = sup_rect.center();
        for (t, send_move) in [(0.1, true), (1.0, false), (1.05, false)] {
            let events = if send_move {
                vec![egui::Event::PointerMoved(sup_center)]
            } else {
                Vec::new()
            };
            let mut hover_out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(screen),
                    time: Some(t),
                    events,
                    ..Default::default()
                },
                |ui| {
                    cache.render(ui, md, 1, None, None, palette, ZoomState::default(), &i18n);
                },
            );
            hover_out.textures_delta.clear();
            if t >= 1.05 {
                assert_eq!(
                    hover_out.platform_output.cursor_icon,
                    egui::CursorIcon::PointingHand,
                    "hovering footnote superscript should show pointing hand cursor"
                );
                let tooltip_texts: Vec<String> = hover_out
                    .shapes
                    .iter()
                    .filter_map(|cs| match &cs.shape {
                        egui::Shape::Text(ts) => Some(ts.galley.text().to_owned()),
                        _ => None,
                    })
                    .collect();
                assert!(
                    tooltip_texts.iter().any(|s| s == "[^1]"),
                    "expected tooltip header '[^1]', got: {tooltip_texts:?}"
                );
                let note_occurrences = tooltip_texts
                    .iter()
                    .filter(|s| s.contains("John Gruber and Aaron Swartz"))
                    .count();
                assert!(
                    note_occurrences >= 2,
                    "expected footnote body both in definition and in hover tooltip, got: {tooltip_texts:?}"
                );
            }
        }

        // Frame 4 & 5: Click the superscript link and verify JumpToFootnote action + reveal.
        let mut click_actions = Vec::new();
        for pressed in [true, false] {
            let mut click_out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(screen),
                    time: Some(1.1),
                    events: vec![
                        egui::Event::PointerMoved(sup_center),
                        egui::Event::PointerButton {
                            pos: sup_center,
                            button: egui::PointerButton::Primary,
                            pressed,
                            modifiers: egui::Modifiers::NONE,
                        },
                    ],
                    ..Default::default()
                },
                |ui| {
                    let acts =
                        cache.render(ui, md, 1, None, None, palette, ZoomState::default(), &i18n);
                    click_actions.extend(acts);
                },
            );
            click_out.textures_delta.clear();
        }
        assert_eq!(
            click_actions,
            vec![PreviewAction::JumpToFootnote {
                label: "1".to_owned(),
                byte_offset: md.find("[^1]:").unwrap(),
            }]
        );
        assert!(
            cache.reveal_footnote("1").is_some_and(|y| y > 0.0),
            "reveal_footnote should resolve Y offset for footnote definition"
        );

        // Frame 6 & 7: Click '[1]:' on the footnote definition to jump back to the reference block.
        let def_center = def_rect.center();
        let mut back_actions = Vec::new();
        for pressed in [true, false] {
            let mut back_out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(screen),
                    time: Some(1.2),
                    events: vec![
                        egui::Event::PointerMoved(def_center),
                        egui::Event::PointerButton {
                            pos: def_center,
                            button: egui::PointerButton::Primary,
                            pressed,
                            modifiers: egui::Modifiers::NONE,
                        },
                    ],
                    ..Default::default()
                },
                |ui| {
                    let acts =
                        cache.render(ui, md, 1, None, None, palette, ZoomState::default(), &i18n);
                    back_actions.extend(acts);
                },
            );
            back_out.textures_delta.clear();
        }
        assert_eq!(
            back_actions,
            vec![PreviewAction::JumpToBlock {
                block_idx: 0,
                byte_offset: 0,
            }]
        );
    }

    #[test]
    fn undefined_footnote_ref_renders_gracefully_with_fallback_tooltip_and_no_jump() {
        use crate::i18n::I18n;
        use crate::model::ZoomState;
        use crate::preview::ast::{Block, Inline};
        use crate::preview::mermaid::MermaidRenderCache;
        use crate::preview::renderer::{RenderContext, render_blocks};
        use crate::preview::syntax::SyntaxHighlighter;
        use crate::preview::PreviewContextTarget;
        use crate::theme::ThemeRegistry;
        use std::collections::HashMap;

        let blocks = vec![Block::Paragraph(vec![
            Inline::Text("Missing".to_owned()),
            Inline::FootnoteRef("99".to_owned()),
            Inline::Text(".".to_owned()),
        ])];
        let ctx = egui::Context::default();
        let i18n = I18n::default();
        let registry = ThemeRegistry::new_with_builtins();
        let palette = registry.get("github_light");
        let screen = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(760.0, 400.0));

        let run_frame = |raw_input: egui::RawInput| {
            let mut syntax = SyntaxHighlighter::default();
            let mut mermaid = MermaidRenderCache::default();
            let mut heading_offsets = HashMap::new();
            let heading_byte_offsets = HashMap::new();
            let footnote_defs = HashMap::new();
            let footnote_ref_blocks = HashMap::new();
            let mut last_clicked_footnote_ref = HashMap::new();
            let mut footnote_offsets = HashMap::new();
            let block_ranges = [0..12];
            let mut actions = Vec::new();
            let mut block_heights = vec![None];
            let mut block_y_offsets = vec![None];
            let mut block_jobs = HashMap::new();
            let mut table_base_metrics = HashMap::new();
            let mut hovered_target = PreviewContextTarget::General;

            let mut out = ctx.run_ui(raw_input, |ui| {
                let mut rctx = RenderContext {
                    base_dir: None,
                    palette,
                    i18n: &i18n,
                    zoom: ZoomState::default(),
                    preview_font_family: &egui::FontFamily::Proportional,
                    preview_bold_font_family: &egui::FontFamily::Proportional,
                    inline_code_scale: crate::fonts::DEFAULT_INLINE_CODE_SCALE,
                    syntax: &mut syntax,
                    mermaid: &mut mermaid,
                    heading_offsets: &mut heading_offsets,
                    heading_byte_offsets: &heading_byte_offsets,
                    footnote_defs: &footnote_defs,
                    footnote_ref_blocks: &footnote_ref_blocks,
                    last_clicked_footnote_ref: &mut last_clicked_footnote_ref,
                    footnote_offsets: &mut footnote_offsets,
                    block_ranges: &block_ranges,
                    origin_top: ui.cursor().top(),
                    actions: &mut actions,
                    block_heights: &mut block_heights,
                    block_y_offsets: &mut block_y_offsets,
                    block_jobs: &mut block_jobs,
                    table_base_metrics: &mut table_base_metrics,
                    highlighted_block: None,
                    force_measure_through: None,
                    active_block_idx: None,
                    active_block_byte_offset: None,
                    hovered_target: &mut hovered_target,
                    diff: None,
                    load_remote_images: false,
                };
                render_blocks(ui, &blocks, &mut rctx);
            });
            out.textures_delta.clear();
            (out, actions)
        };

        let (out, _) = run_frame(egui::RawInput {
            screen_rect: Some(screen),
            time: Some(0.0),
            ..Default::default()
        });

        let sup_rect = out
            .shapes
            .iter()
            .find_map(|cs| match &cs.shape {
                egui::Shape::Text(ts) if ts.galley.text() == "[99]" => {
                    Some(egui::Rect::from_min_size(ts.pos, ts.galley.size()))
                }
                _ => None,
            })
            .expect("expected '[99]' superscript shape");

        let sup_center = sup_rect.center();
        let mut all_actions = Vec::new();
        for (t, send_move, pressed) in [
            (0.1, true, None),
            (1.0, false, None),
            (1.05, false, None),
            (1.1, false, Some(true)),
            (1.15, false, Some(false)),
        ] {
            let mut events = Vec::new();
            if send_move {
                events.push(egui::Event::PointerMoved(sup_center));
            }
            if let Some(p) = pressed {
                events.push(egui::Event::PointerButton {
                    pos: sup_center,
                    button: egui::PointerButton::Primary,
                    pressed: p,
                    modifiers: egui::Modifiers::NONE,
                });
            }
            let (frame_out, acts) = run_frame(egui::RawInput {
                screen_rect: Some(screen),
                time: Some(t),
                events,
                ..Default::default()
            });
            all_actions.extend(acts);
            if (t - 1.05).abs() < 1e-6 {
                let texts: Vec<String> = frame_out
                    .shapes
                    .iter()
                    .filter_map(|cs| match &cs.shape {
                        egui::Shape::Text(ts) => Some(ts.galley.text().to_owned()),
                        _ => None,
                    })
                    .collect();
                assert!(
                    texts.iter().any(|s| s.contains("not defined")),
                    "expected undefined footnote tooltip, got: {texts:?}"
                );
            }
        }
        assert!(
            all_actions.is_empty(),
            "clicking undefined footnote should not emit jump action, got: {all_actions:?}"
        );
    }

    #[test]
    fn clicking_a_centered_remote_image_placeholder_enables_remote_images() {
        use crate::i18n::I18n;
        use crate::model::{PreviewAction, ZoomState};
        use crate::preview::ast::{Alignment, Block, HtmlImage, Inline};
        use crate::preview::mermaid::MermaidRenderCache;
        use crate::preview::renderer::{RenderContext, render_blocks};
        use crate::preview::syntax::SyntaxHighlighter;
        use crate::preview::PreviewContextTarget;
        use crate::theme::ThemeRegistry;
        use std::collections::HashMap;

        let badge = |alt: &str| {
            Inline::HtmlImage(HtmlImage {
                url: format!("https://img.shields.io/badge/{alt}-x-blue"),
                alt: alt.to_owned(),
                title: String::new(),
                width: None,
                height: None,
            })
        };
        let blocks = vec![Block::Aligned {
            align: Alignment::Center,
            blocks: vec![Block::Paragraph(vec![
                badge("Version"),
                Inline::Text(" ".to_owned()),
                badge("License"),
            ])],
        }];
        let ctx = egui::Context::default();
        let i18n = I18n::default();
        let registry = ThemeRegistry::new_with_builtins();
        let palette = registry.get("github_light");
        let screen = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(760.0, 400.0));

        let run_frame = |raw_input: egui::RawInput| {
            let mut syntax = SyntaxHighlighter::default();
            let mut mermaid = MermaidRenderCache::default();
            let mut heading_offsets = HashMap::new();
            let heading_byte_offsets = HashMap::new();
            let footnote_defs = HashMap::new();
            let footnote_ref_blocks = HashMap::new();
            let mut last_clicked_footnote_ref = HashMap::new();
            let mut footnote_offsets = HashMap::new();
            let block_ranges = [0..12];
            let mut actions = Vec::new();
            let mut block_heights = vec![None];
            let mut block_y_offsets = vec![None];
            let mut block_jobs = HashMap::new();
            let mut table_base_metrics = HashMap::new();
            let mut hovered_target = PreviewContextTarget::General;

            let mut out = ctx.run_ui(raw_input, |ui| {
                let mut rctx = RenderContext {
                    base_dir: None,
                    palette,
                    i18n: &i18n,
                    zoom: ZoomState::default(),
                    preview_font_family: &egui::FontFamily::Proportional,
                    preview_bold_font_family: &egui::FontFamily::Proportional,
                    inline_code_scale: crate::fonts::DEFAULT_INLINE_CODE_SCALE,
                    syntax: &mut syntax,
                    mermaid: &mut mermaid,
                    heading_offsets: &mut heading_offsets,
                    heading_byte_offsets: &heading_byte_offsets,
                    footnote_defs: &footnote_defs,
                    footnote_ref_blocks: &footnote_ref_blocks,
                    last_clicked_footnote_ref: &mut last_clicked_footnote_ref,
                    footnote_offsets: &mut footnote_offsets,
                    block_ranges: &block_ranges,
                    origin_top: ui.cursor().top(),
                    actions: &mut actions,
                    block_heights: &mut block_heights,
                    block_y_offsets: &mut block_y_offsets,
                    block_jobs: &mut block_jobs,
                    table_base_metrics: &mut table_base_metrics,
                    highlighted_block: None,
                    force_measure_through: None,
                    active_block_idx: None,
                    active_block_byte_offset: None,
                    hovered_target: &mut hovered_target,
                    diff: None,
                    load_remote_images: false,
                };
                render_blocks(ui, &blocks, &mut rctx);
            });
            out.textures_delta.clear();
            (out, actions)
        };

        let find_label = |out: &egui::FullOutput, label: &str| {
            out.shapes.iter().find_map(|cs| match &cs.shape {
                egui::Shape::Text(ts) if ts.galley.text() == label => {
                    Some(egui::Rect::from_min_size(ts.pos, ts.galley.size()))
                }
                _ => None,
            })
        };

        // Two frames: the first measures the row, the second centers it.
        let mut last = None;
        for t in [0.0, 0.05] {
            let (out, _) = run_frame(egui::RawInput {
                screen_rect: Some(screen),
                time: Some(t),
                ..Default::default()
            });
            last = Some(out);
        }
        let out = last.expect("frame");
        let version = find_label(&out, "Version").expect("placeholder label 'Version'");
        let license = find_label(&out, "License").expect("placeholder label 'License'");
        let row_mid = (version.left() + license.right()) * 0.5;
        assert!(
            (row_mid - screen.center().x).abs() < 40.0,
            "badge row should be centered, mid {row_mid} vs {}",
            screen.center().x
        );

        let target = version.center();
        let mut all_actions = Vec::new();
        for (t, pressed) in [(1.0, None), (1.05, Some(true)), (1.1, Some(false))] {
            let mut events = vec![egui::Event::PointerMoved(target)];
            if let Some(p) = pressed {
                events.push(egui::Event::PointerButton {
                    pos: target,
                    button: egui::PointerButton::Primary,
                    pressed: p,
                    modifiers: egui::Modifiers::NONE,
                });
            }
            let (_, acts) = run_frame(egui::RawInput {
                screen_rect: Some(screen),
                time: Some(t),
                events,
                ..Default::default()
            });
            all_actions.extend(acts);
        }
        assert_eq!(all_actions, vec![PreviewAction::EnableRemoteImages]);
    }

    #[test]
    fn preview_font_families_apply_to_prose_and_bold_while_preserving_monospace_code() {
        use super::{InlineStyle, text_format_for_fonts};
        use egui::FontFamily;

        let reg = crate::theme::ThemeRegistry::new_with_builtins();
        let palette = reg.get("one-dark");
        let regular = crate::fonts::preview_font_family();
        let bold = crate::fonts::preview_bold_font_family();

        let base = InlineStyle {
            font_size: 16.0,
            color: palette.preview.text.to_color32(),
            bold: false,
            italic: false,
            strikethrough: false,
            code: false,
        };
        let prose_fmt = text_format_for_fonts(base, false, palette, &regular, &bold, 0.72);
        assert_eq!(prose_fmt.font_id.family, regular);

        let bold_fmt = text_format_for_fonts(
            InlineStyle { bold: true, ..base },
            false,
            palette,
            &regular,
            &bold,
            0.72,
        );
        assert_eq!(bold_fmt.font_id.family, bold);

        let code_fmt = text_format_for_fonts(
            InlineStyle { code: true, ..base },
            false,
            palette,
            &regular,
            &bold,
            0.72,
        );
        assert_eq!(code_fmt.font_id.family, FontFamily::Monospace);
        assert_eq!(code_fmt.font_id.size, (16.0f32 * 0.72).round());
    }
}
