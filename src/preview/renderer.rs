use std::collections::HashMap;
use std::path::Path;

use egui::text::{LayoutJob, TextFormat};
use egui::{Align, Color32, CornerRadius, CursorIcon, FontFamily, FontId, Margin, Sense, Stroke, Vec2};

use crate::model::{path_to_file_uri, PreviewAction, ThemeMode, ThemePalette, ZoomState};
use crate::preview::ast::{Alignment, Block, CalloutKind, Inline, ListItem};
use crate::preview::syntax::SyntaxHighlighter;

/// Resolve a Markdown image URL against an optional document base directory.
pub fn resolve_image_uri(url: &str, base_dir: Option<&Path>) -> String {
    let trimmed = url.trim();
    let lower = trimmed.to_ascii_lowercase();
    if lower.starts_with("http://")
        || lower.starts_with("https://")
        || lower.starts_with("file://")
        || lower.starts_with("data:")
    {
        return trimmed.to_owned();
    }

    let rel_path = Path::new(trimmed);
    if rel_path.is_absolute() {
        return path_to_file_uri(rel_path);
    }

    match base_dir {
        Some(dir) => path_to_file_uri(&dir.join(rel_path)),
        None => path_to_file_uri(rel_path),
    }
}

pub(crate) struct RenderContext<'a> {
    pub base_dir: Option<&'a Path>,
    pub palette: &'a ThemePalette,
    pub zoom: ZoomState,
    pub syntax: &'a mut SyntaxHighlighter,
    pub heading_offsets: &'a mut HashMap<String, f32>,
    pub heading_byte_offsets: &'a HashMap<String, usize>,
    pub origin_top: f32,
    pub actions: &'a mut Vec<PreviewAction>,
}

pub(crate) fn render_blocks(ui: &mut egui::Ui, blocks: &[Block], ctx: &mut RenderContext<'_>) {
    for (idx, block) in blocks.iter().enumerate() {
        if idx > 0 {
            ui.add_space(ctx.zoom.scaled(8.0));
        }
        render_block(ui, block, ctx, 0);
    }
}

fn render_block(ui: &mut egui::Ui, block: &Block, ctx: &mut RenderContext<'_>, depth: usize) {
    match block {
        Block::Heading {
            level,
            slug,
            inlines,
        } => {
            if ui.cursor().top() > ctx.origin_top + 1.0 {
                let top_pad = match level {
                    1 => 14.0,
                    2 => 11.0,
                    _ => 7.0,
                };
                ui.add_space(ctx.zoom.scaled(top_pad));
            }

            let offset = (ui.cursor().top() - ctx.origin_top).max(0.0);
            ctx.heading_offsets.entry(slug.clone()).or_insert(offset);

            let base_size = match level {
                1 => 28.0,
                2 => 23.0,
                3 => 19.0,
                4 => 16.5,
                5 => 14.5,
                _ => 13.5,
            };
            let style = InlineStyle {
                font_size: ctx.zoom.scaled(base_size),
                color: ctx.palette.preview.heading.to_color32(),
                bold: true,
                ..InlineStyle::default()
            };
            render_inlines(ui, inlines, style, ctx);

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
            // If a paragraph is solely a standalone image, render it directly cleanly.
            if let [Inline::Image { url, alt, title }] = inlines.as_slice() {
                render_image(ui, url, alt, title, ctx);
                return;
            }
            let style = base_body_style(ctx);
            render_inlines(ui, inlines, style, ctx);
        }
        Block::List { start, items } => {
            render_list(ui, *start, items, ctx, depth);
        }
        Block::BlockQuote(inner) => {
            render_blockquote(
                ui,
                inner,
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
            render_blockquote(ui, blocks, accent, bg, Some(*kind), ctx, depth);
        }
        Block::CodeBlock { lang, code } => {
            render_code_block(ui, lang.as_deref(), code, ctx);
        }
        Block::Table {
            alignments,
            headers,
            rows,
        } => {
            render_table(ui, alignments, headers, rows, ctx);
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
            let muted = ctx.palette.ui.text_muted.to_color32();
            ui.horizontal_top(|ui| {
                ui.label(
                    egui::RichText::new(format!("[{label}]:"))
                        .size(ctx.zoom.scaled(13.0))
                        .color(muted)
                        .strong(),
                );
                ui.vertical(|ui| {
                    for (i, inner) in blocks.iter().enumerate() {
                        if i > 0 {
                            ui.add_space(ctx.zoom.scaled(4.0));
                        }
                        render_block(ui, inner, ctx, depth + 1);
                    }
                });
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
                                .font(FontId::monospace(ctx.zoom.scaled(13.0)))
                                .color(ctx.palette.ui.text_muted.to_color32()),
                        );
                    });
            }
        }
    }
}

fn base_body_style(ctx: &RenderContext<'_>) -> InlineStyle {
    InlineStyle {
        font_size: ctx.zoom.scaled(15.0),
        color: ctx.palette.preview.text.to_color32(),
        ..InlineStyle::default()
    }
}

fn render_list(
    ui: &mut egui::Ui,
    start: Option<u64>,
    items: &[ListItem],
    ctx: &mut RenderContext<'_>,
    depth: usize,
) {
    let indent = ctx.zoom.scaled(18.0);
    let body_size = ctx.zoom.scaled(15.0);
    let marker_color = ctx.palette.ui.text_muted.to_color32();

    ui.vertical(|ui| {
        for (idx, item) in items.iter().enumerate() {
            if idx > 0 {
                ui.add_space(ctx.zoom.scaled(4.0));
            }
            ui.horizontal_top(|ui| {
                ui.add_space(indent * (depth.min(1) as f32 + 0.35));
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
                        render_block(ui, block, ctx, depth + 1);
                    }
                });
            });
        }
    });
}

fn render_blockquote(
    ui: &mut egui::Ui,
    blocks: &[Block],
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
                    egui::RichText::new(kind.label())
                        .size(ctx.zoom.scaled(13.5))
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
                render_block(ui, block, ctx, depth + 1);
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
    lang: Option<&str>,
    code: &str,
    ctx: &mut RenderContext<'_>,
) {
    let bg = ctx.palette.preview.code_block_bg.to_color32();
    let border = ctx.palette.preview.code_block_border.to_color32();
    let radius = ctx.zoom.scaled(6.0).round() as u8;
    let pad = ctx.zoom.scaled(10.0).round() as i8;
    let code_font = FontId::monospace(ctx.zoom.scaled(13.5));

    egui::Frame::NONE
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
                        .size(ctx.zoom.scaled(12.0))
                        .color(ctx.palette.ui.text_muted.to_color32())
                        .monospace(),
                );
                ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                    let copy_btn = ui.add(
                        egui::Button::new(
                            egui::RichText::new("Copy")
                                .size(ctx.zoom.scaled(11.5))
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

            let highlighted =
                ctx.syntax
                    .highlight_lines(code, lang, &ctx.palette.syntect_theme);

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

            egui::ScrollArea::horizontal()
                .id_salt(ui.next_auto_id())
                .show(ui, |ui| {
                    ui.add(egui::Label::new(job).selectable(true));
                });
        });
}

fn render_table(
    ui: &mut egui::Ui,
    alignments: &[Alignment],
    headers: &[Vec<Inline>],
    rows: &[Vec<Vec<Inline>>],
    ctx: &mut RenderContext<'_>,
) {
    let border_color = ctx.palette.preview.table_border.to_color32();
    let header_bg = ctx.palette.preview.table_header_bg.to_color32();
    let stripe_bg = ctx.palette.preview.table_stripe_bg.to_color32();
    let base_bg = ctx.palette.preview.bg.to_color32();

    let cell_pad_x = ctx.zoom.scaled(10.0);
    let cell_pad_y = ctx.zoom.scaled(6.0);
    let col_count = headers
        .len()
        .max(rows.iter().map(Vec::len).max().unwrap_or(0));

    if col_count == 0 {
        return;
    }

    egui::ScrollArea::horizontal()
        .id_salt(ui.next_auto_id())
        .show(ui, |ui| {
            let table_resp = egui::Frame::NONE
                .stroke(Stroke::new(1.0, border_color))
                .corner_radius(CornerRadius::same(ctx.zoom.scaled(4.0) as u8))
                .show(ui, |ui| {
                    egui::Grid::new(ui.next_auto_id())
                        .num_columns(col_count)
                        .spacing(Vec2::ZERO)
                        .show(ui, |ui| {
                            if !headers.is_empty() {
                                for col in 0..col_count {
                                    let cell_inlines = headers.get(col).map(Vec::as_slice).unwrap_or(&[]);
                                    let align = alignments.get(col).copied().unwrap_or(Alignment::None);
                                    render_table_cell(
                                        ui,
                                        cell_inlines,
                                        align,
                                        header_bg,
                                        border_color,
                                        cell_pad_x,
                                        cell_pad_y,
                                        true,
                                        ctx,
                                    );
                                }
                                ui.end_row();
                            }

                            for (row_idx, row) in rows.iter().enumerate() {
                                let row_bg = if row_idx % 2 == 1 { stripe_bg } else { base_bg };
                                for col in 0..col_count {
                                    let cell_inlines = row.get(col).map(Vec::as_slice).unwrap_or(&[]);
                                    let align = alignments.get(col).copied().unwrap_or(Alignment::None);
                                    render_table_cell(
                                        ui,
                                        cell_inlines,
                                        align,
                                        row_bg,
                                        border_color,
                                        cell_pad_x,
                                        cell_pad_y,
                                        false,
                                        ctx,
                                    );
                                }
                                ui.end_row();
                            }
                        });
                });
            let _ = table_resp;
        });
}

#[allow(clippy::too_many_arguments)]
fn render_table_cell(
    ui: &mut egui::Ui,
    inlines: &[Inline],
    alignment: Alignment,
    bg: Color32,
    border: Color32,
    pad_x: f32,
    pad_y: f32,
    is_header: bool,
    ctx: &mut RenderContext<'_>,
) {
    let egui_align = match alignment {
        Alignment::None | Alignment::Left => Align::LEFT,
        Alignment::Center => Align::Center,
        Alignment::Right => Align::RIGHT,
    };

    egui::Frame::NONE
        .fill(bg)
        .stroke(Stroke::new(0.5, border))
        .inner_margin(Margin::symmetric(pad_x.round() as i8, pad_y.round() as i8))
        .show(ui, |ui| {
            ui.with_layout(egui::Layout::top_down(egui_align), |ui| {
                let mut style = base_body_style(ctx);
                if is_header {
                    style.bold = true;
                    style.color = ctx.palette.preview.heading.to_color32();
                }
                render_inlines(ui, inlines, style, ctx);
            });
        });
}

fn render_image(
    ui: &mut egui::Ui,
    url: &str,
    alt: &str,
    title: &str,
    ctx: &mut RenderContext<'_>,
) {
    let uri = resolve_image_uri(url, ctx.base_dir);
    let max_w = ui.available_width().min(ctx.zoom.scaled(680.0)).max(40.0);
    let img = egui::Image::new(uri)
        .max_width(max_w)
        .corner_radius(CornerRadius::same(ctx.zoom.scaled(4.0).round() as u8));
    let resp = ui.add(img);
    if !title.is_empty() {
        resp.on_hover_text(title);
    } else if !alt.is_empty() {
        resp.on_hover_text(alt);
    }
    if !alt.is_empty() {
        ui.label(
            egui::RichText::new(alt)
                .size(ctx.zoom.scaled(12.5))
                .italics()
                .color(ctx.palette.ui.text_muted.to_color32()),
        );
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
    image: Option<(String, String, String)>,
}

fn render_inlines(
    ui: &mut egui::Ui,
    inlines: &[Inline],
    base_style: InlineStyle,
    ctx: &mut RenderContext<'_>,
) {
    if inlines.is_empty() {
        return;
    }

    let mut runs = Vec::new();
    flatten_inlines(inlines, base_style, None, "", &mut runs);

    let has_interactive = runs
        .iter()
        .any(|r| r.link_url.is_some() || r.image.is_some());

    if !has_interactive {
        let mut job = LayoutJob::default();
        for run in &runs {
            if run.hard_break {
                job.append("\n", 0.0, text_format_for_style(run.style, false, ctx));
            } else if !run.text.is_empty() {
                job.append(&run.text, 0.0, text_format_for_style(run.style, false, ctx));
            }
        }
        if !job.text.is_empty() {
            ui.add(egui::Label::new(job).selectable(true));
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

    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = Vec2::new(0.0, ctx.zoom.scaled(3.0));
        for run in runs {
            if let Some((url, alt, title)) = &run.image {
                render_image(ui, url, alt, title, ctx);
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
                    ui.label(job);
                }
            }
        }
    });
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
                    link_url: None,
                    link_title: String::new(),
                    hard_break: false,
                    image: Some((url.clone(), alt.clone(), title.clone())),
                });
            }
            Inline::SoftBreak => out.push(InlineRun {
                text: " ".to_owned(),
                style,
                link_url: link_url.map(str::to_owned),
                link_title: link_title.to_owned(),
                hard_break: false,
                image: None,
            }),
            Inline::HardBreak => out.push(InlineRun {
                text: String::new(),
                style,
                link_url: None,
                link_title: String::new(),
                hard_break: true,
                image: None,
            }),
            Inline::FootnoteRef(label) => out.push(InlineRun {
                text: format!("[{label}]"),
                style: InlineStyle {
                    font_size: style.font_size * 0.85,
                    bold: true,
                    ..style
                },
                link_url: link_url.map(str::to_owned),
                link_title: link_title.to_owned(),
                hard_break: false,
                image: None,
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
    let mut color = if is_link {
        ctx.palette.preview.link.to_color32()
    } else if style.code {
        ctx.palette.preview.inline_code_fg.to_color32()
    } else if style.bold {
        emphasize_color(style.color, ctx.palette.mode)
    } else {
        style.color
    };

    if style.strikethrough && !is_link {
        color = blend_color(color, ctx.palette.preview.bg.to_color32(), 0.3);
    }

    let font_id = if style.code {
        FontId::new(style.font_size * 0.92, FontFamily::Monospace)
    } else {
        FontId::new(style.font_size, FontFamily::Proportional)
    };

    let background = if style.code {
        ctx.palette.preview.inline_code_bg.to_color32()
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

    TextFormat {
        font_id,
        color,
        background,
        italics: style.italic,
        underline,
        strikethrough,
        extra_letter_spacing: if style.bold && !style.code { 0.15 } else { 0.0 },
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
