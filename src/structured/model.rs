use crate::model::{CsvDelimiter, FileType, StructuredViewMode, ViewMode};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StructuredMenuContext {
    pub file_type: FileType,
    pub structured_mode: StructuredViewMode,
    pub view_mode: ViewMode,
    pub csv_delimiter: CsvDelimiter,
    pub csv_has_header: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParseDiagnostic {
    pub line: usize,
    pub col: usize,
    pub byte_offset: usize,
    pub message: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ValueKind {
    Object,
    Array,
    String,
    Number,
    Bool,
    Null,
    XmlElement,
    XmlText,
    XmlComment,
    XmlProcessingInstruction,
    CsvRoot,
    CsvRow,
    CsvCell,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TreeNode {
    pub id: usize,
    pub key: Option<String>,
    pub display_label: String,
    pub value_preview: Option<String>,
    pub kind: ValueKind,
    pub path: String,
    pub copy_value: String,
    pub byte_offset: usize,
    pub byte_end: usize,
    pub badge: Option<String>,
    pub children: Vec<TreeNode>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiagramBadgeKind {
    Object,
    Array,
    XmlElement,
    CsvDataset,
    CsvColumn,
    Primitive,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiagramProp {
    pub key: String,
    pub value: String,
    pub kind: ValueKind,
    pub child_node_id: Option<usize>,
    pub byte_offset: usize,
    pub byte_end: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiagramNode {
    pub id: usize,
    pub title: String,
    pub badge: String,
    pub badge_kind: DiagramBadgeKind,
    pub path: String,
    pub byte_offset: usize,
    pub byte_end: usize,
    pub props: Vec<DiagramProp>,
    pub children: Vec<usize>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiagramEdge {
    pub from_node: usize,
    pub from_prop_idx: Option<usize>,
    pub to_node: usize,
    pub label: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DiagramGraph {
    pub root: Option<usize>,
    pub nodes: Vec<DiagramNode>,
    pub edges: Vec<DiagramEdge>,
    pub truncated: bool,
    pub total_source_nodes: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TableColumn {
    pub name: String,
    pub numeric: bool,
    pub byte_offset: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TableDataset {
    pub id: String,
    pub label: String,
    pub columns: Vec<TableColumn>,
    pub rows: Vec<Vec<String>>,
    pub row_byte_offsets: Vec<usize>,
    pub row_byte_ends: Vec<usize>,
    pub cell_byte_ranges: Vec<Vec<(usize, usize)>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StructuredDocument {
    pub file_type: FileType,
    pub summary: String,
    pub detected_csv_delimiter: Option<u8>,
    pub tree: Option<TreeNode>,
    pub diagram: DiagramGraph,
    pub tables: Vec<TableDataset>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StructuredParseOutcome {
    pub document: Option<StructuredDocument>,
    pub diagnostics: Vec<ParseDiagnostic>,
}
