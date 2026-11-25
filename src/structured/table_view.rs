use std::cmp::Ordering;

use egui::{Align2, CornerRadius, FontFamily, FontId, Margin, Pos2, Rect, RichText, Sense, Stroke, Vec2};

use crate::model::{StructuredPreviewAction, ThemePalette, ZoomState};
use crate::structured::model::{TableColumn, TableDataset};
use crate::structured::scaled_font;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SortDir {
    Asc,
    Desc,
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
}

impl TableViewState {
    pub fn show(
        &mut self,
        ui: &mut egui::Ui,
        tables: &[TableDataset],
        doc_version: u64,
        palette: &ThemePalette,
        zoom: ZoomState,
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
        }

        if tables.is_empty() {
            ui.centered_and_justified(|ui| {
                ui.label(
                    RichText::new("No tabular datasets in this document.")
                        .size(scaled_font(zoom, 13.0))
                        .color(palette.ui.text_muted.to_color32()),
                );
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
        self.render_subheader(ui, tables, visible_rows, total_rows, palette, zoom);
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
            ui.centered_and_justified(|ui| {
                ui.label(
                    RichText::new("Selected dataset has no columns.")
                        .size(scaled_font(zoom, 13.0))
                        .color(palette.ui.text_muted.to_color32()),
                );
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

        egui::ScrollArea::horizontal()
            .id_salt(("mymd_structured_table_hscroll", dataset_idx))
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing = Vec2::ZERO;
                ui.set_min_width(table_w);

                render_table_header(
                    ui,
                    dataset,
                    gutter_w,
                    &col_widths,
                    header_h,
                    cell_pad_x,
                    self.sort_col,
                    palette,
                    zoom,
                    &mut clicked_sort_col,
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
                let visible_len = self.filtered_sorted_indices.len();

                egui::ScrollArea::vertical()
                    .id_salt(("mymd_structured_table_vscroll", dataset_idx))
                    .max_height(body_h)
                    .wheel_scroll_multiplier(Vec2::new(1.0, 1.6))
                    .auto_shrink([false, false])
                    .show_rows(ui, row_h, visible_len, |ui, range| {
                        ui.spacing_mut().item_spacing.y = 0.0;
                        for vis_idx in range {
                            let src_row_idx = self.filtered_sorted_indices[vis_idx];
                            render_table_data_row(
                                ui,
                                vis_idx,
                                src_row_idx,
                                dataset,
                                gutter_w,
                                &col_widths,
                                row_h,
                                cell_pad_x,
                                palette,
                                zoom,
                                &mut actions,
                            );
                        }
                    });
            });

        if let Some(col_idx) = clicked_sort_col {
            self.sort_col = match self.sort_col {
                Some((c, SortDir::Asc)) if c == col_idx => Some((col_idx, SortDir::Desc)),
                Some((c, SortDir::Desc)) if c == col_idx => None,
                _ => Some((col_idx, SortDir::Asc)),
            };
            self.filter_sort_key = None;
        }

        actions
    }

    fn render_subheader(
        &mut self,
        ui: &mut egui::Ui,
        tables: &[TableDataset],
        visible_rows: usize,
        total_rows: usize,
        palette: &ThemePalette,
        zoom: ZoomState,
    ) {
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
            ui.horizontal_wrapped(|ui| {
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
                        let btn = egui::Button::new(
                            RichText::new(&ds.label)
                                .size(scaled_font(zoom, 11.5))
                                .color(fg),
                        )
                        .fill(bg)
                        .stroke(Stroke::new(1.0, border))
                        .corner_radius(CornerRadius::same(4));
                        if ui.add(btn).clicked() {
                            self.selected_dataset_idx = idx;
                        }
                    }
                }

                let search_w = (ui.available_width() * 0.35).clamp(100.0, zoom.scaled(200.0));
                ui.add(
                    egui::TextEdit::singleline(&mut self.search_query)
                        .hint_text("Filter rows…")
                        .font(FontId::new(font_sz, FontFamily::Proportional))
                        .desired_width(search_w),
                );
                if !self.search_query.is_empty()
                    && ui
                        .add(
                            egui::Button::new(
                                RichText::new("×")
                                    .size(font_sz)
                                    .color(palette.ui.text_primary.to_color32()),
                            )
                            .fill(palette.ui.bg_elevated.to_color32())
                            .stroke(Stroke::new(1.0, border))
                            .corner_radius(CornerRadius::same(4)),
                        )
                        .on_hover_text("Clear filter")
                        .clicked()
                {
                    self.search_query.clear();
                }

                ui.label(
                    RichText::new(format!("{visible_rows} / {total_rows} rows"))
                        .size(scaled_font(zoom, 11.5))
                        .color(palette.ui.text_muted.to_color32()),
                );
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
        self.base_col_widths = compute_base_column_widths(dataset, |text, is_header| {
            let font = if is_header {
                FontId::new(12.5, FontFamily::Proportional)
            } else {
                FontId::new(12.5, FontFamily::Monospace)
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

#[allow(clippy::too_many_arguments)]
fn render_table_header(
    ui: &mut egui::Ui,
    dataset: &TableDataset,
    gutter_w: f32,
    col_widths: &[f32],
    header_h: f32,
    cell_pad_x: f32,
    sort_col: Option<(usize, SortDir)>,
    palette: &ThemePalette,
    zoom: ZoomState,
    clicked_sort_col: &mut Option<usize>,
) {
    let total_w = gutter_w + col_widths.iter().sum::<f32>();
    let (row_rect, _) = ui.allocate_exact_size(Vec2::new(total_w, header_h), Sense::hover());

    let header_bg = palette.preview.table_header_bg.to_color32();
    let border_color = palette.preview.table_border.to_color32();
    ui.painter()
        .rect_filled(row_rect, CornerRadius::ZERO, header_bg);

    let font_sz = scaled_font(zoom, 12.0);

    // Gutter '#' cell
    let gutter_rect = Rect::from_min_size(row_rect.min, Vec2::new(gutter_w, header_h));
    ui.painter().text(
        gutter_rect.center(),
        Align2::CENTER_CENTER,
        "#",
        FontId::new(font_sz, FontFamily::Monospace),
        palette.ui.text_muted.to_color32(),
    );

    let mut x = row_rect.left() + gutter_w;
    for (col_idx, (col, &col_w)) in dataset.columns.iter().zip(col_widths.iter()).enumerate() {
        ui.painter().vline(
            x,
            row_rect.top()..=row_rect.bottom(),
            Stroke::new(1.0, border_color),
        );

        let cell_rect = Rect::from_min_size(Pos2::new(x, row_rect.top()), Vec2::new(col_w, header_h));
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

        let sort_indicator = match sort_col {
            Some((c, SortDir::Asc)) if c == col_idx => " ▲",
            Some((c, SortDir::Desc)) if c == col_idx => " ▼",
            _ => "",
        };

        let text_color = if sort_col.is_some_and(|(c, _)| c == col_idx) {
            palette.ui.accent.to_color32()
        } else {
            palette.preview.heading.to_color32()
        };

        let ind_galley = if sort_indicator.is_empty() {
            None
        } else {
            Some(ui.painter().layout_no_wrap(
                sort_indicator.to_owned(),
                FontId::new(scaled_font(zoom, 10.0), FontFamily::Proportional),
                text_color,
            ))
        };
        let ind_w = ind_galley.as_ref().map_or(0.0, |g| g.size().x);

        let avail_name_w = (col_w - cell_pad_x * 2.0 - ind_w).max(8.0);
        let name_galley = ui.painter().layout_no_wrap(
            col.name.clone(),
            FontId::new(font_sz, FontFamily::Proportional),
            text_color,
        );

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
    vis_idx: usize,
    src_row_idx: usize,
    dataset: &TableDataset,
    gutter_w: f32,
    col_widths: &[f32],
    row_h: f32,
    cell_pad_x: f32,
    palette: &ThemePalette,
    zoom: ZoomState,
    actions: &mut Vec<StructuredPreviewAction>,
) {
    let total_w = gutter_w + col_widths.iter().sum::<f32>();
    let (row_rect, _) = ui.allocate_exact_size(Vec2::new(total_w, row_h), Sense::hover());
    if !ui.is_rect_visible(row_rect) {
        return;
    }

    let row_hovered = ui.rect_contains_pointer(row_rect);
    let bg = if row_hovered {
        palette.ui.hover_bg.to_color32()
    } else if vis_idx % 2 == 1 {
        palette.preview.table_stripe_bg.to_color32()
    } else {
        palette.preview.bg.to_color32()
    };
    ui.painter().rect_filled(row_rect, CornerRadius::ZERO, bg);

    let border_color = palette.preview.table_border.to_color32();
    let font_sz = scaled_font(zoom, 12.0);
    let row = &dataset.rows[src_row_idx];

    // Row index gutter '#'
    let gutter_rect = Rect::from_min_size(row_rect.min, Vec2::new(gutter_w, row_h));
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
    ui.painter().text(
        Pos2::new(gutter_rect.right() - cell_pad_x, gutter_rect.center().y),
        Align2::RIGHT_CENTER,
        (src_row_idx + 1).to_string(),
        FontId::new(scaled_font(zoom, 11.0), FontFamily::Monospace),
        palette.ui.text_muted.to_color32(),
    );
    if gutter_resp.clicked() {
        if let Some(&byte_offset) = dataset.row_byte_offsets.get(src_row_idx) {
            actions.push(StructuredPreviewAction::JumpToByte(byte_offset));
        }
    }

    let mut x = row_rect.left() + gutter_w;
    for (col_idx, (col, &col_w)) in dataset.columns.iter().zip(col_widths.iter()).enumerate() {
        ui.painter().vline(
            x,
            row_rect.top()..=row_rect.bottom(),
            Stroke::new(1.0, border_color),
        );

        let cell_rect = Rect::from_min_size(Pos2::new(x, row_rect.top()), Vec2::new(col_w, row_h));
        let cell_text = row.get(col_idx).map(String::as_str).unwrap_or("");
        let cell_resp = ui.interact(
            cell_rect,
            ui.scope_id().with(("mymd_tbl_cell", vis_idx, col_idx)),
            Sense::click(),
        );
        if cell_resp.hovered() {
            ui.painter().rect_filled(
                cell_rect,
                CornerRadius::ZERO,
                palette.ui.selection_bg.to_color32(),
            );
        }

        let text_color = if col.numeric {
            palette.editor.list_marker.to_color32()
        } else {
            palette.preview.text.to_color32()
        };
        let galley = ui.painter().layout_no_wrap(
            cell_text.to_owned(),
            FontId::new(font_sz, FontFamily::Monospace),
            text_color,
        );
        let avail_w = (col_w - cell_pad_x * 2.0).max(4.0);
        let text_clip = Rect::from_min_max(
            Pos2::new(cell_rect.left() + cell_pad_x, cell_rect.top()),
            Pos2::new(cell_rect.right() - cell_pad_x, cell_rect.bottom()),
        );
        let text_pos = if col.numeric {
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

        if cell_resp.clicked() {
            actions.push(StructuredPreviewAction::CopyText {
                label: "cell".to_owned(),
                text: cell_text.to_owned(),
            });
        }
        if !cell_text.is_empty() {
            cell_resp.on_hover_text(cell_text);
        }

        x += col_w;
    }

    ui.painter().hline(
        row_rect.left()..=row_rect.right(),
        row_rect.bottom(),
        Stroke::new(1.0, border_color),
    );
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

        let mut state = TableViewState::default();
        let ctx = egui::Context::default();
        let mut out1 = ctx.run_ui(egui::RawInput::default(), |ui| {
            state.show(ui, &datasets, 1, &dark, ZoomState::default());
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
            state.show(ui, &datasets, 1, &dark, ZoomState::new(1.5));
        });
        out2.textures_delta.clear();
        assert_eq!(state.base_col_widths, widths_v1);

        // Theme change updates key.
        let mut out3 = ctx.run_ui(egui::RawInput::default(), |ui| {
            state.show(ui, &datasets, 1, &light, ZoomState::default());
        });
        out3.textures_delta.clear();
        assert_eq!(
            state.base_widths_key,
            Some((1, 0, "github-light".to_owned()))
        );
    }

    #[test]
    fn headless_table_view_renders_cleanly() {
        let datasets = sample_datasets();
        let mut state = TableViewState::default();
        let registry = ThemeRegistry::new_with_builtins();
        let palette = registry.get("one-dark").clone();
        let ctx = egui::Context::default();
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            let actions = state.show(ui, &datasets, 1, &palette, ZoomState::default());
            assert!(actions.is_empty());
        });
        assert!(!output.shapes.is_empty());
        output.textures_delta.clear();
    }
}
