use egui::text::{LayoutJob, TextFormat};
use egui::{
    Align2, Button, Color32, CornerRadius, CursorIcon, FontFamily, FontId, Frame, Margin, Rect,
    RichText, ScrollArea, Sense, Stroke, StrokeKind, Ui, Vec2, pos2, vec2,
};

use crate::document::Document;
use crate::editor::diff::{LineDiffKind, diff_bar_color, diff_delete_color};
use crate::i18n::I18n;
use crate::model::{ThemeMode, ThemePalette, ZoomState};

use super::engine::{RowKind, SideBySideItem, UnifiedItem};
use super::{CompareLayout, CompareSession};

const OVERVIEW_BAR_W: f32 = 12.0;
const HEADER_BAR_H: f32 = 34.0;
const PANE_LABEL_H: f32 = 24.0;
const GUTTER_PAD_X: f32 = 8.0;
const CODE_PAD_X: f32 = 8.0;

#[derive(Debug, Clone)]
pub enum CompareAction {
    Close,
    PickFile,
    CompareWithSaved,
    CompareWithClipboard,
    ApplyHunkToCurrent { new_content: String },
    CopyPatch(String),
}

struct CompareColors {
    added_bg: Color32,
    added_inline_bg: Color32,
    added_bar: Color32,
    deleted_bg: Color32,
    deleted_inline_bg: Color32,
    deleted_bar: Color32,
    modified_bar: Color32,
    filler_bg: Color32,
    filler_stripe: Color32,
    collapsed_bg: Color32,
    active_hunk_border: Color32,
}

impl CompareColors {
    fn from_palette(palette: &ThemePalette) -> Self {
        match palette.mode {
            ThemeMode::Dark => Self {
                added_bg: Color32::from_rgba_unmultiplied(0x16, 0xc7, 0x64, 34),
                added_inline_bg: Color32::from_rgba_unmultiplied(0x1f, 0xd6, 0x72, 92),
                added_bar: diff_bar_color(LineDiffKind::Added, palette)
                    .unwrap_or(Color32::from_rgb(0x1f, 0xd6, 0x72)),
                deleted_bg: Color32::from_rgba_unmultiplied(0xff, 0x3b, 0x4e, 36),
                deleted_inline_bg: Color32::from_rgba_unmultiplied(0xff, 0x3b, 0x4e, 96),
                deleted_bar: diff_delete_color(palette),
                modified_bar: diff_bar_color(LineDiffKind::Modified, palette)
                    .unwrap_or(Color32::from_rgb(0xff, 0xa2, 0x1a)),
                filler_bg: Color32::from_rgba_unmultiplied(0x80, 0x80, 0x80, 18),
                filler_stripe: Color32::from_rgba_unmultiplied(0xff, 0xff, 0xff, 16),
                collapsed_bg: palette.ui.bg_elevated.to_color32(),
                active_hunk_border: palette.ui.accent.to_color32(),
            },
            ThemeMode::Light => Self {
                added_bg: Color32::from_rgba_unmultiplied(0x16, 0xc7, 0x64, 38),
                added_inline_bg: Color32::from_rgba_unmultiplied(0x0d, 0x9f, 0x4f, 88),
                added_bar: diff_bar_color(LineDiffKind::Added, palette)
                    .unwrap_or(Color32::from_rgb(0x0d, 0x9f, 0x4f)),
                deleted_bg: Color32::from_rgba_unmultiplied(0xd9, 0x1e, 0x36, 34),
                deleted_inline_bg: Color32::from_rgba_unmultiplied(0xd9, 0x1e, 0x36, 84),
                deleted_bar: diff_delete_color(palette),
                modified_bar: diff_bar_color(LineDiffKind::Modified, palette)
                    .unwrap_or(Color32::from_rgb(0xd9, 0x6b, 0x00)),
                filler_bg: Color32::from_rgba_unmultiplied(0x00, 0x00, 0x00, 14),
                filler_stripe: Color32::from_rgba_unmultiplied(0x00, 0x00, 0x00, 18),
                collapsed_bg: palette.ui.bg_elevated.to_color32(),
                active_hunk_border: palette.ui.accent.to_color32(),
            },
        }
    }
}

fn line_slice<'a>(text: &'a str, ranges: &[(usize, usize)], idx: usize) -> &'a str {
    ranges
        .get(idx)
        .and_then(|&(s, e)| text.get(s..e))
        .unwrap_or("")
}

fn digits_width(max_line: usize) -> usize {
    let mut n = max_line.max(1);
    let mut digits = 0usize;
    while n > 0 {
        digits += 1;
        n /= 10;
    }
    digits.max(3)
}

fn build_line_job(
    line: &str,
    spans: &[(usize, usize)],
    font_id: FontId,
    text_color: Color32,
    highlight_bg: Color32,
) -> LayoutJob {
    let mut job = LayoutJob::default();
    let base_fmt = TextFormat {
        font_id: font_id.clone(),
        color: text_color,
        ..Default::default()
    };

    if spans.is_empty() || line.is_empty() {
        job.append(line, 0.0, base_fmt);
        return job;
    }

    let hi_fmt = TextFormat {
        font_id,
        color: text_color,
        background: highlight_bg,
        ..Default::default()
    };

    let len = line.len();
    let mut cursor = 0usize;
    for &(raw_s, raw_e) in spans {
        let s = raw_s.min(len);
        let e = raw_e.min(len);
        if s >= e || s < cursor || !line.is_char_boundary(s) || !line.is_char_boundary(e) {
            continue;
        }
        if s > cursor {
            job.append(&line[cursor..s], 0.0, base_fmt.clone());
        }
        job.append(&line[s..e], 0.0, hi_fmt.clone());
        cursor = e;
    }
    if cursor < len {
        job.append(&line[cursor..], 0.0, base_fmt);
    }
    job
}

fn paint_filler_hatching(painter: &egui::Painter, rect: Rect, colors: &CompareColors) {
    painter.rect_filled(rect, CornerRadius::ZERO, colors.filler_bg);
    let step = 10.0f32;
    let h = rect.height();
    let mut x = rect.left() - h;
    let stroke = Stroke::new(1.0, colors.filler_stripe);
    while x < rect.right() {
        let p0 = pos2(x, rect.bottom());
        let p1 = pos2(x + h, rect.top());
        // Clip line endpoints to rect horizontally using painter clip (caller sets clip_rect).
        painter.line_segment([p0, p1], stroke);
        x += step;
    }
}

fn render_header_bar(
    ui: &mut Ui,
    session: &mut CompareSession,
    doc: &Document,
    palette: &ThemePalette,
    colors: &CompareColors,
    i18n: &I18n,
    actions: &mut Vec<CompareAction>,
) {
    let border_color = palette.ui.border.to_color32();
    let muted = palette.ui.text_muted.to_color32();
    let accent = palette.ui.accent.to_color32();

    Frame::new()
        .fill(palette.ui.bg_toolbar.to_color32())
        .inner_margin(Margin::symmetric(10, 4))
        .stroke(Stroke::NONE)
        .show(ui, |ui| {
            ui.set_min_height(HEADER_BAR_H - 8.0);
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = vec2(6.0, 4.0);

                // Pick comparison source buttons
                if ui
                    .button(i18n.t("compare.pick_file"))
                    .on_hover_text(i18n.t("compare.pick_file_tooltip"))
                    .clicked()
                {
                    actions.push(CompareAction::PickFile);
                }

                if ui
                    .button(i18n.t("compare.swap"))
                    .on_hover_text(i18n.t("compare.swap_tooltip"))
                    .clicked()
                {
                    session.swapped = !session.swapped;
                    session.reset_navigation();
                }

                ui.separator();

                // Stats badge
                let stats = session.diff.stats;
                if stats.is_identical() {
                    ui.label(
                        RichText::new(i18n.t("compare.identical"))
                            .small()
                            .strong()
                            .color(colors.added_bar),
                    );
                } else {
                    ui.label(
                        RichText::new(format!("+{}", stats.added))
                            .small()
                            .strong()
                            .color(colors.added_bar),
                    );
                    ui.label(
                        RichText::new(format!("-{}", stats.deleted))
                            .small()
                            .strong()
                            .color(colors.deleted_bar),
                    );
                    if stats.modified > 0 {
                        ui.label(
                            RichText::new(format!("~{}", stats.modified))
                                .small()
                                .strong()
                                .color(colors.modified_bar),
                        );
                    }
                }

                ui.separator();

                // Hunk navigation
                let hunk_count = session.diff.hunks.len();
                let nav_enabled = hunk_count > 0;
                let nav_fg = palette.ui.text_primary.to_color32();
                if ui
                    .add_enabled(
                        nav_enabled,
                        Button::new(crate::ui_icons::atom(
                            crate::ui_icons::UiIcon::ChevronUp,
                            13.0,
                            nav_fg,
                        )),
                    )
                    .on_hover_text(i18n.t("compare.prev_change"))
                    .clicked()
                {
                    session.prev_hunk();
                }
                if ui
                    .add_enabled(
                        nav_enabled,
                        Button::new(crate::ui_icons::atom(
                            crate::ui_icons::UiIcon::ChevronDown,
                            13.0,
                            nav_fg,
                        )),
                    )
                    .on_hover_text(i18n.t("compare.next_change"))
                    .clicked()
                {
                    session.next_hunk();
                }
                let counter_text = if hunk_count == 0 {
                    "0 / 0".to_owned()
                } else {
                    format!("{} / {}", session.active_hunk + 1, hunk_count)
                };
                ui.label(RichText::new(counter_text).small().color(muted));

                ui.separator();

                // Layout toggle: Side-by-Side / Unified
                let sbs_active = session.layout == CompareLayout::SideBySide;
                if ui
                    .selectable_label(sbs_active, i18n.t("compare.side_by_side"))
                    .clicked()
                {
                    session.layout = CompareLayout::SideBySide;
                }
                if ui
                    .selectable_label(!sbs_active, i18n.t("compare.unified"))
                    .clicked()
                {
                    session.layout = CompareLayout::Unified;
                }

                ui.separator();

                // Filter toggles
                if ui
                    .selectable_label(session.only_changes, i18n.t("compare.only_changes"))
                    .on_hover_text(i18n.t("compare.only_changes_tooltip"))
                    .clicked()
                {
                    session.only_changes = !session.only_changes;
                }

                if ui
                    .selectable_label(
                        session.options.ignore_whitespace,
                        i18n.t("compare.ignore_whitespace"),
                    )
                    .on_hover_text(i18n.t("compare.ignore_whitespace_tooltip"))
                    .clicked()
                {
                    session.options.ignore_whitespace = !session.options.ignore_whitespace;
                    session.reset_navigation();
                }

                ui.separator();

                if ui
                    .add_enabled(
                        !stats.is_identical(),
                        Button::new(i18n.t("compare.copy_patch")),
                    )
                    .on_hover_text(i18n.t("compare.copy_patch_tooltip"))
                    .clicked()
                {
                    actions.push(CompareAction::CopyPatch(session.build_patch(doc, i18n)));
                }

                // Right-aligned Close button
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui
                        .add(
                            Button::new(
                                RichText::new(i18n.t("compare.close")).color(accent),
                            ),
                        )
                        .on_hover_text(i18n.t("compare.close_tooltip"))
                        .clicked()
                    {
                        actions.push(CompareAction::Close);
                    }
                    if session.diff.truncated {
                        ui.label(
                            RichText::new(i18n.t("compare.truncated"))
                                .small()
                                .color(palette.ui.warning.to_color32()),
                        );
                    }
                });
            });
        });

    let sep_y = ui.cursor().top();
    let full = ui.available_rect_before_wrap();
    ui.painter().line_segment(
        [pos2(full.left(), sep_y), pos2(full.right(), sep_y)],
        Stroke::new(1.0, border_color),
    );
}

fn render_pane_labels(
    ui: &mut Ui,
    session: &CompareSession,
    doc: &Document,
    palette: &ThemePalette,
    i18n: &I18n,
    body_width: f32,
) {
    let (left_label, right_label) = session.left_and_right_labels(doc, i18n);
    let (left_tip, right_tip) = session.left_and_right_tooltips(doc, i18n);
    let bg = palette.ui.bg_panel.to_color32();
    let border = palette.ui.border.to_color32();
    let text_col = palette.ui.text_primary.to_color32();
    let muted = palette.ui.text_muted.to_color32();

    let (rect, _) = ui.allocate_exact_size(vec2(body_width, PANE_LABEL_H), Sense::hover());
    let painter = ui.painter();
    painter.rect_filled(rect, CornerRadius::ZERO, bg);

    let font = FontId::proportional(12.0);
    match session.layout {
        CompareLayout::SideBySide => {
            let half = ((rect.width() - OVERVIEW_BAR_W) * 0.5).max(40.0);
            let left_rect = Rect::from_min_max(rect.min, pos2(rect.left() + half, rect.bottom()));
            let right_rect = Rect::from_min_max(
                pos2(rect.left() + half, rect.top()),
                pos2(rect.right() - OVERVIEW_BAR_W, rect.bottom()),
            );

            painter.with_clip_rect(left_rect).text(
                pos2(left_rect.left() + 10.0, left_rect.center().y),
                Align2::LEFT_CENTER,
                &left_label,
                font.clone(),
                text_col,
            );
            painter.with_clip_rect(right_rect).text(
                pos2(right_rect.left() + 10.0, right_rect.center().y),
                Align2::LEFT_CENTER,
                &right_label,
                font,
                text_col,
            );
            painter.line_segment(
                [pos2(left_rect.right(), rect.top()), pos2(left_rect.right(), rect.bottom())],
                Stroke::new(1.0, border),
            );

            let _ = ui
                .interact(left_rect, ui.scope_id().with("cmp_left_hdr"), Sense::hover())
                .on_hover_text(left_tip);
            let _ = ui
                .interact(right_rect, ui.scope_id().with("cmp_right_hdr"), Sense::hover())
                .on_hover_text(right_tip);
        }
        CompareLayout::Unified => {
            let label = format!("{left_label}  →  {right_label}");
            painter.with_clip_rect(rect).text(
                pos2(rect.left() + 10.0, rect.center().y),
                Align2::LEFT_CENTER,
                label,
                font,
                muted,
            );
        }
    }

    painter.line_segment(
        [pos2(rect.left(), rect.bottom()), pos2(rect.right(), rect.bottom())],
        Stroke::new(1.0, border),
    );
}

fn find_hunk_starting_at(session: &CompareSession, row_idx: usize) -> Option<usize> {
    session
        .diff
        .hunks
        .binary_search_by_key(&row_idx, |h| h.row_start)
        .ok()
}

fn render_overview_strip(
    ui: &mut Ui,
    strip_rect: Rect,
    session: &mut CompareSession,
    palette: &ThemePalette,
    colors: &CompareColors,
) {
    let painter = ui.painter();
    painter.rect_filled(strip_rect, CornerRadius::ZERO, palette.editor.gutter_bg.to_color32());
    painter.line_segment(
        [
            pos2(strip_rect.left(), strip_rect.top()),
            pos2(strip_rect.left(), strip_rect.bottom()),
        ],
        Stroke::new(1.0, palette.ui.border.to_color32()),
    );

    let total_rows = session.diff.rows.len().max(1) as f32;
    let h = strip_rect.height().max(1.0);

    for (h_idx, hunk) in session.diff.hunks.iter().enumerate() {
        let y0 = strip_rect.top() + (hunk.row_start as f32 / total_rows) * h;
        let y1 = (strip_rect.top() + (hunk.row_end as f32 / total_rows) * h).max(y0 + 3.0);
        let tick = Rect::from_min_max(
            pos2(strip_rect.left() + 2.0, y0),
            pos2(strip_rect.right() - 2.0, y1.min(strip_rect.bottom())),
        );
        let col = if hunk.left_count > 0 && hunk.right_count > 0 {
            colors.modified_bar
        } else if hunk.right_count > 0 {
            colors.added_bar
        } else {
            colors.deleted_bar
        };
        painter.rect_filled(tick, CornerRadius::same(1), col);
        if h_idx == session.active_hunk {
            painter.rect_stroke(
                tick.expand(1.0),
                CornerRadius::same(1),
                Stroke::new(1.0, colors.active_hunk_border),
                StrokeKind::Outside,
            );
        }
    }

    let resp = ui.interact(
        strip_rect,
        ui.scope_id().with("cmp_overview_strip"),
        Sense::click(),
    );
    if resp.clicked()
        && let Some(pos) = resp.interact_pointer_pos()
        && !session.diff.hunks.is_empty()
    {
        let frac = ((pos.y - strip_rect.top()) / h).clamp(0.0, 1.0);
        let target_row = (frac * total_rows) as usize;
        // Jump to nearest hunk
        let nearest = session
            .diff
            .hunks
            .iter()
            .enumerate()
            .min_by_key(|(_, hk)| {
                let mid = (hk.row_start + hk.row_end) / 2;
                mid.abs_diff(target_row)
            })
            .map(|(i, _)| i);
        if let Some(idx) = nearest {
            session.active_hunk = idx;
            session.pending_scroll_to_hunk = Some(idx);
        }
    }
}

pub fn render_compare_view(
    ui: &mut Ui,
    session: &mut CompareSession,
    doc: &Document,
    palette: &ThemePalette,
    zoom: ZoomState,
    show_line_numbers: bool,
    editor_font_family: &FontFamily,
    i18n: &I18n,
) -> Vec<CompareAction> {
    let mut actions = Vec::new();
    session.ensure_up_to_date(doc);

    let colors = CompareColors::from_palette(palette);
    let avail = ui.available_rect_before_wrap();
    ui.painter()
        .rect_filled(avail, CornerRadius::ZERO, palette.editor.bg.to_color32());

    // 1. Header controls bar
    render_header_bar(ui, session, doc, palette, &colors, i18n, &mut actions);

    // 2. Pane title bar
    let body_width = ui.available_width();
    render_pane_labels(ui, session, doc, palette, i18n, body_width);

    // 3. Diff body + overview strip
    let body_rect = ui.available_rect_before_wrap();
    let content_rect = Rect::from_min_max(
        body_rect.min,
        pos2((body_rect.right() - OVERVIEW_BAR_W).max(body_rect.left() + 1.0), body_rect.bottom()),
    );
    let strip_rect = Rect::from_min_max(
        pos2(content_rect.right(), body_rect.top()),
        body_rect.max,
    );

    let font_size = (14.0 * zoom.factor).clamp(9.0, 32.0);
    let row_height = (font_size * 1.48).ceil();
    let code_font = FontId::new(font_size, editor_font_family.clone());
    let gutter_font = FontId::new((font_size * 0.85).max(9.0), editor_font_family.clone());

    let char_w = ui.fonts_mut(|f| f.glyph_width(&gutter_font, '0')).max(6.0);
    let max_lines = session
        .diff
        .left_line_count
        .max(session.diff.right_line_count)
        .max(1);
    let gutter_w = if show_line_numbers {
        (digits_width(max_lines) as f32 * char_w + GUTTER_PAD_X * 2.0).ceil()
    } else {
        10.0
    };

    let mut expand_request: Option<(usize, usize)> = None;
    let mut apply_hunk_idx: Option<usize> = None;

    let scroll_to_item = session
        .pending_scroll_to_hunk
        .take()
        .and_then(|h| session.display_index_for_hunk(h));

    let total_items = match session.layout {
        CompareLayout::SideBySide => session.sbs_items.len(),
        CompareLayout::Unified => session.unified_items.len(),
    };

    // Borrow left/right texts once for the frame (immutable borrow of doc + session.source).
    let mut scroll_area = ScrollArea::vertical()
        .id_salt("mymd_compare_scroll")
        .auto_shrink([false, false]);
    if let Some(target_idx) = scroll_to_item {
        let target_y = (target_idx as f32 * row_height - content_rect.height() * 0.25).max(0.0);
        scroll_area = scroll_area.vertical_scroll_offset(target_y);
    }

    // Handle Shift+Wheel horizontal scroll inside the diff pane.
    if ui.rect_contains_pointer(content_rect) {
        let (dx, shift) = ui.input(|i| (i.smooth_scroll_delta.x, i.modifiers.shift));
        if dx.abs() > 0.1 {
            session.scroll_x = (session.scroll_x - dx).max(0.0);
        } else if shift {
            let dy = ui.input(|i| i.smooth_scroll_delta.y);
            if dy.abs() > 0.1 {
                session.scroll_x = (session.scroll_x - dy).max(0.0);
            }
        }
    }

    let scroll_x = session.scroll_x;
    let active_hunk_range = session
        .diff
        .hunks
        .get(session.active_hunk)
        .map(|h| (h.row_start, h.row_end));

    let mut content_ui = ui.new_child(
        egui::UiBuilder::new()
            .id_salt("mymd_compare_body")
            .max_rect(content_rect),
    );
    content_ui.set_clip_rect(content_rect);

    scroll_area.show_rows(&mut content_ui, row_height, total_items, |ui, item_range| {
        ui.spacing_mut().item_spacing = Vec2::ZERO;
        let (left_text, right_text) = session.left_and_right_text(doc);
        let row_w = ui.available_width().max(100.0);
        let border = palette.ui.border.to_color32();
        let gutter_bg = palette.editor.gutter_bg.to_color32();
        let gutter_text = palette.editor.gutter_text.to_color32();
        let editor_text = palette.editor.text.to_color32();
        let accent = palette.ui.accent.to_color32();

        match session.layout {
            CompareLayout::SideBySide => {
                let half_w = (row_w * 0.5).floor();
                for idx in item_range {
                    let Some(&item) = session.sbs_items.get(idx) else {
                        continue;
                    };
                    let (row_rect, _) =
                        ui.allocate_exact_size(vec2(row_w, row_height), Sense::hover());

                    match item {
                        SideBySideItem::Collapsed { start_row, end_row } => {
                            let hidden = end_row.saturating_sub(start_row);
                            let resp = ui
                                .interact(
                                    row_rect,
                                    ui.scope_id().with(("cmp_exp", start_row, end_row)),
                                    Sense::click(),
                                )
                                .on_hover_cursor(CursorIcon::PointingHand);
                            let bg = if resp.hovered() {
                                palette.ui.hover_bg.to_color32()
                            } else {
                                colors.collapsed_bg
                            };
                            let p = ui.painter();
                            p.rect_filled(row_rect, CornerRadius::ZERO, bg);
                            p.text(
                                row_rect.center(),
                                Align2::CENTER_CENTER,
                                format!(
                                    "⋯  {} ({})  ⋯",
                                    i18n.t("compare.expand_unchanged"),
                                    hidden
                                ),
                                FontId::proportional(11.5),
                                accent,
                            );
                            if resp.clicked() {
                                expand_request = Some((start_row, end_row));
                            }
                        }
                        SideBySideItem::Row(row_idx) => {
                            let row = &session.diff.rows[row_idx];
                            let left_rect = Rect::from_min_max(
                                row_rect.min,
                                pos2(row_rect.left() + half_w, row_rect.bottom()),
                            );
                            let right_rect = Rect::from_min_max(
                                pos2(row_rect.left() + half_w, row_rect.top()),
                                row_rect.max,
                            );

                            let left_gutter = Rect::from_min_max(
                                left_rect.min,
                                pos2(left_rect.left() + gutter_w, left_rect.bottom()),
                            );
                            let left_code = Rect::from_min_max(
                                pos2(left_gutter.right(), left_rect.top()),
                                left_rect.max,
                            );
                            let right_gutter = Rect::from_min_max(
                                right_rect.min,
                                pos2(right_rect.left() + gutter_w, right_rect.bottom()),
                            );
                            let right_code = Rect::from_min_max(
                                pos2(right_gutter.right(), right_rect.top()),
                                right_rect.max,
                            );

                            let p = ui.painter();
                            // Gutter backgrounds
                            p.rect_filled(left_gutter, CornerRadius::ZERO, gutter_bg);
                            p.rect_filled(right_gutter, CornerRadius::ZERO, gutter_bg);

                            // Side backgrounds & accent bars
                            let (l_bg, r_bg, bar_col) = match row.kind {
                                RowKind::Equal => (None, None, None),
                                RowKind::Deleted => {
                                    (Some(colors.deleted_bg), None, Some(colors.deleted_bar))
                                }
                                RowKind::Added => {
                                    (None, Some(colors.added_bg), Some(colors.added_bar))
                                }
                                RowKind::Modified => (
                                    Some(colors.deleted_bg),
                                    Some(colors.added_bg),
                                    Some(colors.modified_bar),
                                ),
                            };

                            if let Some(bg) = l_bg {
                                p.rect_filled(left_code, CornerRadius::ZERO, bg);
                            } else if row.left_line.is_none() {
                                paint_filler_hatching(&p.with_clip_rect(left_code), left_code, &colors);
                            }

                            if let Some(bg) = r_bg {
                                p.rect_filled(right_code, CornerRadius::ZERO, bg);
                            } else if row.right_line.is_none() {
                                paint_filler_hatching(&p.with_clip_rect(right_code), right_code, &colors);
                            }

                            if let Some(bar) = bar_col {
                                if row.left_line.is_some() {
                                    p.rect_filled(
                                        Rect::from_min_max(
                                            left_gutter.min,
                                            pos2(left_gutter.left() + 3.0, left_gutter.bottom()),
                                        ),
                                        CornerRadius::ZERO,
                                        bar,
                                    );
                                }
                                if row.right_line.is_some() {
                                    p.rect_filled(
                                        Rect::from_min_max(
                                            right_gutter.min,
                                            pos2(right_gutter.left() + 3.0, right_gutter.bottom()),
                                        ),
                                        CornerRadius::ZERO,
                                        bar,
                                    );
                                }
                            }

                            // Active hunk top/bottom highlight border
                            if let Some((hs, he)) = active_hunk_range {
                                if row_idx == hs {
                                    p.line_segment(
                                        [row_rect.left_top(), row_rect.right_top()],
                                        Stroke::new(1.5, colors.active_hunk_border),
                                    );
                                }
                                if row_idx + 1 == he {
                                    p.line_segment(
                                        [row_rect.left_bottom(), row_rect.right_bottom()],
                                        Stroke::new(1.5, colors.active_hunk_border),
                                    );
                                }
                            }

                            // Line numbers
                            if show_line_numbers {
                                if let Some(l_idx) = row.left_line {
                                    p.text(
                                        pos2(left_gutter.right() - GUTTER_PAD_X, left_gutter.center().y),
                                        Align2::RIGHT_CENTER,
                                        (l_idx + 1).to_string(),
                                        gutter_font.clone(),
                                        gutter_text,
                                    );
                                }
                                if let Some(r_idx) = row.right_line {
                                    p.text(
                                        pos2(right_gutter.right() - GUTTER_PAD_X, right_gutter.center().y),
                                        Align2::RIGHT_CENTER,
                                        (r_idx + 1).to_string(),
                                        gutter_font.clone(),
                                        gutter_text,
                                    );
                                }
                            }

                            // Code text with intraline highlight spans
                            if let Some(l_idx) = row.left_line {
                                let text = line_slice(left_text, &session.left_ranges, l_idx);
                                let job = build_line_job(
                                    text,
                                    &row.left_spans,
                                    code_font.clone(),
                                    editor_text,
                                    colors.deleted_inline_bg,
                                );
                                let galley = p.layout_job(job);
                                let y = left_code.center().y - galley.size().y * 0.5;
                                p.with_clip_rect(left_code).galley(
                                    pos2(left_code.left() + CODE_PAD_X - scroll_x, y),
                                    galley,
                                    editor_text,
                                );
                            }
                            if let Some(r_idx) = row.right_line {
                                let text = line_slice(right_text, &session.right_ranges, r_idx);
                                let job = build_line_job(
                                    text,
                                    &row.right_spans,
                                    code_font.clone(),
                                    editor_text,
                                    colors.added_inline_bg,
                                );
                                let galley = p.layout_job(job);
                                let y = right_code.center().y - galley.size().y * 0.5;
                                p.with_clip_rect(right_code).galley(
                                    pos2(right_code.left() + CODE_PAD_X - scroll_x, y),
                                    galley,
                                    editor_text,
                                );
                            }

                            // Center divider
                            p.line_segment(
                                [left_rect.right_top(), left_rect.right_bottom()],
                                Stroke::new(1.0, border),
                            );

                            // Per-hunk "Apply to Current" button on first row of each hunk
                            if let Some(hunk_idx) = find_hunk_starting_at(session, row_idx) {
                                let btn_w = 22.0;
                                let btn_h = (row_height - 2.0).max(14.0);
                                let btn_rect = Rect::from_center_size(
                                    pos2(left_rect.right(), row_rect.center().y),
                                    vec2(btn_w, btn_h),
                                );
                                let resp = ui
                                    .interact(
                                        btn_rect,
                                        ui.scope_id().with(("cmp_apply", hunk_idx)),
                                        Sense::click(),
                                    )
                                    .on_hover_cursor(CursorIcon::PointingHand)
                                    .on_hover_text(i18n.t("compare.apply_hunk_tooltip"));
                                let bg = if resp.hovered() {
                                    accent
                                } else {
                                    palette.ui.bg_elevated.to_color32()
                                };
                                let fg = if resp.hovered() {
                                    palette.ui.accent_text.to_color32()
                                } else {
                                    palette.ui.text_primary.to_color32()
                                };
                                let arrow_icon = if session.swapped {
                                    crate::ui_icons::UiIcon::ArrowLeft
                                } else {
                                    crate::ui_icons::UiIcon::ArrowRight
                                };
                                p.rect_filled(btn_rect, CornerRadius::same(3), bg);
                                p.rect_stroke(
                                    btn_rect,
                                    CornerRadius::same(3),
                                    Stroke::new(1.0, border),
                                    StrokeKind::Inside,
                                );
                                crate::ui_icons::paint(ui, arrow_icon, btn_rect.center(), 12.0, fg);
                                if resp.clicked() {
                                    apply_hunk_idx = Some(hunk_idx);
                                }
                            }
                        }
                    }
                }
            }
            CompareLayout::Unified => {
                let sign_w = 18.0;
                let dual_gutter_w = if show_line_numbers { gutter_w * 2.0 } else { 0.0 };
                for idx in item_range {
                    let Some(&item) = session.unified_items.get(idx) else {
                        continue;
                    };
                    let (row_rect, _) =
                        ui.allocate_exact_size(vec2(row_w, row_height), Sense::hover());

                    match item {
                        UnifiedItem::Collapsed { start_row, end_row } => {
                            let hidden = end_row.saturating_sub(start_row);
                            let resp = ui
                                .interact(
                                    row_rect,
                                    ui.scope_id().with(("cmp_u_exp", start_row, end_row)),
                                    Sense::click(),
                                )
                                .on_hover_cursor(CursorIcon::PointingHand);
                            let bg = if resp.hovered() {
                                palette.ui.hover_bg.to_color32()
                            } else {
                                colors.collapsed_bg
                            };
                            let p = ui.painter();
                            p.rect_filled(row_rect, CornerRadius::ZERO, bg);
                            p.text(
                                row_rect.center(),
                                Align2::CENTER_CENTER,
                                format!(
                                    "⋯  {} ({})  ⋯",
                                    i18n.t("compare.expand_unchanged"),
                                    hidden
                                ),
                                FontId::proportional(11.5),
                                accent,
                            );
                            if resp.clicked() {
                                expand_request = Some((start_row, end_row));
                            }
                        }
                        UnifiedItem::Equal {
                            left_line,
                            right_line,
                            ..
                        } => {
                            let gutter_rect = Rect::from_min_max(
                                row_rect.min,
                                pos2(row_rect.left() + dual_gutter_w + sign_w, row_rect.bottom()),
                            );
                            let code_rect = Rect::from_min_max(
                                pos2(gutter_rect.right(), row_rect.top()),
                                row_rect.max,
                            );
                            let p = ui.painter();
                            p.rect_filled(gutter_rect, CornerRadius::ZERO, gutter_bg);
                            if show_line_numbers {
                                p.text(
                                    pos2(row_rect.left() + gutter_w - GUTTER_PAD_X, row_rect.center().y),
                                    Align2::RIGHT_CENTER,
                                    (left_line + 1).to_string(),
                                    gutter_font.clone(),
                                    gutter_text,
                                );
                                p.text(
                                    pos2(
                                        row_rect.left() + dual_gutter_w - GUTTER_PAD_X,
                                        row_rect.center().y,
                                    ),
                                    Align2::RIGHT_CENTER,
                                    (right_line + 1).to_string(),
                                    gutter_font.clone(),
                                    gutter_text,
                                );
                            }
                            let text = line_slice(left_text, &session.left_ranges, left_line);
                            let job = build_line_job(
                                text,
                                &[],
                                code_font.clone(),
                                editor_text,
                                Color32::TRANSPARENT,
                            );
                            let galley = p.layout_job(job);
                            let y = code_rect.center().y - galley.size().y * 0.5;
                            p.with_clip_rect(code_rect).galley(
                                pos2(code_rect.left() + CODE_PAD_X - scroll_x, y),
                                galley,
                                editor_text,
                            );
                        }
                        UnifiedItem::Deleted {
                            row_idx,
                            left_line,
                            from_modified,
                        } => {
                            let gutter_rect = Rect::from_min_max(
                                row_rect.min,
                                pos2(row_rect.left() + dual_gutter_w + sign_w, row_rect.bottom()),
                            );
                            let code_rect = Rect::from_min_max(
                                pos2(gutter_rect.right(), row_rect.top()),
                                row_rect.max,
                            );
                            let p = ui.painter();
                            p.rect_filled(gutter_rect, CornerRadius::ZERO, gutter_bg);
                            p.rect_filled(code_rect, CornerRadius::ZERO, colors.deleted_bg);
                            p.rect_filled(
                                Rect::from_min_max(
                                    gutter_rect.min,
                                    pos2(gutter_rect.left() + 3.0, gutter_rect.bottom()),
                                ),
                                CornerRadius::ZERO,
                                colors.deleted_bar,
                            );
                            if show_line_numbers {
                                p.text(
                                    pos2(row_rect.left() + gutter_w - GUTTER_PAD_X, row_rect.center().y),
                                    Align2::RIGHT_CENTER,
                                    (left_line + 1).to_string(),
                                    gutter_font.clone(),
                                    gutter_text,
                                );
                            }
                            p.text(
                                pos2(row_rect.left() + dual_gutter_w + sign_w * 0.5, row_rect.center().y),
                                Align2::CENTER_CENTER,
                                "-",
                                code_font.clone(),
                                colors.deleted_bar,
                            );
                            let text = line_slice(left_text, &session.left_ranges, left_line);
                            let spans = if from_modified {
                                session.diff.rows[row_idx].left_spans.as_slice()
                            } else {
                                &[]
                            };
                            let job = build_line_job(
                                text,
                                spans,
                                code_font.clone(),
                                editor_text,
                                colors.deleted_inline_bg,
                            );
                            let galley = p.layout_job(job);
                            let y = code_rect.center().y - galley.size().y * 0.5;
                            p.with_clip_rect(code_rect).galley(
                                pos2(code_rect.left() + CODE_PAD_X - scroll_x, y),
                                galley,
                                editor_text,
                            );
                        }
                        UnifiedItem::Added {
                            row_idx,
                            right_line,
                            from_modified,
                        } => {
                            let gutter_rect = Rect::from_min_max(
                                row_rect.min,
                                pos2(row_rect.left() + dual_gutter_w + sign_w, row_rect.bottom()),
                            );
                            let code_rect = Rect::from_min_max(
                                pos2(gutter_rect.right(), row_rect.top()),
                                row_rect.max,
                            );
                            let p = ui.painter();
                            p.rect_filled(gutter_rect, CornerRadius::ZERO, gutter_bg);
                            p.rect_filled(code_rect, CornerRadius::ZERO, colors.added_bg);
                            p.rect_filled(
                                Rect::from_min_max(
                                    gutter_rect.min,
                                    pos2(gutter_rect.left() + 3.0, gutter_rect.bottom()),
                                ),
                                CornerRadius::ZERO,
                                colors.added_bar,
                            );
                            if show_line_numbers {
                                p.text(
                                    pos2(
                                        row_rect.left() + dual_gutter_w - GUTTER_PAD_X,
                                        row_rect.center().y,
                                    ),
                                    Align2::RIGHT_CENTER,
                                    (right_line + 1).to_string(),
                                    gutter_font.clone(),
                                    gutter_text,
                                );
                            }
                            p.text(
                                pos2(row_rect.left() + dual_gutter_w + sign_w * 0.5, row_rect.center().y),
                                Align2::CENTER_CENTER,
                                "+",
                                code_font.clone(),
                                colors.added_bar,
                            );
                            let text = line_slice(right_text, &session.right_ranges, right_line);
                            let spans = if from_modified {
                                session.diff.rows[row_idx].right_spans.as_slice()
                            } else {
                                &[]
                            };
                            let job = build_line_job(
                                text,
                                spans,
                                code_font.clone(),
                                editor_text,
                                colors.added_inline_bg,
                            );
                            let galley = p.layout_job(job);
                            let y = code_rect.center().y - galley.size().y * 0.5;
                            p.with_clip_rect(code_rect).galley(
                                pos2(code_rect.left() + CODE_PAD_X - scroll_x, y),
                                galley,
                                editor_text,
                            );
                        }
                    }
                }
            }
        }
    });

    // Overview minimap strip
    render_overview_strip(ui, strip_rect, session, palette, &colors);

    if let Some((s, e)) = expand_request {
        session.expand_range(s, e);
    }
    if let Some(hunk_idx) = apply_hunk_idx
        && let Some(new_content) = session.apply_hunk_to_current(doc, hunk_idx)
    {
        actions.push(CompareAction::ApplyHunkToCurrent { new_content });
    }

    actions
}
