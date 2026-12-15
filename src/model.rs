use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

pub const MIN_ZOOM: f32 = 0.5;
pub const MAX_ZOOM: f32 = 2.5;
pub const ZOOM_STEP: f32 = 0.1;

/// Convert a Unicode scalar (char) index into a UTF-8 byte index, clamping safely to `text.len()`.
pub fn char_to_byte(text: &str, char_idx: usize) -> usize {
    if char_idx == 0 {
        return 0;
    }
    text.char_indices()
        .nth(char_idx)
        .map_or(text.len(), |(byte_idx, _)| byte_idx)
}

/// Convert a UTF-8 byte index into a Unicode scalar (char) index, clamping safely to valid boundaries.
pub fn byte_to_char(text: &str, byte_idx: usize) -> usize {
    let clamped = byte_idx.min(text.len());
    let mut boundary = clamped;
    while boundary > 0 && !text.is_char_boundary(boundary) {
        boundary -= 1;
    }
    text[..boundary].chars().count()
}

/// Return 1-based `(line, column)` in Unicode scalar characters for the given `char_idx`.
pub fn cursor_line_col(text: &str, char_idx: usize) -> (usize, usize) {
    let mut line = 1usize;
    let mut col = 1usize;
    for (i, ch) in text.chars().enumerate() {
        if i == char_idx {
            break;
        }
        if ch == '\n' {
            line += 1;
            col = 1;
        } else {
            col += 1;
        }
    }
    (line, col)
}

/// Generate a GitHub-style heading anchor slug.
pub fn slugify_heading(title: &str) -> String {
    let mut slug = String::with_capacity(title.len());
    let mut prev_hyphen = false;

    for ch in title.trim().chars() {
        for lower in ch.to_lowercase() {
            if lower.is_alphanumeric() {
                slug.push(lower);
                prev_hyphen = false;
            } else if lower == '-' || lower == '_' || lower.is_whitespace() {
                if lower == '_' {
                    slug.push('_');
                    prev_hyphen = false;
                } else if !slug.is_empty() && !prev_hyphen {
                    slug.push('-');
                    prev_hyphen = true;
                }
            }
        }
    }

    while slug.ends_with('-') {
        slug.pop();
    }

    slug
}

/// Convert a filesystem path to a `file://` URI usable by `egui_extras` image loaders on Windows & Unix.
pub fn path_to_file_uri(path: &Path) -> String {
    let raw = path.to_string_lossy().replace('\\', "/");
    let stripped = raw.strip_prefix("//?/").unwrap_or(&raw);
    let encoded = percent_encode_uri_path(stripped);

    if encoded.starts_with('/') {
        format!("file://{encoded}")
    } else {
        format!("file:///{encoded}")
    }
}

fn percent_encode_uri_path(path: &str) -> String {
    let mut out = String::with_capacity(path.len());
    for byte in path.as_bytes() {
        match *byte {
            b'A'..=b'Z'
            | b'a'..=b'z'
            | b'0'..=b'9'
            | b'/'
            | b':'
            | b'-'
            | b'_'
            | b'.'
            | b'~' => out.push(*byte as char),
            _ => {
                use std::fmt::Write as _;
                let _ = write!(out, "%{byte:02X}");
            }
        }
    }
    out
}

fn default_alpha() -> u8 {
    255
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct RgbColor {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    #[serde(default = "default_alpha")]
    pub a: u8,
}

impl RgbColor {
    pub const fn rgb(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b, a: 255 }
    }

    pub const fn rgba(r: u8, g: u8, b: u8, a: u8) -> Self {
        Self { r, g, b, a }
    }

    pub fn to_color32(&self) -> egui::Color32 {
        egui::Color32::from_rgba_unmultiplied(self.r, self.g, self.b, self.a)
    }

    pub fn from_hex(hex: &str) -> Option<Self> {
        let s = hex.trim().strip_prefix('#').unwrap_or(hex.trim());
        match s.len() {
            3 => {
                let r = u8::from_str_radix(&s[0..1], 16).ok()? * 17;
                let g = u8::from_str_radix(&s[1..2], 16).ok()? * 17;
                let b = u8::from_str_radix(&s[2..3], 16).ok()? * 17;
                Some(Self::rgb(r, g, b))
            }
            6 => {
                let r = u8::from_str_radix(&s[0..2], 16).ok()?;
                let g = u8::from_str_radix(&s[2..4], 16).ok()?;
                let b = u8::from_str_radix(&s[4..6], 16).ok()?;
                Some(Self::rgb(r, g, b))
            }
            8 => {
                let r = u8::from_str_radix(&s[0..2], 16).ok()?;
                let g = u8::from_str_radix(&s[2..4], 16).ok()?;
                let b = u8::from_str_radix(&s[4..6], 16).ok()?;
                let a = u8::from_str_radix(&s[6..8], 16).ok()?;
                Some(Self::rgba(r, g, b, a))
            }
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ThemeMode {
    Dark,
    Light,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UiColors {
    pub bg_app: RgbColor,
    pub bg_panel: RgbColor,
    pub bg_toolbar: RgbColor,
    pub bg_elevated: RgbColor,
    pub border: RgbColor,
    pub text_primary: RgbColor,
    pub text_muted: RgbColor,
    pub accent: RgbColor,
    pub accent_text: RgbColor,
    pub selection_bg: RgbColor,
    pub hover_bg: RgbColor,
    pub danger: RgbColor,
    pub success: RgbColor,
    pub warning: RgbColor,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EditorColors {
    pub bg: RgbColor,
    pub gutter_bg: RgbColor,
    pub gutter_text: RgbColor,
    pub active_line_bg: RgbColor,
    pub text: RgbColor,
    pub heading: RgbColor,
    pub bold: RgbColor,
    pub italic: RgbColor,
    pub strikethrough: RgbColor,
    pub inline_code_fg: RgbColor,
    pub inline_code_bg: RgbColor,
    pub code_fence: RgbColor,
    pub link_text: RgbColor,
    pub link_url: RgbColor,
    pub blockquote: RgbColor,
    pub list_marker: RgbColor,
    pub punctuation: RgbColor,
    pub caret: RgbColor,
    pub selection: RgbColor,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PreviewColors {
    pub bg: RgbColor,
    pub text: RgbColor,
    pub heading: RgbColor,
    pub link: RgbColor,
    pub inline_code_fg: RgbColor,
    pub inline_code_bg: RgbColor,
    pub code_block_bg: RgbColor,
    pub code_block_border: RgbColor,
    pub blockquote_border: RgbColor,
    pub blockquote_bg: RgbColor,
    pub table_header_bg: RgbColor,
    pub table_stripe_bg: RgbColor,
    pub table_border: RgbColor,
    pub hr: RgbColor,
    pub callout_note: RgbColor,
    pub callout_tip: RgbColor,
    pub callout_important: RgbColor,
    pub callout_warning: RgbColor,
    pub callout_caution: RgbColor,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PopupColors {
    pub bg: RgbColor,
    pub border: RgbColor,
    pub selected_bg: RgbColor,
    pub text: RgbColor,
    pub detail_text: RgbColor,
    pub badge_snippet: RgbColor,
    pub badge_heading: RgbColor,
    pub badge_lang: RgbColor,
    pub badge_path: RgbColor,
    pub badge_emoji: RgbColor,
    pub badge_syntax: RgbColor,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ThemePalette {
    pub id: String,
    pub name: String,
    pub mode: ThemeMode,
    pub syntect_theme: String,
    pub ui: UiColors,
    pub editor: EditorColors,
    pub preview: PreviewColors,
    pub popup: PopupColors,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ZoomState {
    pub factor: f32,
}

impl Default for ZoomState {
    fn default() -> Self {
        Self { factor: 1.0 }
    }
}

impl ZoomState {
    pub fn new(factor: f32) -> Self {
        Self {
            factor: Self::clamp_and_round(factor),
        }
    }

    fn clamp_and_round(factor: f32) -> f32 {
        let clamped = factor.clamp(MIN_ZOOM, MAX_ZOOM);
        (clamped * 100.0).round() / 100.0
    }

    pub fn zoom_in(&mut self) {
        self.adjust_by(ZOOM_STEP);
    }

    pub fn zoom_out(&mut self) {
        self.adjust_by(-ZOOM_STEP);
    }

    pub fn reset(&mut self) {
        self.factor = 1.0;
    }

    pub fn adjust_by(&mut self, delta: f32) {
        self.factor = Self::clamp_and_round(self.factor + delta);
    }

    pub fn percent(&self) -> u32 {
        (self.factor * 100.0).round() as u32
    }

    pub fn scaled(&self, base_px: f32) -> f32 {
        base_px * self.factor
    }
}

fn lenient_side_panel_tab<'de, D: serde::Deserializer<'de>>(d: D) -> Result<SidePanelTab, D::Error> {
    let v = serde_json::Value::deserialize(d)?;
    Ok(serde_json::from_value(v).unwrap_or_default())
}

/// Which view the left sidebar shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum SidePanelTab {
    #[default]
    Files,
    Outline,
    /// Notes linking to the current document (needs the MyMagni engine).
    Backlinks,
    /// Semantically similar and linked files (needs the MyMagni engine, proto ≥ 4).
    Related,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum ViewMode {
    EditorOnly,
    #[default]
    Split,
    PreviewOnly,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum StructuredViewMode {
    #[default]
    Tree,
    Diagram,
    Table,
}

impl StructuredViewMode {
    pub fn label(self) -> &'static str {
        match self {
            Self::Tree => "Tree",
            Self::Diagram => "Diagram",
            Self::Table => "Table",
        }
    }

    pub fn localized_label<'a>(self, i18n: &'a crate::i18n::I18n) -> &'a str {
        match self {
            Self::Tree => i18n.t("structured_mode.tree"),
            Self::Diagram => i18n.t("structured_mode.diagram"),
            Self::Table => i18n.t("structured_mode.table"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum CsvDelimiter {
    #[default]
    Auto,
    Comma,
    Semicolon,
    Tab,
    Pipe,
}

impl CsvDelimiter {
    pub fn as_byte(self) -> Option<u8> {
        match self {
            Self::Auto => None,
            Self::Comma => Some(b','),
            Self::Semicolon => Some(b';'),
            Self::Tab => Some(b'\t'),
            Self::Pipe => Some(b'|'),
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Auto => "Auto",
            Self::Comma => "Comma (,)",
            Self::Semicolon => "Semicolon (;)",
            Self::Tab => "Tab (\\t)",
            Self::Pipe => "Pipe (|)",
        }
    }

    pub fn localized_label<'a>(self, i18n: &'a crate::i18n::I18n) -> &'a str {
        match self {
            Self::Auto => i18n.t("csv_delimiter.auto"),
            Self::Comma => i18n.t("csv_delimiter.comma"),
            Self::Semicolon => i18n.t("csv_delimiter.semicolon"),
            Self::Tab => i18n.t("csv_delimiter.tab"),
            Self::Pipe => i18n.t("csv_delimiter.pipe"),
        }
    }

    pub fn short_label(self, detected: Option<u8>) -> String {
        match self {
            Self::Auto => match detected {
                Some(b',') => "Auto (,)".to_owned(),
                Some(b';') => "Auto (;)".to_owned(),
                Some(b'\t') => "Auto (Tab)".to_owned(),
                Some(b'|') => "Auto (|)".to_owned(),
                _ => "Auto".to_owned(),
            },
            Self::Comma => ",".to_owned(),
            Self::Semicolon => ";".to_owned(),
            Self::Tab => "Tab".to_owned(),
            Self::Pipe => "|".to_owned(),
        }
    }

    pub fn localized_short_label(self, detected: Option<u8>, i18n: &crate::i18n::I18n) -> String {
        match self {
            Self::Auto => match detected {
                Some(b',') => i18n.tf("csv_delimiter.auto_detected", &[("delim", ",")]),
                Some(b';') => i18n.tf("csv_delimiter.auto_detected", &[("delim", ";")]),
                Some(b'\t') => i18n.tf(
                    "csv_delimiter.auto_detected",
                    &[("delim", i18n.t("csv_delimiter.tab_short"))],
                ),
                Some(b'|') => i18n.tf("csv_delimiter.auto_detected", &[("delim", "|")]),
                _ => i18n.t("csv_delimiter.auto").to_owned(),
            },
            Self::Comma => ",".to_owned(),
            Self::Semicolon => ";".to_owned(),
            Self::Tab => i18n.t("csv_delimiter.tab_short").to_owned(),
            Self::Pipe => "|".to_owned(),
        }
    }
}

/// Programming or configuration language of a `FileType::Code` document.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum CodeLang {
    Rust,
    Python,
    JavaScript,
    TypeScript,
    Go,
    C,
    Cpp,
    CSharp,
    Java,
    Kotlin,
    Swift,
    Html,
    Css,
    Scss,
    Sql,
    Shell,
    PowerShell,
    Batch,
    Yaml,
    Toml,
    Ini,
}

impl CodeLang {
    pub const ALL: &'static [Self] = &[
        Self::Rust,
        Self::Python,
        Self::JavaScript,
        Self::TypeScript,
        Self::Go,
        Self::C,
        Self::Cpp,
        Self::CSharp,
        Self::Java,
        Self::Kotlin,
        Self::Swift,
        Self::Html,
        Self::Css,
        Self::Scss,
        Self::Sql,
        Self::Shell,
        Self::PowerShell,
        Self::Batch,
        Self::Yaml,
        Self::Toml,
        Self::Ini,
    ];

    /// Proper name of the language, shown untranslated.
    pub fn display_name(self) -> &'static str {
        match self {
            Self::Rust => "Rust",
            Self::Python => "Python",
            Self::JavaScript => "JavaScript",
            Self::TypeScript => "TypeScript",
            Self::Go => "Go",
            Self::C => "C",
            Self::Cpp => "C++",
            Self::CSharp => "C#",
            Self::Java => "Java",
            Self::Kotlin => "Kotlin",
            Self::Swift => "Swift",
            Self::Html => "HTML",
            Self::Css => "CSS",
            Self::Scss => "SCSS / Less",
            Self::Sql => "SQL",
            Self::Shell => "Shell",
            Self::PowerShell => "PowerShell",
            Self::Batch => "Batch",
            Self::Yaml => "YAML",
            Self::Toml => "TOML",
            Self::Ini => "INI",
        }
    }

    /// Tag understood by the syntax highlighter.
    pub fn tag(self) -> &'static str {
        match self {
            Self::Rust => "rust",
            Self::Python => "python",
            Self::JavaScript => "javascript",
            Self::TypeScript => "typescript",
            Self::Go => "go",
            Self::C => "c",
            Self::Cpp => "cpp",
            Self::CSharp => "csharp",
            Self::Java => "java",
            Self::Kotlin => "kotlin",
            Self::Swift => "swift",
            Self::Html => "html",
            Self::Css => "css",
            Self::Scss => "scss",
            Self::Sql => "sql",
            Self::Shell => "shell",
            Self::PowerShell => "powershell",
            Self::Batch => "batch",
            Self::Yaml => "yaml",
            Self::Toml => "toml",
            Self::Ini => "ini",
        }
    }

    /// File extensions, default first.
    pub fn extensions(self) -> &'static [&'static str] {
        match self {
            Self::Rust => &["rs"],
            Self::Python => &["py", "pyi", "pyw"],
            Self::JavaScript => &["js", "mjs", "cjs", "jsx"],
            Self::TypeScript => &["ts", "mts", "cts", "tsx"],
            Self::Go => &["go"],
            Self::C => &["c", "h"],
            Self::Cpp => &["cpp", "cc", "cxx", "hpp", "hh", "hxx"],
            Self::CSharp => &["cs", "csx"],
            Self::Java => &["java"],
            Self::Kotlin => &["kt", "kts"],
            Self::Swift => &["swift"],
            Self::Html => &["html", "htm"],
            Self::Css => &["css"],
            Self::Scss => &["scss", "less"],
            Self::Sql => &["sql"],
            Self::Shell => &["sh", "bash", "zsh"],
            Self::PowerShell => &["ps1", "psm1", "psd1"],
            Self::Batch => &["bat", "cmd"],
            Self::Yaml => &["yaml", "yml"],
            Self::Toml => &["toml"],
            Self::Ini => &["ini", "cfg", "conf"],
        }
    }

    pub fn from_extension(ext: &str) -> Option<Self> {
        Self::ALL
            .iter()
            .copied()
            .find(|lang| lang.extensions().contains(&ext))
    }

    fn default_filename(self) -> &'static str {
        match self {
            Self::Rust => "Untitled.rs",
            Self::Python => "Untitled.py",
            Self::JavaScript => "Untitled.js",
            Self::TypeScript => "Untitled.ts",
            Self::Go => "Untitled.go",
            Self::C => "Untitled.c",
            Self::Cpp => "Untitled.cpp",
            Self::CSharp => "Untitled.cs",
            Self::Java => "Untitled.java",
            Self::Kotlin => "Untitled.kt",
            Self::Swift => "Untitled.swift",
            Self::Html => "Untitled.html",
            Self::Css => "Untitled.css",
            Self::Scss => "Untitled.scss",
            Self::Sql => "Untitled.sql",
            Self::Shell => "Untitled.sh",
            Self::PowerShell => "Untitled.ps1",
            Self::Batch => "Untitled.bat",
            Self::Yaml => "Untitled.yaml",
            Self::Toml => "Untitled.toml",
            Self::Ini => "Untitled.ini",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum FileType {
    #[default]
    Markdown,
    Mermaid,
    Json,
    Xml,
    Csv,
    Code(CodeLang),
    PlainText,
}

impl FileType {
    pub fn from_path(path: Option<&Path>) -> Self {
        let Some(path) = path else {
            return Self::Markdown;
        };
        match path
            .extension()
            .and_then(|e| e.to_str())
            .map(str::to_ascii_lowercase)
            .as_deref()
        {
            Some("md" | "markdown" | "mdown" | "mkd" | "mdx") => Self::Markdown,
            Some("mmd" | "mermaid") => Self::Mermaid,
            Some("json" | "geojson") => Self::Json,
            Some(
                "xml" | "xhtml" | "xsd" | "xsl" | "xslt" | "plist" | "csproj" | "xaml" | "rss"
                | "atom",
            ) => Self::Xml,
            Some("csv" | "tsv") => Self::Csv,
            Some(ext) => CodeLang::from_extension(ext).map_or(Self::PlainText, Self::Code),
            None => Self::PlainText,
        }
    }

    pub fn display_name(self) -> &'static str {
        match self {
            Self::Markdown => "Markdown",
            Self::Mermaid => "Mermaid",
            Self::Json => "JSON",
            Self::Xml => "XML",
            Self::Csv => "CSV",
            Self::Code(lang) => lang.display_name(),
            Self::PlainText => "Plain Text",
        }
    }

    pub fn localized_name<'a>(self, i18n: &'a crate::i18n::I18n) -> &'a str {
        match self {
            Self::Markdown => i18n.t("file_type.markdown"),
            Self::Mermaid => i18n.t("file_type.mermaid"),
            Self::Json => i18n.t("file_type.json"),
            Self::Xml => i18n.t("file_type.xml"),
            Self::Csv => i18n.t("file_type.csv"),
            Self::Code(lang) => lang.display_name(),
            Self::PlainText => i18n.t("file_type.plain_text"),
        }
    }

    pub fn default_filename(self) -> &'static str {
        match self {
            Self::Markdown => "Untitled.md",
            Self::Mermaid => "Untitled.mmd",
            Self::Json => "Untitled.json",
            Self::Xml => "Untitled.xml",
            Self::Csv => "Untitled.csv",
            Self::Code(lang) => lang.default_filename(),
            Self::PlainText => "Untitled.txt",
        }
    }

    pub fn supports_preview(self) -> bool {
        matches!(
            self,
            Self::Markdown | Self::Mermaid | Self::Json | Self::Xml | Self::Csv
        )
    }

    pub fn supports_outline(self) -> bool {
        matches!(self, Self::Markdown)
    }

    pub fn supports_scroll_sync(self) -> bool {
        matches!(self, Self::Markdown)
    }

    pub fn structured_modes(self) -> &'static [StructuredViewMode] {
        match self {
            Self::Json | Self::Xml => &[
                StructuredViewMode::Tree,
                StructuredViewMode::Diagram,
                StructuredViewMode::Table,
            ],
            Self::Csv => &[
                StructuredViewMode::Table,
                StructuredViewMode::Tree,
                StructuredViewMode::Diagram,
            ],
            Self::Markdown | Self::Mermaid | Self::Code(_) | Self::PlainText => &[],
        }
    }

    pub fn default_structured_mode(self) -> StructuredViewMode {
        match self {
            Self::Csv => StructuredViewMode::Table,
            _ => StructuredViewMode::Tree,
        }
    }
}

/// Built-in Mermaid diagram theme selection (used in standalone Mermaid mode).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum MermaidThemePreset {
    /// Follow MyMD's active application theme palette.
    #[default]
    Auto,
    Default,
    Dark,
    Forest,
    Neutral,
    Base,
}

impl MermaidThemePreset {
    pub const ALL: &'static [Self] = &[
        Self::Auto,
        Self::Default,
        Self::Dark,
        Self::Forest,
        Self::Neutral,
        Self::Base,
    ];

    pub const BUILTINS: &'static [Self] = &[
        Self::Default,
        Self::Dark,
        Self::Forest,
        Self::Neutral,
        Self::Base,
    ];

    /// Canonical Mermaid theme identifier for `%%{init: {"theme": "..."}}%%`.
    pub fn mermaid_name(self) -> Option<&'static str> {
        match self {
            Self::Auto => None,
            Self::Default => Some("default"),
            Self::Dark => Some("dark"),
            Self::Forest => Some("forest"),
            Self::Neutral => Some("neutral"),
            Self::Base => Some("base"),
        }
    }

    pub fn display_name(self) -> &'static str {
        match self {
            Self::Auto => "Auto",
            Self::Default => "default",
            Self::Dark => "dark",
            Self::Forest => "forest",
            Self::Neutral => "neutral",
            Self::Base => "base",
        }
    }

    pub fn label_key(self) -> &'static str {
        match self {
            Self::Auto => "mermaid.theme_auto",
            Self::Default => "mermaid.theme_default",
            Self::Dark => "mermaid.theme_dark",
            Self::Forest => "mermaid.theme_forest",
            Self::Neutral => "mermaid.theme_neutral",
            Self::Base => "mermaid.theme_base",
        }
    }

    /// Representative `(fill, stroke/accent)` swatch colors for toolbar menus.
    pub fn swatch_colors(self, app_palette: &ThemePalette) -> (RgbColor, RgbColor) {
        match self {
            Self::Auto => (app_palette.ui.bg_app, app_palette.ui.accent),
            Self::Default => (RgbColor::rgb(0xEC, 0xEC, 0xFF), RgbColor::rgb(0x93, 0x70, 0xDB)),
            Self::Dark => (RgbColor::rgb(0x1E, 0x1E, 0x1E), RgbColor::rgb(0x7C, 0x7C, 0xB8)),
            Self::Forest => (RgbColor::rgb(0xCD, 0xE4, 0x98), RgbColor::rgb(0x13, 0x54, 0x0C)),
            Self::Neutral => (RgbColor::rgb(0xEE, 0xEE, 0xEE), RgbColor::rgb(0x66, 0x66, 0x66)),
            Self::Base => (RgbColor::rgb(0xFF, 0xF4, 0xDD), RgbColor::rgb(0xCB, 0xA1, 0x5B)),
        }
    }
}

/// Mermaid preview theme + optional custom `themeVariables` overrides.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct MermaidStyleConfig {
    pub theme: MermaidThemePreset,
    pub custom_enabled: bool,
    pub primary_color: RgbColor,
    pub primary_border_color: RgbColor,
    pub primary_text_color: RgbColor,
    pub line_color: RgbColor,
    pub secondary_color: RgbColor,
    pub edge_label_bg: RgbColor,
    pub font_size: f32,
}

impl Default for MermaidStyleConfig {
    fn default() -> Self {
        Self {
            theme: MermaidThemePreset::Auto,
            custom_enabled: false,
            primary_color: RgbColor::rgb(0xFF, 0xF4, 0xDD),
            primary_border_color: RgbColor::rgb(0xCB, 0xA1, 0x5B),
            primary_text_color: RgbColor::rgb(0x2B, 0x2B, 0x2B),
            line_color: RgbColor::rgb(0x55, 0x55, 0x55),
            secondary_color: RgbColor::rgb(0xF5, 0xF7, 0xFA),
            edge_label_bg: RgbColor::rgb(0xF0, 0xF0, 0xF0),
            font_size: 14.0,
        }
    }
}

impl MermaidStyleConfig {
    /// Stable cache key combining the app theme id, Mermaid preset, and custom styling overrides.
    pub fn cache_key(&self, app_palette_id: &str) -> String {
        let base = match self.theme {
            MermaidThemePreset::Auto => format!("auto:{app_palette_id}"),
            other => format!("mmd:{}", other.display_name()),
        };
        if !self.custom_enabled {
            return base;
        }
        format!(
            "{base}|c:{:02x}{:02x}{:02x},{:02x}{:02x}{:02x},{:02x}{:02x}{:02x},{:02x}{:02x}{:02x},{:02x}{:02x}{:02x},{:02x}{:02x}{:02x},{}",
            self.primary_color.r,
            self.primary_color.g,
            self.primary_color.b,
            self.primary_border_color.r,
            self.primary_border_color.g,
            self.primary_border_color.b,
            self.primary_text_color.r,
            self.primary_text_color.g,
            self.primary_text_color.b,
            self.line_color.r,
            self.line_color.g,
            self.line_color.b,
            self.secondary_color.r,
            self.secondary_color.g,
            self.secondary_color.b,
            self.edge_label_bg.r,
            self.edge_label_bg.g,
            self.edge_label_bg.b,
            (self.font_size.clamp(10.0, 24.0) * 10.0).round() as u32,
        )
    }

    /// Seed custom styling colors from the currently chosen Mermaid preset (or app palette).
    pub fn seed_custom_from_preset(&mut self, app_palette: &ThemePalette) {
        match self.theme {
            MermaidThemePreset::Auto => {
                self.primary_color = app_palette.preview.code_block_bg;
                self.primary_border_color = app_palette.ui.accent;
                self.primary_text_color = app_palette.preview.text;
                self.line_color = app_palette.ui.text_muted;
                self.secondary_color = app_palette.ui.bg_panel;
                self.edge_label_bg = app_palette.preview.bg;
            }
            MermaidThemePreset::Default => {
                self.primary_color = RgbColor::rgb(0xEC, 0xEC, 0xFF);
                self.primary_border_color = RgbColor::rgb(0x93, 0x70, 0xDB);
                self.primary_text_color = RgbColor::rgb(0x33, 0x33, 0x33);
                self.line_color = RgbColor::rgb(0x33, 0x33, 0x33);
                self.secondary_color = RgbColor::rgb(0xFF, 0xFF, 0xDE);
                self.edge_label_bg = RgbColor::rgb(0xE8, 0xE8, 0xE8);
            }
            MermaidThemePreset::Dark => {
                self.primary_color = RgbColor::rgb(0x3B, 0x3B, 0x5B);
                self.primary_border_color = RgbColor::rgb(0x7C, 0x7C, 0xB8);
                self.primary_text_color = RgbColor::rgb(0xE0, 0xE0, 0xE0);
                self.line_color = RgbColor::rgb(0xB8, 0xB8, 0xD0);
                self.secondary_color = RgbColor::rgb(0x28, 0x28, 0x3A);
                self.edge_label_bg = RgbColor::rgb(0x2A, 0x2A, 0x38);
            }
            MermaidThemePreset::Forest => {
                self.primary_color = RgbColor::rgb(0xCD, 0xE4, 0x98);
                self.primary_border_color = RgbColor::rgb(0x13, 0x54, 0x0C);
                self.primary_text_color = RgbColor::rgb(0x1D, 0x3A, 0x18);
                self.line_color = RgbColor::rgb(0x2E, 0x5A, 0x27);
                self.secondary_color = RgbColor::rgb(0xEC, 0xF5, 0xDC);
                self.edge_label_bg = RgbColor::rgb(0xE8, 0xF2, 0xD8);
            }
            MermaidThemePreset::Neutral => {
                self.primary_color = RgbColor::rgb(0xEE, 0xEE, 0xEE);
                self.primary_border_color = RgbColor::rgb(0x99, 0x99, 0x99);
                self.primary_text_color = RgbColor::rgb(0x22, 0x22, 0x22);
                self.line_color = RgbColor::rgb(0x66, 0x66, 0x66);
                self.secondary_color = RgbColor::rgb(0xF4, 0xF4, 0xF4);
                self.edge_label_bg = RgbColor::rgb(0xE8, 0xE8, 0xE8);
            }
            MermaidThemePreset::Base => {
                self.primary_color = RgbColor::rgb(0xFF, 0xF4, 0xDD);
                self.primary_border_color = RgbColor::rgb(0xCB, 0xA1, 0x5B);
                self.primary_text_color = RgbColor::rgb(0x2B, 0x2B, 0x2B);
                self.line_color = RgbColor::rgb(0x55, 0x55, 0x55);
                self.secondary_color = RgbColor::rgb(0xFA, 0xF6, 0xEC);
                self.edge_label_bg = RgbColor::rgb(0xF0, 0xEC, 0xE2);
            }
        }
        self.font_size = 14.0;
    }

    /// Format a portable Mermaid `%%{init: ...}%%` directive for the current theme/style.
    pub fn to_init_directive(&self, app_palette: &ThemePalette) -> String {
        let hex = |c: RgbColor| format!("#{:02x}{:02x}{:02x}", c.r, c.g, c.b);
        let theme_name = if self.custom_enabled {
            self.theme.mermaid_name().unwrap_or("base")
        } else {
            self.theme.mermaid_name().unwrap_or(match app_palette.mode {
                ThemeMode::Dark => "dark",
                ThemeMode::Light => "default",
            })
        };
        if !self.custom_enabled {
            format!("%%{{init: {{\"theme\": \"{theme_name}\"}}}}%%")
        } else {
            let fs = self.font_size.clamp(10.0, 24.0).round() as u32;
            format!(
                "%%{{init: {{\"theme\": \"{theme_name}\", \"themeVariables\": {{\"primaryColor\": \"{}\", \"primaryBorderColor\": \"{}\", \"primaryTextColor\": \"{}\", \"lineColor\": \"{}\", \"secondaryColor\": \"{}\", \"edgeLabelBackground\": \"{}\", \"fontSize\": \"{fs}px\"}}}}}}%%",
                hex(self.primary_color),
                hex(self.primary_border_color),
                hex(self.primary_text_color),
                hex(self.line_color),
                hex(self.secondary_color),
                hex(self.edge_label_bg),
            )
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingUpdateRecord {
    pub from_version: String,
    pub to_version: String,
    #[serde(default)]
    pub notes: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AppConfig {
    pub theme_id: String,
    pub locale: String,
    pub editor_font: Option<String>,
    pub preview_font: Option<String>,
    pub zoom: ZoomState,
    pub view_mode: ViewMode,
    pub scroll_sync: bool,
    pub show_outline: bool,
    /// Lenient: an unknown tab (e.g. written by a newer MyMD) falls back to the default instead of
    /// making the whole config fail to load.
    #[serde(deserialize_with = "lenient_side_panel_tab")]
    pub side_panel_tab: SidePanelTab,
    pub show_line_numbers: bool,
    /// Soft-wrap long lines in the editor. Off: lines run on and the editor scrolls sideways.
    pub word_wrap: bool,
    pub auto_close_brackets: bool,
    /// Fetch `http(s)` images in the preview (through the system `curl`). Off by default so
    /// opening a file never makes network requests.
    pub load_remote_images: bool,
    pub split_ratio: f32,
    pub recent_files: Vec<PathBuf>,
    pub mermaid_style: MermaidStyleConfig,
    pub auto_check_updates: bool,
    pub last_update_check_unix: u64,
    pub skipped_update_version: Option<String>,
    pub update_feed_url: Option<String>,
    pub pending_update: Option<PendingUpdateRecord>,
    pub restore_session: bool,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            theme_id: "one-dark".to_owned(),
            locale: "en".to_owned(),
            editor_font: None,
            preview_font: None,
            zoom: ZoomState::default(),
            view_mode: ViewMode::Split,
            scroll_sync: true,
            show_outline: false,
            side_panel_tab: SidePanelTab::Files,
            show_line_numbers: true,
            word_wrap: true,
            auto_close_brackets: true,
            load_remote_images: false,
            split_ratio: 0.5,
            recent_files: Vec::new(),
            mermaid_style: MermaidStyleConfig::default(),
            auto_check_updates: true,
            last_update_check_unix: 0,
            skipped_update_version: None,
            update_feed_url: None,
            pending_update: None,
            restore_session: true,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HeadingAnchor {
    pub level: u8,
    pub title: String,
    pub slug: String,
    pub line: usize,
    pub byte_offset: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct DocumentStats {
    pub lines: usize,
    pub words: usize,
    pub chars: usize,
    pub bytes: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DropAction {
    OpenMarkdown(PathBuf),
    InsertImage { path: PathBuf, markdown: String },
    Unsupported { path: PathBuf, reason: String },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CompletionKind {
    Snippet,
    Heading,
    Language,
    Path,
    Emoji,
    Syntax,
    Footnote,
    /// A note for a `[[wikilink]]`.
    Note,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompletionItem {
    pub label: String,
    pub detail: String,
    pub kind: CompletionKind,
    pub insert_text: String,
    pub replace_start_char: usize,
    pub replace_end_char: usize,
    pub cursor_offset_chars: usize,
    pub score: i32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompletionResult {
    pub items: Vec<CompletionItem>,
    pub trigger: String,
}

#[derive(Debug, Clone, Copy)]
pub struct CompletionRequest<'a> {
    pub text: &'a str,
    pub cursor_char: usize,
    pub base_dir: Option<&'a Path>,
    pub headings: &'a [HeadingAnchor],
    pub explicit: bool,
    /// `[[` wikilink candidates (from the MyMagni engine, or a local folder scan).
    pub wiki_notes: &'a [crate::knowledge::WikiNote],
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EditAction {
    Undo,
    Redo,
    Cut,
    Copy,
    Paste,
    Delete,
    SelectAll,
    Find,
    Replace,
    Indent,
    Outdent,
    ToggleComment,
    MoveLineUp,
    MoveLineDown,
    DuplicateLine,
    GoToLine,
    GoToBracket,
    SelectToBracket,
    ToggleAutoClose,
    TriggerCompletions,
    RevealInPreview,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct EditCapabilities {
    pub can_undo: bool,
    pub can_redo: bool,
    pub can_cut: bool,
    pub can_copy: bool,
    pub can_paste: bool,
    pub can_delete: bool,
    pub can_select_all: bool,
    pub can_reveal_in_preview: bool,
    /// Whether bracket and quote auto-close is on (shown as a check in the Lines menu).
    pub auto_close: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PreviewAction {
    ToggleTask { byte_offset: usize },
    JumpToHeading { slug: String, byte_offset: usize },
    JumpToFootnote { label: String, byte_offset: usize },
    JumpToBlock { block_idx: usize, byte_offset: usize },
    JumpToByte(usize),
    OpenUrl(String),
    CopyCode(String),
    CopyText { label: String, text: String },
    ExportMermaidSvg { svg: String, suggested_name: String },
    ExpandMermaid { code: String, title: String },
    SetViewMode(ViewMode),
    ToggleOutline,
    ToggleScrollSync,
    ToggleRemoteImages,
    /// Clicked a remote-image placeholder: turn remote images on.
    EnableRemoteImages,
    ExportPdf,
    ZoomIn,
    ZoomOut,
    ZoomReset,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DataToolAction {
    PrettyPrint,
    Minify,
    Validate,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StructuredPreviewAction {
    JumpToByte(usize),
    CopyText { label: String, text: String },
    SetStructuredViewMode(StructuredViewMode),
    DataTool(DataToolAction),
    ToggleCsvHeader,
    SetCsvDelimiter(CsvDelimiter),
    SetViewMode(ViewMode),
    ExportPdf,
    ZoomIn,
    ZoomOut,
    ZoomReset,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FormatAction {
    Bold,
    Italic,
    Strikethrough,
    InlineCode,
    Heading(u8),
    Link,
    Image,
    BulletList,
    NumberedList,
    TaskList,
    Blockquote,
    CodeBlock,
    Table,
    HorizontalRule,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn utf8_char_and_byte_roundtrip_with_emoji_and_cjk() {
        let text = "Hi 🚀 世界\nnext line";
        for (char_idx, (expected_byte, _)) in text.char_indices().enumerate() {
            assert_eq!(char_to_byte(text, char_idx), expected_byte);
            assert_eq!(byte_to_char(text, expected_byte), char_idx);
        }
        let total_chars = text.chars().count();
        assert_eq!(char_to_byte(text, total_chars), text.len());
        assert_eq!(char_to_byte(text, total_chars + 10), text.len());
        assert_eq!(byte_to_char(text, text.len()), total_chars);
        assert_eq!(byte_to_char(text, text.len() + 50), total_chars);

        // Mid-character byte index (inside 🚀, which starts at byte 3 and is 4 bytes long)
        assert_eq!(byte_to_char(text, 5), 3);
    }

    #[test]
    fn cursor_line_col_counts_1_based() {
        let text = "abc🚀\n中文xyz\nend";
        assert_eq!(cursor_line_col(text, 0), (1, 1));
        assert_eq!(cursor_line_col(text, 3), (1, 4));
        assert_eq!(cursor_line_col(text, 4), (1, 5));
        assert_eq!(cursor_line_col(text, 5), (2, 1));
        assert_eq!(cursor_line_col(text, 7), (2, 3));
        assert_eq!(cursor_line_col(text, 11), (3, 1));
    }

    #[test]
    fn slugify_heading_matches_github_style() {
        assert_eq!(slugify_heading("Hello, World!"), "hello-world");
        assert_eq!(slugify_heading("  MyMD_Editor v1.0  "), "mymd_editor-v10");
        assert_eq!(slugify_heading("Rust & egui — Quick Start"), "rust-egui-quick-start");
        assert_eq!(slugify_heading("中文 Heading"), "中文-heading");
    }

    #[test]
    fn path_to_file_uri_handles_windows_and_spaces() {
        let win_path = Path::new(r"C:\Users\Michael\My Docs\diagram 1.png");
        assert_eq!(
            path_to_file_uri(win_path),
            "file:///C:/Users/Michael/My%20Docs/diagram%201.png"
        );

        let unc_stripped = Path::new(r"\\?\D:\notes\pic.svg");
        assert_eq!(path_to_file_uri(unc_stripped), "file:///D:/notes/pic.svg");

        let unix_path = Path::new("/home/user/my notes/img.jpg");
        assert_eq!(
            path_to_file_uri(unix_path),
            "file:///home/user/my%20notes/img.jpg"
        );
    }

    #[test]
    fn rgb_color_from_hex_variants() {
        assert_eq!(RgbColor::from_hex("#abc"), Some(RgbColor::rgb(0xaa, 0xbb, 0xcc)));
        assert_eq!(RgbColor::from_hex("1e222a"), Some(RgbColor::rgb(0x1e, 0x22, 0x2a)));
        assert_eq!(
            RgbColor::from_hex("#11223380"),
            Some(RgbColor::rgba(0x11, 0x22, 0x33, 0x80))
        );
        assert_eq!(RgbColor::from_hex("#12345"), None);
        assert_eq!(RgbColor::from_hex("#zzzzzz"), None);
    }

    #[test]
    fn zoom_state_clamps_and_steps_cleanly() {
        let mut z = ZoomState::default();
        assert_eq!(z.percent(), 100);
        assert!((z.scaled(20.0) - 20.0).abs() < 1e-5);

        z.zoom_in();
        assert_eq!(z.percent(), 110);
        z.zoom_out();
        assert_eq!(z.percent(), 100);

        for _ in 0..30 {
            z.zoom_in();
        }
        assert_eq!(z.percent(), 250);

        for _ in 0..40 {
            z.zoom_out();
        }
        assert_eq!(z.percent(), 50);

        z.reset();
        assert_eq!(z.percent(), 100);
    }

    #[test]
    fn code_languages_are_detected_unambiguously_and_highlightable() {
        use crate::preview::code_lexer::LangKind;
        let mut seen = std::collections::HashSet::new();
        for &lang in CodeLang::ALL {
            let ft = FileType::Code(lang);
            assert_ne!(LangKind::from_tag(Some(lang.tag())), LangKind::Plain, "{lang:?}");
            assert_eq!(FileType::from_path(Some(Path::new(ft.default_filename()))), ft);
            assert!(!ft.supports_preview() && !ft.supports_outline());
            for ext in lang.extensions() {
                assert!(seen.insert(*ext), "duplicate extension {ext}");
                let path = format!("x.{}", ext.to_ascii_uppercase());
                assert_eq!(FileType::from_path(Some(Path::new(&path))), ft);
            }
        }
        for name in ["notes.txt", "LICENSE", ".gitignore", "a.unknown"] {
            assert_eq!(FileType::from_path(Some(Path::new(name))), FileType::PlainText);
        }
    }

    #[test]
    fn file_type_from_path_classifies_extensions_and_untitled() {
        assert_eq!(FileType::from_path(None), FileType::Markdown);
        assert_eq!(
            FileType::from_path(Some(Path::new("README.md"))),
            FileType::Markdown
        );
        assert_eq!(
            FileType::from_path(Some(Path::new("NOTES.MARKDOWN"))),
            FileType::Markdown
        );
        assert_eq!(
            FileType::from_path(Some(Path::new("doc.mdx"))),
            FileType::Markdown
        );
        assert_eq!(
            FileType::from_path(Some(Path::new("config.json"))),
            FileType::Json
        );
        assert_eq!(
            FileType::from_path(Some(Path::new("map.geojson"))),
            FileType::Json
        );
        assert_eq!(
            FileType::from_path(Some(Path::new("catalog.xml"))),
            FileType::Xml
        );
        assert_eq!(
            FileType::from_path(Some(Path::new("MyApp.csproj"))),
            FileType::Xml
        );
        assert_eq!(
            FileType::from_path(Some(Path::new("data.csv"))),
            FileType::Csv
        );
        assert_eq!(
            FileType::from_path(Some(Path::new("metrics.TSV"))),
            FileType::Csv
        );
        assert_eq!(
            FileType::from_path(Some(Path::new("notes.txt"))),
            FileType::PlainText
        );
        assert_eq!(
            FileType::from_path(Some(Path::new("Cargo.toml"))),
            FileType::Code(CodeLang::Toml)
        );
        assert_eq!(
            FileType::from_path(Some(Path::new("LICENSE"))),
            FileType::PlainText
        );

        assert!(FileType::Markdown.supports_preview());
        assert!(FileType::Json.supports_preview());
        assert!(FileType::Xml.supports_preview());
        assert!(FileType::Csv.supports_preview());
        assert!(!FileType::PlainText.supports_preview());

        assert!(FileType::Markdown.supports_outline());
        assert!(FileType::Markdown.supports_scroll_sync());
        assert!(!FileType::Json.supports_outline());
        assert!(!FileType::Xml.supports_scroll_sync());
        assert!(!FileType::Csv.supports_outline());

        assert_eq!(
            FileType::Json.structured_modes(),
            &[
                StructuredViewMode::Tree,
                StructuredViewMode::Diagram,
                StructuredViewMode::Table
            ]
        );
        assert_eq!(
            FileType::Xml.structured_modes(),
            &[
                StructuredViewMode::Tree,
                StructuredViewMode::Diagram,
                StructuredViewMode::Table
            ]
        );
        assert_eq!(
            FileType::Csv.structured_modes(),
            &[
                StructuredViewMode::Table,
                StructuredViewMode::Tree,
                StructuredViewMode::Diagram
            ]
        );
        assert!(FileType::Markdown.structured_modes().is_empty());
        assert_eq!(FileType::Json.default_structured_mode(), StructuredViewMode::Tree);
        assert_eq!(FileType::Xml.default_structured_mode(), StructuredViewMode::Tree);
        assert_eq!(FileType::Csv.default_structured_mode(), StructuredViewMode::Table);

        assert_eq!(StructuredViewMode::Tree.label(), "Tree");
        assert_eq!(StructuredViewMode::Diagram.label(), "Diagram");
        assert_eq!(StructuredViewMode::Table.label(), "Table");

        assert_eq!(CsvDelimiter::Auto.as_byte(), None);
        assert_eq!(CsvDelimiter::Comma.as_byte(), Some(b','));
        assert_eq!(CsvDelimiter::Semicolon.as_byte(), Some(b';'));
        assert_eq!(CsvDelimiter::Tab.as_byte(), Some(b'\t'));
        assert_eq!(CsvDelimiter::Pipe.as_byte(), Some(b'|'));
        assert_eq!(CsvDelimiter::Auto.short_label(Some(b',')), "Auto (,)");
        assert_eq!(CsvDelimiter::Tab.short_label(None), "Tab");
    }
}
