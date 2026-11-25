pub mod csv;
pub mod diagram_view;
pub mod json;
pub mod model;
pub mod table_view;
pub mod tree_view;
pub mod xml;

use egui::{Color32, CornerRadius, Margin, RichText, Stroke, Vec2};

use crate::model::{
    CsvDelimiter, FileType, StructuredPreviewAction, StructuredViewMode, ThemePalette, ZoomState,
};
use crate::structured::diagram_view::DiagramViewState;
use crate::structured::model::{
    ParseDiagnostic, StructuredDocument, StructuredParseOutcome, ValueKind,
};
use crate::structured::table_view::TableViewState;
use crate::structured::tree_view::TreeViewState;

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

    #[allow(clippy::too_many_arguments)]
    pub fn render(
        &mut self,
        ui: &mut egui::Ui,
        text: &str,
        revision: u64,
        file_type: FileType,
        mode: StructuredViewMode,
        csv_delimiter: CsvDelimiter,
        csv_has_header: bool,
        palette: &ThemePalette,
        zoom: ZoomState,
    ) -> Vec<StructuredPreviewAction> {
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
                FileType::Markdown | FileType::PlainText => StructuredParseOutcome::default(),
            };
            self.apply_outcome(outcome);
        }

        self.render_cached(ui, file_type, mode, palette, zoom)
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
        file_type: FileType,
        mode: StructuredViewMode,
        palette: &ThemePalette,
        zoom: ZoomState,
    ) -> Vec<StructuredPreviewAction> {
        let mut actions = Vec::new();

        if !self.diagnostics.is_empty() {
            render_diagnostic_banner(ui, &self.diagnostics, palette, zoom, &mut actions);
            ui.add_space(zoom.scaled(6.0).round());
        }

        let Some(doc) = self.last_valid_doc.as_ref() else {
            render_empty_state(ui, file_type, !self.diagnostics.is_empty(), palette, zoom);
            return actions;
        };

        let doc_version = self.doc_version;
        match mode {
            StructuredViewMode::Tree => actions.extend(self.tree_view.show(
                ui,
                doc.tree.as_ref(),
                doc_version,
                palette,
                zoom,
            )),
            StructuredViewMode::Diagram => actions.extend(self.diagram_view.show(
                ui,
                &doc.diagram,
                doc_version,
                palette,
                zoom,
            )),
            StructuredViewMode::Table => actions.extend(self.table_view.show(
                ui,
                &doc.tables,
                doc_version,
                palette,
                zoom,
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
    actions: &mut Vec<StructuredPreviewAction>,
) {
    let Some(first) = diagnostics.first() else {
        return;
    };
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
        ui.horizontal_wrapped(|ui| {
            let mut msg = format!(
                "Syntax error at Ln {}, Col {}: {}",
                first.line, first.col, first.message
            );
            if diagnostics.len() > 1 {
                msg.push_str(&format!(" (+{} more)", diagnostics.len() - 1));
            }
            ui.label(
                RichText::new(msg)
                    .size(scaled_font(zoom, 12.5))
                    .color(danger),
            );
            let jump_btn = egui::Button::new(
                RichText::new("Jump")
                    .size(scaled_font(zoom, 11.5))
                    .color(palette.ui.accent_text.to_color32())
                    .strong(),
            )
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
    file_type: FileType,
    has_error: bool,
    palette: &ThemePalette,
    zoom: ZoomState,
) {
    let avail = ui.available_size().max(Vec2::new(120.0, 80.0));
    ui.allocate_ui(avail, |ui| {
        ui.centered_and_justified(|ui| {
            let pad = zoom.scaled(16.0).round() as i8;
            let frame = egui::Frame::NONE
                .fill(palette.ui.bg_panel.to_color32())
                .stroke(Stroke::new(1.0, palette.ui.border.to_color32()))
                .corner_radius(CornerRadius::same(zoom.scaled(8.0).round() as u8))
                .inner_margin(Margin::same(pad));
            frame.show(ui, |ui| {
                let title = if has_error {
                    format!(
                        "Unable to parse {} yet",
                        file_type.display_name()
                    )
                } else {
                    format!("No {} data to preview", file_type.display_name())
                };
                let subtitle = if has_error {
                    "Fix the syntax error above to render the structured preview."
                } else {
                    "Enter or open a structured document in the editor to inspect it."
                };
                ui.vertical_centered(|ui| {
                    ui.label(
                        RichText::new(title)
                            .size(scaled_font(zoom, 14.0))
                            .strong()
                            .color(palette.ui.text_primary.to_color32()),
                    );
                    ui.add_space(zoom.scaled(4.0));
                    ui.label(
                        RichText::new(subtitle)
                            .size(scaled_font(zoom, 12.0))
                            .color(palette.ui.text_muted.to_color32()),
                    );
                });
            });
        });
    });
}

#[inline]
pub(crate) fn scaled_font(zoom: ZoomState, base: f32) -> f32 {
    zoom.scaled(base).round().max(8.0)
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
                        props: vec![DiagramProp {
                            key: "a".to_owned(),
                            value: "1".to_owned(),
                            kind: ValueKind::Number,
                            child_node_id: Some(2),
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
        let ctx = egui::Context::default();
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            cache.render(
                ui,
                "",
                1,
                FileType::Xml,
                StructuredViewMode::Tree,
                CsvDelimiter::Auto,
                true,
                &palette,
                ZoomState::default(),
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
                    CsvDelimiter::Auto,
                    true,
                    &palette,
                    ZoomState::default(),
                );
            });
            assert!(!output.shapes.is_empty());
            output.textures_delta.clear();
        }
        assert_eq!(cache.detected_csv_delimiter(), Some(b','));
    }
}
