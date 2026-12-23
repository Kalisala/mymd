use std::cmp::Ordering;

use egui::{Align2, CornerRadius, FontFamily, FontId, Margin, Pos2, Rect, Sense, Stroke, Vec2};

use crate::bidi::{self, TextDir};
use crate::editor::diff::{
    LineDiffKind, SourceDiffIndex, blend_diff_bg, diff_bg_pattern_shape, paint_diff_bar,
    paint_diff_deletion_ribbon,
};
use crate::i18n::I18n;
use crate::model::{StructuredPreviewAction, ThemePalette, ZoomState};
use crate::structured::model::{StructuredMenuContext, TableColumn, TableDataset};
use crate::structured::{
    blend_color, preview_data_family, preview_prose_family, render_filter_text_edit_context_menu,
    render_structured_common_menu_items, scaled_font,
};
use crate::toolbar::{ui_galley, ui_menu_text, ui_widget_text, with_tooltip};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SortDir {
    Asc,
    Desc,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum TableUiCmd {
    SetSort(Option<(usize, SortDir)>),
    SetFilter(String),
    ClearFilter,
}

#[derive(Debug, Default)]
pub struct TableViewState {
    selected_dataset_idx: usize,
    search_query: String,
    sort_col: Option<(usize, SortDir)>,
    cached_doc_version: Option<u64>,
    base_widths_key: Option<(u64, usize, String)>,
    base_col_widths: Vec<f32>,
    filter_sort_key: Option<(u64, usize, String, Option<(usize, SortDir)>)>,
    filtered_sorted_indices: Vec<usize>,
    highlighted_cell: Option<(usize, usize, Option<usize>)>,
    pending_scroll_row: Option<usize>,
    pending_scroll_col: Option<usize>,
}

impl TableViewState {
    pub fn reveal_byte_offset(&mut self, tables: &[TableDataset], byte_offset: usize) -> bool {
        if tables.is_empty() {
            return false;
        }
        // Score candidates: prefer exact cell hit in specialized dataset > exact row hit > closest preceding row.
        let mut best: Option<(u8, usize, usize, usize, Option<usize>)> = None;
        for (ds_idx, ds) in tables.iter().enumerate() {
            let is_fallback_ds = matches!(ds.id.as_str(), "properties" | "all_elements");
            let spec_bonus: u8 = if is_fallback_ds { 0 } else { 1 };

            for r in 0..ds.rows.len() {
                let row_start = ds.row_byte_offsets.get(r).copied().unwrap_or(0);
                let row_end = ds.row_byte_ends.get(r).copied().unwrap_or(row_start).max(row_start);

                // Check exact cell match first.
                let mut matched_col: Option<usize> = None;
                let mut cell_span = usize::MAX;
                if let Some(cell_ranges) = ds.cell_byte_ranges.get(r) {
                    for (c, &(cs, ce)) in cell_ranges.iter().enumerate() {
                        if ce > cs && byte_offset >= cs && byte_offset <= ce {
                            let span = ce - cs;
                            if span < cell_span {
                                cell_span = span;
                                matched_col = Some(c);
                            }
                        }
                    }
                }

                let (rank, span_or_dist) = if matched_col.is_some() {
                    (4 + spec_bonus, cell_span)
                } else if byte_offset >= row_start && byte_offset <= row_end && row_end > row_start {
                    (2 + spec_bonus, row_end - row_start)
                } else if row_start <= byte_offset {
                    (spec_bonus, byte_offset - row_start)
                } else {
                    continue;
                };

                let is_better = match best {
                    None => true,
                    Some((b_rank, b_dist, _, _, _)) => {
                        rank > b_rank || (rank == b_rank && span_or_dist < b_dist)
                    }
                };
                if is_better {
                    best = Some((rank, span_or_dist, ds_idx, r, matched_col));
                }
            }
        }

        let Some((_, _, ds_idx, src_row_idx, col_opt)) = best else {
            return false;
        };

        if self.selected_dataset_idx != ds_idx {
            self.selected_dataset_idx = ds_idx;
            self.sort_col = None;
            self.base_widths_key = None;
        }

        // Clear filter if it would hide the target row.
        if !self.search_query.trim().is_empty() {
            let q = self.search_query.trim().to_lowercase();
            let row_matches = tables[ds_idx]
                .rows
                .get(src_row_idx)
                .is_some_and(|row| row.iter().any(|c| c.to_lowercase().contains(&q)));
            if !row_matches {
                self.search_query.clear();
            }
        }

        self.filter_sort_key = None;
        self.highlighted_cell = Some((ds_idx, src_row_idx, col_opt));
        self.pending_scroll_row = Some(src_row_idx);
        self.pending_scroll_col = col_opt;
        true
    }

    #[allow(clippy::too_many_arguments)]
    pub fn show(
        &mut self,
        ui: &mut egui::Ui,
        tables: &[TableDataset],
        doc_version: u64,
        menu_ctx: StructuredMenuContext,
        diff: Option<&SourceDiffIndex>,
        palette: &ThemePalette,
        zoom: ZoomState,
        i18n: &I18n,
    ) -> Vec<StructuredPreviewAction> {
        let mut actions = Vec::new();

        if self.cached_doc_version != Some(doc_version) {
            self.cached_doc_version = Some(doc_version);
            if self.selected_dataset_idx >= tables.len() {
                self.selected_dataset_idx = 0;
            }
            if let Some(ds) = tables.get(self.selected_dataset_idx) {
                if self
                    .sort_col
                    .is_some_and(|(col_idx, _)| col_idx >= ds.columns.len())
                {
                    self.sort_col = None;
                }
            } else {
                self.sort_col = None;
            }
            self.base_widths_key = None;
            self.filter_sort_key = None;
            self.highlighted_cell = None;
        }

        let ui_dir = i18n.direction();
        let is_rtl = ui_dir.is_rtl();

        if tables.is_empty() {
            let resp = ui
                .centered_and_justified(|ui| {
                    ui.label(ui_widget_text(
                        i18n.t("table.empty_no_datasets"),
                        FontId::proportional(scaled_font(zoom, 13.0)),
                        palette.ui.text_muted.to_color32(),
                        ui_dir,
                    ));
                })
                .response;
            resp.container_context_menu(|ui| {
                ui.set_min_width(195.0);
                render_structured_common_menu_items(ui, menu_ctx, false, i18n, &mut actions);
            });
            return actions;
        }

        let dataset_idx = self.selected_dataset_idx.min(tables.len() - 1);
        self.selected_dataset_idx = dataset_idx;
        let dataset = &tables[dataset_idx];

        let total_rows = dataset.rows.len();
        self.ensure_filtered_sorted(dataset, doc_version, dataset_idx);
        let visible_rows = self.filtered_sorted_indices.len();

        let prev_dataset = self.selected_dataset_idx;
        self.render_subheader(ui, tables, visible_rows, total_rows, palette, zoom, i18n);
        if self.selected_dataset_idx != prev_dataset {
            self.sort_col = None;
            self.base_widths_key = None;
            self.filter_sort_key = None;
            let new_idx = self.selected_dataset_idx.min(tables.len() - 1);
            self.selected_dataset_idx = new_idx;
            self.ensure_filtered_sorted(&tables[new_idx], doc_version, new_idx);
        }

        let dataset_idx = self.selected_dataset_idx;
        let dataset = &tables[dataset_idx];
        self.ensure_filtered_sorted(dataset, doc_version, dataset_idx);

        ui.add_space(zoom.scaled(4.0).round());

        if dataset.columns.is_empty() {
            let resp = ui
                .centered_and_justified(|ui| {
                    ui.label(ui_widget_text(
                        i18n.t("table.empty_no_columns"),
                        FontId::proportional(scaled_font(zoom, 13.0)),
                        palette.ui.text_muted.to_color32(),
                        ui_dir,
                    ));
                })
                .response;
            resp.container_context_menu(|ui| {
                ui.set_min_width(195.0);
                render_structured_common_menu_items(ui, menu_ctx, false, i18n, &mut actions);
            });
            return actions;
        }

        self.ensure_base_col_widths(ui, dataset, doc_version, dataset_idx, palette);

        let col_widths: Vec<f32> = self
            .base_col_widths
            .iter()
            .map(|&w| {
                (w * zoom.factor)
                    .clamp(zoom.scaled(64.0), zoom.scaled(360.0))
                    .round()
            })
            .collect();
        let gutter_w = zoom.scaled(48.0).round().max(32.0);
        let header_h = zoom.scaled(28.0).round().max(22.0);
        let row_h = zoom.scaled(24.0).round().max(18.0);
        let cell_pad_x = zoom.scaled(8.0).round();
        let table_w = gutter_w + col_widths.iter().sum::<f32>();

        let mut clicked_sort_col: Option<usize> = None;
        let mut table_cmd: Option<TableUiCmd> = None;
        let mut new_highlight: Option<(usize, usize, Option<usize>)> = None;
        let has_filter = !self.search_query.is_empty();
        let has_sort = self.sort_col.is_some();

        let pending_h_scroll = self.pending_scroll_col.take().map(|col_idx| {
            let x: f32 = if is_rtl {
                col_widths.iter().skip(col_idx + 1).sum()
            } else {
                col_widths.iter().take(col_idx).sum()
            };
            (x - ui.available_width() * 0.25).max(0.0)
        });
        let pending_v_scroll = self.pending_scroll_row.take().and_then(|src_row| {
            self.filtered_sorted_indices
                .iter()
                .position(|&idx| idx == src_row)
                .map(|vis_idx| {
                    let y = (vis_idx as f32) * row_h;
                    (y - ui.available_height() * 0.35).max(0.0)
                })
        });

        let active_highlight = self
            .highlighted_cell
            .filter(|&(ds, _, _)| ds == dataset_idx)
            .map(|(_, r, c)| (r, c));

        let mut hscroll = egui::ScrollArea::horizontal()
            .id_salt(("mymd_structured_table_hscroll", dataset_idx))
            .auto_shrink([false, false]);
        if let Some(hx) = pending_h_scroll {
            hscroll = hscroll.horizontal_scroll_offset(hx);
        }

        let visible_indices = &self.filtered_sorted_indices;

        hscroll.show(ui, |ui| {
            ui.spacing_mut().item_spacing = Vec2::ZERO;
            ui.set_min_width(table_w);

            render_table_header(
                ui,
                dataset,
                visible_indices,
                gutter_w,
                &col_widths,
                header_h,
                cell_pad_x,
                self.sort_col,
                menu_ctx,
                diff,
                palette,
                zoom,
                i18n,
                &mut clicked_sort_col,
                &mut table_cmd,
                &mut actions,
            );

            // Sticky 1.5px header bottom divider.
            let (div_rect, _) =
                ui.allocate_exact_size(Vec2::new(table_w, 2.0), Sense::hover());
            ui.painter().hline(
                div_rect.left()..=div_rect.right(),
                div_rect.top() + 0.75,
                Stroke::new(1.5, palette.preview.table_border.to_color32()),
            );

            let body_h = ui.available_height().max(40.0);
            let visible_len = visible_indices.len();

            let mut vscroll = egui::ScrollArea::vertical()
                .id_salt(("mymd_structured_table_vscroll", dataset_idx))
                .max_height(body_h)
                .wheel_scroll_multiplier(Vec2::new(1.0, 1.6))
                .auto_shrink([false, false]);
            if let Some(vy) = pending_v_scroll {
                vscroll = vscroll.vertical_scroll_offset(vy);
            }

            let in_doc_order = self.sort_col.is_none() && self.search_query.is_empty();

            vscroll.show_rows(ui, row_h, visible_len, |ui, range| {
                ui.spacing_mut().item_spacing.y = 0.0;
                for vis_idx in range {
                    let src_row_idx = visible_indices[vis_idx];
                    let prev_src_row_idx = if in_doc_order {
                        vis_idx.checked_sub(1).map(|p| visible_indices[p])
                    } else {
                        None
                    };
                    let is_last_doc_row = in_doc_order && vis_idx + 1 == visible_len;
                    let row_hl = active_highlight
                        .filter(|&(hr, _)| hr == src_row_idx)
                        .map(|(_, hc)| hc);
                    render_table_data_row(
                        ui,
                        dataset_idx,
                        vis_idx,
                        src_row_idx,
                        prev_src_row_idx,
                        in_doc_order,
                        is_last_doc_row,
                        dataset,
                        gutter_w,
                        &col_widths,
                        row_h,
                        cell_pad_x,
                        row_hl,
                        menu_ctx,
                        diff,
                        palette,
                        zoom,
                        i18n,
                        &mut table_cmd,
                        &mut new_highlight,
                        &mut actions,
                    );
                }
                let rem_h = ui.available_height();
                if rem_h > 4.0 {
                    let (_, bg_resp) =
                        ui.allocate_exact_size(Vec2::new(table_w, rem_h), Sense::click());
                    bg_resp.context_menu(|ui| {
                        ui.set_min_width(195.0);
                        if ui
                            .button(ui_menu_text(ui, i18n.t("table.copy_visible_tsv"), ui_dir))
                            .clicked()
                        {
                            actions.push(StructuredPreviewAction::CopyText {
                                label: i18n.t("table.label_table_tsv").to_owned(),
                                text: format_visible_table_tsv(dataset, visible_indices),
                            });
                            ui.close();
                        }
                        if has_filter
                            && ui
                                .button(ui_menu_text(ui, i18n.t("table.clear_filter_menu"), ui_dir))
                                .clicked()
                        {
                            table_cmd = Some(TableUiCmd::ClearFilter);
                            ui.close();
                        }
                        if has_sort
                            && ui
                                .button(ui_menu_text(ui, i18n.t("table.clear_sort"), ui_dir))
                                .clicked()
                        {
                            table_cmd = Some(TableUiCmd::SetSort(None));
                            ui.close();
                        }
                        render_structured_common_menu_items(ui, menu_ctx, true, i18n, &mut actions);
                    });
                }
            });
        });

        if let Some(hl) = new_highlight {
            self.highlighted_cell = Some(hl);
        }

        if let Some(col_idx) = clicked_sort_col {
            self.sort_col = match self.sort_col {
                Some((c, SortDir::Asc)) if c == col_idx => Some((col_idx, SortDir::Desc)),
                Some((c, SortDir::Desc)) if c == col_idx => None,
                _ => Some((col_idx, SortDir::Asc)),
            };
            self.filter_sort_key = None;
        }

        if let Some(cmd) = table_cmd {
            match cmd {
                TableUiCmd::SetSort(sort) => {
                    self.sort_col = sort;
                    self.filter_sort_key = None;
                }
                TableUiCmd::SetFilter(val) => {
                    self.search_query = val;
                    self.filter_sort_key = None;
                }
                TableUiCmd::ClearFilter => {
                    self.search_query.clear();
                    self.filter_sort_key = None;
                }
            }
        }

        actions
    }

    #[allow(clippy::too_many_arguments)]
    fn render_subheader(
        &mut self,
        ui: &mut egui::Ui,
        tables: &[TableDataset],
        visible_rows: usize,
        total_rows: usize,
        palette: &ThemePalette,
        zoom: ZoomState,
        i18n: &I18n,
    ) {
        let ui_dir = i18n.direction();
        let is_rtl = ui_dir.is_rtl();
        let border = palette.ui.border.to_color32();
        let frame = egui::Frame::NONE
            .fill(palette.ui.bg_toolbar.to_color32())
            .stroke(Stroke::new(1.0, border))
            .corner_radius(CornerRadius::same(zoom.scaled(5.0).round() as u8))
            .inner_margin(Margin::symmetric(
                zoom.scaled(8.0).round() as i8,
                zoom.scaled(5.0).round() as i8,
            ));

        frame.show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.with_layout(bidi::row_layout(is_rtl).with_main_wrap(true), |ui| {
                ui.spacing_mut().item_spacing = Vec2::new(zoom.scaled(6.0).round(), 4.0);
                let font_sz = scaled_font(zoom, 12.0);

                if tables.len() > 1 {
                    for (idx, ds) in tables.iter().enumerate() {
                        let active = idx == self.selected_dataset_idx;
                        let bg = if active {
                            palette.ui.accent.to_color32()
                        } else {
                            palette.ui.bg_elevated.to_color32()
                        };
                        let fg = if active {
                            palette.ui.accent_text.to_color32()
                        } else {
                            palette.ui.text_primary.to_color32()
                        };
                        let ds_label = if is_rtl && !bidi::contains_rtl_char(&ds.label) {
                            bidi::ltr_isolate(&ds.label)
                        } else {
                            ds.label.clone()
                        };
                        let btn = egui::Button::new(ui_widget_text(
                            &ds_label,
                            FontId::proportional(scaled_font(zoom, 11.5)),
                            fg,
                            ui_dir,
                        ))
                        .fill(bg)
                        .stroke(Stroke::new(1.0, border))
                        .corner_radius(CornerRadius::same(4));
                        if ui.add(btn).clicked() {
                            self.selected_dataset_idx = idx;
                        }
                    }
                }

                let search_w = (ui.available_width() * 0.35).clamp(100.0, zoom.scaled(200.0));
                let hint = ui_widget_text(
                    i18n.t("table.filter_hint"),
                    FontId::new(font_sz, FontFamily::Proportional),
                    palette.ui.text_muted.to_color32(),
                    ui_dir,
                );
                let search_resp = ui.add(
                    egui::TextEdit::singleline(&mut self.search_query)
                        .hint_text(hint)
                        .font(FontId::new(font_sz, FontFamily::Proportional))
                        .desired_width(search_w),
                );
                render_filter_text_edit_context_menu(&search_resp, &mut self.search_query, i18n);
                if !self.search_query.is_empty() {
                    let clear_resp = ui.add(
                        egui::Button::new(crate::ui_icons::atom(
                            crate::ui_icons::UiIcon::Close,
                            font_sz.clamp(11.0, 14.0),
                            palette.ui.text_primary.to_color32(),
                        ))
                        .fill(palette.ui.bg_elevated.to_color32())
                        .stroke(Stroke::new(1.0, border))
                        .corner_radius(CornerRadius::same(4)),
                    );
                    if with_tooltip(clear_resp, i18n.t("table.clear_filter"), ui_dir).clicked() {
                        self.search_query.clear();
                    }
                }

                let vis_str = visible_rows.to_string();
                let tot_str = total_rows.to_string();
                let count_text = i18n.tf(
                    "table.rows_count",
                    &[("visible", &vis_str), ("total", &tot_str)],
                );
                ui.label(ui_widget_text(
                    &count_text,
                    FontId::proportional(scaled_font(zoom, 11.5)),
                    palette.ui.text_muted.to_color32(),
                    ui_dir,
                ));
            });
        });
    }

    fn ensure_base_col_widths(
        &mut self,
        ui: &mut egui::Ui,
        dataset: &TableDataset,
        doc_version: u64,
        dataset_idx: usize,
        palette: &ThemePalette,
    ) {
        let key = (doc_version, dataset_idx, palette.id.clone());
        if self.base_widths_key.as_ref() == Some(&key)
            && self.base_col_widths.len() == dataset.columns.len()
        {
            return;
        }
        self.base_widths_key = Some(key);
        let prose_family = preview_prose_family(ui);
        let data_family = preview_data_family(ui);
        self.base_col_widths = compute_base_column_widths(dataset, |text, is_header| {
            let font = if is_header {
                FontId::new(12.5, prose_family.clone())
            } else {
                FontId::new(12.5, data_family.clone())
            };
            ui.fonts_mut(|f| {
                f.layout_no_wrap(
                    text.to_owned(),
                    font,
                    palette.ui.text_primary.to_color32(),
                )
            })
            .size()
            .x
        });
    }

    fn ensure_filtered_sorted(
        &mut self,
        dataset: &TableDataset,
        doc_version: u64,
        dataset_idx: usize,
    ) {
        let key = (
            doc_version,
            dataset_idx,
            self.search_query.clone(),
            self.sort_col,
        );
        if self.filter_sort_key.as_ref() == Some(&key) {
            return;
        }
        self.filter_sort_key = Some(key);
        self.filtered_sorted_indices =
            filter_and_sort_rows(dataset, &self.search_query, self.sort_col);
    }
}

pub(crate) fn compute_base_column_widths<F>(
    dataset: &TableDataset,
    mut measure_text_w: F,
) -> Vec<f32>
where
    F: FnMut(&str, bool) -> f32,
{
    let col_count = dataset.columns.len();
    let mut widths = Vec::with_capacity(col_count);
    let pad_total = 16.0;
    let sort_slack = 18.0;

    for (col_idx, col) in dataset.columns.iter().enumerate() {
        let mut max_w = measure_text_w(&col.name, true) + pad_total + sort_slack;

        // Sample first 50 rows plus top-5 longest strings by byte len so huge tables stay instant.
        let mut longest: Vec<(usize, usize)> = Vec::new();
        for (row_idx, row) in dataset.rows.iter().enumerate() {
            let cell = row.get(col_idx).map(String::as_str).unwrap_or("");
            if row_idx < 50 {
                max_w = max_w.max(measure_text_w(cell, false) + pad_total);
            } else if !cell.is_empty() {
                let len = cell.len();
                if longest.len() < 5 {
                    longest.push((len, row_idx));
                } else if let Some((min_pos, &(min_len, _))) =
                    longest.iter().enumerate().min_by_key(|(_, (l, _))| *l)
                {
                    if len > min_len {
                        longest[min_pos] = (len, row_idx);
                    }
                }
            }
        }
        for (_, row_idx) in longest {
            if let Some(cell) = dataset.rows[row_idx].get(col_idx) {
                max_w = max_w.max(measure_text_w(cell, false) + pad_total);
            }
        }

        widths.push(max_w.clamp(64.0, 360.0));
    }

    widths
}

pub(crate) fn filter_and_sort_rows(
    dataset: &TableDataset,
    search_query: &str,
    sort_col: Option<(usize, SortDir)>,
) -> Vec<usize> {
    let query = search_query.trim().to_lowercase();
    let mut indices: Vec<usize> = if query.is_empty() {
        (0..dataset.rows.len()).collect()
    } else {
        dataset
            .rows
            .iter()
            .enumerate()
            .filter_map(|(idx, row)| {
                let matches = row.iter().any(|cell| cell.to_lowercase().contains(&query));
                matches.then_some(idx)
            })
            .collect()
    };

    if let Some((col_idx, dir)) = sort_col {
        if let Some(col) = dataset.columns.get(col_idx) {
            indices.sort_by(|&a_idx, &b_idx| {
                let a = dataset.rows[a_idx]
                    .get(col_idx)
                    .map(String::as_str)
                    .unwrap_or("");
                let b = dataset.rows[b_idx]
                    .get(col_idx)
                    .map(String::as_str)
                    .unwrap_or("");
                compare_cells(a, b, col, dir).then_with(|| a_idx.cmp(&b_idx))
            });
        }
    }

    indices
}

fn compare_cells(a: &str, b: &str, col: &TableColumn, dir: SortDir) -> Ordering {
    let a_empty = a.trim().is_empty();
    let b_empty = b.trim().is_empty();
    match (a_empty, b_empty) {
        (true, true) => return Ordering::Equal,
        (true, false) => return Ordering::Greater,
        (false, true) => return Ordering::Less,
        (false, false) => {}
    }

    let a_num = a.trim().parse::<f64>().ok().filter(|v| v.is_finite());
    let b_num = b.trim().parse::<f64>().ok().filter(|v| v.is_finite());

    let ord = match (a_num, b_num) {
        (Some(na), Some(nb)) => na.total_cmp(&nb),
        (Some(_), None) if col.numeric => Ordering::Less,
        (None, Some(_)) if col.numeric => Ordering::Greater,
        _ => a.to_lowercase().cmp(&b.to_lowercase()).then_with(|| a.cmp(b)),
    };

    match dir {
        SortDir::Asc => ord,
        SortDir::Desc => ord.reverse(),
    }
}

fn format_row_tsv(row: &[String]) -> String {
    row.iter()
        .map(|s| s.replace(['\t', '\r', '\n'], " "))
        .collect::<Vec<_>>()
        .join("\t")
}

fn format_row_json(columns: &[TableColumn], row: &[String]) -> String {
    let mut map = serde_json::Map::new();
    for (idx, col) in columns.iter().enumerate() {
        let val = row.get(idx).cloned().unwrap_or_default();
        map.insert(col.name.clone(), serde_json::Value::String(val));
    }
    serde_json::to_string_pretty(&serde_json::Value::Object(map))
        .unwrap_or_else(|_| "{}".to_owned())
}

fn format_visible_table_tsv(dataset: &TableDataset, visible_indices: &[usize]) -> String {
    let mut lines = Vec::with_capacity(visible_indices.len() + 1);
    let header: Vec<String> = dataset
        .columns
        .iter()
        .map(|c| c.name.replace(['\t', '\r', '\n'], " "))
        .collect();
    lines.push(header.join("\t"));
    for &idx in visible_indices {
        if let Some(row) = dataset.rows.get(idx) {
            lines.push(format_row_tsv(row));
        }
    }
    lines.join("\n")
}

fn format_column_values(
    dataset: &TableDataset,
    visible_indices: &[usize],
    col_idx: usize,
) -> String {
    visible_indices
        .iter()
        .filter_map(|&r| dataset.rows.get(r))
        .map(|row| row.get(col_idx).map(String::as_str).unwrap_or(""))
        .collect::<Vec<_>>()
        .join("\n")
}

#[allow(clippy::too_many_arguments)]
fn render_table_header(
    ui: &mut egui::Ui,
    dataset: &TableDataset,
    visible_indices: &[usize],
    gutter_w: f32,
    col_widths: &[f32],
    header_h: f32,
    cell_pad_x: f32,
    sort_col: Option<(usize, SortDir)>,
    menu_ctx: StructuredMenuContext,
    diff: Option<&SourceDiffIndex>,
    palette: &ThemePalette,
    zoom: ZoomState,
    i18n: &I18n,
    clicked_sort_col: &mut Option<usize>,
    table_cmd: &mut Option<TableUiCmd>,
    actions: &mut Vec<StructuredPreviewAction>,
) {
    let ui_dir = i18n.direction();
    let is_rtl = ui_dir.is_rtl();
    let total_w = gutter_w + col_widths.iter().sum::<f32>();
    let (row_rect, _) = ui.allocate_exact_size(Vec2::new(total_w, header_h), Sense::hover());

    let header_bg = palette.preview.table_header_bg.to_color32();
    let border_color = palette.preview.table_border.to_color32();
    ui.painter()
        .rect_filled(row_rect, CornerRadius::ZERO, header_bg);

    let font_sz = scaled_font(zoom, 12.0);

    // Gutter '#' cell (left edge in LTR, right edge in RTL)
    let gutter_rect = if is_rtl {
        Rect::from_min_max(
            Pos2::new(row_rect.right() - gutter_w, row_rect.top()),
            row_rect.max,
        )
    } else {
        Rect::from_min_size(row_rect.min, Vec2::new(gutter_w, header_h))
    };
    ui.painter().text(
        gutter_rect.center(),
        Align2::CENTER_CENTER,
        "#",
        FontId::new(font_sz, FontFamily::Monospace),
        palette.ui.text_muted.to_color32(),
    );

    let mut x = if is_rtl {
        row_rect.right() - gutter_w
    } else {
        row_rect.left() + gutter_w
    };
    for (col_idx, (col, &col_w)) in dataset.columns.iter().zip(col_widths.iter()).enumerate() {
        ui.painter().vline(
            x,
            row_rect.top()..=row_rect.bottom(),
            Stroke::new(1.0, border_color),
        );

        let cell_rect = if is_rtl {
            Rect::from_min_size(Pos2::new(x - col_w, row_rect.top()), Vec2::new(col_w, header_h))
        } else {
            Rect::from_min_size(Pos2::new(x, row_rect.top()), Vec2::new(col_w, header_h))
        };
        let col_diff_kind = diff
            .map(|d| d.status_for_line(d.line_of_byte(col.byte_offset)))
            .unwrap_or(LineDiffKind::Unchanged);
        if col_diff_kind != LineDiffKind::Unchanged {
            if let Some(shape) =
                diff_bg_pattern_shape(ui.ctx(), cell_rect, row_rect.min, col_diff_kind, palette)
            {
                ui.painter().add(shape);
            }
            paint_diff_bar(
                ui.painter(),
                Rect::from_min_size(cell_rect.min, Vec2::new(col_w, 3.5)),
                row_rect.min,
                col_diff_kind,
                palette,
            );
        }
        let resp = ui.interact(
            cell_rect,
            ui.scope_id().with(("mymd_table_hdr", col_idx)),
            Sense::click(),
        );
        if resp.hovered() {
            ui.painter()
                .rect_filled(cell_rect, CornerRadius::ZERO, palette.ui.hover_bg.to_color32());
        }
        if resp.clicked() {
            *clicked_sort_col = Some(col_idx);
        }
        resp.context_menu(|ui| {
            ui.set_min_width(195.0);
            if ui
                .button(ui_menu_text(ui, i18n.t("table.sort_asc"), ui_dir))
                .clicked()
            {
                *table_cmd = Some(TableUiCmd::SetSort(Some((col_idx, SortDir::Asc))));
                ui.close();
            }
            if ui
                .button(ui_menu_text(ui, i18n.t("table.sort_desc"), ui_dir))
                .clicked()
            {
                *table_cmd = Some(TableUiCmd::SetSort(Some((col_idx, SortDir::Desc))));
                ui.close();
            }
            if sort_col.is_some()
                && ui
                    .button(ui_menu_text(ui, i18n.t("table.clear_sort"), ui_dir))
                    .clicked()
            {
                *table_cmd = Some(TableUiCmd::SetSort(None));
                ui.close();
            }
            ui.separator();
            if ui
                .button(ui_menu_text(ui, i18n.t("table.copy_col_name"), ui_dir))
                .clicked()
            {
                actions.push(StructuredPreviewAction::CopyText {
                    label: i18n.t("table.label_col_name").to_owned(),
                    text: col.name.clone(),
                });
                ui.close();
            }
            if ui
                .button(ui_menu_text(ui, i18n.t("table.copy_col_values"), ui_dir))
                .clicked()
            {
                actions.push(StructuredPreviewAction::CopyText {
                    label: i18n.tf("table.label_col_values", &[("name", &col.name)]),
                    text: format_column_values(dataset, visible_indices, col_idx),
                });
                ui.close();
            }
            if ui
                .button(ui_menu_text(ui, i18n.t("table.jump_to_col"), ui_dir))
                .clicked()
            {
                actions.push(StructuredPreviewAction::JumpToByte(col.byte_offset));
                ui.close();
            }
            render_structured_common_menu_items(ui, menu_ctx, true, i18n, actions);
        });

        let sort_indicator = match sort_col {
            Some((c, SortDir::Asc)) if c == col_idx => {
                if is_rtl {
                    "▲ "
                } else {
                    " ▲"
                }
            }
            Some((c, SortDir::Desc)) if c == col_idx => {
                if is_rtl {
                    "▼ "
                } else {
                    " ▼"
                }
            }
            _ => "",
        };

        let text_color = if sort_col.is_some_and(|(c, _)| c == col_idx) {
            palette.ui.accent.to_color32()
        } else {
            palette.preview.heading.to_color32()
        };

        let prose_family = preview_prose_family(ui);
        let ind_galley = if sort_indicator.is_empty() {
            None
        } else {
            Some(ui.painter().layout_no_wrap(
                sort_indicator.to_owned(),
                FontId::new(scaled_font(zoom, 10.0), prose_family.clone()),
                text_color,
            ))
        };
        let ind_w = ind_galley.as_ref().map_or(0.0, |g| g.size().x);

        let avail_name_w = (col_w - cell_pad_x * 2.0 - ind_w).max(8.0);
        let name_galley = if is_rtl {
            let name_text = if bidi::contains_rtl_char(&col.name) {
                col.name.clone()
            } else {
                bidi::ltr_isolate(&col.name)
            };
            ui_galley(
                ui,
                &name_text,
                FontId::new(font_sz, prose_family),
                text_color,
                ui_dir,
            )
        } else if bidi::contains_rtl_char(&col.name) {
            ui_galley(
                ui,
                &col.name,
                FontId::new(font_sz, prose_family),
                text_color,
                TextDir::Rtl,
            )
        } else {
            ui.painter().layout_no_wrap(
                col.name.clone(),
                FontId::new(font_sz, prose_family),
                text_color,
            )
        };

        if is_rtl {
            let name_clip = Rect::from_min_max(
                Pos2::new(cell_rect.left() + cell_pad_x + ind_w, cell_rect.top()),
                Pos2::new(cell_rect.right() - cell_pad_x, cell_rect.bottom()),
            );
            let name_pos = if col.numeric {
                Pos2::new(
                    cell_rect.left() + cell_pad_x + ind_w,
                    cell_rect.center().y - name_galley.size().y * 0.5,
                )
            } else {
                Pos2::new(
                    cell_rect.right() - cell_pad_x - name_galley.size().x,
                    cell_rect.center().y - name_galley.size().y * 0.5,
                )
            };
            ui.painter()
                .with_clip_rect(ui.clip_rect().intersect(name_clip))
                .galley(name_pos, name_galley, text_color);

            if let Some(ig) = ind_galley {
                let ix = cell_rect.left() + cell_pad_x;
                ui.painter().galley(
                    Pos2::new(ix, cell_rect.center().y - ig.size().y * 0.5),
                    ig,
                    text_color,
                );
            }

            x -= col_w;
        } else {
            let name_clip = Rect::from_min_max(
                Pos2::new(cell_rect.left() + cell_pad_x, cell_rect.top()),
                Pos2::new(cell_rect.left() + cell_pad_x + avail_name_w, cell_rect.bottom()),
            );
            let name_pos = if col.numeric {
                let drawn_w = name_galley.size().x.min(avail_name_w);
                Pos2::new(
                    cell_rect.right() - cell_pad_x - ind_w - drawn_w,
                    cell_rect.center().y - name_galley.size().y * 0.5,
                )
            } else {
                Pos2::new(
                    cell_rect.left() + cell_pad_x,
                    cell_rect.center().y - name_galley.size().y * 0.5,
                )
            };
            ui.painter()
                .with_clip_rect(ui.clip_rect().intersect(name_clip))
                .galley(name_pos, name_galley, text_color);

            if let Some(ig) = ind_galley {
                let ix = cell_rect.right() - cell_pad_x - ig.size().x;
                ui.painter().galley(
                    Pos2::new(ix, cell_rect.center().y - ig.size().y * 0.5),
                    ig,
                    text_color,
                );
            }

            x += col_w;
        }
    }

    ui.painter().rect_stroke(
        row_rect,
        CornerRadius::ZERO,
        Stroke::new(1.0, border_color),
        egui::StrokeKind::Inside,
    );
}

#[allow(clippy::too_many_arguments)]
fn render_table_data_row(
    ui: &mut egui::Ui,
    dataset_idx: usize,
    vis_idx: usize,
    src_row_idx: usize,
    prev_src_row_idx: Option<usize>,
    in_doc_order: bool,
    is_last_doc_row: bool,
    dataset: &TableDataset,
    gutter_w: f32,
    col_widths: &[f32],
    row_h: f32,
    cell_pad_x: f32,
    row_highlight: Option<Option<usize>>,
    menu_ctx: StructuredMenuContext,
    diff: Option<&SourceDiffIndex>,
    palette: &ThemePalette,
    zoom: ZoomState,
    i18n: &I18n,
    table_cmd: &mut Option<TableUiCmd>,
    new_highlight: &mut Option<(usize, usize, Option<usize>)>,
    actions: &mut Vec<StructuredPreviewAction>,
) {
    let total_w = gutter_w + col_widths.iter().sum::<f32>();
    let (row_rect, _) = ui.allocate_exact_size(Vec2::new(total_w, row_h), Sense::hover());
    if !ui.is_rect_visible(row_rect) {
        return;
    }

    let row_byte_offset = dataset.row_byte_offsets.get(src_row_idx).copied();
    let row_byte_end = dataset
        .row_byte_ends
        .get(src_row_idx)
        .copied()
        .or(row_byte_offset);
    let (row_diff_kind, row_is_multiline, del_above, del_below) =
        if let (Some(d), Some(rs), Some(re)) = (diff, row_byte_offset, row_byte_end) {
            let status = d.status_for_byte_range(rs, re);
            let (cur_start_line, cur_end_line) = d.line_span_for_bytes(rs, re);
            let above = if in_doc_order {
                if let Some(prev_r) = prev_src_row_idx {
                    let ps = dataset.row_byte_offsets.get(prev_r).copied().unwrap_or(0);
                    let pe = dataset.row_byte_ends.get(prev_r).copied().unwrap_or(ps);
                    let (_, prev_end_line) = d.line_span_for_bytes(ps, pe);
                    d.has_deletion_in_line_range(prev_end_line + 1, cur_start_line)
                } else {
                    d.has_deletion_in_line_range(0, cur_start_line)
                }
            } else {
                false
            };
            let below = is_last_doc_row && d.has_deletion_at_or_after(cur_end_line + 1);
            (status.kind, cur_end_line > cur_start_line, above, below)
        } else {
            (LineDiffKind::Unchanged, false, false, false)
        };

    let is_row_highlighted = row_highlight.is_some();
    let row_hovered = ui.rect_contains_pointer(row_rect);
    let base_bg = if is_row_highlighted {
        blend_color(
            palette.preview.bg.to_color32(),
            palette.ui.accent.to_color32(),
            0.16,
        )
    } else if row_hovered {
        palette.ui.hover_bg.to_color32()
    } else if vis_idx % 2 == 1 {
        crate::preview::renderer::effective_table_stripe_bg(
            palette.preview.bg.to_color32(),
            palette.preview.table_stripe_bg.to_color32(),
            palette.mode,
        )
    } else {
        palette.preview.bg.to_color32()
    };
    let bg = base_bg;
    ui.painter().rect_filled(row_rect, CornerRadius::ZERO, bg);
    let pattern_anchor = Pos2::new(row_rect.left(), row_rect.top() - (vis_idx as f32) * row_h);
    if let Some(shape) =
        diff_bg_pattern_shape(ui.ctx(), row_rect, pattern_anchor, row_diff_kind, palette)
    {
        ui.painter().add(shape);
    }

    let ui_dir = i18n.direction();
    let is_rtl = ui_dir.is_rtl();
    let border_color = palette.preview.table_border.to_color32();
    let font_sz = scaled_font(zoom, 12.0);
    let row = &dataset.rows[src_row_idx];

    // Row index gutter '#' (left edge in LTR, right edge in RTL)
    let gutter_rect = if is_rtl {
        Rect::from_min_max(
            Pos2::new(row_rect.right() - gutter_w, row_rect.top()),
            row_rect.max,
        )
    } else {
        Rect::from_min_size(row_rect.min, Vec2::new(gutter_w, row_h))
    };
    let gutter_resp = ui.interact(
        gutter_rect,
        ui.scope_id().with(("mymd_tbl_gutter", vis_idx)),
        Sense::click(),
    );
    if gutter_resp.hovered() {
        ui.painter().rect_filled(
            gutter_rect,
            CornerRadius::ZERO,
            palette.ui.selection_bg.to_color32(),
        );
    }
    if row_diff_kind != LineDiffKind::Unchanged {
        let bar_x = if is_rtl {
            if is_row_highlighted {
                gutter_rect.right() - 8.5
            } else {
                gutter_rect.right() - 5.0
            }
        } else if is_row_highlighted {
            gutter_rect.left() + 3.5
        } else {
            gutter_rect.left()
        };
        let bar = Rect::from_min_size(Pos2::new(bar_x, gutter_rect.top()), Vec2::new(5.0, row_h));
        paint_diff_bar(ui.painter(), bar, pattern_anchor, row_diff_kind, palette);
    }
    if is_row_highlighted {
        let bar_x = if is_rtl {
            gutter_rect.right() - 3.0
        } else {
            gutter_rect.left()
        };
        let bar = Rect::from_min_size(Pos2::new(bar_x, gutter_rect.top()), Vec2::new(3.0, row_h));
        ui.painter()
            .rect_filled(bar, CornerRadius::ZERO, palette.ui.accent.to_color32());
    }
    let row_num_str = (src_row_idx + 1).to_string();
    if is_rtl {
        let num_galley = ui_galley(
            ui,
            &bidi::ltr_isolate(&row_num_str),
            FontId::new(scaled_font(zoom, 11.0), FontFamily::Monospace),
            palette.ui.text_muted.to_color32(),
            TextDir::Ltr,
        );
        ui.painter().galley(
            Pos2::new(
                gutter_rect.left() + cell_pad_x,
                gutter_rect.center().y - num_galley.size().y * 0.5,
            ),
            num_galley,
            palette.ui.text_muted.to_color32(),
        );
    } else {
        ui.painter().text(
            Pos2::new(gutter_rect.right() - cell_pad_x, gutter_rect.center().y),
            Align2::RIGHT_CENTER,
            row_num_str,
            FontId::new(scaled_font(zoom, 11.0), FontFamily::Monospace),
            palette.ui.text_muted.to_color32(),
        );
    }
    if gutter_resp.clicked() {
        *new_highlight = Some((dataset_idx, src_row_idx, None));
        if let Some(byte_offset) = row_byte_offset {
            actions.push(StructuredPreviewAction::JumpToByte(byte_offset));
        }
    }
    if gutter_resp.secondary_clicked() {
        *new_highlight = Some((dataset_idx, src_row_idx, None));
    }
    gutter_resp.context_menu(|ui| {
        ui.set_min_width(195.0);
        if let Some(byte_offset) = row_byte_offset
            && ui
                .button(ui_menu_text(ui, i18n.t("table.jump_to_row"), ui_dir))
                .clicked()
        {
            actions.push(StructuredPreviewAction::JumpToByte(byte_offset));
            ui.close();
        }
        if ui
            .button(ui_menu_text(ui, i18n.t("table.copy_row_tsv"), ui_dir))
            .clicked()
        {
            actions.push(StructuredPreviewAction::CopyText {
                label: i18n.t("table.label_row_tsv").to_owned(),
                text: format_row_tsv(row),
            });
            ui.close();
        }
        if ui
            .button(ui_menu_text(ui, i18n.t("table.copy_row_json"), ui_dir))
            .clicked()
        {
            actions.push(StructuredPreviewAction::CopyText {
                label: i18n.t("table.label_row_json").to_owned(),
                text: format_row_json(&dataset.columns, row),
            });
            ui.close();
        }
        render_structured_common_menu_items(ui, menu_ctx, true, i18n, actions);
    });

    let mut x = if is_rtl {
        row_rect.right() - gutter_w
    } else {
        row_rect.left() + gutter_w
    };
    for (col_idx, (col, &col_w)) in dataset.columns.iter().zip(col_widths.iter()).enumerate() {
        ui.painter().vline(
            x,
            row_rect.top()..=row_rect.bottom(),
            Stroke::new(1.0, border_color),
        );

        let cell_rect = if is_rtl {
            Rect::from_min_size(Pos2::new(x - col_w, row_rect.top()), Vec2::new(col_w, row_h))
        } else {
            Rect::from_min_size(Pos2::new(x, row_rect.top()), Vec2::new(col_w, row_h))
        };
        let cell_text = row.get(col_idx).map(String::as_str).unwrap_or("");
        let cell_resp = ui.interact(
            cell_rect,
            ui.scope_id().with(("mymd_tbl_cell", vis_idx, col_idx)),
            Sense::click(),
        );
        let is_cell_highlighted = row_highlight == Some(Some(col_idx));
        let cell_diff_kind = if row_is_multiline
            && let Some(d) = diff
            && let Some(&(cs, ce)) = dataset
                .cell_byte_ranges
                .get(src_row_idx)
                .and_then(|r| r.get(col_idx))
            && ce > cs
        {
            d.status_for_byte_range(cs, ce).kind
        } else {
            LineDiffKind::Unchanged
        };
        if is_cell_highlighted {
            ui.painter().rect_filled(
                cell_rect,
                CornerRadius::ZERO,
                blend_color(
                    palette.preview.bg.to_color32(),
                    palette.ui.accent.to_color32(),
                    0.28,
                ),
            );
        } else if cell_resp.hovered() {
            ui.painter().rect_filled(
                cell_rect,
                CornerRadius::ZERO,
                palette.ui.selection_bg.to_color32(),
            );
        } else if cell_diff_kind != LineDiffKind::Unchanged {
            ui.painter().rect_filled(
                cell_rect,
                CornerRadius::ZERO,
                blend_diff_bg(bg, cell_diff_kind, palette, 0.24),
            );
        }

        let text_color = if col.numeric {
            palette.editor.list_marker.to_color32()
        } else {
            palette.preview.text.to_color32()
        };
        let data_family = preview_data_family(ui);
        let galley = if col.numeric {
            if is_rtl {
                ui_galley(
                    ui,
                    &bidi::ltr_isolate(cell_text),
                    FontId::new(font_sz, data_family),
                    text_color,
                    TextDir::Ltr,
                )
            } else {
                ui.painter().layout_no_wrap(
                    cell_text.to_owned(),
                    FontId::new(font_sz, data_family),
                    text_color,
                )
            }
        } else if bidi::contains_rtl_char(cell_text) {
            ui_galley(
                ui,
                cell_text,
                FontId::new(font_sz, data_family),
                text_color,
                TextDir::Rtl,
            )
        } else if is_rtl {
            ui_galley(
                ui,
                &bidi::ltr_isolate(cell_text),
                FontId::new(font_sz, data_family),
                text_color,
                ui_dir,
            )
        } else {
            ui.painter().layout_no_wrap(
                cell_text.to_owned(),
                FontId::new(font_sz, data_family),
                text_color,
            )
        };
        let avail_w = (col_w - cell_pad_x * 2.0).max(4.0);
        let text_clip = Rect::from_min_max(
            Pos2::new(cell_rect.left() + cell_pad_x, cell_rect.top()),
            Pos2::new(cell_rect.right() - cell_pad_x, cell_rect.bottom()),
        );
        let text_pos = if is_rtl {
            if col.numeric {
                Pos2::new(
                    cell_rect.left() + cell_pad_x,
                    cell_rect.center().y - galley.size().y * 0.5,
                )
            } else {
                Pos2::new(
                    cell_rect.right() - cell_pad_x - galley.size().x,
                    cell_rect.center().y - galley.size().y * 0.5,
                )
            }
        } else if col.numeric {
            let w = galley.size().x.min(avail_w);
            Pos2::new(
                cell_rect.right() - cell_pad_x - w,
                cell_rect.center().y - galley.size().y * 0.5,
            )
        } else {
            Pos2::new(
                cell_rect.left() + cell_pad_x,
                cell_rect.center().y - galley.size().y * 0.5,
            )
        };
        ui.painter()
            .with_clip_rect(ui.clip_rect().intersect(text_clip))
            .galley(text_pos, galley, text_color);

        if is_cell_highlighted {
            ui.painter().rect_stroke(
                cell_rect,
                CornerRadius::ZERO,
                Stroke::new(1.5, palette.ui.accent.to_color32()),
                egui::StrokeKind::Inside,
            );
        }

        let cell_byte_offset = dataset
            .cell_byte_ranges
            .get(src_row_idx)
            .and_then(|r| r.get(col_idx))
            .filter(|&&(s, e)| e > s)
            .map(|&(s, _)| s)
            .or(row_byte_offset);

        if cell_resp.clicked() {
            *new_highlight = Some((dataset_idx, src_row_idx, Some(col_idx)));
            actions.push(StructuredPreviewAction::CopyText {
                label: i18n.t("table.label_cell").to_owned(),
                text: cell_text.to_owned(),
            });
        }
        if cell_resp.secondary_clicked() {
            *new_highlight = Some((dataset_idx, src_row_idx, Some(col_idx)));
        }
        cell_resp.context_menu(|ui| {
            ui.set_min_width(195.0);
            if ui
                .button(ui_menu_text(ui, i18n.t("table.copy_cell"), ui_dir))
                .clicked()
            {
                actions.push(StructuredPreviewAction::CopyText {
                    label: i18n.t("table.label_cell").to_owned(),
                    text: cell_text.to_owned(),
                });
                ui.close();
            }
            if ui
                .button(ui_menu_text(ui, i18n.t("table.copy_row_tsv"), ui_dir))
                .clicked()
            {
                actions.push(StructuredPreviewAction::CopyText {
                    label: i18n.t("table.label_row_tsv").to_owned(),
                    text: format_row_tsv(row),
                });
                ui.close();
            }
            if ui
                .button(ui_menu_text(ui, i18n.t("table.copy_row_json"), ui_dir))
                .clicked()
            {
                actions.push(StructuredPreviewAction::CopyText {
                    label: i18n.t("table.label_row_json").to_owned(),
                    text: format_row_json(&dataset.columns, row),
                });
                ui.close();
            }
            if !cell_text.is_empty()
                && ui
                    .button(ui_menu_text(ui, i18n.t("table.filter_by_value"), ui_dir))
                    .clicked()
            {
                *table_cmd = Some(TableUiCmd::SetFilter(cell_text.to_owned()));
                ui.close();
            }
            if let Some(byte_offset) = cell_byte_offset
                && ui
                    .button(ui_menu_text(ui, i18n.t("table.jump_to_source"), ui_dir))
                    .clicked()
            {
                actions.push(StructuredPreviewAction::JumpToByte(byte_offset));
                ui.close();
            }
            render_structured_common_menu_items(ui, menu_ctx, true, i18n, actions);
        });
        if !cell_text.is_empty() {
            let tip = if col.numeric || (is_rtl && !bidi::contains_rtl_char(cell_text)) {
                bidi::ltr_isolate(cell_text)
            } else {
                cell_text.to_owned()
            };
            with_tooltip(cell_resp, &tip, ui_dir);
        }

        if is_rtl {
            x -= col_w;
        } else {
            x += col_w;
        }
    }

    ui.painter().hline(
        row_rect.left()..=row_rect.right(),
        row_rect.bottom(),
        Stroke::new(1.0, border_color),
    );

    if del_above {
        paint_diff_deletion_ribbon(
            ui.painter(),
            row_rect.left(),
            row_rect.right(),
            row_rect.top(),
            Some(gutter_rect.left()),
            palette,
        );
    }
    if del_below {
        paint_diff_deletion_ribbon(
            ui.painter(),
            row_rect.left(),
            row_rect.right(),
            row_rect.bottom(),
            Some(gutter_rect.left()),
            palette,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::ThemeRegistry;

    fn sample_datasets() -> Vec<TableDataset> {
        vec![
            TableDataset {
                id: "items".to_owned(),
                label: "$.items".to_owned(),
                columns: vec![
                    TableColumn {
                        name: "name".to_owned(),
                        numeric: false,
                        byte_offset: 0,
                    },
                    TableColumn {
                        name: "score".to_owned(),
                        numeric: true,
                        byte_offset: 10,
                    },
                ],
                rows: vec![
                    vec!["Charlie".to_owned(), "2".to_owned()],
                    vec!["alice".to_owned(), "10".to_owned()],
                    vec!["Bob".to_owned(), "".to_owned()],
                    vec!["delta".to_owned(), "-3.5".to_owned()],
                ],
                row_byte_offsets: vec![10, 30, 50, 70],
                row_byte_ends: vec![28, 48, 68, 88],
                cell_byte_ranges: vec![
                    vec![(11, 20), (21, 27)],
                    vec![(31, 40), (41, 47)],
                    vec![(51, 60), (61, 67)],
                    vec![(71, 80), (81, 87)],
                ],
            },
            TableDataset {
                id: "meta".to_owned(),
                label: "Properties".to_owned(),
                columns: vec![
                    TableColumn {
                        name: "key".to_owned(),
                        numeric: false,
                        byte_offset: 0,
                    },
                    TableColumn {
                        name: "value".to_owned(),
                        numeric: false,
                        byte_offset: 0,
                    },
                ],
                rows: vec![vec!["version".to_owned(), "1.0".to_owned()]],
                row_byte_offsets: vec![0],
                row_byte_ends: vec![9],
                cell_byte_ranges: vec![vec![(0, 5), (6, 9)]],
            },
        ]
    }

    #[test]
    fn sorts_numerically_and_lexically_with_blanks_at_end() {
        let ds = &sample_datasets()[0];

        // Numeric ascending: -3.5 (3), 2 (0), 10 (1), "" (2)
        let num_asc = filter_and_sort_rows(ds, "", Some((1, SortDir::Asc)));
        assert_eq!(num_asc, vec![3, 0, 1, 2]);

        // Numeric descending: 10 (1), 2 (0), -3.5 (3), "" (2)
        let num_desc = filter_and_sort_rows(ds, "", Some((1, SortDir::Desc)));
        assert_eq!(num_desc, vec![1, 0, 3, 2]);

        // Lexical case-insensitive ascending: alice (1), Bob (2), Charlie (0), delta (3)
        let lex_asc = filter_and_sort_rows(ds, "", Some((0, SortDir::Asc)));
        assert_eq!(lex_asc, vec![1, 2, 0, 3]);

        // Filter substring
        let filtered = filter_and_sort_rows(ds, "AL", None);
        assert_eq!(filtered, vec![1]);
    }

    #[test]
    fn caches_base_column_widths_per_doc_version_dataset_and_theme() {
        let datasets = sample_datasets();
        let registry = ThemeRegistry::new_with_builtins();
        let dark = registry.get("one-dark").clone();
        let light = registry.get("github-light").clone();

        let menu_ctx = StructuredMenuContext {
            file_type: crate::model::FileType::Json,
            structured_mode: crate::model::StructuredViewMode::Table,
            view_mode: crate::model::ViewMode::Split,
            csv_delimiter: crate::model::CsvDelimiter::Auto,
            csv_has_header: true,
        };
        let i18n = I18n::default();
        let mut state = TableViewState::default();
        let ctx = egui::Context::default();
        let mut out1 = ctx.run_ui(egui::RawInput::default(), |ui| {
            state.show(ui, &datasets, 1, menu_ctx, None, &dark, ZoomState::default(), &i18n);
        });
        out1.textures_delta.clear();
        let widths_v1 = state.base_col_widths.clone();
        assert_eq!(widths_v1.len(), 2);
        assert_eq!(
            state.base_widths_key,
            Some((1, 0, "one-dark".to_owned()))
        );

        // Zoom change should NOT recompute base_widths_key.
        let mut out2 = ctx.run_ui(egui::RawInput::default(), |ui| {
            state.show(ui, &datasets, 1, menu_ctx, None, &dark, ZoomState::new(1.5), &i18n);
        });
        out2.textures_delta.clear();
        assert_eq!(state.base_col_widths, widths_v1);

        // Theme change updates key.
        let mut out3 = ctx.run_ui(egui::RawInput::default(), |ui| {
            state.show(ui, &datasets, 1, menu_ctx, None, &light, ZoomState::default(), &i18n);
        });
        out3.textures_delta.clear();
        assert_eq!(
            state.base_widths_key,
            Some((1, 0, "github-light".to_owned()))
        );
    }

    #[test]
    fn headless_table_view_renders_cleanly_and_reveals_cell_by_byte_offset() {
        let datasets = sample_datasets();
        let menu_ctx = StructuredMenuContext {
            file_type: crate::model::FileType::Json,
            structured_mode: crate::model::StructuredViewMode::Table,
            view_mode: crate::model::ViewMode::Split,
            csv_delimiter: crate::model::CsvDelimiter::Auto,
            csv_has_header: true,
        };
        let mut state = TableViewState::default();
        let registry = ThemeRegistry::new_with_builtins();
        let palette = registry.get("one-dark").clone();
        let i18n = I18n::default();
        let ctx = egui::Context::default();
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            let actions = state.show(ui, &datasets, 1, menu_ctx, None, &palette, ZoomState::default(), &i18n);
            assert!(actions.is_empty());
        });
        assert!(!output.shapes.is_empty());
        output.textures_delta.clear();

        // Byte 44 lies inside row 1, col 1 of dataset 0 ("10").
        assert!(state.reveal_byte_offset(&datasets, 44));
        assert_eq!(state.highlighted_cell, Some((0, 1, Some(1))));
    }
}
