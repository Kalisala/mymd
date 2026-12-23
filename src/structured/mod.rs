pub mod csv;
pub mod diagram_view;
pub mod json;
pub mod model;
pub mod table_view;
pub mod tree_view;
pub mod xml;

use egui::{Button, Color32, CornerRadius, FontId, Label, Margin, Stroke, Vec2};

use crate::bidi;
use crate::editor::diff::SourceDiffIndex;
use crate::i18n::I18n;
use crate::model::{
    CsvDelimiter, DataToolAction, FileType, StructuredPreviewAction, StructuredViewMode,
    ThemePalette, ViewMode, ZoomState,
};
use crate::structured::diagram_view::DiagramViewState;
use crate::structured::model::{
    ParseDiagnostic, StructuredDocument, StructuredMenuContext, StructuredParseOutcome, ValueKind,
};
use crate::structured::table_view::TableViewState;
use crate::structured::tree_view::TreeViewState;
use crate::toolbar::{ui_menu_text, ui_widget_text, ui_wrapped_widget_text};

#[derive(Debug, Default)]
pub struct StructuredPreviewCache {
    cache_key: Option<(u64, FileType, StructuredViewMode, CsvDelimiter, bool)>,
    last_file_type: Option<FileType>,
    last_valid_doc: Option<StructuredDocument>,
    doc_version: u64,
    diagnostics: Vec<ParseDiagnostic>,
    tree_view: TreeViewState,
    diagram_view: DiagramViewState,
    table_view: TableViewState,
}

impl StructuredPreviewCache {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn invalidate_font_cache(&mut self) {
        self.doc_version = self.doc_version.wrapping_add(1);
    }

    #[allow(clippy::too_many_arguments)]
    pub fn ensure_parsed_for_mode(
        &mut self,
        text: &str,
        revision: u64,
        file_type: FileType,
        mode: StructuredViewMode,
        csv_delimiter: CsvDelimiter,
        csv_has_header: bool,
    ) {
        if self.last_file_type != Some(file_type) {
            if self.last_file_type.is_some() {
                self.last_valid_doc = None;
                self.diagnostics.clear();
                self.doc_version = self.doc_version.wrapping_add(1);
            }
            self.last_file_type = Some(file_type);
        }

        let key = (revision, file_type, mode, csv_delimiter, csv_has_header);
        if self.cache_key != Some(key) {
            self.cache_key = Some(key);
            let outcome = match file_type {
                FileType::Json => json::parse_json_for_mode(text, mode),
                FileType::Xml => xml::parse_xml_for_mode(text, mode),
                FileType::Csv => csv::parse_csv_for_mode(text, csv_delimiter, csv_has_header, mode),
                FileType::Markdown
                | FileType::Mermaid
                | FileType::Code(_)
                | FileType::PlainText => {
                    StructuredParseOutcome::default()
                }
            };
            self.apply_outcome(outcome);
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn render(
        &mut self,
        ui: &mut egui::Ui,
        text: &str,
        revision: u64,
        file_type: FileType,
        mode: StructuredViewMode,
        view_mode: ViewMode,
        csv_delimiter: CsvDelimiter,
        csv_has_header: bool,
        diff: Option<&SourceDiffIndex>,
        palette: &ThemePalette,
        zoom: ZoomState,
        i18n: &I18n,
    ) -> Vec<StructuredPreviewAction> {
        self.ensure_parsed_for_mode(text, revision, file_type, mode, csv_delimiter, csv_has_header);
        let menu_ctx = StructuredMenuContext {
            file_type,
            structured_mode: mode,
            view_mode,
            csv_delimiter,
            csv_has_header,
        };
        self.render_cached(ui, menu_ctx, diff.filter(|d| !d.is_empty()), palette, zoom, i18n)
    }

    pub fn reveal_byte_offset(&mut self, mode: StructuredViewMode, byte_offset: usize) -> bool {
        let Some(doc) = self.last_valid_doc.as_ref() else {
            return false;
        };
        match mode {
            StructuredViewMode::Tree => self.tree_view.reveal_byte_offset(doc.tree.as_ref(), byte_offset),
            StructuredViewMode::Diagram => self.diagram_view.reveal_byte_offset(&doc.diagram, byte_offset),
            StructuredViewMode::Table => self.table_view.reveal_byte_offset(&doc.tables, byte_offset),
        }
    }

    fn apply_outcome(&mut self, outcome: StructuredParseOutcome) {
        self.diagnostics = outcome.diagnostics;
        if let Some(doc) = outcome.document {
            self.last_file_type = Some(doc.file_type);
            self.last_valid_doc = Some(doc);
            self.doc_version = self.doc_version.wrapping_add(1);
        }
    }

    fn render_cached(
        &mut self,
        ui: &mut egui::Ui,
        menu_ctx: StructuredMenuContext,
        diff: Option<&SourceDiffIndex>,
        palette: &ThemePalette,
        zoom: ZoomState,
        i18n: &I18n,
    ) -> Vec<StructuredPreviewAction> {
        let mut actions = Vec::new();

        if !self.diagnostics.is_empty() {
            render_diagnostic_banner(ui, &self.diagnostics, palette, zoom, i18n, &mut actions);
            ui.add_space(zoom.scaled(6.0).round());
        }

        let Some(doc) = self.last_valid_doc.as_ref() else {
            render_empty_state(
                ui,
                menu_ctx,
                !self.diagnostics.is_empty(),
                palette,
                zoom,
                i18n,
                &mut actions,
            );
            return actions;
        };

        let doc_version = self.doc_version;
        match menu_ctx.structured_mode {
            StructuredViewMode::Tree => actions.extend(self.tree_view.show(
                ui,
                doc.tree.as_ref(),
                doc_version,
                menu_ctx,
                diff,
                palette,
                zoom,
                i18n,
            )),
            StructuredViewMode::Diagram => actions.extend(self.diagram_view.show(
                ui,
                &doc.diagram,
                doc_version,
                menu_ctx,
                diff,
                palette,
                zoom,
                i18n,
            )),
            StructuredViewMode::Table => actions.extend(self.table_view.show(
                ui,
                &doc.tables,
                doc_version,
                menu_ctx,
                diff,
                palette,
                zoom,
                i18n,
            )),
        }

        actions
    }

    pub fn status_summary(&self) -> Option<&str> {
        self.last_valid_doc.as_ref().map(|d| d.summary.as_str())
    }

    pub fn detected_csv_delimiter(&self) -> Option<u8> {
        self.last_valid_doc
            .as_ref()
            .and_then(|d| d.detected_csv_delimiter)
    }

    pub fn has_error(&self) -> bool {
        !self.diagnostics.is_empty()
    }
}

fn render_diagnostic_banner(
    ui: &mut egui::Ui,
    diagnostics: &[ParseDiagnostic],
    palette: &ThemePalette,
    zoom: ZoomState,
    i18n: &I18n,
    actions: &mut Vec<StructuredPreviewAction>,
) {
    let Some(first) = diagnostics.first() else {
        return;
    };
    let ui_dir = i18n.direction();
    let is_rtl = ui_dir.is_rtl();
    let danger = palette.ui.danger.to_color32();
    let bg = blend_color(palette.preview.bg.to_color32(), danger, 0.14);
    let border = blend_color(palette.ui.border.to_color32(), danger, 0.55);
    let pad_x = zoom.scaled(10.0).round() as i8;
    let pad_y = zoom.scaled(6.0).round() as i8;

    let frame = egui::Frame::NONE
        .fill(bg)
        .stroke(Stroke::new(1.0, border))
        .corner_radius(CornerRadius::same(zoom.scaled(6.0).round() as u8))
        .inner_margin(Margin::symmetric(pad_x, pad_y));

    frame.show(ui, |ui| {
        ui.set_min_width(ui.available_width());
        ui.with_layout(bidi::row_layout(is_rtl).with_main_wrap(true), |ui| {
            let line_raw = first.line.to_string();
            let col_raw = first.col.to_string();
            let line_str = if is_rtl {
                bidi::ltr_isolate(&line_raw)
            } else {
                line_raw
            };
            let col_str = if is_rtl {
                bidi::ltr_isolate(&col_raw)
            } else {
                col_raw
            };
            let err_message = if is_rtl && !bidi::contains_rtl_char(&first.message) {
                bidi::ltr_isolate(&first.message)
            } else {
                first.message.clone()
            };
            let mut msg = i18n.tf(
                "structured.syntax_error",
                &[
                    ("line", &line_str),
                    ("col", &col_str),
                    ("message", &err_message),
                ],
            );
            if diagnostics.len() > 1 {
                let more_str = (diagnostics.len() - 1).to_string();
                msg.push_str(&i18n.tf("structured.more_errors", &[("count", &more_str)]));
            }
            let wrap_w = (ui.available_width() - zoom.scaled(76.0)).max(120.0);
            ui.add(
                Label::new(ui_wrapped_widget_text(
                    ui,
                    &msg,
                    FontId::proportional(scaled_font(zoom, 12.5)),
                    danger,
                    wrap_w,
                    ui_dir,
                ))
                .wrap(),
            );
            let jump_btn = egui::Button::new(ui_widget_text(
                i18n.t("structured.jump"),
                FontId::proportional(scaled_font(zoom, 11.5)),
                palette.ui.accent_text.to_color32(),
                ui_dir,
            ))
            .fill(danger)
            .corner_radius(CornerRadius::same(4));
            if ui.add(jump_btn).clicked() {
                actions.push(StructuredPreviewAction::JumpToByte(first.byte_offset));
            }
        });
    });
}

fn render_empty_state(
    ui: &mut egui::Ui,
    menu_ctx: StructuredMenuContext,
    has_error: bool,
    palette: &ThemePalette,
    zoom: ZoomState,
    i18n: &I18n,
    actions: &mut Vec<StructuredPreviewAction>,
) {
    let ui_dir = i18n.direction();
    let is_rtl = ui_dir.is_rtl();
    let avail = ui.available_size().max(Vec2::new(120.0, 80.0));
    let resp = ui
        .allocate_ui(avail, |ui| {
            ui.centered_and_justified(|ui| {
                let pad = zoom.scaled(16.0).round() as i8;
                let frame = egui::Frame::NONE
                    .fill(palette.ui.bg_panel.to_color32())
                    .stroke(Stroke::new(1.0, palette.ui.border.to_color32()))
                    .corner_radius(CornerRadius::same(zoom.scaled(8.0).round() as u8))
                    .inner_margin(Margin::same(pad));
                frame.show(ui, |ui| {
                    let raw_ft_name = menu_ctx.file_type.localized_name(i18n);
                    let ft_name = if is_rtl && !bidi::contains_rtl_char(raw_ft_name) {
                        bidi::ltr_isolate(raw_ft_name)
                    } else {
                        raw_ft_name.to_owned()
                    };
                    let title = if has_error {
                        i18n.tf("structured.unable_to_parse", &[("file_type", &ft_name)])
                    } else {
                        i18n.tf("structured.no_data_to_preview", &[("file_type", &ft_name)])
                    };
                    let subtitle = if has_error {
                        i18n.t("structured.fix_syntax_hint")
                    } else {
                        i18n.t("structured.enter_or_open_hint")
                    };
                    ui.vertical_centered(|ui| {
                        ui.label(ui_widget_text(
                            &title,
                            FontId::proportional(scaled_font(zoom, 14.0)),
                            palette.ui.text_primary.to_color32(),
                            ui_dir,
                        ));
                        ui.add_space(zoom.scaled(4.0));
                        ui.label(ui_widget_text(
                            subtitle,
                            FontId::proportional(scaled_font(zoom, 12.0)),
                            palette.ui.text_muted.to_color32(),
                            ui_dir,
                        ));
                    });
                });
            });
        })
        .response;
    resp.container_context_menu(|ui| {
        ui.set_min_width(195.0);
        render_structured_common_menu_items(ui, menu_ctx, false, i18n, actions);
    });
}

/// Shared bottom section for Structured Preview context menus (Tree, Table, Diagram, Empty).
pub(crate) fn render_structured_common_menu_items(
    ui: &mut egui::Ui,
    menu_ctx: StructuredMenuContext,
    leading_separator: bool,
    i18n: &I18n,
    actions: &mut Vec<StructuredPreviewAction>,
) {
    let ui_dir = i18n.direction();
    if leading_separator {
        ui.separator();
    }

    let modes = menu_ctx.file_type.structured_modes();
    if !modes.is_empty() {
        ui.menu_button(
            ui_menu_text(ui, i18n.t("structured.structured_view"), ui_dir),
            |ui| {
                ui.set_min_width(150.0);
                for &mode in modes {
                    let name = mode.localized_label(i18n);
                    let label = if mode == menu_ctx.structured_mode {
                        format!("✓ {name}")
                    } else {
                        format!("   {name}")
                    };
                    if ui.button(ui_menu_text(ui, &label, ui_dir)).clicked() {
                        actions.push(StructuredPreviewAction::SetStructuredViewMode(mode));
                        ui.close();
                    }
                }
            },
        );
    }

    ui.menu_button(
        ui_menu_text(ui, i18n.t("structured.data_tools"), ui_dir),
        |ui| {
            ui.set_min_width(210.0);
            match menu_ctx.file_type {
                FileType::Json | FileType::Xml => {
                    if ui
                        .add(
                            Button::new(ui_menu_text(
                                ui,
                                i18n.t("edit_menu.format_pretty"),
                                ui_dir,
                            ))
                            .shortcut_text("Ctrl+Shift+F"),
                        )
                        .clicked()
                    {
                        actions.push(StructuredPreviewAction::DataTool(
                            DataToolAction::PrettyPrint,
                        ));
                        ui.close();
                    }
                    if ui
                        .button(ui_menu_text(ui, i18n.t("edit_menu.minify"), ui_dir))
                        .clicked()
                    {
                        actions.push(StructuredPreviewAction::DataTool(DataToolAction::Minify));
                        ui.close();
                    }
                    ui.separator();
                    if ui
                        .button(ui_menu_text(ui, i18n.t("edit_menu.validate"), ui_dir))
                        .clicked()
                    {
                        actions.push(StructuredPreviewAction::DataTool(DataToolAction::Validate));
                        ui.close();
                    }
                }
                FileType::Csv => {
                    let hdr_text = i18n.t("structured.first_row_as_header");
                    let header_label = if menu_ctx.csv_has_header {
                        format!("✓ {hdr_text}")
                    } else {
                        format!("   {hdr_text}")
                    };
                    if ui.button(ui_menu_text(ui, &header_label, ui_dir)).clicked() {
                        actions.push(StructuredPreviewAction::ToggleCsvHeader);
                        ui.close();
                    }
                    ui.menu_button(
                        ui_menu_text(ui, i18n.t("structured.delimiter"), ui_dir),
                        |ui| {
                            ui.set_min_width(150.0);
                            for delim in [
                                CsvDelimiter::Auto,
                                CsvDelimiter::Comma,
                                CsvDelimiter::Semicolon,
                                CsvDelimiter::Tab,
                                CsvDelimiter::Pipe,
                            ] {
                                let delim_name = delim.localized_label(i18n);
                                let label = if delim == menu_ctx.csv_delimiter {
                                    format!("✓ {delim_name}")
                                } else {
                                    format!("   {delim_name}")
                                };
                                if ui.button(ui_menu_text(ui, &label, ui_dir)).clicked() {
                                    actions.push(StructuredPreviewAction::SetCsvDelimiter(delim));
                                    ui.close();
                                }
                            }
                        },
                    );
                    ui.separator();
                    if ui
                        .button(ui_menu_text(ui, i18n.t("edit_menu.validate_csv"), ui_dir))
                        .clicked()
                    {
                        actions.push(StructuredPreviewAction::DataTool(DataToolAction::Validate));
                        ui.close();
                    }
                }
                _ => {}
            }
        },
    );

    if ui
        .add(
            Button::new(ui_menu_text(ui, i18n.t("preview.export_pdf"), ui_dir))
                .shortcut_text("Ctrl+Shift+E"),
        )
        .clicked()
    {
        actions.push(StructuredPreviewAction::ExportPdf);
        ui.close();
    }

    ui.menu_button(
        ui_menu_text(ui, i18n.t("preview.layout"), ui_dir),
        |ui| {
            ui.set_min_width(150.0);
            for (mode, key) in [
                (ViewMode::Split, "view_mode.split_view"),
                (ViewMode::EditorOnly, "view_mode.editor_only"),
                (ViewMode::PreviewOnly, "view_mode.preview_only"),
            ] {
                let name = i18n.t(key);
                let label = if mode == menu_ctx.view_mode {
                    format!("✓ {name}")
                } else {
                    format!("   {name}")
                };
                if ui.button(ui_menu_text(ui, &label, ui_dir)).clicked() {
                    actions.push(StructuredPreviewAction::SetViewMode(mode));
                    ui.close();
                }
            }
        },
    );

    ui.menu_button(ui_menu_text(ui, i18n.t("preview.zoom"), ui_dir), |ui| {
        ui.set_min_width(175.0);
        if ui
            .add(
                Button::new(ui_menu_text(ui, i18n.t("preview.zoom_in"), ui_dir))
                    .shortcut_text("Ctrl++"),
            )
            .clicked()
        {
            actions.push(StructuredPreviewAction::ZoomIn);
            ui.close();
        }
        if ui
            .add(
                Button::new(ui_menu_text(ui, i18n.t("preview.zoom_out"), ui_dir))
                    .shortcut_text("Ctrl+-"),
            )
            .clicked()
        {
            actions.push(StructuredPreviewAction::ZoomOut);
            ui.close();
        }
        if ui
            .add(
                Button::new(ui_menu_text(ui, i18n.t("preview.zoom_reset"), ui_dir))
                    .shortcut_text("Ctrl+0"),
            )
            .clicked()
        {
            actions.push(StructuredPreviewAction::ZoomReset);
            ui.close();
        }
    });
}

/// Compact context menu for single-line filter TextEdits in Tree and Table views.
pub(crate) fn render_filter_text_edit_context_menu(
    response: &egui::Response,
    text: &mut String,
    i18n: &I18n,
) {
    let ctx = response.ctx.clone();
    let id = response.id;
    let ui_dir = i18n.direction();
    response.context_menu(|ui| {
        ui.set_min_width(155.0);
        let has_text = !text.is_empty();
        if ui
            .add_enabled(
                has_text,
                Button::new(ui_menu_text(ui, i18n.t("edit_menu.cut"), ui_dir))
                    .shortcut_text("Ctrl+X"),
            )
            .clicked()
        {
            ctx.copy_text(text.clone());
            text.clear();
            ui.close();
        }
        if ui
            .add_enabled(
                has_text,
                Button::new(ui_menu_text(ui, i18n.t("edit_menu.copy"), ui_dir))
                    .shortcut_text("Ctrl+C"),
            )
            .clicked()
        {
            ctx.copy_text(text.clone());
            ui.close();
        }
        if ui
            .add(
                Button::new(ui_menu_text(ui, i18n.t("edit_menu.paste"), ui_dir))
                    .shortcut_text("Ctrl+V"),
            )
            .clicked()
        {
            ctx.memory_mut(|m| m.request_focus(id));
            ctx.send_viewport_cmd(egui::ViewportCommand::RequestPaste);
            ui.close();
        }
        ui.separator();
        if ui
            .add_enabled(
                has_text,
                Button::new(ui_menu_text(ui, i18n.t("edit_menu.select_all"), ui_dir))
                    .shortcut_text("Ctrl+A"),
            )
            .clicked()
        {
            let chars = text.chars().count();
            let mut state = egui::TextEdit::load_state(&ctx, id).unwrap_or_default();
            state.cursor.set_char_range(Some(egui::text::CCursorRange::two(
                egui::text::CCursor::new(0),
                egui::text::CCursor::new(chars),
            )));
            state.store(&ctx, id);
            ctx.memory_mut(|m| m.request_focus(id));
            ui.close();
        }
        if ui
            .add_enabled(
                has_text,
                Button::new(ui_menu_text(ui, i18n.t("structured.clear"), ui_dir)),
            )
            .clicked()
        {
            text.clear();
            ui.close();
        }
    });
}

#[inline]
pub(crate) fn scaled_font(zoom: ZoomState, base: f32) -> f32 {
    zoom.scaled(base).round().max(8.0)
}

pub(crate) fn preview_prose_family(ui: &egui::Ui) -> egui::FontFamily {
    crate::fonts::preview_prose_family_from_ui(ui)
}

pub(crate) fn preview_data_family(ui: &egui::Ui) -> egui::FontFamily {
    let prose = crate::fonts::preview_prose_family_from_ui(ui);
    if prose == egui::FontFamily::Proportional {
        egui::FontFamily::Monospace
    } else {
        prose
    }
}

pub(crate) fn blend_color(a: Color32, b: Color32, t: f32) -> Color32 {
    let t = t.clamp(0.0, 1.0);
    let inv = 1.0 - t;
    Color32::from_rgba_unmultiplied(
        (a.r() as f32 * inv + b.r() as f32 * t).round() as u8,
        (a.g() as f32 * inv + b.g() as f32 * t).round() as u8,
        (a.b() as f32 * inv + b.b() as f32 * t).round() as u8,
        a.a(),
    )
}

pub(crate) fn value_kind_color(kind: ValueKind, palette: &ThemePalette) -> Color32 {
    match kind {
        ValueKind::Object | ValueKind::XmlElement | ValueKind::CsvRoot => {
            palette.editor.heading.to_color32()
        }
        ValueKind::Array | ValueKind::CsvRow => palette.ui.accent.to_color32(),
        ValueKind::String | ValueKind::XmlText | ValueKind::CsvCell => {
            palette.editor.inline_code_fg.to_color32()
        }
        ValueKind::Number => palette.editor.list_marker.to_color32(),
        ValueKind::Bool => palette.editor.italic.to_color32(),
        ValueKind::Null => palette.ui.text_muted.to_color32(),
        ValueKind::XmlComment | ValueKind::XmlProcessingInstruction => {
            palette.editor.blockquote.to_color32()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::structured::model::{
        DiagramBadgeKind, DiagramEdge, DiagramGraph, DiagramNode, DiagramProp, TableColumn,
        TableDataset, TreeNode,
    };
    use crate::theme::ThemeRegistry;

    fn sample_doc(file_type: FileType, summary: &str) -> StructuredDocument {
        StructuredDocument {
            file_type,
            summary: summary.to_owned(),
            detected_csv_delimiter: (file_type == FileType::Csv).then_some(b','),
            tree: Some(TreeNode {
                id: 1,
                key: None,
                display_label: "root".to_owned(),
                value_preview: None,
                kind: ValueKind::Object,
                path: "$".to_owned(),
                copy_value: "{\"a\":1}".to_owned(),
                byte_offset: 0,
                byte_end: 7,
                badge: Some("{1}".to_owned()),
                children: vec![TreeNode {
                    id: 2,
                    key: Some("a".to_owned()),
                    display_label: "a".to_owned(),
                    value_preview: Some("1".to_owned()),
                    kind: ValueKind::Number,
                    path: "$.a".to_owned(),
                    copy_value: "1".to_owned(),
                    byte_offset: 5,
                    byte_end: 6,
                    badge: None,
                    children: Vec::new(),
                }],
            }),
            diagram: DiagramGraph {
                root: Some(1),
                nodes: vec![
                    DiagramNode {
                        id: 1,
                        title: "root".to_owned(),
                        badge: "{1}".to_owned(),
                        badge_kind: DiagramBadgeKind::Object,
                        path: "$".to_owned(),
                        byte_offset: 0,
                        byte_end: 7,
                        props: vec![DiagramProp {
                            key: "a".to_owned(),
                            value: "1".to_owned(),
                            kind: ValueKind::Number,
                            child_node_id: Some(2),
                            byte_offset: 1,
                            byte_end: 6,
                        }],
                        children: vec![2],
                    },
                    DiagramNode {
                        id: 2,
                        title: "a".to_owned(),
                        badge: "num".to_owned(),
                        badge_kind: DiagramBadgeKind::Primitive,
                        path: "$.a".to_owned(),
                        byte_offset: 5,
                        byte_end: 6,
                        props: Vec::new(),
                        children: Vec::new(),
                    },
                ],
                edges: vec![DiagramEdge {
                    from_node: 1,
                    from_prop_idx: Some(0),
                    to_node: 2,
                    label: None,
                }],
                truncated: false,
                total_source_nodes: 2,
            },
            tables: vec![TableDataset {
                id: "root".to_owned(),
                label: "Properties".to_owned(),
                columns: vec![
                    TableColumn {
                        name: "key".to_owned(),
                        numeric: false,
                        byte_offset: 0,
                    },
                    TableColumn {
                        name: "value".to_owned(),
                        numeric: true,
                        byte_offset: 5,
                    },
                ],
                rows: vec![vec!["a".to_owned(), "1".to_owned()]],
                row_byte_offsets: vec![5],
                row_byte_ends: vec![6],
                cell_byte_ranges: vec![vec![(1, 4), (5, 6)]],
            }],
        }
    }

    #[test]
    fn preserves_last_valid_doc_across_syntax_errors_and_clears_on_file_type_change() {
        let mut cache = StructuredPreviewCache::new();
        let initial_ver = cache.doc_version;

        cache.apply_outcome(StructuredParseOutcome {
            document: Some(sample_doc(FileType::Json, "2 keys")),
            diagnostics: Vec::new(),
        });
        assert!(!cache.has_error());
        assert_eq!(cache.status_summary(), Some("2 keys"));
        assert_eq!(cache.doc_version, initial_ver + 1);

        // Temporary syntax error preserves last_valid_doc and does not bump doc_version.
        cache.apply_outcome(StructuredParseOutcome {
            document: None,
            diagnostics: vec![ParseDiagnostic {
                line: 2,
                col: 10,
                byte_offset: 14,
                message: "expected value".to_owned(),
            }],
        });
        assert!(cache.has_error());
        assert_eq!(cache.status_summary(), Some("2 keys"));
        assert_eq!(cache.doc_version, initial_ver + 1);

        // Switching file type clears stale doc in render().
        let registry = ThemeRegistry::new_with_builtins();
        let palette = registry.get("one-dark").clone();
        let i18n = I18n::default();
        let ctx = egui::Context::default();
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            cache.render(
                ui,
                "",
                1,
                FileType::Xml,
                StructuredViewMode::Tree,
                ViewMode::Split,
                CsvDelimiter::Auto,
                true,
                None,
                &palette,
                ZoomState::default(),
                &i18n,
            );
        });
        output.textures_delta.clear();
        assert_eq!(cache.status_summary(), None);
        assert!(cache.has_error());
        assert_eq!(cache.doc_version, initial_ver + 2);
    }

    #[test]
    fn headless_renders_diagnostic_banner_with_last_valid_doc_across_all_modes() {
        let registry = ThemeRegistry::new_with_builtins();
        let palette = registry.get("one-dark").clone();
        let i18n = I18n::default();
        let mut cache = StructuredPreviewCache::new();
        cache.apply_outcome(StructuredParseOutcome {
            document: Some(sample_doc(FileType::Csv, "1 row")),
            diagnostics: vec![ParseDiagnostic {
                line: 3,
                col: 4,
                byte_offset: 20,
                message: "unclosed quote".to_owned(),
            }],
        });
        cache.last_file_type = Some(FileType::Csv);

        let ctx = egui::Context::default();
        for mode in [
            StructuredViewMode::Tree,
            StructuredViewMode::Diagram,
            StructuredViewMode::Table,
        ] {
            cache.cache_key = Some((1, FileType::Csv, mode, CsvDelimiter::Auto, true));
            let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
                cache.render(
                    ui,
                    "ignored",
                    1,
                    FileType::Csv,
                    mode,
                    ViewMode::Split,
                    CsvDelimiter::Auto,
                    true,
                    None,
                    &palette,
                    ZoomState::default(),
                    &i18n,
                );
            });
            assert!(!output.shapes.is_empty());
            output.textures_delta.clear();
        }
        assert_eq!(cache.detected_csv_delimiter(), Some(b','));
    }

    #[test]
    fn headless_renders_diff_highlights_across_markdown_tree_diagram_and_table() {
        let registry = ThemeRegistry::new_with_builtins();
        let palette = registry.get("one-dark").clone();
        let i18n = I18n::default();
        let ctx = egui::Context::default();

        // 1. Markdown preview with modified heading, added list item, edited table row, and deleted block.
        let md_base = "# Title\n\nOld paragraph.\n\n- item 1\n- item 2\n\n| A | B |\n| - | - |\n| 1 | 2 |\n";
        let md_cur = "# Title Edited\n\n- item 1\n- item 2\n- item 3 added\n\n| A | B |\n| - | - |\n| 1 | 99 |\n";
        let md_diff = SourceDiffIndex::build(md_base, md_cur);
        assert!(!md_diff.is_empty());
        let mut preview = crate::preview::PreviewCache::new();
        let mut md_out = ctx.run_ui(egui::RawInput::default(), |ui| {
            preview.render(
                ui,
                md_cur,
                1,
                None,
                Some(&md_diff),
                &palette,
                ZoomState::default(),
                &i18n,
            );
        });
        assert!(!md_out.shapes.is_empty());
        md_out.textures_delta.clear();

        // 2. JSON across Tree, Diagram, and Table modes with added/modified/deleted keys.
        let json_base = "{\n  \"users\": [\n    {\"name\": \"Alice\", \"age\": 30},\n    {\"name\": \"Bob\", \"age\": 25}\n  ],\n  \"removed\": true\n}";
        let json_cur = "{\n  \"users\": [\n    {\"name\": \"Alice\", \"age\": 31},\n    {\"name\": \"Cara\", \"age\": 28}\n  ],\n  \"added\": 42\n}";
        let json_diff = SourceDiffIndex::build(json_base, json_cur);
        assert!(!json_diff.is_empty());
        let mut scache = StructuredPreviewCache::new();
        for mode in [
            StructuredViewMode::Tree,
            StructuredViewMode::Diagram,
            StructuredViewMode::Table,
        ] {
            let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
                scache.render(
                    ui,
                    json_cur,
                    1,
                    FileType::Json,
                    mode,
                    ViewMode::Split,
                    CsvDelimiter::Auto,
                    true,
                    Some(&json_diff),
                    &palette,
                    ZoomState::default(),
                    &i18n,
                );
            });
            assert!(!out.shapes.is_empty());
            out.textures_delta.clear();
        }
    }

    #[test]
    fn bidirectional_reveal_works_for_json_xml_and_csv_across_views() {
        let json_src = "{\n  \"server\": {\n    \"port\": 8080\n  },\n  \"users\": [\n    {\"id\": 1, \"name\": \"Ada\"}\n  ]\n}";
        let port_off = json_src.find("8080").unwrap();
        let ada_off = json_src.find("Ada").unwrap();

        let mut cache = StructuredPreviewCache::new();
        for mode in [
            StructuredViewMode::Tree,
            StructuredViewMode::Diagram,
            StructuredViewMode::Table,
        ] {
            cache.ensure_parsed_for_mode(
                json_src,
                1,
                FileType::Json,
                mode,
                CsvDelimiter::Auto,
                true,
            );
            assert!(cache.reveal_byte_offset(mode, port_off));
            assert!(cache.reveal_byte_offset(mode, ada_off));
        }

        let xml_src = "<catalog><book id=\"1\"><title>Rust</title></book><book id=\"2\"><title>XML</title></book></catalog>";
        let rust_off = xml_src.find("Rust").unwrap();
        for mode in [
            StructuredViewMode::Tree,
            StructuredViewMode::Diagram,
            StructuredViewMode::Table,
        ] {
            cache.ensure_parsed_for_mode(
                xml_src,
                2,
                FileType::Xml,
                mode,
                CsvDelimiter::Auto,
                true,
            );
            assert!(cache.reveal_byte_offset(mode, rust_off));
        }

        let csv_src = "id,name,score\n1,Ada,95\n2,Linus,99\n";
        let linus_off = csv_src.find("Linus").unwrap();
        for mode in [
            StructuredViewMode::Table,
            StructuredViewMode::Tree,
            StructuredViewMode::Diagram,
        ] {
            cache.ensure_parsed_for_mode(
                csv_src,
                3,
                FileType::Csv,
                mode,
                CsvDelimiter::Auto,
                true,
            );
            assert!(cache.reveal_byte_offset(mode, linus_off));
        }
    }
}
