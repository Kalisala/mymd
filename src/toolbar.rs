use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;

use egui::containers::menu::MenuConfig;
use egui::text::{LayoutJob, TextWrapping};
use egui::{
    Atom, AtomKind, AtomPaintArgs, Button, Color32, CornerRadius, CursorIcon, FontId, Frame, Id,
    IntoSizedResult, Label, Margin, Modal, Order, Popup, PopupCloseBehavior, Rect, RectAlign,
    RichText, ScrollArea, Sense, SizedAtomKind, Stroke, TextFormat, Ui, UiKind,
    UiStackInfo, Vec2, WidgetText, pos2, vec2,
};

use crate::bidi::{self, DirHint, TextDir};
use crate::document::Document;
use crate::text_encoding::TextEncoding;
use crate::editor::reveal_in_preview_label;
use crate::fonts::SystemFontCatalog;
use crate::i18n::{I18n, LocalePack, LocaleRegistry};
use crate::model::{
    AppConfig, CodeLang, CsvDelimiter, DataToolAction, EditAction, EditCapabilities, FileType, FormatAction,
    HeadingAnchor, MAX_ZOOM, MIN_ZOOM, MermaidStyleConfig, MermaidThemePreset, StructuredViewMode,
    ThemeMode, ThemePalette, ViewMode, ZoomState,
};
use crate::preview::mermaid_templates::{MERMAID_TEMPLATES, MermaidTemplateCategory};
use crate::theme::ThemeRegistry;
use crate::ui_icons::{self, UiIcon};
use crate::updater::{CURRENT_VERSION, UpdateState, format_bytes};

pub const TOAST_LIFETIME_SECS: f32 = 3.5;
pub const TOAST_FADE_SECS: f32 = 0.6;
pub const ZEN_HUD_INTRO_SECS: f32 = 2.2;
const ZEN_HUD_TOP_STRIP_H: f32 = 56.0;
const ZEN_HUD_INSET: f32 = 12.0;
const PRIMARY_BTN_H: f32 = 28.0;
const DOC_BTN_H: f32 = 26.0;
const TOOLBAR_PAD_X: f32 = 12.0;
const PRIMARY_PAD_Y: f32 = 5.0;
const DOC_PAD_Y: f32 = 4.0;
const TIGHT_ITEM_GAP: f32 = 2.0;
const NORMAL_ITEM_GAP: f32 = 4.0;
const GROUP_GAP: f32 = 8.0;
const SEP_W: f32 = 14.0;
const ROW_GAP: f32 = 4.0;
const MIN_CENTER_GAP: f32 = 16.0;
const MENU_PAD_X: f32 = 8.0;
const MENU_ATOM_GAP: f32 = 5.0;
const COMPACT_MENU_PAD_X: f32 = 5.0;
const COMPACT_MENU_ATOM_GAP: f32 = 3.0;
const SEG_TRACK_PAD: f32 = 2.0;
const SEG_ITEM_GAP: f32 = 2.0;
const SEG_PAD_X: f32 = 8.0;
const SEG_ICON_GAP: f32 = 5.0;
const SEG_COMPACT_W: f32 = 28.0;

pub const APP_AUTHOR: &str = "Kai fong Chang";
pub const APP_VERSION: &str = env!("CARGO_PKG_VERSION");
pub const APP_LICENSE_NAME: &str = "MIT";
use crate::editor::code_edit::{IndentStyle, render_line_menu};

pub const LICENSE_TEXT: &str = include_str!("../LICENSE");
pub const THIRD_PARTY_NOTICES_TEXT: &str = include_str!("../THIRD_PARTY_NOTICES.txt");

// ---------------------------------------------------------------------------
// Shared BiDi UI text & tooltip helpers (reusable across app, toolbar, 2B-2)
// ---------------------------------------------------------------------------

#[inline]
fn needs_ui_bidi_shaping(text: &str, ui_dir: TextDir) -> bool {
    ui_dir.is_rtl() || bidi::needs_rtl_shaping(text) || bidi::contains_bidi_control(text)
}

/// Build a BiDi-shaped `WidgetText` for single-line (or explicit-`\n`) localized UI text.
///
/// Routes through `crate::bidi::layout_ui_text` whenever `ui_dir.is_rtl()`, or `text` contains
/// RTL characters or BiDi controls, and uses the zero-overhead plain `RichText` path otherwise.
pub(crate) fn ui_widget_text(
    text: &str,
    font_id: FontId,
    color: Color32,
    ui_dir: TextDir,
) -> WidgetText {
    if needs_ui_bidi_shaping(text, ui_dir) {
        bidi::layout_ui_text(text, TextFormat::simple(font_id, color), ui_dir).into()
    } else {
        RichText::new(text).font(font_id).color(color).into()
    }
}

/// Build a BiDi-shaped `WidgetText` with a custom `TextFormat` (e.g. italics).
pub(crate) fn ui_widget_text_fmt(
    text: &str,
    format: TextFormat,
    ui_dir: TextDir,
) -> WidgetText {
    if needs_ui_bidi_shaping(text, ui_dir) {
        bidi::layout_ui_text(text, format, ui_dir).into()
    } else {
        let mut job = LayoutJob::default();
        job.append(text, 0.0, format);
        job.into()
    }
}

/// Build a BiDi-shaped `WidgetText` for wrapped multi-line localized UI text (modals, banners,
/// toasts, sidebar cards) so RTL lines wrap in logical order and align to the start edge.
pub(crate) fn ui_wrapped_widget_text(
    ui: &Ui,
    text: &str,
    font_id: FontId,
    color: Color32,
    wrap_width: f32,
    ui_dir: TextDir,
) -> WidgetText {
    if needs_ui_bidi_shaping(text, ui_dir) {
        let span = bidi::StyledSpan::new(text, TextFormat::simple(font_id, color));
        let job = ui.fonts_mut(|f| {
            bidi::build_bidi_layout_job(
                f,
                &[span],
                wrap_width.max(40.0),
                DirHint::Auto,
                ui_dir,
                Some(bidi::start_align(ui_dir.is_rtl())),
            )
        });
        job.into()
    } else {
        RichText::new(text).font(font_id).color(color).into()
    }
}

/// Build a BiDi-shaped single-line `Arc<egui::Galley>` for custom-painted UI chrome.
pub(crate) fn ui_galley(
    ui: &Ui,
    text: &str,
    font_id: FontId,
    color: Color32,
    ui_dir: TextDir,
) -> Arc<egui::Galley> {
    if needs_ui_bidi_shaping(text, ui_dir) {
        let job = bidi::layout_ui_text(text, TextFormat::simple(font_id, color), ui_dir);
        ui.fonts_mut(|f| f.layout_job(job))
    } else {
        ui.fonts_mut(|f| f.layout_no_wrap(text.to_owned(), font_id, color))
    }
}

/// Build a BiDi-shaped `WidgetText` for standard menu/button/checkbox items, letting `egui`
/// resolve the active/hover/disabled foreground color via `Color32::PLACEHOLDER`.
pub(crate) fn ui_menu_text(ui: &Ui, text: &str, ui_dir: TextDir) -> WidgetText {
    if needs_ui_bidi_shaping(text, ui_dir) {
        let font_id = egui::TextStyle::Button.resolve(ui.style());
        bidi::layout_ui_text(text, TextFormat::simple(font_id, Color32::PLACEHOLDER), ui_dir).into()
    } else {
        WidgetText::from(text)
    }
}

/// Attach a BiDi-shaped, direction-aligned tooltip to `response`.
pub(crate) fn with_tooltip(
    response: egui::Response,
    text: &str,
    ui_dir: TextDir,
) -> egui::Response {
    if needs_ui_bidi_shaping(text, ui_dir) {
        let owned = text.to_owned();
        response.on_hover_ui(move |ui| {
            let font_id = egui::TextStyle::Body.resolve(ui.style());
            let color = ui.visuals().text_color();
            let job = bidi::layout_ui_text(&owned, TextFormat::simple(font_id, color), ui_dir);
            ui.with_layout(
                egui::Layout::top_down(bidi::start_align(ui_dir.is_rtl())),
                |ui| {
                    ui.label(job);
                },
            );
        })
    } else {
        response.on_hover_text(text)
    }
}

/// Attach a BiDi-shaped, direction-aligned disabled tooltip to `response`.
pub(crate) fn with_disabled_tooltip(
    response: egui::Response,
    text: &str,
    ui_dir: TextDir,
) -> egui::Response {
    if needs_ui_bidi_shaping(text, ui_dir) {
        let owned = text.to_owned();
        response.on_disabled_hover_ui(move |ui| {
            let font_id = egui::TextStyle::Body.resolve(ui.style());
            let color = ui.visuals().text_color();
            let job = bidi::layout_ui_text(&owned, TextFormat::simple(font_id, color), ui_dir);
            ui.with_layout(
                egui::Layout::top_down(bidi::start_align(ui_dir.is_rtl())),
                |ui| {
                    ui.label(job);
                },
            );
        })
    } else {
        response.on_disabled_hover_text(text)
    }
}

/// The three controls of the status-bar zoom pill.
#[derive(Clone, Copy, PartialEq, Eq)]
enum ZoomPart {
    Out,
    Reset,
    In,
}

/// Whether the compact status-bar Markdown content direction pill should be visible.
pub(crate) fn should_show_direction_pill(
    file_type: FileType,
    is_rtl: bool,
    doc_has_rtl: bool,
    content_direction: DirHint,
) -> bool {
    file_type == FileType::Markdown
        && (is_rtl || doc_has_rtl || content_direction != DirHint::Auto)
}

/// Show a toolbar or status-bar dropdown menu button whose popup aligns to
/// `RectAlign::BOTTOM_END` (right-aligned under trigger) in RTL.
fn show_menu_button<R>(
    ui: &mut Ui,
    button: Button<'_>,
    close_behavior: PopupCloseBehavior,
    is_rtl: bool,
    content: impl FnOnce(&mut Ui) -> R,
) -> (egui::Response, Option<egui::InnerResponse<R>>) {
    let response = ui.add(button);
    let config = MenuConfig::new().close_behavior(close_behavior);
    let mut popup = Popup::menu(&response)
        .close_behavior(config.close_behavior)
        .style(config.style.clone())
        .info(
            UiStackInfo::new(UiKind::Menu)
                .with_tag_value(MenuConfig::MENU_CONFIG_TAG, config),
        );
    if is_rtl {
        popup = popup.align(RectAlign::BOTTOM_END);
    }
    let inner = popup.show(content);
    (response, inner)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolbarIcon {
    File,
    Edit,
    Bold,
    Italic,
    Strike,
    InlineCode,
    Heading(u8),
    Link,
    Image,
    BulletList,
    NumberedList,
    TaskList,
    Quote,
    CodeBlock,
    Table,
    HorizontalRule,
    ViewEditor,
    ViewSplit,
    ViewPreview,
    Outline,
    Sync,
    LineNumbers,
    WordWrap,
    Sun,
    Moon,
    ChevronDown,
    Tree,
    Diagram,
    FormatPretty,
    Minify,
    Validate,
    HeaderRow,
    Delimiter,
    Font,
    Globe,
    Info,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolbarItem {
    FileMenu,
    EditMenu,
    FormatButton {
        icon: ToolbarIcon,
        tooltip_key: &'static str,
        action: FormatAction,
    },
    DataToolButton {
        icon: ToolbarIcon,
        label_key: &'static str,
        tooltip_key: &'static str,
        action: DataToolAction,
    },
    StructuredModeSegmented,
    MermaidTemplatePicker,
    InsertMermaidPicker,
    MermaidThemePicker,
    ExportMermaidSvgButton,
    CsvHeaderToggle,
    CsvDelimiterPicker,
    ViewModeSegmented,
    ZenModeToggle,
    OutlineToggle,
    ScrollSyncToggle,
    LineNumbersToggle,
    WordWrapToggle,
    FontPicker,
    ThemePicker,
    ThemeModeToggle,
    LanguagePicker,
    AboutButton,
}

/// Semantic band/zone placement for a `ToolbarGroup`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolbarBand {
    /// Primary top header bar, left-anchored (File/Edit menus, view & editor toggles).
    PrimaryLeft,
    /// Primary top header bar, right-anchored when fitting on one row (View mode, preferences).
    PrimaryRight,
    /// Contextual document-tools ribbon below the primary bar (hidden when empty).
    Document,
}

#[derive(Debug, Clone, Copy)]
pub struct ToolbarGroup {
    pub band: ToolbarBand,
    pub items: &'static [ToolbarItem],
    pub tight_spacing: bool,
    pub separator_after: bool,
}

#[derive(Debug, Clone, Copy)]
pub struct ToolbarProfile {
    pub file_type: FileType,
    pub groups: &'static [ToolbarGroup],
}

const MARKDOWN_GROUPS: &[ToolbarGroup] = &[
    // Primary Left: File/Edit + View & Editor toggles
    ToolbarGroup {
        band: ToolbarBand::PrimaryLeft,
        items: &[ToolbarItem::FileMenu, ToolbarItem::EditMenu],
        tight_spacing: false,
        separator_after: true,
    },
    ToolbarGroup {
        band: ToolbarBand::PrimaryLeft,
        items: &[ToolbarItem::OutlineToggle, ToolbarItem::ScrollSyncToggle],
        tight_spacing: true,
        separator_after: false,
    },
    ToolbarGroup {
        band: ToolbarBand::PrimaryLeft,
        items: &[ToolbarItem::LineNumbersToggle, ToolbarItem::WordWrapToggle],
        tight_spacing: true,
        separator_after: false,
    },
    // Primary Right: View mode segmented + Zen Mode + Appearance & App controls
    ToolbarGroup {
        band: ToolbarBand::PrimaryRight,
        items: &[ToolbarItem::ViewModeSegmented, ToolbarItem::ZenModeToggle],
        tight_spacing: false,
        separator_after: true,
    },
    ToolbarGroup {
        band: ToolbarBand::PrimaryRight,
        items: &[
            ToolbarItem::FontPicker,
            ToolbarItem::ThemePicker,
            ToolbarItem::ThemeModeToggle,
        ],
        tight_spacing: false,
        separator_after: false,
    },
    ToolbarGroup {
        band: ToolbarBand::PrimaryRight,
        items: &[ToolbarItem::LanguagePicker, ToolbarItem::AboutButton],
        tight_spacing: false,
        separator_after: false,
    },
    // Contextual Document Bar: Markdown formatting clusters
    ToolbarGroup {
        band: ToolbarBand::Document,
        items: &[
            ToolbarItem::FormatButton {
                icon: ToolbarIcon::Bold,
                tooltip_key: "toolbar.format_bold_tooltip",
                action: FormatAction::Bold,
            },
            ToolbarItem::FormatButton {
                icon: ToolbarIcon::Italic,
                tooltip_key: "toolbar.format_italic_tooltip",
                action: FormatAction::Italic,
            },
            ToolbarItem::FormatButton {
                icon: ToolbarIcon::Strike,
                tooltip_key: "toolbar.format_strikethrough_tooltip",
                action: FormatAction::Strikethrough,
            },
            ToolbarItem::FormatButton {
                icon: ToolbarIcon::InlineCode,
                tooltip_key: "toolbar.format_inline_code_tooltip",
                action: FormatAction::InlineCode,
            },
        ],
        tight_spacing: true,
        separator_after: true,
    },
    ToolbarGroup {
        band: ToolbarBand::Document,
        items: &[
            ToolbarItem::FormatButton {
                icon: ToolbarIcon::Heading(1),
                tooltip_key: "toolbar.format_heading1_tooltip",
                action: FormatAction::Heading(1),
            },
            ToolbarItem::FormatButton {
                icon: ToolbarIcon::Heading(2),
                tooltip_key: "toolbar.format_heading2_tooltip",
                action: FormatAction::Heading(2),
            },
            ToolbarItem::FormatButton {
                icon: ToolbarIcon::Heading(3),
                tooltip_key: "toolbar.format_heading3_tooltip",
                action: FormatAction::Heading(3),
            },
        ],
        tight_spacing: true,
        separator_after: true,
    },
    ToolbarGroup {
        band: ToolbarBand::Document,
        items: &[
            ToolbarItem::FormatButton {
                icon: ToolbarIcon::Link,
                tooltip_key: "toolbar.format_link_tooltip",
                action: FormatAction::Link,
            },
            ToolbarItem::FormatButton {
                icon: ToolbarIcon::Image,
                tooltip_key: "toolbar.format_image_tooltip",
                action: FormatAction::Image,
            },
        ],
        tight_spacing: true,
        separator_after: true,
    },
    ToolbarGroup {
        band: ToolbarBand::Document,
        items: &[
            ToolbarItem::FormatButton {
                icon: ToolbarIcon::BulletList,
                tooltip_key: "toolbar.format_bullet_list_tooltip",
                action: FormatAction::BulletList,
            },
            ToolbarItem::FormatButton {
                icon: ToolbarIcon::NumberedList,
                tooltip_key: "toolbar.format_numbered_list_tooltip",
                action: FormatAction::NumberedList,
            },
            ToolbarItem::FormatButton {
                icon: ToolbarIcon::TaskList,
                tooltip_key: "toolbar.format_task_list_tooltip",
                action: FormatAction::TaskList,
            },
        ],
        tight_spacing: true,
        separator_after: true,
    },
    ToolbarGroup {
        band: ToolbarBand::Document,
        items: &[
            ToolbarItem::FormatButton {
                icon: ToolbarIcon::Quote,
                tooltip_key: "toolbar.format_blockquote_tooltip",
                action: FormatAction::Blockquote,
            },
            ToolbarItem::FormatButton {
                icon: ToolbarIcon::CodeBlock,
                tooltip_key: "toolbar.format_code_block_tooltip",
                action: FormatAction::CodeBlock,
            },
            ToolbarItem::FormatButton {
                icon: ToolbarIcon::Table,
                tooltip_key: "toolbar.format_table_tooltip",
                action: FormatAction::Table,
            },
            ToolbarItem::FormatButton {
                icon: ToolbarIcon::HorizontalRule,
                tooltip_key: "toolbar.format_horizontal_rule_tooltip",
                action: FormatAction::HorizontalRule,
            },
        ],
        tight_spacing: true,
        separator_after: true,
    },
    ToolbarGroup {
        band: ToolbarBand::Document,
        items: &[ToolbarItem::InsertMermaidPicker],
        tight_spacing: false,
        separator_after: false,
    },
];

const JSON_GROUPS: &[ToolbarGroup] = &[
    ToolbarGroup {
        band: ToolbarBand::PrimaryLeft,
        items: &[ToolbarItem::FileMenu, ToolbarItem::EditMenu],
        tight_spacing: false,
        separator_after: true,
    },
    ToolbarGroup {
        band: ToolbarBand::PrimaryLeft,
        items: &[ToolbarItem::LineNumbersToggle, ToolbarItem::WordWrapToggle],
        tight_spacing: true,
        separator_after: false,
    },
    ToolbarGroup {
        band: ToolbarBand::PrimaryRight,
        items: &[ToolbarItem::ViewModeSegmented, ToolbarItem::ZenModeToggle],
        tight_spacing: false,
        separator_after: true,
    },
    ToolbarGroup {
        band: ToolbarBand::PrimaryRight,
        items: &[
            ToolbarItem::FontPicker,
            ToolbarItem::ThemePicker,
            ToolbarItem::ThemeModeToggle,
        ],
        tight_spacing: false,
        separator_after: false,
    },
    ToolbarGroup {
        band: ToolbarBand::PrimaryRight,
        items: &[ToolbarItem::LanguagePicker, ToolbarItem::AboutButton],
        tight_spacing: false,
        separator_after: false,
    },
    ToolbarGroup {
        band: ToolbarBand::Document,
        items: &[
            ToolbarItem::DataToolButton {
                icon: ToolbarIcon::FormatPretty,
                label_key: "toolbar.data_format",
                tooltip_key: "toolbar.json_format_tooltip",
                action: DataToolAction::PrettyPrint,
            },
            ToolbarItem::DataToolButton {
                icon: ToolbarIcon::Minify,
                label_key: "toolbar.data_minify",
                tooltip_key: "toolbar.json_minify_tooltip",
                action: DataToolAction::Minify,
            },
            ToolbarItem::DataToolButton {
                icon: ToolbarIcon::Validate,
                label_key: "toolbar.data_validate",
                tooltip_key: "toolbar.json_validate_tooltip",
                action: DataToolAction::Validate,
            },
        ],
        tight_spacing: false,
        separator_after: true,
    },
    ToolbarGroup {
        band: ToolbarBand::Document,
        items: &[ToolbarItem::StructuredModeSegmented],
        tight_spacing: false,
        separator_after: false,
    },
];

const XML_GROUPS: &[ToolbarGroup] = &[
    ToolbarGroup {
        band: ToolbarBand::PrimaryLeft,
        items: &[ToolbarItem::FileMenu, ToolbarItem::EditMenu],
        tight_spacing: false,
        separator_after: true,
    },
    ToolbarGroup {
        band: ToolbarBand::PrimaryLeft,
        items: &[ToolbarItem::LineNumbersToggle, ToolbarItem::WordWrapToggle],
        tight_spacing: true,
        separator_after: false,
    },
    ToolbarGroup {
        band: ToolbarBand::PrimaryRight,
        items: &[ToolbarItem::ViewModeSegmented, ToolbarItem::ZenModeToggle],
        tight_spacing: false,
        separator_after: true,
    },
    ToolbarGroup {
        band: ToolbarBand::PrimaryRight,
        items: &[
            ToolbarItem::FontPicker,
            ToolbarItem::ThemePicker,
            ToolbarItem::ThemeModeToggle,
        ],
        tight_spacing: false,
        separator_after: false,
    },
    ToolbarGroup {
        band: ToolbarBand::PrimaryRight,
        items: &[ToolbarItem::LanguagePicker, ToolbarItem::AboutButton],
        tight_spacing: false,
        separator_after: false,
    },
    ToolbarGroup {
        band: ToolbarBand::Document,
        items: &[
            ToolbarItem::DataToolButton {
                icon: ToolbarIcon::FormatPretty,
                label_key: "toolbar.data_format",
                tooltip_key: "toolbar.xml_format_tooltip",
                action: DataToolAction::PrettyPrint,
            },
            ToolbarItem::DataToolButton {
                icon: ToolbarIcon::Minify,
                label_key: "toolbar.data_minify",
                tooltip_key: "toolbar.xml_minify_tooltip",
                action: DataToolAction::Minify,
            },
            ToolbarItem::DataToolButton {
                icon: ToolbarIcon::Validate,
                label_key: "toolbar.data_validate",
                tooltip_key: "toolbar.xml_validate_tooltip",
                action: DataToolAction::Validate,
            },
        ],
        tight_spacing: false,
        separator_after: true,
    },
    ToolbarGroup {
        band: ToolbarBand::Document,
        items: &[ToolbarItem::StructuredModeSegmented],
        tight_spacing: false,
        separator_after: false,
    },
];

const CSV_GROUPS: &[ToolbarGroup] = &[
    ToolbarGroup {
        band: ToolbarBand::PrimaryLeft,
        items: &[ToolbarItem::FileMenu, ToolbarItem::EditMenu],
        tight_spacing: false,
        separator_after: true,
    },
    ToolbarGroup {
        band: ToolbarBand::PrimaryLeft,
        items: &[ToolbarItem::LineNumbersToggle, ToolbarItem::WordWrapToggle],
        tight_spacing: true,
        separator_after: false,
    },
    ToolbarGroup {
        band: ToolbarBand::PrimaryRight,
        items: &[ToolbarItem::ViewModeSegmented, ToolbarItem::ZenModeToggle],
        tight_spacing: false,
        separator_after: true,
    },
    ToolbarGroup {
        band: ToolbarBand::PrimaryRight,
        items: &[
            ToolbarItem::FontPicker,
            ToolbarItem::ThemePicker,
            ToolbarItem::ThemeModeToggle,
        ],
        tight_spacing: false,
        separator_after: false,
    },
    ToolbarGroup {
        band: ToolbarBand::PrimaryRight,
        items: &[ToolbarItem::LanguagePicker, ToolbarItem::AboutButton],
        tight_spacing: false,
        separator_after: false,
    },
    ToolbarGroup {
        band: ToolbarBand::Document,
        items: &[
            ToolbarItem::CsvHeaderToggle,
            ToolbarItem::CsvDelimiterPicker,
            ToolbarItem::DataToolButton {
                icon: ToolbarIcon::Validate,
                label_key: "toolbar.data_validate",
                tooltip_key: "toolbar.csv_validate_tooltip",
                action: DataToolAction::Validate,
            },
        ],
        tight_spacing: false,
        separator_after: true,
    },
    ToolbarGroup {
        band: ToolbarBand::Document,
        items: &[ToolbarItem::StructuredModeSegmented],
        tight_spacing: false,
        separator_after: false,
    },
];

const MERMAID_GROUPS: &[ToolbarGroup] = &[
    ToolbarGroup {
        band: ToolbarBand::PrimaryLeft,
        items: &[ToolbarItem::FileMenu, ToolbarItem::EditMenu],
        tight_spacing: false,
        separator_after: true,
    },
    ToolbarGroup {
        band: ToolbarBand::PrimaryLeft,
        items: &[ToolbarItem::LineNumbersToggle, ToolbarItem::WordWrapToggle],
        tight_spacing: true,
        separator_after: false,
    },
    ToolbarGroup {
        band: ToolbarBand::PrimaryRight,
        items: &[ToolbarItem::ViewModeSegmented, ToolbarItem::ZenModeToggle],
        tight_spacing: false,
        separator_after: true,
    },
    ToolbarGroup {
        band: ToolbarBand::PrimaryRight,
        items: &[
            ToolbarItem::FontPicker,
            ToolbarItem::ThemePicker,
            ToolbarItem::ThemeModeToggle,
        ],
        tight_spacing: false,
        separator_after: false,
    },
    ToolbarGroup {
        band: ToolbarBand::PrimaryRight,
        items: &[ToolbarItem::LanguagePicker, ToolbarItem::AboutButton],
        tight_spacing: false,
        separator_after: false,
    },
    ToolbarGroup {
        band: ToolbarBand::Document,
        items: &[
            ToolbarItem::MermaidTemplatePicker,
            ToolbarItem::MermaidThemePicker,
        ],
        tight_spacing: false,
        separator_after: true,
    },
    ToolbarGroup {
        band: ToolbarBand::Document,
        items: &[
            ToolbarItem::DataToolButton {
                icon: ToolbarIcon::Validate,
                label_key: "toolbar.data_validate",
                tooltip_key: "toolbar.mermaid_validate_tooltip",
                action: DataToolAction::Validate,
            },
            ToolbarItem::ExportMermaidSvgButton,
        ],
        tight_spacing: false,
        separator_after: false,
    },
];

const PLAIN_TEXT_GROUPS: &[ToolbarGroup] = &[
    ToolbarGroup {
        band: ToolbarBand::PrimaryLeft,
        items: &[ToolbarItem::FileMenu, ToolbarItem::EditMenu],
        tight_spacing: false,
        separator_after: true,
    },
    ToolbarGroup {
        band: ToolbarBand::PrimaryLeft,
        items: &[ToolbarItem::LineNumbersToggle, ToolbarItem::WordWrapToggle],
        tight_spacing: true,
        separator_after: false,
    },
    ToolbarGroup {
        band: ToolbarBand::PrimaryRight,
        items: &[ToolbarItem::ZenModeToggle],
        tight_spacing: false,
        separator_after: true,
    },
    ToolbarGroup {
        band: ToolbarBand::PrimaryRight,
        items: &[
            ToolbarItem::FontPicker,
            ToolbarItem::ThemePicker,
            ToolbarItem::ThemeModeToggle,
        ],
        tight_spacing: false,
        separator_after: false,
    },
    ToolbarGroup {
        band: ToolbarBand::PrimaryRight,
        items: &[ToolbarItem::LanguagePicker, ToolbarItem::AboutButton],
        tight_spacing: false,
        separator_after: false,
    },
];

pub fn toolbar_profile_for(file_type: FileType) -> ToolbarProfile {
    match file_type {
        FileType::Markdown => ToolbarProfile {
            file_type,
            groups: MARKDOWN_GROUPS,
        },
        FileType::Mermaid => ToolbarProfile {
            file_type,
            groups: MERMAID_GROUPS,
        },
        FileType::Json => ToolbarProfile {
            file_type,
            groups: JSON_GROUPS,
        },
        FileType::Xml => ToolbarProfile {
            file_type,
            groups: XML_GROUPS,
        },
        FileType::Csv => ToolbarProfile {
            file_type,
            groups: CSV_GROUPS,
        },
        FileType::Code(_) | FileType::PlainText => ToolbarProfile {
            file_type,
            groups: PLAIN_TEXT_GROUPS,
        },
    }
}

/// User actions emitted by the top toolbar, outline panel, and status bar.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ToolbarAction {
    NewFile,
    NewFileWithType(FileType),
    SetFileType(FileType),
    /// Re-read the active file from disk, decoding it as this encoding.
    ReopenWithEncoding(TextEncoding),
    /// Convert the active file to UTF-8 (no BOM) and save it.
    SaveAsUtf8,
    OpenFile,
    OpenRecent(PathBuf),
    ClearRecent,
    Save,
    SaveAs,
    ExportPdf,
    CompareWithFile,
    CompareWithSaved,
    CompareWithClipboard,
    RegisterFileAssociations,
    UnregisterFileAssociations,
    Edit(EditAction),
    Format(FormatAction),
    DataTool(DataToolAction),
    LoadMermaidStarter,
    LoadMermaidTemplate(&'static str),
    InsertMermaidBlock(&'static str),
    SelectMermaidTheme(MermaidThemePreset),
    OpenMermaidStyleModal,
    EmbedMermaidInitDirective,
    ExportMermaidSvg,
    SetStructuredViewMode(StructuredViewMode),
    ToggleCsvHeader,
    SetCsvDelimiter(CsvDelimiter),
    SetContentDirection(DirHint),
    SetViewMode(ViewMode),
    ToggleZenMode,
    ToggleOutline,
    ToggleScrollSync,
    ToggleLineNumbers,
    ToggleWordWrap,
    SelectEditorFont(Option<String>),
    SelectPreviewFont(Option<String>),
    ResetFonts,
    RefreshSystemFonts,
    SelectTheme(String),
    ImportTheme,
    ExportTheme,
    ToggleThemeMode,
    SelectLocale(String),
    ImportLocale,
    ExportLocale,
    ReloadLocales,
    CheckForUpdates,
    ToggleAutoCheckUpdates,
    ToggleRestoreSession,
    ToggleUpdateStatus,
    ShowAbout,
    JumpToHeading { slug: String, byte_offset: usize },
    ZoomIn,
    ZoomOut,
    ZoomReset,
}

/// Pending destructive operation guarded by the unsaved-changes modal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PendingAction {
    NewFile,
    NewFileWithType(FileType),
    OpenDialog,
    OpenPath(PathBuf),
    CloseTab(crate::tab::TabId),
    CloseTabs(Vec<crate::tab::TabId>),
    Exit,
    InstallUpdate(PathBuf),
}

impl PendingAction {
    pub fn description(&self, i18n: &I18n) -> String {
        match self {
            Self::NewFile => i18n.t("modal.action_new_file").to_owned(),
            Self::NewFileWithType(ft) => i18n.tf(
                "modal.action_new_file_with_type",
                &[("file_type", ft.localized_name(i18n))],
            ),
            Self::OpenDialog => i18n.t("modal.action_open_dialog").to_owned(),
            Self::OpenPath(path) => {
                let name = path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or_else(|| i18n.t("modal.action_dropped_file_fallback"));
                i18n.tf("modal.action_open_path", &[("name", name)])
            }
            Self::CloseTab(_) => i18n.t("modal.action_close_tab").to_owned(),
            Self::CloseTabs(_) => i18n.t("modal.action_close_tabs").to_owned(),
            Self::Exit => i18n.t("modal.action_exit").to_owned(),
            Self::InstallUpdate(_) => i18n.t("modal.action_install_update").to_owned(),
        }
    }
}

/// Action returned by the Hot Exit external-modification conflict banner.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiskConflictAction {
    CompareWithSaved,
    ReloadFromDisk,
    Dismiss,
}

/// Choice returned by the unsaved-changes confirmation modal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModalAction {
    Save,
    Discard,
    Cancel,
}

/// Active target tab inside the toolbar Font Picker dropdown.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum FontPickerTab {
    #[default]
    Editor,
    Preview,
}

/// Ephemeral UI state for the toolbar Font Picker dropdown.
#[derive(Debug, Clone, Default)]
pub struct FontPickerState {
    pub active_tab: FontPickerTab,
    pub filter: String,
}

/// Active tab inside the About modal.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AboutTab {
    #[default]
    License,
    ThirdPartyNotices,
}

/// Choice returned by the About modal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AboutModalAction {
    CopyLicense,
    CopyTpn,
    CheckForUpdates,
    Close,
}

/// User actions emitted by the floating Zen Mode HUD pill.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ZenHudAction {
    ToggleThemeMode,
    ExitZen,
}

/// User actions emitted by the floating interactive update toast card or release notes modal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpdateToastAction {
    Download,
    CancelDownload,
    Install(PathBuf),
    RetryCheck,
    ShowNotes,
    SkipVersion,
    Dismiss,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToastLevel {
    Info,
    Success,
    Warning,
    Error,
}

#[derive(Debug, Clone)]
pub struct ToastNotification {
    pub id: u64,
    pub message: String,
    pub level: ToastLevel,
    pub created_at: Instant,
}

impl ToastNotification {
    pub fn new(id: u64, message: impl Into<String>, level: ToastLevel) -> Self {
        Self {
            id,
            message: message.into(),
            level,
            created_at: Instant::now(),
        }
    }

    pub fn elapsed_secs(&self) -> f32 {
        self.created_at.elapsed().as_secs_f32()
    }

    pub fn opacity(&self) -> f32 {
        let elapsed = self.elapsed_secs();
        if elapsed >= TOAST_LIFETIME_SECS {
            0.0
        } else if elapsed <= TOAST_LIFETIME_SECS - TOAST_FADE_SECS {
            1.0
        } else {
            ((TOAST_LIFETIME_SECS - elapsed) / TOAST_FADE_SECS).clamp(0.0, 1.0)
        }
    }
}

/// Render the top toolbar from the declarative `ToolbarProfile` for `file_type`.
#[allow(clippy::too_many_arguments)]
/// Responsive density tier for the primary toolbar row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ToolbarDensity {
    /// Full labels on toggles, ViewMode segmented, Fonts, Theme, and Language.
    Spacious,
    /// Editor toggles (Sidebar/Sync/Lines/Wrap) become compact icon-only buttons;
    /// ViewMode and pickers keep their labels.
    Balanced,
    /// ViewMode segmented becomes icon-only, and Fonts/Theme pickers become compact icon+chevron pills.
    Compact,
}

impl ToolbarDensity {
    fn toggle_icon_only(self) -> bool {
        !matches!(self, Self::Spacious)
    }

    fn compact_pickers_and_view_mode(self) -> bool {
        matches!(self, Self::Compact)
    }
}

/// Linearly blend two sRGB `Color32` values by `t` in `[0.0, 1.0]`.
fn lerp_color(a: Color32, b: Color32, t: f32) -> Color32 {
    let t = t.clamp(0.0, 1.0);
    let blend = |x: u8, y: u8| -> u8 {
        ((x as f32) + ((y as f32) - (x as f32)) * t).round().clamp(0.0, 255.0) as u8
    };
    Color32::from_rgba_unmultiplied(
        blend(a.r(), b.r()),
        blend(a.g(), b.g()),
        blend(a.b(), b.b()),
        blend(a.a(), b.a()),
    )
}

/// Pack atomic toolbar groups into visual rows without ever splitting a group
/// or leaving an orphaned/dangling separator at the start or end of a row.
///
/// Each entry is `(width, separator_after)`. Returns group indices per visual row.
fn pack_groups_into_rows(groups: &[(f32, bool)], max_width: f32) -> Vec<Vec<usize>> {
    let mut rows: Vec<Vec<usize>> = Vec::new();
    let mut cur_row: Vec<usize> = Vec::new();
    let mut cur_w = 0.0_f32;

    for (idx, &(w, _sep_after)) in groups.iter().enumerate() {
        if cur_row.is_empty() {
            cur_row.push(idx);
            cur_w = w;
        } else {
            let prev_idx = *cur_row.last().unwrap();
            let gap = if groups[prev_idx].1 { SEP_W } else { GROUP_GAP };
            if cur_w + gap + w <= max_width + 0.5 {
                cur_row.push(idx);
                cur_w += gap + w;
            } else {
                rows.push(std::mem::take(&mut cur_row));
                cur_row.push(idx);
                cur_w = w;
            }
        }
    }
    if !cur_row.is_empty() {
        rows.push(cur_row);
    }
    rows
}

/// Sum the total horizontal width of a contiguous slice of groups on a single row.
fn measure_single_row_width(groups: &[(f32, bool)]) -> f32 {
    let mut total = 0.0_f32;
    for (idx, &(w, _)) in groups.iter().enumerate() {
        if idx > 0 {
            total += if groups[idx - 1].1 { SEP_W } else { GROUP_GAP };
        }
        total += w;
    }
    total
}

fn measure_text_width(ui: &mut Ui, text: &str, font_size: f32, ui_dir: TextDir) -> f32 {
    ui_galley(ui, text, FontId::proportional(font_size), Color32::WHITE, ui_dir)
        .size()
        .x
        .ceil()
}

fn measure_menu_button_width(
    ui: &mut Ui,
    leading_w: f32,
    label: Option<(&str, f32)>,
    chevron_w: f32,
    ui_dir: TextDir,
) -> f32 {
    // Matches `Button::new(...)` with `button_padding.x` and `icon_spacing`,
    // plus a small 2px safety cushion so right-docked controls never clip.
    match label {
        Some((text, font_size)) => {
            let text_w = measure_text_width(ui, text, font_size, ui_dir);
            MENU_PAD_X * 2.0 + leading_w + MENU_ATOM_GAP + text_w + MENU_ATOM_GAP + chevron_w + 2.0
        }
        None => COMPACT_MENU_PAD_X * 2.0 + leading_w + COMPACT_MENU_ATOM_GAP + chevron_w + 2.0,
    }
}

fn measure_pill_width(ui: &mut Ui, icon_size: f32, label: &str, font_size: f32, ui_dir: TextDir) -> f32 {
    let text_w = measure_text_width(ui, label, font_size, ui_dir);
    (8.0 * 2.0 + icon_size + 5.0 + text_w).ceil()
}

fn measure_segmented_width(ui: &mut Ui, labels: &[&str], icon_only: bool, ui_dir: TextDir) -> f32 {
    if labels.is_empty() {
        return 0.0;
    }
    let mut sum = SEG_TRACK_PAD * 2.0;
    for (idx, &label) in labels.iter().enumerate() {
        if idx > 0 {
            sum += SEG_ITEM_GAP;
        }
        if icon_only {
            sum += SEG_COMPACT_W;
        } else {
            let text_w = measure_text_width(ui, label, 12.0, ui_dir);
            sum += (SEG_PAD_X * 2.0 + 13.5 + SEG_ICON_GAP + text_w).ceil();
        }
    }
    sum
}

struct ToolbarMeasureCtx<'a> {
    file_type: FileType,
    config: &'a AppConfig,
    active_palette: &'a ThemePalette,
    i18n: &'a I18n,
    is_dirty: bool,
    csv_delimiter: CsvDelimiter,
    detected_csv_delimiter: Option<u8>,
}

fn measure_item_width(
    ui: &mut Ui,
    item: ToolbarItem,
    density: ToolbarDensity,
    m: &ToolbarMeasureCtx<'_>,
) -> f32 {
    let ui_dir = m.i18n.direction();
    match item {
        ToolbarItem::FileMenu => {
            let label = if m.is_dirty {
                m.i18n.t("toolbar.file_dirty")
            } else {
                m.i18n.t("toolbar.file")
            };
            measure_menu_button_width(ui, 14.0, Some((label, 12.5)), 10.0, ui_dir)
        }
        ToolbarItem::EditMenu => {
            measure_menu_button_width(ui, 14.0, Some((m.i18n.t("toolbar.edit"), 12.5)), 10.0, ui_dir)
        }
        ToolbarItem::FormatButton { .. } => DOC_BTN_H,
        ToolbarItem::DataToolButton { label_key, .. } => {
            measure_pill_width(ui, 13.5, m.i18n.t(label_key), 12.0, ui_dir)
        }
        ToolbarItem::StructuredModeSegmented => {
            let modes = m.file_type.structured_modes();
            let labels: Vec<&str> = modes.iter().map(|mode| mode.localized_label(m.i18n)).collect();
            measure_segmented_width(ui, &labels, false, ui_dir)
        }
        ToolbarItem::MermaidTemplatePicker => measure_menu_button_width(
            ui,
            13.5,
            Some((m.i18n.t("toolbar.mermaid_templates"), 12.0)),
            10.0,
            ui_dir,
        ),
        ToolbarItem::InsertMermaidPicker => {
            let label = (!density.compact_pickers_and_view_mode())
                .then(|| (m.i18n.t("toolbar.insert_mermaid"), 12.0));
            measure_menu_button_width(ui, 14.0, label, 10.0, ui_dir)
        }
        ToolbarItem::MermaidThemePicker => {
            let base_name = m.i18n.t(m.config.mermaid_style.theme.label_key());
            let label = if m.config.mermaid_style.custom_enabled {
                format!("{base_name} *")
            } else {
                base_name.to_owned()
            };
            measure_menu_button_width(ui, 14.0, Some((&label, 12.0)), 10.0, ui_dir)
        }
        ToolbarItem::ExportMermaidSvgButton => {
            measure_pill_width(ui, 13.5, m.i18n.t("mermaid.export_svg"), 12.0, ui_dir)
        }
        ToolbarItem::CsvHeaderToggle => {
            measure_pill_width(ui, 13.5, m.i18n.t("toolbar.csv_header"), 12.0, ui_dir)
        }
        ToolbarItem::CsvDelimiterPicker => {
            let short_val = m
                .csv_delimiter
                .localized_short_label(m.detected_csv_delimiter, m.i18n);
            let label = m
                .i18n
                .tf("toolbar.csv_delim_prefix", &[("value", &short_val)]);
            measure_menu_button_width(ui, 13.5, Some((&label, 12.0)), 10.0, ui_dir)
        }
        ToolbarItem::ViewModeSegmented => {
            let labels = [
                m.i18n.t("view_mode.editor"),
                m.i18n.t("view_mode.split"),
                m.i18n.t("view_mode.preview"),
            ];
            measure_segmented_width(ui, &labels, density.compact_pickers_and_view_mode(), ui_dir)
        }
        ToolbarItem::OutlineToggle => {
            if density.toggle_icon_only() {
                PRIMARY_BTN_H
            } else {
                measure_pill_width(ui, 14.0, m.i18n.t("toolbar.outline"), 12.0, ui_dir)
            }
        }
        ToolbarItem::ScrollSyncToggle => {
            if density.toggle_icon_only() {
                PRIMARY_BTN_H
            } else {
                measure_pill_width(ui, 14.0, m.i18n.t("toolbar.sync"), 12.0, ui_dir)
            }
        }
        ToolbarItem::LineNumbersToggle => {
            if density.toggle_icon_only() {
                PRIMARY_BTN_H
            } else {
                measure_pill_width(ui, 14.0, m.i18n.t("toolbar.lines"), 12.0, ui_dir)
            }
        }
        ToolbarItem::WordWrapToggle => {
            if density.toggle_icon_only() {
                PRIMARY_BTN_H
            } else {
                measure_pill_width(ui, 14.0, m.i18n.t("toolbar.wrap"), 12.0, ui_dir)
            }
        }
        ToolbarItem::FontPicker => {
            let label = (!density.compact_pickers_and_view_mode())
                .then(|| (m.i18n.t("toolbar.fonts"), 12.0));
            measure_menu_button_width(ui, 14.0, label, 10.0, ui_dir)
        }
        ToolbarItem::ThemePicker => {
            let label = (!density.compact_pickers_and_view_mode())
                .then_some((m.active_palette.name.as_str(), 12.5));
            measure_menu_button_width(ui, 14.0, label, 10.0, ui_dir)
        }
        ToolbarItem::ThemeModeToggle | ToolbarItem::AboutButton | ToolbarItem::ZenModeToggle => {
            PRIMARY_BTN_H
        }
        ToolbarItem::LanguagePicker => {
            let code = m.i18n.locale_id().to_ascii_uppercase();
            if density.compact_pickers_and_view_mode() {
                let text_w = measure_text_width(ui, &code, 11.5, TextDir::Ltr);
                COMPACT_MENU_PAD_X * 2.0 + text_w + COMPACT_MENU_ATOM_GAP + 10.0 + 2.0
            } else {
                measure_menu_button_width(ui, 14.0, Some((&code, 11.5)), 10.0, TextDir::Ltr)
            }
        }
    }
}

fn measure_group_width(
    ui: &mut Ui,
    group: &ToolbarGroup,
    density: ToolbarDensity,
    m: &ToolbarMeasureCtx<'_>,
) -> f32 {
    let gap = if group.tight_spacing {
        TIGHT_ITEM_GAP
    } else {
        NORMAL_ITEM_GAP
    };
    let mut total = 0.0_f32;
    for (idx, &item) in group.items.iter().enumerate() {
        if idx > 0 {
            total += gap;
        }
        total += measure_item_width(ui, item, density, m);
    }
    total
}

/// Choose the highest `ToolbarDensity` that lets `PrimaryLeft` and `PrimaryRight`
/// share a single crisp row with at least `MIN_CENTER_GAP` breathing space.
/// Returns `Some((density, right_width))` for single-row docked layout, or `None`
/// when even `Compact` must wrap into atomic group-flow rows.
fn choose_primary_layout(
    ui: &mut Ui,
    left_groups: &[&ToolbarGroup],
    right_groups: &[&ToolbarGroup],
    avail_w: f32,
    m: &ToolbarMeasureCtx<'_>,
) -> Option<(ToolbarDensity, f32)> {
    for density in [
        ToolbarDensity::Spacious,
        ToolbarDensity::Balanced,
        ToolbarDensity::Compact,
    ] {
        let left_specs: Vec<(f32, bool)> = left_groups
            .iter()
            .map(|g| (measure_group_width(ui, g, density, m), g.separator_after))
            .collect();
        let right_specs: Vec<(f32, bool)> = right_groups
            .iter()
            .map(|g| (measure_group_width(ui, g, density, m), g.separator_after))
            .collect();
        let left_w = measure_single_row_width(&left_specs);
        let right_w = measure_single_row_width(&right_specs);
        if left_w + MIN_CENTER_GAP + right_w <= avail_w + 0.5 {
            return Some((density, right_w));
        }
    }
    None
}

/// Render the top toolbar from the declarative `ToolbarProfile` for `file_type`.
///
/// Uses a two-band hierarchy:
/// 1. **Primary Bar**: consistent across all file types (`File`/`Edit` + view toggles on the left;
///    `ViewMode` + appearance/app controls docked on the right). Progressively adapts density
///    (`Spacious` → `Balanced` → `Compact`) before ever wrapping, and falls back to atomic
///    group-flow wrapping with zero split groups or orphaned separators on ultra-narrow windows.
/// 2. **Contextual Document Bar**: a slimmer ribbon below a full-bleed hairline holding only the
///    active file type's editing/data/diagram tools, hidden completely for Code and PlainText.
#[allow(clippy::too_many_arguments)]
pub fn render_top_toolbar(
    ui: &mut Ui,
    file_type: FileType,
    config: &AppConfig,
    themes: &ThemeRegistry,
    locales: &LocaleRegistry,
    font_catalog: &SystemFontCatalog,
    fonts_scanning: bool,
    font_picker_state: &mut FontPickerState,
    active_palette: &ThemePalette,
    i18n: &I18n,
    is_dirty: bool,
    file_assoc_registered: bool,
    update_state: &UpdateState,
    edit_caps: EditCapabilities,
    structured_mode: StructuredViewMode,
    csv_delimiter: CsvDelimiter,
    detected_csv_delimiter: Option<u8>,
    csv_has_header: bool,
    content_direction: DirHint,
    compare_active: bool,
) -> Vec<ToolbarAction> {
    let mut actions = Vec::new();
    let ui_colors = &active_palette.ui;
    let profile = toolbar_profile_for(file_type);
    let is_rtl = i18n.is_rtl();

    let left_groups: Vec<&ToolbarGroup> = profile
        .groups
        .iter()
        .filter(|g| g.band == ToolbarBand::PrimaryLeft)
        .collect();
    let right_groups: Vec<&ToolbarGroup> = profile
        .groups
        .iter()
        .filter(|g| g.band == ToolbarBand::PrimaryRight)
        .collect();
    let doc_groups: Vec<&ToolbarGroup> = profile
        .groups
        .iter()
        .filter(|g| g.band == ToolbarBand::Document)
        .collect();

    let measure_ctx = ToolbarMeasureCtx {
        file_type,
        config,
        active_palette,
        i18n,
        is_dirty,
        csv_delimiter,
        detected_csv_delimiter,
    };

    let render_group_items = |ui: &mut Ui,
                              group: &ToolbarGroup,
                              density: ToolbarDensity,
                              btn_h: f32,
                              font_picker_state: &mut FontPickerState,
                              actions: &mut Vec<ToolbarAction>| {
        let item_gap = if group.tight_spacing {
            TIGHT_ITEM_GAP
        } else {
            NORMAL_ITEM_GAP
        };
        for (item_idx, &item) in group.items.iter().enumerate() {
            if item_idx > 0 {
                ui.add_space(item_gap);
            }
            render_toolbar_item(
                ui,
                item,
                density,
                btn_h,
                file_type,
                config,
                themes,
                locales,
                font_catalog,
                fonts_scanning,
                font_picker_state,
                active_palette,
                i18n,
                is_dirty,
                file_assoc_registered,
                update_state,
                edit_caps,
                structured_mode,
                csv_delimiter,
                detected_csv_delimiter,
                csv_has_header,
                content_direction,
                actions,
            );
        }
    };

    // Keep vertical layout tight between Primary Bar, hairline, and Contextual Document Bar.
    ui.spacing_mut().item_spacing = vec2(0.0, 0.0);

    // ── Band 1: Primary App Header Bar ──────────────────────────────────────────────
    Frame::new()
        .fill(ui_colors.bg_toolbar.to_color32())
        .inner_margin(Margin::symmetric(TOOLBAR_PAD_X as i8, PRIMARY_PAD_Y as i8))
        .show(ui, |ui| {
            let avail_w = ui.available_width().max(120.0);
            ui.set_min_width(avail_w);
            ui.spacing_mut().interact_size.y = PRIMARY_BTN_H;

            if let Some((density, right_w)) =
                choose_primary_layout(ui, &left_groups, &right_groups, avail_w, &measure_ctx)
            {
                // Single crisp row: PrimaryStart anchored at start edge, PrimaryEnd docked flush at end edge.
                ui.allocate_ui_with_layout(
                    vec2(avail_w, PRIMARY_BTN_H),
                    bidi::row_layout(is_rtl),
                    |ui| {
                        ui.set_min_height(PRIMARY_BTN_H);
                        ui.spacing_mut().item_spacing.x = 0.0;
                        let row_left = ui.max_rect().left();
                        let row_right = row_left + avail_w;

                        for (idx, group) in left_groups.iter().enumerate() {
                            if idx > 0 {
                                if left_groups[idx - 1].separator_after {
                                    toolbar_separator(
                                        ui,
                                        ui_colors.border.to_color32(),
                                        PRIMARY_BTN_H,
                                    );
                                } else {
                                    ui.add_space(GROUP_GAP);
                                }
                            }
                            render_group_items(
                                ui,
                                group,
                                density,
                                PRIMARY_BTN_H,
                                font_picker_state,
                                &mut actions,
                            );
                        }

                        let spacer = if is_rtl {
                            (ui.cursor().right() - row_left - right_w).max(MIN_CENTER_GAP * 0.5)
                        } else {
                            (row_right - ui.cursor().left() - right_w).max(MIN_CENTER_GAP * 0.5)
                        };
                        ui.spacing_mut().item_spacing.x = 0.0;
                        ui.add_space(spacer);

                        for (idx, group) in right_groups.iter().enumerate() {
                            if idx > 0 {
                                if right_groups[idx - 1].separator_after {
                                    toolbar_separator(
                                        ui,
                                        ui_colors.border.to_color32(),
                                        PRIMARY_BTN_H,
                                    );
                                } else {
                                    ui.add_space(GROUP_GAP);
                                }
                            }
                            render_group_items(
                                ui,
                                group,
                                density,
                                PRIMARY_BTN_H,
                                font_picker_state,
                                &mut actions,
                            );
                        }
                    },
                );
            } else {
                // Ultra-narrow fallback: atomic group-flow wrapping in Compact density.
                let density = ToolbarDensity::Compact;
                let mut combined: Vec<(&ToolbarGroup, bool)> = Vec::with_capacity(
                    left_groups.len() + right_groups.len(),
                );
                for (i, &g) in left_groups.iter().enumerate() {
                    let is_last_left = i + 1 == left_groups.len();
                    combined.push((g, g.separator_after || (is_last_left && !right_groups.is_empty())));
                }
                for &g in &right_groups {
                    combined.push((g, g.separator_after));
                }

                let specs: Vec<(f32, bool)> = combined
                    .iter()
                    .map(|&(g, sep)| (measure_group_width(ui, g, density, &measure_ctx), sep))
                    .collect();
                let rows = pack_groups_into_rows(&specs, avail_w);

                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing = vec2(0.0, ROW_GAP);
                    for row in rows {
                        ui.allocate_ui_with_layout(
                            vec2(avail_w, PRIMARY_BTN_H),
                            bidi::row_layout(is_rtl),
                            |ui| {
                                ui.set_min_height(PRIMARY_BTN_H);
                                ui.spacing_mut().item_spacing.x = 0.0;
                                for (pos, &group_idx) in row.iter().enumerate() {
                                    if pos > 0 {
                                        let prev_idx = row[pos - 1];
                                        if combined[prev_idx].1 {
                                            toolbar_separator(
                                                ui,
                                                ui_colors.border.to_color32(),
                                                PRIMARY_BTN_H,
                                            );
                                        } else {
                                            ui.add_space(GROUP_GAP);
                                        }
                                    }
                                    render_group_items(
                                        ui,
                                        combined[group_idx].0,
                                        density,
                                        PRIMARY_BTN_H,
                                        font_picker_state,
                                        &mut actions,
                                    );
                                }
                            },
                        );
                    }
                });
            }
        });

    // ── Band 2: Contextual Document Bar (hidden in read-only PreviewOnly for Markdown and Compare) ─
    let show_doc_bar = !doc_groups.is_empty()
        && !compare_active
        && !(file_type == FileType::Markdown && config.view_mode == ViewMode::PreviewOnly);
    if show_doc_bar {
        // Full-bleed subtle 1px hairline separating Primary Bar and Document Bar.
        let hairline_w = ui.available_width().max(1.0);
        let (hairline_rect, _) = ui.allocate_exact_size(vec2(hairline_w, 1.0), Sense::hover());
        ui.painter().hline(
            hairline_rect.x_range(),
            hairline_rect.center().y,
            Stroke::new(1.0, ui_colors.border.to_color32().gamma_multiply(0.55)),
        );

        let doc_bg = lerp_color(
            ui_colors.bg_toolbar.to_color32(),
            ui_colors.bg_panel.to_color32(),
            0.45,
        );
        Frame::new()
            .fill(doc_bg)
            .inner_margin(Margin::symmetric(TOOLBAR_PAD_X as i8, DOC_PAD_Y as i8))
            .show(ui, |ui| {
                let avail_w = ui.available_width().max(120.0);
                ui.set_min_width(avail_w);
                ui.spacing_mut().interact_size.y = DOC_BTN_H;

                let spacious_specs: Vec<(f32, bool)> = doc_groups
                    .iter()
                    .map(|g| {
                        (
                            measure_group_width(ui, g, ToolbarDensity::Spacious, &measure_ctx),
                            g.separator_after,
                        )
                    })
                    .collect();
                let (doc_density, specs) =
                    if measure_single_row_width(&spacious_specs) <= avail_w + 0.5 {
                        (ToolbarDensity::Spacious, spacious_specs)
                    } else {
                        let compact_specs: Vec<(f32, bool)> = doc_groups
                            .iter()
                            .map(|g| {
                                (
                                    measure_group_width(
                                        ui,
                                        g,
                                        ToolbarDensity::Compact,
                                        &measure_ctx,
                                    ),
                                    g.separator_after,
                                )
                            })
                            .collect();
                        (ToolbarDensity::Compact, compact_specs)
                    };
                let rows = pack_groups_into_rows(&specs, avail_w);

                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing = vec2(0.0, ROW_GAP);
                    for row in rows {
                        ui.allocate_ui_with_layout(
                            vec2(avail_w, DOC_BTN_H),
                            bidi::row_layout(is_rtl),
                            |ui| {
                                ui.set_min_height(DOC_BTN_H);
                                ui.spacing_mut().item_spacing.x = 0.0;
                                for (pos, &group_idx) in row.iter().enumerate() {
                                    if pos > 0 {
                                        let prev_idx = row[pos - 1];
                                        if doc_groups[prev_idx].separator_after {
                                            toolbar_separator(
                                                ui,
                                                ui_colors.border.to_color32(),
                                                DOC_BTN_H,
                                            );
                                        } else {
                                            ui.add_space(GROUP_GAP);
                                        }
                                    }
                                    render_group_items(
                                        ui,
                                        doc_groups[group_idx],
                                        doc_density,
                                        DOC_BTN_H,
                                        font_picker_state,
                                        &mut actions,
                                    );
                                }
                            },
                        );
                    }
                });
            });
    }

    actions
}

#[allow(clippy::too_many_arguments)]
fn render_toolbar_item(
    ui: &mut Ui,
    item: ToolbarItem,
    density: ToolbarDensity,
    btn_h: f32,
    file_type: FileType,
    config: &AppConfig,
    themes: &ThemeRegistry,
    locales: &LocaleRegistry,
    font_catalog: &SystemFontCatalog,
    fonts_scanning: bool,
    font_picker_state: &mut FontPickerState,
    active_palette: &ThemePalette,
    i18n: &I18n,
    is_dirty: bool,
    file_assoc_registered: bool,
    update_state: &UpdateState,
    edit_caps: EditCapabilities,
    structured_mode: StructuredViewMode,
    csv_delimiter: CsvDelimiter,
    detected_csv_delimiter: Option<u8>,
    csv_has_header: bool,
    content_direction: DirHint,
    actions: &mut Vec<ToolbarAction>,
) {
    let ui_dir = i18n.direction();
    match item {
        ToolbarItem::FileMenu => {
            render_file_menu(
                ui,
                config,
                is_dirty,
                file_assoc_registered,
                update_state,
                active_palette,
                i18n,
                actions,
            );
        }
        ToolbarItem::EditMenu => {
            render_edit_menu(
                ui,
                file_type,
                structured_mode,
                edit_caps,
                content_direction,
                active_palette,
                i18n,
                actions,
            );
        }
        ToolbarItem::FormatButton {
            icon,
            tooltip_key,
            action,
        } => {
            if square_icon_button(
                ui,
                vec2(btn_h, btn_h),
                icon,
                15.0,
                i18n.t(tooltip_key),
                false,
                false,
                active_palette,
                ui_dir,
            )
            .clicked()
            {
                actions.push(ToolbarAction::Format(action));
            }
        }
        ToolbarItem::DataToolButton {
            icon,
            label_key,
            tooltip_key,
            action,
        } => {
            let resp = render_action_pill(
                ui,
                icon,
                13.5,
                i18n.t(label_key),
                12.0,
                btn_h,
                active_palette,
                ui_dir,
            );
            if with_tooltip(resp, i18n.t(tooltip_key), ui_dir).clicked() {
                actions.push(ToolbarAction::DataTool(action));
            }
        }
        ToolbarItem::StructuredModeSegmented => {
            render_structured_mode_segmented(
                ui,
                file_type,
                structured_mode,
                btn_h,
                active_palette,
                i18n,
                actions,
            );
        }
        ToolbarItem::MermaidTemplatePicker => {
            render_mermaid_template_picker(ui, btn_h, active_palette, i18n, actions);
        }
        ToolbarItem::InsertMermaidPicker => {
            render_insert_mermaid_picker(
                ui,
                density.compact_pickers_and_view_mode(),
                btn_h,
                active_palette,
                i18n,
                actions,
            );
        }
        ToolbarItem::MermaidThemePicker => {
            render_mermaid_theme_picker(
                ui,
                &config.mermaid_style,
                btn_h,
                active_palette,
                i18n,
                actions,
            );
        }
        ToolbarItem::ExportMermaidSvgButton => {
            let resp = render_action_pill(
                ui,
                ToolbarIcon::Diagram,
                13.5,
                i18n.t("mermaid.export_svg"),
                12.0,
                btn_h,
                active_palette,
                ui_dir,
            );
            if with_tooltip(resp, i18n.t("toolbar.mermaid_export_svg_tooltip"), ui_dir).clicked() {
                actions.push(ToolbarAction::ExportMermaidSvg);
            }
        }
        ToolbarItem::CsvHeaderToggle => {
            if toggle_chip(
                ui,
                ToolbarIcon::HeaderRow,
                i18n.t("toolbar.csv_header"),
                csv_has_header,
                i18n.t("toolbar.csv_header_tooltip"),
                false,
                btn_h,
                active_palette,
                ui_dir,
            )
            .clicked()
            {
                actions.push(ToolbarAction::ToggleCsvHeader);
            }
        }
        ToolbarItem::CsvDelimiterPicker => {
            render_csv_delimiter_picker(
                ui,
                csv_delimiter,
                detected_csv_delimiter,
                btn_h,
                active_palette,
                i18n,
                actions,
            );
        }
        ToolbarItem::ViewModeSegmented => {
            render_view_mode_segmented(
                ui,
                config.view_mode,
                density.compact_pickers_and_view_mode(),
                btn_h,
                active_palette,
                i18n,
                actions,
            );
        }
        ToolbarItem::ZenModeToggle => {
            if square_svg_button(
                ui,
                vec2(btn_h, btn_h),
                UiIcon::ZenEnter,
                15.0,
                i18n.t("toolbar.zen_mode_tooltip"),
                active_palette,
                ui_dir,
            )
            .clicked()
            {
                actions.push(ToolbarAction::ToggleZenMode);
            }
        }
        ToolbarItem::OutlineToggle => {
            if toggle_chip(
                ui,
                ToolbarIcon::Outline,
                i18n.t("toolbar.outline"),
                config.show_outline,
                i18n.t("toolbar.outline_tooltip"),
                density.toggle_icon_only(),
                btn_h,
                active_palette,
                ui_dir,
            )
            .clicked()
            {
                actions.push(ToolbarAction::ToggleOutline);
            }
        }
        ToolbarItem::ScrollSyncToggle => {
            if toggle_chip(
                ui,
                ToolbarIcon::Sync,
                i18n.t("toolbar.sync"),
                config.scroll_sync,
                i18n.t("toolbar.sync_tooltip"),
                density.toggle_icon_only(),
                btn_h,
                active_palette,
                ui_dir,
            )
            .clicked()
            {
                actions.push(ToolbarAction::ToggleScrollSync);
            }
        }
        ToolbarItem::LineNumbersToggle => {
            if toggle_chip(
                ui,
                ToolbarIcon::LineNumbers,
                i18n.t("toolbar.lines"),
                config.show_line_numbers,
                i18n.t("toolbar.lines_tooltip"),
                density.toggle_icon_only(),
                btn_h,
                active_palette,
                ui_dir,
            )
            .clicked()
            {
                actions.push(ToolbarAction::ToggleLineNumbers);
            }
        }
        ToolbarItem::WordWrapToggle => {
            if toggle_chip(
                ui,
                ToolbarIcon::WordWrap,
                i18n.t("toolbar.wrap"),
                config.word_wrap,
                i18n.t("toolbar.wrap_tooltip"),
                density.toggle_icon_only(),
                btn_h,
                active_palette,
                ui_dir,
            )
            .clicked()
            {
                actions.push(ToolbarAction::ToggleWordWrap);
            }
        }
        ToolbarItem::FontPicker => {
            render_font_picker(
                ui,
                config,
                font_catalog,
                fonts_scanning,
                font_picker_state,
                density.compact_pickers_and_view_mode(),
                active_palette,
                i18n,
                actions,
            );
        }
        ToolbarItem::ThemePicker => {
            render_theme_picker(
                ui,
                themes,
                density.compact_pickers_and_view_mode(),
                active_palette,
                i18n,
                actions,
            );
        }
        ToolbarItem::ThemeModeToggle => {
            let (mode_icon, mode_tooltip) = match active_palette.mode {
                ThemeMode::Dark => (ToolbarIcon::Sun, i18n.t("toolbar.switch_to_light")),
                ThemeMode::Light => (ToolbarIcon::Moon, i18n.t("toolbar.switch_to_dark")),
            };
            if square_icon_button(
                ui,
                vec2(btn_h, btn_h),
                mode_icon,
                15.0,
                mode_tooltip,
                false,
                false,
                active_palette,
                ui_dir,
            )
            .clicked()
            {
                actions.push(ToolbarAction::ToggleThemeMode);
            }
        }
        ToolbarItem::LanguagePicker => {
            render_language_picker(
                ui,
                locales,
                density.compact_pickers_and_view_mode(),
                active_palette,
                i18n,
                actions,
            );
        }
        ToolbarItem::AboutButton => {
            if square_icon_button(
                ui,
                vec2(btn_h, btn_h),
                ToolbarIcon::Info,
                15.0,
                i18n.t("about.tooltip"),
                false,
                false,
                active_palette,
                ui_dir,
            )
            .clicked()
            {
                actions.push(ToolbarAction::ShowAbout);
            }
        }
    }
}

fn render_file_menu(
    ui: &mut Ui,
    config: &AppConfig,
    is_dirty: bool,
    file_assoc_registered: bool,
    update_state: &UpdateState,
    palette: &ThemePalette,
    i18n: &I18n,
    actions: &mut Vec<ToolbarAction>,
) {
    let ui_dir = i18n.direction();
    let is_rtl = ui_dir.is_rtl();
    let fg = if is_dirty {
        palette.ui.warning.to_color32()
    } else {
        palette.ui.text_primary.to_color32()
    };
    let icon = icon_atom(ToolbarIcon::File, 14.0, fg, is_rtl);
    let label = if is_dirty {
        i18n.t("toolbar.file_dirty")
    } else {
        i18n.t("toolbar.file")
    };
    let text = ui_widget_text(label, FontId::proportional(12.5), fg, ui_dir);
    let chevron = icon_atom(
        ToolbarIcon::ChevronDown,
        10.0,
        palette.ui.text_muted.to_color32(),
        is_rtl,
    );

    let btn = if is_rtl {
        Button::new((chevron, text, icon))
    } else {
        Button::new((icon, text, chevron))
    }
    .min_size(vec2(0.0, PRIMARY_BTN_H))
    .frame_when_inactive(false)
    .corner_radius(CornerRadius::same(6));

    let prev_pad = ui.spacing().button_padding;
    let prev_icon_gap = ui.spacing().icon_spacing;
    ui.spacing_mut().button_padding = vec2(MENU_PAD_X, 2.0);
    ui.spacing_mut().icon_spacing = MENU_ATOM_GAP;
    show_menu_button(
        ui,
        btn,
        PopupCloseBehavior::CloseOnClick,
        is_rtl,
        |ui| {
            ui.spacing_mut().button_padding = prev_pad;
            ui.spacing_mut().icon_spacing = prev_icon_gap;
            ui.set_min_width(220.0);

            if ui
                .add(
                    Button::new(ui_menu_text(ui, i18n.t("file_menu.new"), ui_dir))
                        .shortcut_text("Ctrl+N"),
                )
                .clicked()
            {
                actions.push(ToolbarAction::NewFile);
                ui.close();
            }
            ui.menu_button(ui_menu_text(ui, i18n.t("file_menu.new_as"), ui_dir), |ui| {
                ui.set_min_width(180.0);
                for (key, ft) in [
                    ("file_menu.new_markdown", FileType::Markdown),
                    ("file_menu.new_mermaid", FileType::Mermaid),
                    ("file_menu.new_json", FileType::Json),
                    ("file_menu.new_xml", FileType::Xml),
                    ("file_menu.new_csv", FileType::Csv),
                    ("file_menu.new_plain_text", FileType::PlainText),
                ] {
                    if ui
                        .button(ui_menu_text(ui, i18n.t(key), ui_dir))
                        .clicked()
                    {
                        actions.push(ToolbarAction::NewFileWithType(ft));
                        ui.close();
                    }
                }
                ui.menu_button(ui_menu_text(ui, i18n.t("file_type.code"), ui_dir), |ui| {
                    if let Some(lang) = code_lang_list(ui, None) {
                        actions.push(ToolbarAction::NewFileWithType(FileType::Code(lang)));
                        ui.close();
                    }
                });
            });
            if ui
                .add(
                    Button::new(ui_menu_text(ui, i18n.t("file_menu.open"), ui_dir))
                        .shortcut_text("Ctrl+O"),
                )
                .clicked()
            {
                actions.push(ToolbarAction::OpenFile);
                ui.close();
            }
            if ui
                .add(
                    Button::new(ui_menu_text(ui, i18n.t("file_menu.save"), ui_dir))
                        .shortcut_text("Ctrl+S"),
                )
                .clicked()
            {
                actions.push(ToolbarAction::Save);
                ui.close();
            }
            if ui
                .add(
                    Button::new(ui_menu_text(ui, i18n.t("file_menu.save_as"), ui_dir))
                        .shortcut_text("Ctrl+Shift+S"),
                )
                .clicked()
            {
                actions.push(ToolbarAction::SaveAs);
                ui.close();
            }
            if ui
                .add(
                    Button::new(ui_menu_text(ui, i18n.t("file_menu.export_pdf"), ui_dir))
                        .shortcut_text("Ctrl+Shift+E"),
                )
                .clicked()
            {
                actions.push(ToolbarAction::ExportPdf);
                ui.close();
            }

            ui.menu_button(ui_menu_text(ui, i18n.t("file_menu.compare"), ui_dir), |ui| {
                ui.set_min_width(220.0);
                if ui
                    .button(ui_menu_text(ui, i18n.t("file_menu.compare_with_file"), ui_dir))
                    .clicked()
                {
                    actions.push(ToolbarAction::CompareWithFile);
                    ui.close();
                }
                if ui
                    .button(ui_menu_text(
                        ui,
                        i18n.t("file_menu.compare_with_saved"),
                        ui_dir,
                    ))
                    .clicked()
                {
                    actions.push(ToolbarAction::CompareWithSaved);
                    ui.close();
                }
                if ui
                    .button(ui_menu_text(
                        ui,
                        i18n.t("file_menu.compare_with_clipboard"),
                        ui_dir,
                    ))
                    .clicked()
                {
                    actions.push(ToolbarAction::CompareWithClipboard);
                    ui.close();
                }
            });

            ui.separator();

            ui.menu_button(
                ui_menu_text(ui, i18n.t("file_menu.recent_files"), ui_dir),
                |ui| {
                    ui.set_min_width(260.0);
                    if config.recent_files.is_empty() {
                        ui.add_enabled(
                            false,
                            Label::new(ui_widget_text(
                                i18n.t("file_menu.no_recent_files"),
                                FontId::proportional(13.0),
                                palette.ui.text_muted.to_color32(),
                                ui_dir,
                            )),
                        );
                    } else {
                        for path in &config.recent_files {
                            let filename = path
                                .file_name()
                                .and_then(|n| n.to_str())
                                .map(str::to_owned)
                                .unwrap_or_else(|| path.display().to_string());
                            let full_path = path.display().to_string();

                            let name_fmt = TextFormat::simple(
                                FontId::proportional(13.0),
                                palette.ui.text_primary.to_color32(),
                            );
                            let path_fmt = TextFormat::simple(
                                FontId::proportional(10.5),
                                palette.ui.text_muted.to_color32(),
                            );
                            let mut job = LayoutJob::default();
                            if bidi::contains_rtl_char(&filename) {
                                bidi::push_visual_line_sections(
                                    &mut job,
                                    &[bidi::StyledSpan::new(filename, name_fmt.clone())],
                                    ui_dir,
                                );
                            } else {
                                job.append(&filename, 0.0, name_fmt);
                            }
                            job.append(&format!("\n{full_path}"), 0.0, path_fmt);

                            if ui.add(Button::new(job)).clicked() {
                                actions.push(ToolbarAction::OpenRecent(path.clone()));
                                ui.close();
                            }
                        }
                        ui.separator();
                        if ui
                            .button(ui_menu_text(ui, i18n.t("file_menu.clear_recent"), ui_dir))
                            .clicked()
                        {
                            actions.push(ToolbarAction::ClearRecent);
                            ui.close();
                        }
                    }
                },
            );

            #[cfg(windows)]
            {
                ui.separator();

                ui.menu_button(
                    ui_menu_text(ui, i18n.t("file_menu.file_associations"), ui_dir),
                    |ui| {
                        ui.set_min_width(250.0);
                        let status_text = if file_assoc_registered {
                            i18n.t("file_menu.assoc_status_registered")
                        } else {
                            i18n.t("file_menu.assoc_status_not_registered")
                        };
                        ui.label(ui_widget_text(
                            status_text,
                            FontId::proportional(11.5),
                            if file_assoc_registered {
                                palette.ui.success.to_color32()
                            } else {
                                palette.ui.text_muted.to_color32()
                            },
                            ui_dir,
                        ));
                        ui.separator();
                        let reg_resp = ui.button(ui_menu_text(
                            ui,
                            i18n.t("file_menu.assoc_register"),
                            ui_dir,
                        ));
                        if with_tooltip(
                            reg_resp,
                            i18n.t("file_menu.assoc_register_tooltip"),
                            ui_dir,
                        )
                        .clicked()
                        {
                            actions.push(ToolbarAction::RegisterFileAssociations);
                            ui.close();
                        }
                        let unreg_resp = ui.add_enabled(
                            file_assoc_registered,
                            Button::new(ui_menu_text(
                                ui,
                                i18n.t("file_menu.assoc_unregister"),
                                ui_dir,
                            )),
                        );
                        if with_tooltip(
                            unreg_resp,
                            i18n.t("file_menu.assoc_unregister_tooltip"),
                            ui_dir,
                        )
                        .clicked()
                        {
                            actions.push(ToolbarAction::UnregisterFileAssociations);
                            ui.close();
                        }
                    },
                );
            }
            #[cfg(not(windows))]
            let _ = file_assoc_registered;

            ui.separator();
            let (check_label, check_enabled) = match update_state {
                UpdateState::Checking { .. } => (i18n.t("update.checking_short"), false),
                UpdateState::Downloading { .. } | UpdateState::Installing { .. } => {
                    (i18n.t("update.updating_short"), false)
                }
                _ => (i18n.t("update.menu_check"), true),
            };
            if ui
                .add_enabled(
                    check_enabled,
                    Button::new(ui_menu_text(ui, check_label, ui_dir)),
                )
                .clicked()
            {
                actions.push(ToolbarAction::CheckForUpdates);
                ui.close();
            }
            let mut auto_check = config.auto_check_updates;
            if ui
                .checkbox(
                    &mut auto_check,
                    ui_menu_text(ui, i18n.t("update.menu_auto_check"), ui_dir),
                )
                .changed()
            {
                actions.push(ToolbarAction::ToggleAutoCheckUpdates);
            }
            let mut restore_session = config.restore_session;
            if ui
                .checkbox(
                    &mut restore_session,
                    ui_menu_text(ui, i18n.t("session.menu_restore"), ui_dir),
                )
                .changed()
            {
                actions.push(ToolbarAction::ToggleRestoreSession);
            }

            ui.separator();
            if ui
                .button(ui_menu_text(ui, i18n.t("about.menu_item"), ui_dir))
                .clicked()
            {
                actions.push(ToolbarAction::ShowAbout);
                ui.close();
            }
        },
    );
    ui.spacing_mut().button_padding = prev_pad;
    ui.spacing_mut().icon_spacing = prev_icon_gap;
}

fn render_direction_menu_items(
    ui: &mut Ui,
    current: DirHint,
    i18n: &I18n,
    actions: &mut Vec<ToolbarAction>,
) {
    let ui_dir = i18n.direction();
    ui.set_min_width(195.0);
    for (dir, key) in [
        (DirHint::Auto, "menu.direction_auto"),
        (DirHint::Ltr, "menu.direction_ltr"),
        (DirHint::Rtl, "menu.direction_rtl"),
    ] {
        let selected = current == dir;
        let raw = i18n.t(key);
        let label = if selected {
            format!("✓ {raw}")
        } else {
            format!("   {raw}")
        };
        if ui
            .selectable_label(selected, ui_menu_text(ui, &label, ui_dir))
            .clicked()
        {
            actions.push(ToolbarAction::SetContentDirection(dir));
            ui.close();
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn render_edit_menu(
    ui: &mut Ui,
    file_type: FileType,
    structured_mode: StructuredViewMode,
    caps: EditCapabilities,
    content_direction: DirHint,
    palette: &ThemePalette,
    i18n: &I18n,
    actions: &mut Vec<ToolbarAction>,
) {
    let ui_dir = i18n.direction();
    let is_rtl = ui_dir.is_rtl();
    let fg = palette.ui.text_primary.to_color32();
    let icon = icon_atom(ToolbarIcon::Edit, 14.0, fg, is_rtl);
    let text = ui_widget_text(i18n.t("toolbar.edit"), FontId::proportional(12.5), fg, ui_dir);
    let chevron = icon_atom(
        ToolbarIcon::ChevronDown,
        10.0,
        palette.ui.text_muted.to_color32(),
        is_rtl,
    );

    let btn = if is_rtl {
        Button::new((chevron, text, icon))
    } else {
        Button::new((icon, text, chevron))
    }
    .min_size(vec2(0.0, PRIMARY_BTN_H))
    .frame_when_inactive(false)
    .corner_radius(CornerRadius::same(6));

    let prev_pad = ui.spacing().button_padding;
    let prev_icon_gap = ui.spacing().icon_spacing;
    ui.spacing_mut().button_padding = vec2(MENU_PAD_X, 2.0);
    ui.spacing_mut().icon_spacing = MENU_ATOM_GAP;
    show_menu_button(
        ui,
        btn,
        PopupCloseBehavior::CloseOnClick,
        is_rtl,
        |ui| {
            ui.spacing_mut().button_padding = prev_pad;
            ui.spacing_mut().icon_spacing = prev_icon_gap;
            ui.set_min_width(220.0);

            if ui
                .add_enabled(
                    caps.can_undo,
                    Button::new(ui_menu_text(ui, i18n.t("edit_menu.undo"), ui_dir))
                        .shortcut_text("Ctrl+Z"),
                )
                .clicked()
            {
                actions.push(ToolbarAction::Edit(EditAction::Undo));
                ui.close();
            }
            if ui
                .add_enabled(
                    caps.can_redo,
                    Button::new(ui_menu_text(ui, i18n.t("edit_menu.redo"), ui_dir))
                        .shortcut_text("Ctrl+Y"),
                )
                .clicked()
            {
                actions.push(ToolbarAction::Edit(EditAction::Redo));
                ui.close();
            }

            ui.separator();

            if ui
                .add_enabled(
                    caps.can_cut,
                    Button::new(ui_menu_text(ui, i18n.t("edit_menu.cut"), ui_dir))
                        .shortcut_text("Ctrl+X"),
                )
                .clicked()
            {
                actions.push(ToolbarAction::Edit(EditAction::Cut));
                ui.close();
            }
            if ui
                .add_enabled(
                    caps.can_copy,
                    Button::new(ui_menu_text(ui, i18n.t("edit_menu.copy"), ui_dir))
                        .shortcut_text("Ctrl+C"),
                )
                .clicked()
            {
                actions.push(ToolbarAction::Edit(EditAction::Copy));
                ui.close();
            }
            if ui
                .add_enabled(
                    caps.can_paste,
                    Button::new(ui_menu_text(ui, i18n.t("edit_menu.paste"), ui_dir))
                        .shortcut_text("Ctrl+V"),
                )
                .clicked()
            {
                actions.push(ToolbarAction::Edit(EditAction::Paste));
                ui.close();
            }
            if ui
                .add_enabled(
                    caps.can_delete,
                    Button::new(ui_menu_text(ui, i18n.t("edit_menu.delete"), ui_dir))
                        .shortcut_text("Del"),
                )
                .clicked()
            {
                actions.push(ToolbarAction::Edit(EditAction::Delete));
                ui.close();
            }

            ui.separator();

            if ui
                .add_enabled(
                    caps.can_select_all,
                    Button::new(ui_menu_text(ui, i18n.t("edit_menu.select_all"), ui_dir))
                        .shortcut_text("Ctrl+A"),
                )
                .clicked()
            {
                actions.push(ToolbarAction::Edit(EditAction::SelectAll));
                ui.close();
            }

            ui.separator();

            for (key, shortcut, act) in [
                ("edit_menu.find", "Ctrl+F", EditAction::Find),
                ("edit_menu.replace", "Ctrl+H", EditAction::Replace),
            ] {
                if ui
                    .add(
                        Button::new(ui_menu_text(ui, i18n.t(key), ui_dir))
                            .shortcut_text(shortcut),
                    )
                    .clicked()
                {
                    actions.push(ToolbarAction::Edit(act));
                    ui.close();
                }
            }

            if let Some(act) = render_line_menu(ui, file_type, caps.auto_close, i18n) {
                actions.push(ToolbarAction::Edit(act));
            }

            if file_type.supports_preview() {
                ui.separator();
                let reveal_label = reveal_in_preview_label(file_type, structured_mode, i18n);
                if ui
                    .add_enabled(
                        caps.can_reveal_in_preview,
                        Button::new(ui_menu_text(ui, reveal_label, ui_dir))
                            .shortcut_text("Ctrl+Shift+R"),
                    )
                    .clicked()
                {
                    actions.push(ToolbarAction::Edit(EditAction::RevealInPreview));
                    ui.close();
                }
            }

            match file_type {
                FileType::Markdown => {
                    ui.separator();
                    ui.menu_button(ui_menu_text(ui, i18n.t("menu.direction"), ui_dir), |ui| {
                        render_direction_menu_items(ui, content_direction, i18n, actions);
                    });
                    ui.menu_button(ui_menu_text(ui, i18n.t("edit_menu.format"), ui_dir), |ui| {
                        ui.set_min_width(185.0);
                        for (key, shortcut, act) in [
                            ("edit_menu.bold", Some("Ctrl+B"), FormatAction::Bold),
                            ("edit_menu.italic", Some("Ctrl+I"), FormatAction::Italic),
                            ("edit_menu.strikethrough", None, FormatAction::Strikethrough),
                            ("edit_menu.inline_code", None, FormatAction::InlineCode),
                            ("edit_menu.heading_1", None, FormatAction::Heading(1)),
                            ("edit_menu.heading_2", None, FormatAction::Heading(2)),
                            ("edit_menu.heading_3", None, FormatAction::Heading(3)),
                            ("edit_menu.blockquote", None, FormatAction::Blockquote),
                            ("edit_menu.code_block", None, FormatAction::CodeBlock),
                        ] {
                            let label = ui_menu_text(ui, i18n.t(key), ui_dir);
                            let b = if let Some(sc) = shortcut {
                                Button::new(label).shortcut_text(sc)
                            } else {
                                Button::new(label)
                            };
                            if ui.add(b).clicked() {
                                actions.push(ToolbarAction::Format(act));
                                ui.close();
                            }
                        }
                    });
                    ui.menu_button(ui_menu_text(ui, i18n.t("edit_menu.insert"), ui_dir), |ui| {
                        ui.set_min_width(185.0);
                        for (key, shortcut, act) in [
                            ("edit_menu.link", Some("Ctrl+K"), FormatAction::Link),
                            ("edit_menu.image", None, FormatAction::Image),
                            ("edit_menu.bullet_list", None, FormatAction::BulletList),
                            ("edit_menu.numbered_list", None, FormatAction::NumberedList),
                            ("edit_menu.task_list", None, FormatAction::TaskList),
                            ("edit_menu.table", None, FormatAction::Table),
                            ("edit_menu.horizontal_rule", None, FormatAction::HorizontalRule),
                        ] {
                            let label = ui_menu_text(ui, i18n.t(key), ui_dir);
                            let b = if let Some(sc) = shortcut {
                                Button::new(label).shortcut_text(sc)
                            } else {
                                Button::new(label)
                            };
                            if ui.add(b).clicked() {
                                actions.push(ToolbarAction::Format(act));
                                ui.close();
                            }
                        }
                    });
                    if ui
                        .add_enabled(
                            caps.can_paste,
                            Button::new(ui_menu_text(
                                ui,
                                i18n.t("edit_menu.trigger_completions"),
                                ui_dir,
                            ))
                            .shortcut_text("Ctrl+Space"),
                        )
                        .clicked()
                    {
                        actions.push(ToolbarAction::Edit(EditAction::TriggerCompletions));
                        ui.close();
                    }
                }
                FileType::Json | FileType::Xml => {
                    ui.separator();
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
                        actions.push(ToolbarAction::DataTool(DataToolAction::PrettyPrint));
                        ui.close();
                    }
                    if ui
                        .button(ui_menu_text(ui, i18n.t("edit_menu.minify"), ui_dir))
                        .clicked()
                    {
                        actions.push(ToolbarAction::DataTool(DataToolAction::Minify));
                        ui.close();
                    }
                    if ui
                        .button(ui_menu_text(ui, i18n.t("edit_menu.validate"), ui_dir))
                        .clicked()
                    {
                        actions.push(ToolbarAction::DataTool(DataToolAction::Validate));
                        ui.close();
                    }
                }
                FileType::Csv => {
                    ui.separator();
                    if ui
                        .button(ui_menu_text(ui, i18n.t("edit_menu.validate_csv"), ui_dir))
                        .clicked()
                    {
                        actions.push(ToolbarAction::DataTool(DataToolAction::Validate));
                        ui.close();
                    }
                }
                FileType::Mermaid => {
                    ui.separator();
                    if ui
                        .button(ui_menu_text(ui, i18n.t("edit_menu.validate"), ui_dir))
                        .clicked()
                    {
                        actions.push(ToolbarAction::DataTool(DataToolAction::Validate));
                        ui.close();
                    }
                    if ui
                        .button(ui_menu_text(ui, i18n.t("mermaid.export_svg_menu"), ui_dir))
                        .clicked()
                    {
                        actions.push(ToolbarAction::ExportMermaidSvg);
                        ui.close();
                    }
                }
                FileType::Code(_) | FileType::PlainText => {}
            }
        },
    );
    ui.spacing_mut().button_padding = prev_pad;
    ui.spacing_mut().icon_spacing = prev_icon_gap;
}

#[allow(clippy::too_many_arguments)]
fn render_action_pill(
    ui: &mut Ui,
    icon: ToolbarIcon,
    icon_size: f32,
    label: &str,
    font_size: f32,
    height: f32,
    palette: &ThemePalette,
    ui_dir: TextDir,
) -> egui::Response {
    let is_rtl = ui_dir.is_rtl();
    let font = FontId::proportional(font_size);
    let text_color = palette.ui.text_primary.to_color32();
    let galley = ui_galley(ui, label, font, text_color, ui_dir);
    let pad_x = 8.0;
    let gap = 5.0;
    let total_w = (pad_x * 2.0 + icon_size + gap + galley.size().x).ceil();
    let eff_h = height.max(galley.size().y + 4.0);
    let (rect, response) = ui.allocate_exact_size(vec2(total_w, eff_h), Sense::click());

    if ui.is_rect_visible(rect) {
        let hovered = response.hovered();
        let pressed = response.is_pointer_button_down_on();
        let fill = if pressed {
            palette.ui.selection_bg.to_color32()
        } else if hovered {
            palette.ui.hover_bg.to_color32()
        } else {
            palette.ui.bg_elevated.to_color32()
        };
        let stroke_color = if pressed {
            palette.ui.accent.to_color32()
        } else if hovered {
            palette.ui.accent.to_color32().gamma_multiply(0.75)
        } else {
            palette.ui.border.to_color32().gamma_multiply(0.75)
        };
        ui.painter().rect(
            rect,
            CornerRadius::same(6),
            fill,
            Stroke::new(1.0, stroke_color),
            egui::StrokeKind::Inside,
        );

        let cy = rect.center().y;
        let icon_cx = bidi::inline_start_x(rect, pad_x + icon_size * 0.5, is_rtl);
        let icon_rect = egui::Rect::from_center_size(pos2(icon_cx, cy), Vec2::splat(icon_size));
        paint_toolbar_icon(ui.painter(), icon_rect, icon, text_color, is_rtl);

        let text_x = if is_rtl {
            rect.right() - pad_x - icon_size - gap - galley.size().x
        } else {
            rect.left() + pad_x + icon_size + gap
        };
        let text_y = cy - galley.size().y * 0.5;
        ui.painter()
            .galley(pos2(text_x, text_y), galley, text_color);
    }

    response
}

#[allow(clippy::too_many_arguments)]
fn square_icon_button(
    ui: &mut Ui,
    size: Vec2,
    icon: ToolbarIcon,
    icon_size: f32,
    tooltip: &str,
    active: bool,
    outlined: bool,
    palette: &ThemePalette,
    ui_dir: TextDir,
) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    if ui.is_rect_visible(rect) {
        let hovered = response.hovered();
        let pressed = response.is_pointer_button_down_on();
        let fill = if active || pressed {
            palette.ui.selection_bg.to_color32()
        } else if hovered {
            palette.ui.hover_bg.to_color32()
        } else if outlined {
            palette.ui.bg_elevated.to_color32()
        } else {
            Color32::TRANSPARENT
        };

        let stroke = if active {
            Stroke::new(1.0, palette.ui.accent.to_color32())
        } else if hovered || outlined {
            Stroke::new(1.0, palette.ui.border.to_color32())
        } else {
            Stroke::NONE
        };

        if fill != Color32::TRANSPARENT || stroke != Stroke::NONE {
            ui.painter().rect(
                rect,
                CornerRadius::same(6),
                fill,
                stroke,
                egui::StrokeKind::Inside,
            );
        }

        let icon_color = if active || hovered || outlined {
            palette.ui.text_primary.to_color32()
        } else {
            palette.ui.text_primary.to_color32().gamma_multiply(0.92)
        };
        let icon_rect = egui::Rect::from_center_size(rect.center(), Vec2::splat(icon_size));
        paint_toolbar_icon(ui.painter(), icon_rect, icon, icon_color, ui_dir.is_rtl());
    }
    with_tooltip(response, tooltip, ui_dir)
}

fn square_svg_button(
    ui: &mut Ui,
    size: Vec2,
    icon: UiIcon,
    icon_size: f32,
    tooltip: &str,
    palette: &ThemePalette,
    ui_dir: TextDir,
) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    if ui.is_rect_visible(rect) {
        let hovered = response.hovered();
        let pressed = response.is_pointer_button_down_on();
        let fill = if pressed {
            palette.ui.selection_bg.to_color32()
        } else if hovered {
            palette.ui.hover_bg.to_color32()
        } else {
            Color32::TRANSPARENT
        };
        let stroke = if hovered || pressed {
            Stroke::new(1.0, palette.ui.border.to_color32())
        } else {
            Stroke::NONE
        };
        if fill != Color32::TRANSPARENT || stroke != Stroke::NONE {
            ui.painter().rect(
                rect,
                CornerRadius::same(6),
                fill,
                stroke,
                egui::StrokeKind::Inside,
            );
        }
        let icon_color = if hovered || pressed {
            palette.ui.text_primary.to_color32()
        } else {
            palette.ui.text_primary.to_color32().gamma_multiply(0.92)
        };
        ui_icons::paint(ui, icon, rect.center(), icon_size, icon_color);
    }
    with_tooltip(response, tooltip, ui_dir)
}

struct SegmentSpec<'a> {
    icon: ToolbarIcon,
    label: &'a str,
    tooltip: &'a str,
    active: bool,
}

/// Render an atomic, unified segmented control inside a single recessed track.
///
/// Because the entire control allocates a single outer rectangle, it can never break across
/// wrapped toolbar rows, and inner segments share clean spacing without doubled borders.
fn render_segmented_track(
    ui: &mut Ui,
    id_salt: impl std::hash::Hash + std::fmt::Debug,
    segments: &[SegmentSpec<'_>],
    icon_only: bool,
    height: f32,
    palette: &ThemePalette,
    ui_dir: TextDir,
) -> Option<usize> {
    if segments.is_empty() {
        return None;
    }

    let is_rtl = ui_dir.is_rtl();
    let font = FontId::proportional(12.0);
    let mut seg_widths: Vec<f32> = Vec::with_capacity(segments.len());
    let mut total_w = SEG_TRACK_PAD * 2.0;

    for (idx, seg) in segments.iter().enumerate() {
        if idx > 0 {
            total_w += SEG_ITEM_GAP;
        }
        let w = if icon_only {
            SEG_COMPACT_W
        } else {
            let tw = ui_galley(ui, seg.label, font.clone(), Color32::WHITE, ui_dir)
                .size()
                .x
                .ceil();
            (SEG_PAD_X * 2.0 + 13.5 + SEG_ICON_GAP + tw).ceil()
        };
        seg_widths.push(w);
        total_w += w;
    }

    let (track_rect, _) = ui.allocate_exact_size(vec2(total_w, height), Sense::hover());

    if ui.is_rect_visible(track_rect) {
        let track_fill = lerp_color(
            palette.ui.bg_toolbar.to_color32(),
            palette.ui.bg_app.to_color32(),
            0.55,
        );
        ui.painter().rect(
            track_rect,
            CornerRadius::same(7),
            track_fill,
            Stroke::new(1.0, palette.ui.border.to_color32().gamma_multiply(0.75)),
            egui::StrokeKind::Inside,
        );
    }

    let base_id = ui.make_persistent_id(id_salt);
    let inner_top = track_rect.top() + SEG_TRACK_PAD;
    let inner_bottom = track_rect.bottom() - SEG_TRACK_PAD;
    let mut cursor_x = if is_rtl {
        track_rect.right() - SEG_TRACK_PAD
    } else {
        track_rect.left() + SEG_TRACK_PAD
    };
    let mut clicked = None;

    for (idx, seg) in segments.iter().enumerate() {
        let w = seg_widths[idx];
        let seg_rect = if is_rtl {
            Rect::from_min_max(pos2(cursor_x - w, inner_top), pos2(cursor_x, inner_bottom))
        } else {
            Rect::from_min_max(pos2(cursor_x, inner_top), pos2(cursor_x + w, inner_bottom))
        };
        let resp = ui.interact(seg_rect, base_id.with(idx), Sense::click());

        if ui.is_rect_visible(seg_rect) {
            let hovered = resp.hovered();
            let (fill, fg) = if seg.active {
                (
                    palette.ui.accent.to_color32(),
                    palette.ui.accent_text.to_color32(),
                )
            } else if hovered {
                (
                    palette.ui.hover_bg.to_color32(),
                    palette.ui.text_primary.to_color32(),
                )
            } else {
                (Color32::TRANSPARENT, palette.ui.text_muted.to_color32())
            };

            if fill != Color32::TRANSPARENT {
                ui.painter()
                    .rect_filled(seg_rect, CornerRadius::same(5), fill);
            }

            let cy = seg_rect.center().y;
            if icon_only {
                let icon_rect = Rect::from_center_size(seg_rect.center(), Vec2::splat(14.0));
                paint_toolbar_icon(ui.painter(), icon_rect, seg.icon, fg, is_rtl);
            } else {
                let icon_size = 13.5;
                let icon_cx = bidi::inline_start_x(seg_rect, SEG_PAD_X + icon_size * 0.5, is_rtl);
                let icon_rect = Rect::from_center_size(pos2(icon_cx, cy), Vec2::splat(icon_size));
                paint_toolbar_icon(ui.painter(), icon_rect, seg.icon, fg, is_rtl);

                let galley = ui_galley(ui, seg.label, font.clone(), fg, ui_dir);
                let text_x = if is_rtl {
                    seg_rect.right() - SEG_PAD_X - icon_size - SEG_ICON_GAP - galley.size().x
                } else {
                    seg_rect.left() + SEG_PAD_X + icon_size + SEG_ICON_GAP
                };
                let text_y = cy - galley.size().y * 0.5;
                ui.painter().galley(pos2(text_x, text_y), galley, fg);
            }
        }

        let resp = if icon_only {
            with_tooltip(resp, seg.tooltip, ui_dir)
        } else {
            resp
        };
        if resp.clicked() && !seg.active {
            clicked = Some(idx);
        }

        if is_rtl {
            cursor_x -= w + SEG_ITEM_GAP;
        } else {
            cursor_x += w + SEG_ITEM_GAP;
        }
    }

    clicked
}

fn render_view_mode_segmented(
    ui: &mut Ui,
    current: ViewMode,
    icon_only: bool,
    height: f32,
    palette: &ThemePalette,
    i18n: &I18n,
    actions: &mut Vec<ToolbarAction>,
) {
    let modes = [
        (i18n.t("view_mode.editor"), ToolbarIcon::ViewEditor, ViewMode::EditorOnly),
        (i18n.t("view_mode.split"), ToolbarIcon::ViewSplit, ViewMode::Split),
        (i18n.t("view_mode.preview"), ToolbarIcon::ViewPreview, ViewMode::PreviewOnly),
    ];
    let specs: Vec<SegmentSpec<'_>> = modes
        .iter()
        .map(|&(label, icon, mode)| SegmentSpec {
            icon,
            label,
            tooltip: label,
            active: current == mode,
        })
        .collect();

    if let Some(idx) = render_segmented_track(
        ui,
        "mymd_view_mode_seg",
        &specs,
        icon_only,
        height,
        palette,
        i18n.direction(),
    ) {
        actions.push(ToolbarAction::SetViewMode(modes[idx].2));
    }
}

fn render_structured_mode_segmented(
    ui: &mut Ui,
    file_type: FileType,
    current: StructuredViewMode,
    height: f32,
    palette: &ThemePalette,
    i18n: &I18n,
    actions: &mut Vec<ToolbarAction>,
) {
    let modes = file_type.structured_modes();
    if modes.is_empty() {
        return;
    }

    let specs: Vec<SegmentSpec<'_>> = modes
        .iter()
        .map(|&mode| {
            let icon = match mode {
                StructuredViewMode::Tree => ToolbarIcon::Tree,
                StructuredViewMode::Diagram => ToolbarIcon::Diagram,
                StructuredViewMode::Table => ToolbarIcon::Table,
            };
            let label = mode.localized_label(i18n);
            SegmentSpec {
                icon,
                label,
                tooltip: label,
                active: current == mode,
            }
        })
        .collect();

    if let Some(idx) = render_segmented_track(
        ui,
        ("mymd_structured_mode_seg", file_type),
        &specs,
        false,
        height,
        palette,
        i18n.direction(),
    ) {
        actions.push(ToolbarAction::SetStructuredViewMode(modes[idx]));
    }
}

fn render_csv_delimiter_picker(
    ui: &mut Ui,
    current: CsvDelimiter,
    detected: Option<u8>,
    height: f32,
    palette: &ThemePalette,
    i18n: &I18n,
    actions: &mut Vec<ToolbarAction>,
) {
    let ui_dir = i18n.direction();
    let is_rtl = ui_dir.is_rtl();
    let fg = palette.ui.text_primary.to_color32();
    let icon = icon_atom(ToolbarIcon::Delimiter, 13.5, fg, is_rtl);
    let short_val = current.localized_short_label(detected, i18n);
    let label_str = i18n.tf("toolbar.csv_delim_prefix", &[("value", &short_val)]);
    let label_text = ui_widget_text(&label_str, FontId::proportional(12.0), fg, ui_dir);
    let chevron = icon_atom(
        ToolbarIcon::ChevronDown,
        10.0,
        palette.ui.text_muted.to_color32(),
        is_rtl,
    );
    let btn = if is_rtl {
        Button::new((chevron, label_text, icon))
    } else {
        Button::new((icon, label_text, chevron))
    }
    .min_size(vec2(0.0, height))
    .fill(palette.ui.bg_elevated.to_color32())
    .stroke(Stroke::new(
        1.0,
        palette.ui.border.to_color32().gamma_multiply(0.75),
    ))
    .corner_radius(CornerRadius::same(6));

    let prev_pad = ui.spacing().button_padding;
    let prev_icon_gap = ui.spacing().icon_spacing;
    ui.spacing_mut().button_padding = vec2(MENU_PAD_X, 2.0);
    ui.spacing_mut().icon_spacing = MENU_ATOM_GAP;
    show_menu_button(
        ui,
        btn,
        PopupCloseBehavior::CloseOnClick,
        is_rtl,
        |ui| {
            ui.spacing_mut().button_padding = prev_pad;
            ui.spacing_mut().icon_spacing = prev_icon_gap;
            ui.set_min_width(170.0);

            for delim in [
                CsvDelimiter::Auto,
                CsvDelimiter::Comma,
                CsvDelimiter::Semicolon,
                CsvDelimiter::Tab,
                CsvDelimiter::Pipe,
            ] {
                if ui
                    .selectable_label(
                        current == delim,
                        ui_menu_text(ui, delim.localized_label(i18n), ui_dir),
                    )
                    .clicked()
                {
                    if current != delim {
                        actions.push(ToolbarAction::SetCsvDelimiter(delim));
                    }
                    ui.close();
                }
            }
        },
    );
    ui.spacing_mut().button_padding = prev_pad;
    ui.spacing_mut().icon_spacing = prev_icon_gap;
}

fn render_mermaid_template_picker(
    ui: &mut Ui,
    height: f32,
    active_palette: &ThemePalette,
    i18n: &I18n,
    actions: &mut Vec<ToolbarAction>,
) {
    let ui_dir = i18n.direction();
    let is_rtl = ui_dir.is_rtl();
    let fg = active_palette.ui.text_primary.to_color32();
    let icon = icon_atom(ToolbarIcon::Diagram, 13.5, fg, is_rtl);
    let label_text = ui_widget_text(
        i18n.t("toolbar.mermaid_templates"),
        FontId::proportional(12.0),
        fg,
        ui_dir,
    );
    let chevron = icon_atom(
        ToolbarIcon::ChevronDown,
        10.0,
        active_palette.ui.text_muted.to_color32(),
        is_rtl,
    );
    let btn = if is_rtl {
        Button::new((chevron, label_text, icon))
    } else {
        Button::new((icon, label_text, chevron))
    }
    .min_size(vec2(0.0, height))
    .fill(active_palette.ui.bg_elevated.to_color32())
    .stroke(Stroke::new(
        1.0,
        active_palette.ui.border.to_color32().gamma_multiply(0.75),
    ))
    .corner_radius(CornerRadius::same(6));

    let prev_pad = ui.spacing().button_padding;
    let prev_icon_gap = ui.spacing().icon_spacing;
    ui.spacing_mut().button_padding = vec2(MENU_PAD_X, 2.0);
    ui.spacing_mut().icon_spacing = MENU_ATOM_GAP;
    let (resp, _) = show_menu_button(
        ui,
        btn,
        PopupCloseBehavior::CloseOnClick,
        is_rtl,
        |ui| {
            ui.spacing_mut().button_padding = prev_pad;
            ui.spacing_mut().icon_spacing = prev_icon_gap;
            ui.set_min_width(235.0);

            if ui
                .button(ui_widget_text(
                    i18n.t("mermaid.starter_example"),
                    FontId::proportional(13.0),
                    active_palette.ui.accent.to_color32(),
                    ui_dir,
                ))
                .clicked()
            {
                actions.push(ToolbarAction::LoadMermaidStarter);
                ui.close();
            }
            ui.separator();

            ScrollArea::vertical()
                .id_salt("mymd_mermaid_templates_scroll")
                .max_height(380.0)
                .show(ui, |ui| {
                    for (cat_idx, &cat) in MermaidTemplateCategory::ALL.iter().enumerate() {
                        if cat_idx > 0 {
                            ui.separator();
                        }
                        theme_section_header(ui, i18n.t(cat.label_key()), active_palette, ui_dir);
                        for tmpl in MERMAID_TEMPLATES.iter().filter(|t| t.category == cat) {
                            if ui.button(tmpl.name).clicked() {
                                actions.push(ToolbarAction::LoadMermaidTemplate(tmpl.id));
                                ui.close();
                            }
                        }
                    }
                });
        },
    );
    with_tooltip(resp, i18n.t("toolbar.mermaid_templates_tooltip"), ui_dir);
    ui.spacing_mut().button_padding = prev_pad;
    ui.spacing_mut().icon_spacing = prev_icon_gap;
}

fn render_insert_mermaid_picker(
    ui: &mut Ui,
    compact: bool,
    height: f32,
    active_palette: &ThemePalette,
    i18n: &I18n,
    actions: &mut Vec<ToolbarAction>,
) {
    let ui_dir = i18n.direction();
    let is_rtl = ui_dir.is_rtl();
    let fg = active_palette.ui.text_primary.to_color32();
    let icon = ui_icons::atom(UiIcon::MermaidDiagram, 14.0, fg);
    let chevron = ui_icons::atom(
        UiIcon::ChevronDown,
        10.0,
        active_palette.ui.text_muted.to_color32(),
    );
    let btn = if compact {
        if is_rtl {
            Button::new((chevron, icon))
        } else {
            Button::new((icon, chevron))
        }
    } else {
        let label_text = ui_widget_text(
            i18n.t("toolbar.insert_mermaid"),
            FontId::proportional(12.0),
            fg,
            ui_dir,
        );
        if is_rtl {
            Button::new((chevron, label_text, icon))
        } else {
            Button::new((icon, label_text, chevron))
        }
    }
    .min_size(vec2(0.0, height))
    .frame_when_inactive(false)
    .corner_radius(CornerRadius::same(6));

    let prev_pad = ui.spacing().button_padding;
    let prev_icon_gap = ui.spacing().icon_spacing;
    ui.spacing_mut().button_padding =
        vec2(if compact { COMPACT_MENU_PAD_X } else { MENU_PAD_X }, 2.0);
    ui.spacing_mut().icon_spacing = if compact {
        COMPACT_MENU_ATOM_GAP
    } else {
        MENU_ATOM_GAP
    };
    let (resp, _) = show_menu_button(
        ui,
        btn,
        PopupCloseBehavior::CloseOnClick,
        is_rtl,
        |ui| {
            ui.spacing_mut().button_padding = prev_pad;
            ui.spacing_mut().icon_spacing = prev_icon_gap;
            ui.set_min_width(275.0);

            ScrollArea::vertical()
                .id_salt("mymd_insert_mermaid_templates_scroll")
                .max_height(380.0)
                .show(ui, |ui| {
                    for (cat_idx, &cat) in MermaidTemplateCategory::ALL.iter().enumerate() {
                        if cat_idx > 0 {
                            ui.separator();
                        }
                        theme_section_header(ui, i18n.t(cat.label_key()), active_palette, ui_dir);
                        for tmpl in MERMAID_TEMPLATES.iter().filter(|t| t.category == cat) {
                            if render_insert_mermaid_row(
                                ui,
                                tmpl.name,
                                tmpl.syntax_hint(),
                                active_palette,
                                ui_dir,
                            ) {
                                actions.push(ToolbarAction::InsertMermaidBlock(tmpl.id));
                                ui.close();
                            }
                        }
                    }
                });
        },
    );
    with_tooltip(resp, i18n.t("toolbar.insert_mermaid_tooltip"), ui_dir);
    ui.spacing_mut().button_padding = prev_pad;
    ui.spacing_mut().icon_spacing = prev_icon_gap;
}

fn render_insert_mermaid_row(
    ui: &mut Ui,
    name: &str,
    syntax_hint: &str,
    active_palette: &ThemePalette,
    ui_dir: TextDir,
) -> bool {
    let is_rtl = ui_dir.is_rtl();
    let desired = vec2(ui.available_width().max(255.0), 26.0);
    let (rect, response) = ui.allocate_exact_size(desired, Sense::click());

    if ui.is_rect_visible(rect) {
        if response.hovered() {
            ui.painter().rect_filled(
                rect,
                CornerRadius::same(4),
                active_palette.ui.hover_bg.to_color32(),
            );
        }
        let hint_color = active_palette.ui.text_muted.to_color32();
        let name_color = active_palette.ui.text_primary.to_color32();
        let hint_galley = ui.fonts_mut(|f| {
            f.layout_no_wrap(syntax_hint.to_owned(), FontId::monospace(10.8), hint_color)
        });
        let hint_w = hint_galley.size().x;
        let name_galley = ui_galley(ui, name, FontId::proportional(12.5), name_color, ui_dir);
        let cy = rect.center().y;

        if is_rtl {
            let name_left = (rect.left() + hint_w + 18.0).min(rect.right() - 80.0);
            let name_clip = Rect::from_min_max(
                pos2(name_left, rect.top()),
                pos2(rect.right() - 8.0, rect.bottom()),
            );
            ui.painter()
                .with_clip_rect(ui.clip_rect().intersect(name_clip))
                .galley(
                    pos2(
                        rect.right() - 8.0 - name_galley.size().x,
                        cy - name_galley.size().y * 0.5,
                    ),
                    name_galley,
                    name_color,
                );
            ui.painter().galley(
                pos2(rect.left() + 8.0, cy - hint_galley.size().y * 0.5),
                hint_galley,
                hint_color,
            );
        } else {
            let name_right = (rect.right() - hint_w - 18.0).max(rect.left() + 80.0);
            let name_clip = Rect::from_min_max(
                pos2(rect.left() + 8.0, rect.top()),
                pos2(name_right, rect.bottom()),
            );
            ui.painter()
                .with_clip_rect(ui.clip_rect().intersect(name_clip))
                .galley(
                    pos2(rect.left() + 8.0, cy - name_galley.size().y * 0.5),
                    name_galley,
                    name_color,
                );
            ui.painter().galley(
                pos2(rect.right() - 8.0 - hint_w, cy - hint_galley.size().y * 0.5),
                hint_galley,
                hint_color,
            );
        }
    }

    response.clicked()
}

fn render_mermaid_theme_picker(
    ui: &mut Ui,
    mermaid_style: &MermaidStyleConfig,
    height: f32,
    active_palette: &ThemePalette,
    i18n: &I18n,
    actions: &mut Vec<ToolbarAction>,
) {
    let ui_dir = i18n.direction();
    let is_rtl = ui_dir.is_rtl();
    let (sw_bg, sw_accent) = if mermaid_style.custom_enabled {
        (
            mermaid_style.primary_color,
            mermaid_style.primary_border_color,
        )
    } else {
        mermaid_style.theme.swatch_colors(active_palette)
    };
    let swatch = swatch_atom(sw_bg.to_color32(), sw_accent.to_color32());
    let base_name = i18n.t(mermaid_style.theme.label_key());
    let label_str = if mermaid_style.custom_enabled {
        format!("{base_name} *")
    } else {
        base_name.to_owned()
    };
    let label_text = ui_widget_text(
        &label_str,
        FontId::proportional(12.0),
        active_palette.ui.text_primary.to_color32(),
        ui_dir,
    );
    let chevron = icon_atom(
        ToolbarIcon::ChevronDown,
        10.0,
        active_palette.ui.text_muted.to_color32(),
        is_rtl,
    );
    let stroke_color = if mermaid_style.custom_enabled {
        active_palette.ui.accent.to_color32()
    } else {
        active_palette.ui.border.to_color32().gamma_multiply(0.75)
    };
    let btn = if is_rtl {
        Button::new((chevron, label_text, swatch))
    } else {
        Button::new((swatch, label_text, chevron))
    }
    .min_size(vec2(0.0, height))
    .fill(active_palette.ui.bg_elevated.to_color32())
    .stroke(Stroke::new(1.0, stroke_color))
    .corner_radius(CornerRadius::same(6));

    let prev_pad = ui.spacing().button_padding;
    let prev_icon_gap = ui.spacing().icon_spacing;
    ui.spacing_mut().button_padding = vec2(MENU_PAD_X, 2.0);
    ui.spacing_mut().icon_spacing = MENU_ATOM_GAP;
    let (resp, _) = show_menu_button(
        ui,
        btn,
        PopupCloseBehavior::CloseOnClick,
        is_rtl,
        |ui| {
            ui.spacing_mut().button_padding = prev_pad;
            ui.spacing_mut().icon_spacing = prev_icon_gap;
            ui.set_min_width(225.0);

            theme_section_header(
                ui,
                i18n.t("mermaid.theme_section"),
                active_palette,
                ui_dir,
            );
            if render_mermaid_theme_row(
                ui,
                MermaidThemePreset::Auto,
                mermaid_style.theme == MermaidThemePreset::Auto,
                active_palette,
                i18n,
            ) {
                actions.push(ToolbarAction::SelectMermaidTheme(MermaidThemePreset::Auto));
                ui.close();
            }
            ui.separator();
            for &preset in MermaidThemePreset::BUILTINS {
                if render_mermaid_theme_row(
                    ui,
                    preset,
                    mermaid_style.theme == preset,
                    active_palette,
                    i18n,
                ) {
                    actions.push(ToolbarAction::SelectMermaidTheme(preset));
                    ui.close();
                }
            }
            ui.separator();
            if ui
                .button(ui_menu_text(ui, i18n.t("mermaid.custom_style"), ui_dir))
                .clicked()
            {
                actions.push(ToolbarAction::OpenMermaidStyleModal);
                ui.close();
            }
            if ui
                .button(ui_menu_text(ui, i18n.t("mermaid.embed_init_menu"), ui_dir))
                .clicked()
            {
                actions.push(ToolbarAction::EmbedMermaidInitDirective);
                ui.close();
            }
        },
    );
    with_tooltip(resp, i18n.t("toolbar.mermaid_theme_tooltip"), ui_dir);
    ui.spacing_mut().button_padding = prev_pad;
    ui.spacing_mut().icon_spacing = prev_icon_gap;
}

fn render_mermaid_theme_row(
    ui: &mut Ui,
    preset: MermaidThemePreset,
    is_active: bool,
    active_palette: &ThemePalette,
    i18n: &I18n,
) -> bool {
    let ui_dir = i18n.direction();
    let is_rtl = ui_dir.is_rtl();
    let desired = vec2(ui.available_width().max(205.0), 27.0);
    let (rect, response) = ui.allocate_exact_size(desired, Sense::click());

    if ui.is_rect_visible(rect) {
        let bg = if is_active {
            active_palette.ui.selection_bg.to_color32()
        } else if response.hovered() {
            active_palette.ui.hover_bg.to_color32()
        } else {
            Color32::TRANSPARENT
        };
        if bg != Color32::TRANSPARENT {
            ui.painter().rect_filled(rect, CornerRadius::same(4), bg);
        }
        if is_active {
            ui.painter().rect_stroke(
                rect,
                CornerRadius::same(4),
                Stroke::new(1.0, active_palette.ui.accent.to_color32()),
                egui::StrokeKind::Inside,
            );
        }

        let cy = rect.center().y;
        let (sw_bg, sw_accent) = preset.swatch_colors(active_palette);
        let center = pos2(bidi::inline_start_x(rect, 14.0, is_rtl), cy);
        ui.painter()
            .circle_filled(center, 6.5, sw_bg.to_color32());
        ui.painter().circle_stroke(
            center,
            6.5,
            Stroke::new(1.0, active_palette.ui.border.to_color32()),
        );
        ui.painter()
            .circle_filled(center, 3.2, sw_accent.to_color32());

        let accent = active_palette.ui.accent.to_color32();
        let text_color = active_palette.ui.text_primary.to_color32();
        let active_galley = is_active.then(|| {
            ui_galley(
                ui,
                i18n.t("theme.active"),
                FontId::proportional(11.0),
                accent,
                ui_dir,
            )
        });
        let badge_reserve = active_galley.as_ref().map_or(10.0, |g| g.size().x + 16.0);
        let label_galley = ui_galley(
            ui,
            i18n.t(preset.label_key()),
            FontId::proportional(13.0),
            text_color,
            ui_dir,
        );

        if is_rtl {
            let clip = Rect::from_min_max(
                pos2((rect.left() + badge_reserve).min(rect.right() - 40.0), rect.top()),
                pos2(rect.right() - 28.0, rect.bottom()),
            );
            ui.painter()
                .with_clip_rect(ui.clip_rect().intersect(clip))
                .galley(
                    pos2(
                        rect.right() - 28.0 - label_galley.size().x,
                        cy - label_galley.size().y * 0.5,
                    ),
                    label_galley,
                    text_color,
                );
            if let Some(ag) = active_galley {
                ui.painter()
                    .galley(pos2(rect.left() + 8.0, cy - ag.size().y * 0.5), ag, accent);
            }
        } else {
            let clip = Rect::from_min_max(
                pos2(rect.left() + 28.0, rect.top()),
                pos2((rect.right() - badge_reserve).max(rect.left() + 40.0), rect.bottom()),
            );
            ui.painter()
                .with_clip_rect(ui.clip_rect().intersect(clip))
                .galley(
                    pos2(rect.left() + 28.0, cy - label_galley.size().y * 0.5),
                    label_galley,
                    text_color,
                );
            if let Some(ag) = active_galley {
                ui.painter().galley(
                    pos2(rect.right() - 8.0 - ag.size().x, cy - ag.size().y * 0.5),
                    ag,
                    accent,
                );
            }
        }
    }

    response.clicked()
}

#[allow(clippy::too_many_arguments)]
fn toggle_chip(
    ui: &mut Ui,
    icon: ToolbarIcon,
    label: &str,
    active: bool,
    tooltip: &str,
    icon_only: bool,
    height: f32,
    palette: &ThemePalette,
    ui_dir: TextDir,
) -> egui::Response {
    let is_rtl = ui_dir.is_rtl();
    let icon_size = if height <= DOC_BTN_H { 13.5 } else { 14.0 };
    let font = FontId::proportional(12.0);
    let pad_x = 8.0;
    let gap = 5.0;

    let total_w = if icon_only {
        height
    } else {
        let text_w = measure_text_width(ui, label, 12.0, ui_dir);
        (pad_x * 2.0 + icon_size + gap + text_w).ceil()
    };

    let (rect, response) = ui.allocate_exact_size(vec2(total_w, height), Sense::click());

    if ui.is_rect_visible(rect) {
        let hovered = response.hovered();
        let pressed = response.is_pointer_button_down_on();

        let (fill, stroke, icon_color, text_color) = if active {
            let stroke_col = if hovered || pressed {
                palette.ui.accent.to_color32()
            } else {
                palette.ui.accent.to_color32().gamma_multiply(0.8)
            };
            (
                palette.ui.selection_bg.to_color32(),
                Stroke::new(1.0, stroke_col),
                palette.ui.accent.to_color32(),
                palette.ui.text_primary.to_color32(),
            )
        } else if pressed {
            (
                palette.ui.selection_bg.to_color32(),
                Stroke::new(1.0, palette.ui.border.to_color32()),
                palette.ui.text_primary.to_color32(),
                palette.ui.text_primary.to_color32(),
            )
        } else if hovered {
            (
                palette.ui.hover_bg.to_color32(),
                Stroke::new(1.0, palette.ui.border.to_color32().gamma_multiply(0.6)),
                palette.ui.text_primary.to_color32(),
                palette.ui.text_primary.to_color32(),
            )
        } else {
            (
                Color32::TRANSPARENT,
                Stroke::NONE,
                palette.ui.text_muted.to_color32(),
                palette.ui.text_muted.to_color32(),
            )
        };

        if fill != Color32::TRANSPARENT || stroke != Stroke::NONE {
            ui.painter().rect(
                rect,
                CornerRadius::same(6),
                fill,
                stroke,
                egui::StrokeKind::Inside,
            );
        }

        if !icon_only {
            let galley = ui_galley(ui, label, font, text_color, ui_dir);
            let cy = rect.center().y;
            let icon_cx = bidi::inline_start_x(rect, pad_x + icon_size * 0.5, is_rtl);
            let icon_rect = Rect::from_center_size(pos2(icon_cx, cy), Vec2::splat(icon_size));
            paint_toolbar_icon(ui.painter(), icon_rect, icon, icon_color, is_rtl);

            let text_x = if is_rtl {
                rect.right() - pad_x - icon_size - gap - galley.size().x
            } else {
                rect.left() + pad_x + icon_size + gap
            };
            let text_y = cy - galley.size().y * 0.5;
            ui.painter()
                .galley(pos2(text_x, text_y), galley, text_color);
        } else {
            let icon_rect = Rect::from_center_size(rect.center(), Vec2::splat(15.0));
            paint_toolbar_icon(ui.painter(), icon_rect, icon, icon_color, is_rtl);
        }
    }

    with_tooltip(response, tooltip, ui_dir)
}

#[allow(clippy::too_many_arguments)]
fn render_font_picker(
    ui: &mut Ui,
    config: &AppConfig,
    font_catalog: &SystemFontCatalog,
    fonts_scanning: bool,
    picker_state: &mut FontPickerState,
    compact: bool,
    active_palette: &ThemePalette,
    i18n: &I18n,
    actions: &mut Vec<ToolbarAction>,
) {
    let ui_dir = i18n.direction();
    let is_rtl = ui_dir.is_rtl();
    let has_custom = config.editor_font.is_some() || config.preview_font.is_some();
    let icon = icon_atom(
        ToolbarIcon::Font,
        14.0,
        if has_custom {
            active_palette.ui.accent.to_color32()
        } else {
            active_palette.ui.text_primary.to_color32()
        },
        is_rtl,
    );
    let chevron = icon_atom(
        ToolbarIcon::ChevronDown,
        10.0,
        active_palette.ui.text_muted.to_color32(),
        is_rtl,
    );
    let mut btn = if compact {
        if is_rtl {
            Button::new((chevron, icon))
        } else {
            Button::new((icon, chevron))
        }
    } else {
        let label_text = ui_widget_text(
            i18n.t("toolbar.fonts"),
            FontId::proportional(12.0),
            active_palette.ui.text_primary.to_color32(),
            ui_dir,
        );
        if is_rtl {
            Button::new((chevron, label_text, icon))
        } else {
            Button::new((icon, label_text, chevron))
        }
    }
    .min_size(vec2(0.0, PRIMARY_BTN_H))
    .corner_radius(CornerRadius::same(6));

    if has_custom {
        btn = btn
            .fill(active_palette.ui.selection_bg.to_color32().gamma_multiply(0.65))
            .stroke(Stroke::new(
                1.0,
                active_palette.ui.accent.to_color32().gamma_multiply(0.8),
            ));
    } else {
        btn = btn.frame_when_inactive(false);
    }

    let editor_label = config
        .editor_font
        .as_deref()
        .unwrap_or_else(|| i18n.t("fonts.default_short"));
    let preview_label = config
        .preview_font
        .as_deref()
        .unwrap_or_else(|| i18n.t("fonts.default_short"));
    let tooltip = i18n.tf(
        "toolbar.fonts_tooltip",
        &[("editor", editor_label), ("preview", preview_label)],
    );

    let prev_pad = ui.spacing().button_padding;
    let prev_icon_gap = ui.spacing().icon_spacing;
    ui.spacing_mut().button_padding =
        vec2(if compact { COMPACT_MENU_PAD_X } else { MENU_PAD_X }, 2.0);
    ui.spacing_mut().icon_spacing = if compact {
        COMPACT_MENU_ATOM_GAP
    } else {
        MENU_ATOM_GAP
    };
    let (resp, _) = show_menu_button(
        ui,
        btn,
        PopupCloseBehavior::CloseOnClickOutside,
        is_rtl,
        |ui| {
            ui.spacing_mut().button_padding = prev_pad;
            ui.spacing_mut().icon_spacing = prev_icon_gap;
            ui.set_min_width(300.0);
            ui.set_max_width(320.0);

            // 1. Segmented area switcher: Editor (Monospace) vs Preview
            let tab_w = ((ui.available_width() - 6.0) * 0.5).max(120.0);
            bidi::horizontal_row(ui, is_rtl, |ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                for (tab, title_key, current_name) in [
                    (FontPickerTab::Editor, "fonts.section_editor", editor_label),
                    (
                        FontPickerTab::Preview,
                        "fonts.section_preview",
                        preview_label,
                    ),
                ] {
                    let selected = picker_state.active_tab == tab;
                    let (rect, resp) = ui.allocate_exact_size(vec2(tab_w, 38.0), Sense::click());
                    if ui.is_rect_visible(rect) {
                        let bg = if selected {
                            active_palette.ui.selection_bg.to_color32()
                        } else if resp.hovered() {
                            active_palette.ui.hover_bg.to_color32()
                        } else {
                            active_palette.ui.bg_elevated.to_color32()
                        };
                        let stroke_color = if selected {
                            active_palette.ui.accent.to_color32()
                        } else {
                            active_palette.ui.border.to_color32()
                        };
                        ui.painter().rect(
                            rect,
                            CornerRadius::same(6),
                            bg,
                            Stroke::new(1.0, stroke_color),
                            egui::StrokeKind::Inside,
                        );
                        let title_color = if selected {
                            active_palette.ui.accent.to_color32()
                        } else {
                            active_palette.ui.text_primary.to_color32()
                        };
                        let title_galley = ui_galley(
                            ui,
                            i18n.t(title_key),
                            FontId::proportional(12.0),
                            title_color,
                            ui_dir,
                        );
                        let sub_color = active_palette.ui.text_muted.to_color32();
                        let sub_galley = ui_galley(
                            ui,
                            current_name,
                            FontId::proportional(10.5),
                            sub_color,
                            ui_dir,
                        );
                        let sub_clip = rect.shrink2(vec2(8.0, 2.0));
                        let title_x = if is_rtl {
                            rect.right() - 8.0 - title_galley.size().x
                        } else {
                            rect.left() + 8.0
                        };
                        let sub_x = if is_rtl {
                            rect.right() - 8.0 - sub_galley.size().x
                        } else {
                            rect.left() + 8.0
                        };
                        ui.painter().galley(
                            pos2(title_x, rect.top() + 12.0 - title_galley.size().y * 0.5),
                            title_galley,
                            title_color,
                        );
                        ui.painter()
                            .with_clip_rect(ui.clip_rect().intersect(sub_clip))
                            .galley(
                                pos2(sub_x, rect.bottom() - 10.0 - sub_galley.size().y * 0.5),
                                sub_galley,
                                sub_color,
                            );
                    }
                    if resp.clicked() && !selected {
                        picker_state.active_tab = tab;
                    }
                }
            });

            ui.add_space(6.0);

            // 2. Hint + count row
            let entries = match picker_state.active_tab {
                FontPickerTab::Editor => font_catalog.editor_fonts(),
                FontPickerTab::Preview => font_catalog.preview_fonts(),
            };
            let hint_key = match picker_state.active_tab {
                FontPickerTab::Editor => "fonts.editor_hint",
                FontPickerTab::Preview => "fonts.preview_hint",
            };
            let count_str = entries.len().to_string();
            let count_label = i18n.tf("fonts.count", &[("count", &count_str)]);
            bidi::horizontal_row(ui, is_rtl, |ui| {
                ui.label(ui_widget_text(
                    i18n.t(hint_key),
                    FontId::proportional(11.0),
                    active_palette.ui.text_muted.to_color32(),
                    ui_dir,
                ));
                ui.with_layout(bidi::opposite_row_layout(is_rtl), |ui| {
                    ui.label(ui_widget_text(
                        &count_label,
                        FontId::proportional(10.5),
                        active_palette.ui.text_muted.to_color32(),
                        ui_dir,
                    ));
                });
            });

            ui.add_space(4.0);

            // 3. Search / filter input (TextEdit right + Close left in RTL)
            bidi::horizontal_row(ui, is_rtl, |ui| {
                let clear_reserve = if picker_state.filter.is_empty() { 0.0 } else { 28.0 };
                let input_w = (ui.available_width() - clear_reserve).max(160.0);
                let hint_widget = ui_widget_text(
                    i18n.t("fonts.filter_hint"),
                    FontId::proportional(12.5),
                    active_palette.ui.text_muted.to_color32(),
                    ui_dir,
                );
                ui.add(
                    egui::TextEdit::singleline(&mut picker_state.filter)
                        .hint_text(hint_widget)
                        .align(bidi::start_align2(is_rtl))
                        .desired_width(input_w),
                );
                if !picker_state.filter.is_empty()
                    && ui
                        .add(
                            Button::new(ui_icons::atom(
                                UiIcon::Close,
                                12.0,
                                active_palette.ui.text_primary.to_color32(),
                            ))
                            .min_size(vec2(22.0, 22.0))
                            .fill(active_palette.ui.bg_elevated.to_color32())
                            .stroke(Stroke::new(1.0, active_palette.ui.border.to_color32()))
                            .corner_radius(CornerRadius::same(4)),
                        )
                        .clicked()
                {
                    picker_state.filter.clear();
                }
            });

            ui.add_space(4.0);
            ui.separator();

            // 4. Scrollable font list
            let filter_lower = picker_state.filter.trim().to_ascii_lowercase();
            let active_name: Option<&str> = match picker_state.active_tab {
                FontPickerTab::Editor => config.editor_font.as_deref(),
                FontPickerTab::Preview => config.preview_font.as_deref(),
            };
            let default_label = match picker_state.active_tab {
                FontPickerTab::Editor => i18n.t("fonts.default_editor"),
                FontPickerTab::Preview => i18n.t("fonts.default_preview"),
            };

            ScrollArea::vertical()
                .id_salt(("mymd_font_picker_scroll", picker_state.active_tab as u8))
                .max_height(260.0)
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    if fonts_scanning && entries.is_empty() {
                        ui.add_space(8.0);
                        ui.with_layout(egui::Layout::top_down(bidi::start_align(is_rtl)), |ui| {
                            let mut fmt = TextFormat::simple(
                                FontId::proportional(12.0),
                                active_palette.ui.text_muted.to_color32(),
                            );
                            fmt.italics = true;
                            ui.label(ui_widget_text_fmt(i18n.t("fonts.scanning"), fmt, ui_dir));
                        });
                        ui.add_space(8.0);
                        return;
                    }

                    let mut any_shown = false;

                    let show_default = filter_lower.is_empty()
                        || default_label.to_ascii_lowercase().contains(&filter_lower)
                        || "default".contains(&filter_lower);
                    if show_default {
                        any_shown = true;
                        let is_active = active_name.is_none();
                        if render_font_row(
                            ui,
                            default_label,
                            None,
                            is_active,
                            active_palette,
                            i18n,
                        ) {
                            match picker_state.active_tab {
                                FontPickerTab::Editor => {
                                    actions.push(ToolbarAction::SelectEditorFont(None));
                                }
                                FontPickerTab::Preview => {
                                    actions.push(ToolbarAction::SelectPreviewFont(None));
                                }
                            }
                        }
                    }

                    for entry in entries {
                        if !filter_lower.is_empty()
                            && !entry.family.to_ascii_lowercase().contains(&filter_lower)
                        {
                            continue;
                        }
                        any_shown = true;
                        let is_active = active_name
                            .is_some_and(|sel| sel.eq_ignore_ascii_case(&entry.family));
                        let badge = if picker_state.active_tab == FontPickerTab::Preview
                            && entry.is_monospace
                        {
                            Some(i18n.t("fonts.mono_badge"))
                        } else {
                            None
                        };
                        if render_font_row(
                            ui,
                            &entry.family,
                            badge,
                            is_active,
                            active_palette,
                            i18n,
                        ) {
                            match picker_state.active_tab {
                                FontPickerTab::Editor => {
                                    actions.push(ToolbarAction::SelectEditorFont(Some(
                                        entry.family.clone(),
                                    )));
                                }
                                FontPickerTab::Preview => {
                                    actions.push(ToolbarAction::SelectPreviewFont(Some(
                                        entry.family.clone(),
                                    )));
                                }
                            }
                        }
                    }

                    if !any_shown {
                        ui.add_space(8.0);
                        ui.with_layout(egui::Layout::top_down(bidi::start_align(is_rtl)), |ui| {
                            let mut fmt = TextFormat::simple(
                                FontId::proportional(12.0),
                                active_palette.ui.text_muted.to_color32(),
                            );
                            fmt.italics = true;
                            ui.label(ui_widget_text_fmt(i18n.t("fonts.no_matches"), fmt, ui_dir));
                        });
                        ui.add_space(8.0);
                    }
                });

            ui.separator();

            // 5. Footer actions: Refresh (start/right in RTL) & Reset (end/left in RTL)
            bidi::horizontal_row(ui, is_rtl, |ui| {
                let refresh_btn = Button::new(ui_widget_text(
                    i18n.t("fonts.refresh"),
                    FontId::proportional(11.5),
                    active_palette.ui.text_primary.to_color32(),
                    ui_dir,
                ))
                .fill(active_palette.ui.bg_elevated.to_color32())
                .stroke(Stroke::new(1.0, active_palette.ui.border.to_color32()))
                .corner_radius(CornerRadius::same(4));
                if ui.add_enabled(!fonts_scanning, refresh_btn).clicked() {
                    actions.push(ToolbarAction::RefreshSystemFonts);
                }

                ui.with_layout(bidi::opposite_row_layout(is_rtl), |ui| {
                    let reset_btn = Button::new(ui_widget_text(
                        i18n.t("fonts.reset_defaults"),
                        FontId::proportional(11.5),
                        active_palette.ui.text_primary.to_color32(),
                        ui_dir,
                    ))
                    .fill(active_palette.ui.bg_elevated.to_color32())
                    .stroke(Stroke::new(1.0, active_palette.ui.border.to_color32()))
                    .corner_radius(CornerRadius::same(4));
                    if ui.add_enabled(has_custom, reset_btn).clicked() {
                        actions.push(ToolbarAction::ResetFonts);
                    }
                });
            });
        },
    );
    with_tooltip(resp, &tooltip, ui_dir);
    ui.spacing_mut().button_padding = prev_pad;
    ui.spacing_mut().icon_spacing = prev_icon_gap;
}

fn render_font_row(
    ui: &mut Ui,
    name: &str,
    badge: Option<&str>,
    is_active: bool,
    active_palette: &ThemePalette,
    i18n: &I18n,
) -> bool {
    let ui_dir = i18n.direction();
    let is_rtl = ui_dir.is_rtl();
    let desired = vec2(ui.available_width().max(260.0), 26.0);
    let (rect, response) = ui.allocate_exact_size(desired, Sense::click());

    if ui.is_rect_visible(rect) {
        let bg = if is_active {
            active_palette.ui.selection_bg.to_color32()
        } else if response.hovered() {
            active_palette.ui.hover_bg.to_color32()
        } else {
            Color32::TRANSPARENT
        };

        if bg != Color32::TRANSPARENT {
            ui.painter().rect_filled(rect, CornerRadius::same(4), bg);
        }
        if is_active {
            ui.painter().rect_stroke(
                rect,
                CornerRadius::same(4),
                Stroke::new(1.0, active_palette.ui.accent.to_color32()),
                egui::StrokeKind::Inside,
            );
        }

        let cy = rect.center().y;
        let name_color = active_palette.ui.text_primary.to_color32();
        let (badge_galley, badge_color) = if is_active {
            let c = active_palette.ui.accent.to_color32();
            (
                Some(ui_galley(
                    ui,
                    i18n.t("fonts.active"),
                    FontId::proportional(11.0),
                    c,
                    ui_dir,
                )),
                c,
            )
        } else if let Some(tag) = badge {
            let c = active_palette.ui.text_muted.to_color32();
            (
                Some(ui_galley(ui, tag, FontId::proportional(10.5), c, ui_dir)),
                c,
            )
        } else {
            (None, Color32::TRANSPARENT)
        };

        let badge_reserve = badge_galley
            .as_ref()
            .map_or(10.0, |g| g.size().x + 18.0);
        // Font family names without RTL chars stay LTR-shaped so Latin parens like "Default (Consolas)"
        // in RTL only reorder when the label itself is localized RTL text.
        let name_dir = if bidi::contains_rtl_char(name) || bidi::contains_bidi_control(name) {
            ui_dir
        } else {
            TextDir::Ltr
        };
        let name_galley = ui_galley(ui, name, FontId::proportional(12.5), name_color, name_dir);

        if is_rtl {
            let name_clip = Rect::from_min_max(
                pos2((rect.left() + badge_reserve).min(rect.right() - 40.0), rect.top()),
                pos2(rect.right() - 8.0, rect.bottom()),
            );
            ui.painter()
                .with_clip_rect(ui.clip_rect().intersect(name_clip))
                .galley(
                    pos2(
                        rect.right() - 8.0 - name_galley.size().x,
                        cy - name_galley.size().y * 0.5,
                    ),
                    name_galley,
                    name_color,
                );
            if let Some(bg_galley) = badge_galley {
                ui.painter().galley(
                    pos2(rect.left() + 8.0, cy - bg_galley.size().y * 0.5),
                    bg_galley,
                    badge_color,
                );
            }
        } else {
            let name_clip = Rect::from_min_max(
                pos2(rect.left() + 8.0, rect.top()),
                pos2((rect.right() - badge_reserve).max(rect.left() + 40.0), rect.bottom()),
            );
            ui.painter()
                .with_clip_rect(ui.clip_rect().intersect(name_clip))
                .galley(
                    pos2(rect.left() + 8.0, cy - name_galley.size().y * 0.5),
                    name_galley,
                    name_color,
                );
            if let Some(bg_galley) = badge_galley {
                ui.painter().galley(
                    pos2(
                        rect.right() - 8.0 - bg_galley.size().x,
                        cy - bg_galley.size().y * 0.5,
                    ),
                    bg_galley,
                    badge_color,
                );
            }
        }
    }

    response.clicked()
}

fn render_theme_picker(
    ui: &mut Ui,
    themes: &ThemeRegistry,
    compact: bool,
    active_palette: &ThemePalette,
    i18n: &I18n,
    actions: &mut Vec<ToolbarAction>,
) {
    let ui_dir = i18n.direction();
    let is_rtl = ui_dir.is_rtl();
    let swatch = swatch_atom(
        active_palette.ui.bg_app.to_color32(),
        active_palette.ui.accent.to_color32(),
    );
    let chevron = icon_atom(
        ToolbarIcon::ChevronDown,
        10.0,
        active_palette.ui.text_muted.to_color32(),
        is_rtl,
    );
    let btn = if compact {
        if is_rtl {
            Button::new((chevron, swatch))
        } else {
            Button::new((swatch, chevron))
        }
    } else {
        let label_text = ui_widget_text(
            &active_palette.name,
            FontId::proportional(12.5),
            active_palette.ui.text_primary.to_color32(),
            if bidi::contains_rtl_char(&active_palette.name) {
                ui_dir
            } else {
                TextDir::Ltr
            },
        );
        if is_rtl {
            Button::new((chevron, label_text, swatch))
        } else {
            Button::new((swatch, label_text, chevron))
        }
    }
    .min_size(vec2(0.0, PRIMARY_BTN_H))
    .frame_when_inactive(false)
    .corner_radius(CornerRadius::same(6));

    let prev_pad = ui.spacing().button_padding;
    let prev_icon_gap = ui.spacing().icon_spacing;
    ui.spacing_mut().button_padding =
        vec2(if compact { COMPACT_MENU_PAD_X } else { MENU_PAD_X }, 2.0);
    ui.spacing_mut().icon_spacing = if compact {
        COMPACT_MENU_ATOM_GAP
    } else {
        MENU_ATOM_GAP
    };
    let (resp, _) = show_menu_button(
        ui,
        btn,
        PopupCloseBehavior::CloseOnClick,
        is_rtl,
        |ui| {
            ui.spacing_mut().button_padding = prev_pad;
            ui.spacing_mut().icon_spacing = prev_icon_gap;
            ui.set_min_width(240.0);

            let dark_themes: Vec<&ThemePalette> = themes
                .all()
                .iter()
                .filter(|t| t.mode == ThemeMode::Dark)
                .collect();
            let light_themes: Vec<&ThemePalette> = themes
                .all()
                .iter()
                .filter(|t| t.mode == ThemeMode::Light)
                .collect();

            if !dark_themes.is_empty() {
                theme_section_header(ui, i18n.t("theme.dark_themes"), active_palette, ui_dir);
                for theme in dark_themes {
                    if render_theme_row(
                        ui,
                        theme,
                        theme.id == active_palette.id,
                        active_palette,
                        i18n,
                    ) {
                        actions.push(ToolbarAction::SelectTheme(theme.id.clone()));
                        ui.close();
                    }
                }
            }

            if !light_themes.is_empty() {
                ui.separator();
                theme_section_header(ui, i18n.t("theme.light_themes"), active_palette, ui_dir);
                for theme in light_themes {
                    if render_theme_row(
                        ui,
                        theme,
                        theme.id == active_palette.id,
                        active_palette,
                        i18n,
                    ) {
                        actions.push(ToolbarAction::SelectTheme(theme.id.clone()));
                        ui.close();
                    }
                }
            }

            ui.separator();
            if ui
                .button(ui_menu_text(ui, i18n.t("theme.import_json"), ui_dir))
                .clicked()
            {
                actions.push(ToolbarAction::ImportTheme);
                ui.close();
            }
            if ui
                .button(ui_menu_text(ui, i18n.t("theme.export_json"), ui_dir))
                .clicked()
            {
                actions.push(ToolbarAction::ExportTheme);
                ui.close();
            }
        },
    );
    if compact {
        with_tooltip(resp, &active_palette.name, ui_dir);
    }
    ui.spacing_mut().button_padding = prev_pad;
    ui.spacing_mut().icon_spacing = prev_icon_gap;
}

fn render_language_picker(
    ui: &mut Ui,
    locales: &LocaleRegistry,
    compact: bool,
    active_palette: &ThemePalette,
    i18n: &I18n,
    actions: &mut Vec<ToolbarAction>,
) {
    let ui_dir = i18n.direction();
    let is_rtl = ui_dir.is_rtl();
    let short_code = i18n.locale_id().to_ascii_uppercase();
    let label_text = RichText::new(short_code)
        .size(11.5)
        .strong()
        .color(active_palette.ui.text_primary.to_color32());
    let chevron = icon_atom(
        ToolbarIcon::ChevronDown,
        10.0,
        active_palette.ui.text_muted.to_color32(),
        is_rtl,
    );
    let btn = if compact {
        if is_rtl {
            Button::new((chevron, label_text))
        } else {
            Button::new((label_text, chevron))
        }
    } else {
        let icon = icon_atom(
            ToolbarIcon::Globe,
            14.0,
            active_palette.ui.text_primary.to_color32(),
            is_rtl,
        );
        if is_rtl {
            Button::new((chevron, label_text, icon))
        } else {
            Button::new((icon, label_text, chevron))
        }
    }
    .min_size(vec2(0.0, PRIMARY_BTN_H))
    .frame_when_inactive(false)
    .corner_radius(CornerRadius::same(6));

    let prev_pad = ui.spacing().button_padding;
    let prev_icon_gap = ui.spacing().icon_spacing;
    ui.spacing_mut().button_padding =
        vec2(if compact { COMPACT_MENU_PAD_X } else { MENU_PAD_X }, 2.0);
    ui.spacing_mut().icon_spacing = if compact {
        COMPACT_MENU_ATOM_GAP
    } else {
        MENU_ATOM_GAP
    };
    let (resp, _) = show_menu_button(
        ui,
        btn,
        PopupCloseBehavior::CloseOnClick,
        is_rtl,
        |ui| {
            ui.spacing_mut().button_padding = prev_pad;
            ui.spacing_mut().icon_spacing = prev_icon_gap;
            let active_badge_w = measure_text_width(ui, i18n.t("language.active"), 11.0, ui_dir);
            let mut min_w = 240.0_f32;
            for pack in locales.all() {
                let display = format_locale_row_display(pack);
                let row_dir = locale_row_text_dir(pack, ui_dir);
                let disp_w = measure_text_width(ui, &display, 13.0, row_dir);
                let id_w = measure_text_width(ui, &pack.id, 11.0, TextDir::Ltr);
                min_w = min_w.max(10.0 + disp_w + 18.0 + active_badge_w.max(id_w) + 10.0);
            }
            ui.set_min_width(min_w.ceil());

            theme_section_header(
                ui,
                i18n.t("language.section_header"),
                active_palette,
                ui_dir,
            );
            for pack in locales.all() {
                let is_active = pack.id.eq_ignore_ascii_case(i18n.locale_id());
                if render_locale_row(ui, pack, is_active, active_palette, i18n) {
                    if !is_active {
                        actions.push(ToolbarAction::SelectLocale(pack.id.clone()));
                    }
                    ui.close();
                }
            }

            ui.separator();
            if ui
                .button(ui_menu_text(ui, i18n.t("language.import_toml"), ui_dir))
                .clicked()
            {
                actions.push(ToolbarAction::ImportLocale);
                ui.close();
            }
            if ui
                .button(ui_menu_text(ui, i18n.t("language.export_toml"), ui_dir))
                .clicked()
            {
                actions.push(ToolbarAction::ExportLocale);
                ui.close();
            }
            if ui
                .button(ui_menu_text(ui, i18n.t("language.reload"), ui_dir))
                .clicked()
            {
                actions.push(ToolbarAction::ReloadLocales);
                ui.close();
            }
        },
    );
    with_tooltip(resp, i18n.t("toolbar.language_tooltip"), ui_dir);
    ui.spacing_mut().button_padding = prev_pad;
    ui.spacing_mut().icon_spacing = prev_icon_gap;
}

fn format_locale_row_display(pack: &LocalePack) -> String {
    if pack.native_name.eq_ignore_ascii_case(&pack.name) {
        pack.native_name.clone()
    } else if pack.direction.is_rtl() {
        format!("{} ({})", pack.native_name, bidi::ltr_isolate(&pack.name))
    } else {
        format!("{} ({})", pack.native_name, pack.name)
    }
}

fn locale_row_text_dir(pack: &LocalePack, ui_dir: TextDir) -> TextDir {
    if pack.direction.is_rtl() {
        ui_dir
    } else {
        TextDir::Ltr
    }
}

fn render_locale_row(
    ui: &mut Ui,
    pack: &LocalePack,
    is_active: bool,
    active_palette: &ThemePalette,
    i18n: &I18n,
) -> bool {
    let ui_dir = i18n.direction();
    let is_rtl = ui_dir.is_rtl();
    let desired = vec2(ui.available_width().max(220.0), 28.0);
    let (rect, response) = ui.allocate_exact_size(desired, Sense::click());

    if ui.is_rect_visible(rect) {
        let bg = if is_active {
            active_palette.ui.selection_bg.to_color32()
        } else if response.hovered() {
            active_palette.ui.hover_bg.to_color32()
        } else {
            Color32::TRANSPARENT
        };

        if bg != Color32::TRANSPARENT {
            ui.painter().rect_filled(rect, CornerRadius::same(4), bg);
        }
        if is_active {
            ui.painter().rect_stroke(
                rect,
                CornerRadius::same(4),
                Stroke::new(1.0, active_palette.ui.accent.to_color32()),
                egui::StrokeKind::Inside,
            );
        }

        let cy = rect.center().y;
        let display = format_locale_row_display(pack);
        let row_dir = locale_row_text_dir(pack, ui_dir);
        let text_color = active_palette.ui.text_primary.to_color32();
        // Always route through layout_ui_text when RTL chars are present (e.g. العربية / עברית)
        // even when the active UI locale is English!
        let disp_job = bidi::layout_ui_text(
            &display,
            TextFormat::simple(FontId::proportional(13.0), text_color),
            row_dir,
        );
        let disp_galley = ui.fonts_mut(|f| f.layout_job(disp_job));

        let (badge_text, badge_color, badge_dir) = if is_active {
            (
                i18n.t("language.active"),
                active_palette.ui.accent.to_color32(),
                ui_dir,
            )
        } else {
            (
                pack.id.as_str(),
                active_palette.ui.text_muted.to_color32(),
                TextDir::Ltr,
            )
        };
        let badge_galley = ui_galley(
            ui,
            badge_text,
            FontId::proportional(11.0),
            badge_color,
            badge_dir,
        );
        let badge_reserve = badge_galley.size().x + 18.0;

        if is_rtl {
            let clip = Rect::from_min_max(
                pos2((rect.left() + badge_reserve).min(rect.right() - 40.0), rect.top()),
                pos2(rect.right() - 10.0, rect.bottom()),
            );
            ui.painter()
                .with_clip_rect(ui.clip_rect().intersect(clip))
                .galley(
                    pos2(
                        rect.right() - 10.0 - disp_galley.size().x,
                        cy - disp_galley.size().y * 0.5,
                    ),
                    disp_galley,
                    text_color,
                );
            ui.painter().galley(
                pos2(rect.left() + 8.0, cy - badge_galley.size().y * 0.5),
                badge_galley,
                badge_color,
            );
        } else {
            let clip = Rect::from_min_max(
                pos2(rect.left() + 10.0, rect.top()),
                pos2((rect.right() - badge_reserve).max(rect.left() + 40.0), rect.bottom()),
            );
            ui.painter()
                .with_clip_rect(ui.clip_rect().intersect(clip))
                .galley(
                    pos2(rect.left() + 10.0, cy - disp_galley.size().y * 0.5),
                    disp_galley,
                    text_color,
                );
            ui.painter().galley(
                pos2(
                    rect.right() - 8.0 - badge_galley.size().x,
                    cy - badge_galley.size().y * 0.5,
                ),
                badge_galley,
                badge_color,
            );
        }
    }

    response.clicked()
}

fn theme_section_header(
    ui: &mut Ui,
    title: &str,
    active_palette: &ThemePalette,
    ui_dir: TextDir,
) {
    ui.add_space(2.0);
    ui.with_layout(egui::Layout::top_down(bidi::start_align(ui_dir.is_rtl())), |ui| {
        ui.label(ui_widget_text(
            title,
            FontId::proportional(11.0),
            active_palette.ui.text_muted.to_color32(),
            ui_dir,
        ));
    });
}

fn render_theme_row(
    ui: &mut Ui,
    theme: &ThemePalette,
    is_active: bool,
    active_palette: &ThemePalette,
    i18n: &I18n,
) -> bool {
    let ui_dir = i18n.direction();
    let is_rtl = ui_dir.is_rtl();
    let desired = vec2(ui.available_width().max(210.0), 28.0);
    let (rect, response) = ui.allocate_exact_size(desired, Sense::click());

    if ui.is_rect_visible(rect) {
        let bg = if is_active {
            active_palette.ui.selection_bg.to_color32()
        } else if response.hovered() {
            active_palette.ui.hover_bg.to_color32()
        } else {
            Color32::TRANSPARENT
        };

        if bg != Color32::TRANSPARENT {
            ui.painter().rect_filled(rect, CornerRadius::same(4), bg);
        }
        if is_active {
            ui.painter().rect_stroke(
                rect,
                CornerRadius::same(4),
                Stroke::new(1.0, active_palette.ui.accent.to_color32()),
                egui::StrokeKind::Inside,
            );
        }

        let cy = rect.center().y;
        // Paint swatch circle (bg_app outer circle + accent inner dot)
        let center = pos2(bidi::inline_start_x(rect, 14.0, is_rtl), cy);
        ui.painter()
            .circle_filled(center, 6.5, theme.ui.bg_app.to_color32());
        ui.painter().circle_stroke(
            center,
            6.5,
            Stroke::new(1.0, active_palette.ui.border.to_color32()),
        );
        ui.painter()
            .circle_filled(center, 3.2, theme.ui.accent.to_color32());

        let text_color = active_palette.ui.text_primary.to_color32();
        let accent = active_palette.ui.accent.to_color32();
        let active_galley = is_active.then(|| {
            ui_galley(
                ui,
                i18n.t("theme.active"),
                FontId::proportional(11.0),
                accent,
                ui_dir,
            )
        });
        let badge_reserve = active_galley.as_ref().map_or(10.0, |g| g.size().x + 16.0);
        let name_dir = if bidi::contains_rtl_char(&theme.name) {
            ui_dir
        } else {
            TextDir::Ltr
        };
        let name_galley = ui_galley(
            ui,
            &theme.name,
            FontId::proportional(13.0),
            text_color,
            name_dir,
        );

        if is_rtl {
            let clip = Rect::from_min_max(
                pos2((rect.left() + badge_reserve).min(rect.right() - 40.0), rect.top()),
                pos2(rect.right() - 28.0, rect.bottom()),
            );
            ui.painter()
                .with_clip_rect(ui.clip_rect().intersect(clip))
                .galley(
                    pos2(
                        rect.right() - 28.0 - name_galley.size().x,
                        cy - name_galley.size().y * 0.5,
                    ),
                    name_galley,
                    text_color,
                );
            if let Some(ag) = active_galley {
                ui.painter()
                    .galley(pos2(rect.left() + 8.0, cy - ag.size().y * 0.5), ag, accent);
            }
        } else {
            let clip = Rect::from_min_max(
                pos2(rect.left() + 28.0, rect.top()),
                pos2((rect.right() - badge_reserve).max(rect.left() + 40.0), rect.bottom()),
            );
            ui.painter()
                .with_clip_rect(ui.clip_rect().intersect(clip))
                .galley(
                    pos2(rect.left() + 28.0, cy - name_galley.size().y * 0.5),
                    name_galley,
                    text_color,
                );
            if let Some(ag) = active_galley {
                ui.painter().galley(
                    pos2(rect.right() - 8.0 - ag.size().x, cy - ag.size().y * 0.5),
                    ag,
                    accent,
                );
            }
        }
    }

    response.clicked()
}

fn swatch_atom(bg: Color32, accent: Color32) -> Atom<'static> {
    AtomKind::closure(move |_ui, _args| {
        let size = Vec2::splat(14.0);
        IntoSizedResult {
            intrinsic_size: size,
            sized: SizedAtomKind::Paint {
                paint: std::sync::Arc::new(move |ui: &Ui, args: AtomPaintArgs| {
                    let c = args.rect.center();
                    let r = (args.rect.width().min(args.rect.height()) * 0.45).max(3.5);
                    ui.painter().circle_filled(c, r, bg);
                    ui.painter()
                        .circle_stroke(c, r, Stroke::new(1.1, accent));
                    ui.painter().circle_filled(c, r * 0.45, accent);
                }),
                size,
            },
        }
    })
    .into()
}

fn icon_atom(icon: ToolbarIcon, px: f32, color: Color32, rtl: bool) -> Atom<'static> {
    if icon == ToolbarIcon::ChevronDown {
        return ui_icons::atom(UiIcon::ChevronDown, px, color);
    }
    AtomKind::closure(move |_ui, _args| {
        let size = Vec2::splat(px);
        IntoSizedResult {
            intrinsic_size: size,
            sized: SizedAtomKind::Paint {
                paint: std::sync::Arc::new(move |ui: &Ui, args: AtomPaintArgs| {
                    paint_toolbar_icon(ui.painter(), args.rect, icon, color, rtl);
                }),
                size,
            },
        }
    })
    .into()
}

fn paint_toolbar_icon(
    painter: &egui::Painter,
    rect: egui::Rect,
    icon: ToolbarIcon,
    color: Color32,
    rtl: bool,
) {
    let s = rect.width().min(rect.height()).max(8.0);
    let sq = egui::Rect::from_center_size(rect.center(), Vec2::splat(s));
    let p = |x: f32, y: f32| pos2(sq.left() + x * s, sq.top() + y * s);
    let pm = |x: f32, y: f32| {
        let mx = if rtl { 1.0 - x } else { x };
        pos2(sq.left() + mx * s, sq.top() + y * s)
    };
    let rect_m = |x0: f32, y0: f32, x1: f32, y1: f32| {
        let a = pm(x0, y0);
        let b = pm(x1, y1);
        egui::Rect::from_two_pos(a, b)
    };
    let sw = (s * 0.095).max(1.3);
    let stroke = Stroke::new(sw, color);
    let bold_stroke = Stroke::new((s * 0.125).max(1.7), color);
    let thin_stroke = Stroke::new((s * 0.08).max(1.1), color);

    match icon {
        ToolbarIcon::File => {
            painter.line(
                vec![
                    p(0.20, 0.10),
                    p(0.60, 0.10),
                    p(0.82, 0.32),
                    p(0.82, 0.90),
                    p(0.20, 0.90),
                    p(0.20, 0.10),
                ],
                stroke,
            );
            painter.line(vec![p(0.60, 0.10), p(0.60, 0.32), p(0.82, 0.32)], thin_stroke);
            painter.line_segment([p(0.34, 0.52), p(0.68, 0.52)], thin_stroke);
            painter.line_segment([p(0.34, 0.70), p(0.60, 0.70)], thin_stroke);
        }
        ToolbarIcon::Edit => {
            // Diagonal pencil body + tip
            painter.line(
                vec![
                    p(0.16, 0.84),
                    p(0.22, 0.62),
                    p(0.68, 0.16),
                    p(0.84, 0.32),
                    p(0.38, 0.78),
                    p(0.16, 0.84),
                ],
                stroke,
            );
            painter.line_segment([p(0.57, 0.27), p(0.73, 0.43)], thin_stroke);
            painter.line_segment([p(0.22, 0.62), p(0.38, 0.78)], thin_stroke);
        }
        ToolbarIcon::Bold => {
            painter.line_segment([p(0.28, 0.18), p(0.28, 0.82)], bold_stroke);
            painter.line(
                vec![
                    p(0.28, 0.18),
                    p(0.56, 0.18),
                    p(0.66, 0.24),
                    p(0.66, 0.41),
                    p(0.56, 0.48),
                    p(0.28, 0.48),
                ],
                bold_stroke,
            );
            painter.line(
                vec![
                    p(0.28, 0.48),
                    p(0.60, 0.48),
                    p(0.72, 0.55),
                    p(0.72, 0.74),
                    p(0.60, 0.82),
                    p(0.28, 0.82),
                ],
                bold_stroke,
            );
        }
        ToolbarIcon::Italic => {
            painter.line_segment([p(0.38, 0.18), p(0.74, 0.18)], stroke);
            painter.line_segment([p(0.58, 0.18), p(0.42, 0.82)], bold_stroke);
            painter.line_segment([p(0.26, 0.82), p(0.62, 0.82)], stroke);
        }
        ToolbarIcon::Strike => {
            painter.line(
                vec![
                    p(0.72, 0.24),
                    p(0.60, 0.18),
                    p(0.38, 0.18),
                    p(0.28, 0.26),
                    p(0.30, 0.40),
                    p(0.70, 0.58),
                    p(0.72, 0.74),
                    p(0.60, 0.82),
                    p(0.38, 0.82),
                    p(0.28, 0.74),
                ],
                stroke,
            );
            painter.line_segment([p(0.12, 0.50), p(0.88, 0.50)], bold_stroke);
        }
        ToolbarIcon::InlineCode => {
            painter.line(vec![p(0.40, 0.24), p(0.14, 0.50), p(0.40, 0.76)], stroke);
            painter.line(vec![p(0.60, 0.24), p(0.86, 0.50), p(0.60, 0.76)], stroke);
        }
        ToolbarIcon::Heading(level) => {
            painter.line_segment([p(0.14, 0.22), p(0.14, 0.78)], bold_stroke);
            painter.line_segment([p(0.14, 0.50), p(0.48, 0.50)], stroke);
            painter.line_segment([p(0.48, 0.22), p(0.48, 0.78)], bold_stroke);

            match level {
                1 => {
                    painter.line(
                        vec![p(0.66, 0.45), p(0.76, 0.36), p(0.76, 0.78)],
                        stroke,
                    );
                    painter.line_segment([p(0.64, 0.78), p(0.88, 0.78)], stroke);
                }
                2 => {
                    painter.line(
                        vec![
                            p(0.62, 0.44),
                            p(0.70, 0.36),
                            p(0.82, 0.36),
                            p(0.87, 0.45),
                            p(0.83, 0.55),
                            p(0.62, 0.78),
                            p(0.88, 0.78),
                        ],
                        stroke,
                    );
                }
                _ => {
                    painter.line(
                        vec![
                            p(0.62, 0.40),
                            p(0.74, 0.36),
                            p(0.86, 0.42),
                            p(0.85, 0.51),
                            p(0.72, 0.56),
                            p(0.86, 0.62),
                            p(0.85, 0.73),
                            p(0.73, 0.78),
                            p(0.62, 0.73),
                        ],
                        stroke,
                    );
                }
            }
        }
        ToolbarIcon::Link => {
            painter.line(
                vec![
                    p(0.44, 0.34),
                    p(0.58, 0.20),
                    p(0.74, 0.20),
                    p(0.82, 0.28),
                    p(0.82, 0.44),
                    p(0.68, 0.58),
                ],
                stroke,
            );
            painter.line(
                vec![
                    p(0.56, 0.66),
                    p(0.42, 0.80),
                    p(0.26, 0.80),
                    p(0.18, 0.72),
                    p(0.18, 0.56),
                    p(0.32, 0.42),
                ],
                stroke,
            );
            painter.line_segment([p(0.38, 0.62), p(0.62, 0.38)], stroke);
        }
        ToolbarIcon::Image => {
            let frame_rect = egui::Rect::from_min_max(p(0.12, 0.16), p(0.88, 0.84));
            painter.rect_stroke(
                frame_rect,
                CornerRadius::same(2),
                stroke,
                egui::StrokeKind::Inside,
            );
            painter.circle_filled(p(0.34, 0.37), (s * 0.08).max(1.2), color);
            painter.line(
                vec![
                    p(0.16, 0.79),
                    p(0.44, 0.53),
                    p(0.58, 0.65),
                    p(0.72, 0.47),
                    p(0.84, 0.79),
                ],
                thin_stroke,
            );
        }
        ToolbarIcon::BulletList => {
            // Mirrored in RTL: dots move to x=0.80, lines to x=0.14..0.62.
            let r = (s * 0.07).max(1.2);
            for y in [0.26, 0.50, 0.74] {
                painter.circle_filled(pm(0.20, y), r, color);
                painter.line_segment([pm(0.38, y), pm(0.86, y)], stroke);
            }
        }
        ToolbarIcon::NumberedList => {
            // Composite layout mirror ONLY: in RTL digits 1 2 3 shift upright to x=0.75..0.85,
            // lines move to x=0.14..0.62 (digits are NEVER horizontally flipped).
            let dx = if rtl { 0.60 } else { 0.0 };
            // 1
            painter.line_segment([p(0.20 + dx, 0.18), p(0.20 + dx, 0.34)], thin_stroke);
            painter.line_segment([p(0.15 + dx, 0.21), p(0.20 + dx, 0.18)], thin_stroke);
            // 2
            painter.line(
                vec![
                    p(0.15 + dx, 0.44),
                    p(0.25 + dx, 0.44),
                    p(0.15 + dx, 0.56),
                    p(0.25 + dx, 0.56),
                ],
                thin_stroke,
            );
            // 3
            painter.line(
                vec![
                    p(0.15 + dx, 0.68),
                    p(0.25 + dx, 0.68),
                    p(0.19 + dx, 0.75),
                    p(0.25 + dx, 0.82),
                    p(0.15 + dx, 0.82),
                ],
                thin_stroke,
            );
            let (line_x0, line_x1) = if rtl { (0.14, 0.62) } else { (0.38, 0.86) };
            for y in [0.26, 0.50, 0.75] {
                painter.line_segment([p(line_x0, y), p(line_x1, y)], stroke);
            }
        }
        ToolbarIcon::TaskList => {
            // Composite layout mirror ONLY: in RTL checkboxes move to x=0.56..0.90 with upright ✓,
            // lines move to x=0.12..0.46.
            let dx = if rtl { 0.46 } else { 0.0 };
            let (line_x0, line_x1) = if rtl { (0.12, 0.46) } else { (0.54, 0.88) };

            let top_box = egui::Rect::from_min_max(p(0.10 + dx, 0.12), p(0.44 + dx, 0.46));
            painter.rect_stroke(top_box, CornerRadius::same(2), stroke, egui::StrokeKind::Inside);
            painter.line(
                vec![
                    p(0.17 + dx, 0.29),
                    p(0.25 + dx, 0.37),
                    p(0.38 + dx, 0.20),
                ],
                stroke,
            );
            painter.line_segment([p(line_x0, 0.29), p(line_x1, 0.29)], stroke);

            let bot_box = egui::Rect::from_min_max(p(0.10 + dx, 0.54), p(0.44 + dx, 0.88));
            painter.rect_stroke(bot_box, CornerRadius::same(2), stroke, egui::StrokeKind::Inside);
            painter.line_segment([p(line_x0, 0.71), p(line_x1, 0.71)], stroke);
        }
        ToolbarIcon::Quote => {
            // Mirrored in RTL: rail moves to x=0.82, lines to x=0.14..0.64.
            painter.line_segment([pm(0.18, 0.20), pm(0.18, 0.80)], bold_stroke);
            painter.line_segment([pm(0.36, 0.28), pm(0.86, 0.28)], stroke);
            painter.line_segment([pm(0.36, 0.50), pm(0.76, 0.50)], stroke);
            painter.line_segment([pm(0.36, 0.72), pm(0.66, 0.72)], stroke);
        }
        ToolbarIcon::CodeBlock => {
            let box_rect = egui::Rect::from_min_max(p(0.10, 0.16), p(0.90, 0.84));
            painter.rect_stroke(
                box_rect,
                CornerRadius::same(2),
                thin_stroke,
                egui::StrokeKind::Inside,
            );
            painter.line(vec![p(0.38, 0.36), p(0.23, 0.50), p(0.38, 0.64)], thin_stroke);
            painter.line_segment([p(0.46, 0.67), p(0.54, 0.33)], thin_stroke);
            painter.line(vec![p(0.62, 0.36), p(0.77, 0.50), p(0.62, 0.64)], thin_stroke);
        }
        ToolbarIcon::Table => {
            let outer = egui::Rect::from_min_max(p(0.12, 0.18), p(0.88, 0.82));
            let header = egui::Rect::from_min_max(p(0.12, 0.18), p(0.88, 0.39));
            painter.rect_filled(header, CornerRadius::ZERO, color.gamma_multiply(0.22));
            painter.rect_stroke(outer, CornerRadius::same(2), thin_stroke, egui::StrokeKind::Inside);
            painter.line_segment([p(0.12, 0.39), p(0.88, 0.39)], thin_stroke);
            painter.line_segment([p(0.12, 0.60), p(0.88, 0.60)], thin_stroke);
            painter.line_segment([p(0.38, 0.18), p(0.38, 0.82)], thin_stroke);
            painter.line_segment([p(0.64, 0.18), p(0.64, 0.82)], thin_stroke);
        }
        ToolbarIcon::HorizontalRule => {
            let muted = Stroke::new(thin_stroke.width, color.gamma_multiply(0.42));
            painter.line_segment([p(0.22, 0.25), p(0.78, 0.25)], muted);
            painter.line_segment([p(0.10, 0.50), p(0.90, 0.50)], bold_stroke);
            painter.line_segment([p(0.22, 0.75), p(0.78, 0.75)], muted);
        }
        ToolbarIcon::ViewEditor => {
            // Mirrored in RTL: lines right-aligned.
            let outer = egui::Rect::from_min_max(p(0.12, 0.16), p(0.88, 0.84));
            painter.rect_stroke(outer, CornerRadius::same(2), thin_stroke, egui::StrokeKind::Inside);
            painter.line_segment([pm(0.26, 0.34), pm(0.74, 0.34)], thin_stroke);
            painter.line_segment([pm(0.26, 0.50), pm(0.66, 0.50)], thin_stroke);
            painter.line_segment([pm(0.26, 0.66), pm(0.54, 0.66)], thin_stroke);
        }
        ToolbarIcon::ViewSplit => {
            // Mirrored in RTL: pane lines align to right edge of each pane.
            let outer = egui::Rect::from_min_max(p(0.12, 0.16), p(0.88, 0.84));
            painter.rect_stroke(outer, CornerRadius::same(2), thin_stroke, egui::StrokeKind::Inside);
            painter.line_segment([p(0.50, 0.16), p(0.50, 0.84)], thin_stroke);
            painter.line_segment([pm(0.22, 0.38), pm(0.40, 0.38)], thin_stroke);
            painter.line_segment([pm(0.22, 0.56), pm(0.36, 0.56)], thin_stroke);
            painter.line_segment([pm(0.60, 0.38), pm(0.78, 0.38)], thin_stroke);
            painter.line_segment([pm(0.60, 0.56), pm(0.74, 0.56)], thin_stroke);
        }
        ToolbarIcon::ViewPreview => {
            painter.line(
                vec![
                    p(0.10, 0.50),
                    p(0.28, 0.28),
                    p(0.50, 0.22),
                    p(0.72, 0.28),
                    p(0.90, 0.50),
                    p(0.72, 0.72),
                    p(0.50, 0.78),
                    p(0.28, 0.72),
                    p(0.10, 0.50),
                ],
                thin_stroke,
            );
            painter.circle_stroke(p(0.50, 0.50), (s * 0.16).max(1.5), thin_stroke);
            painter.circle_filled(p(0.50, 0.50), (s * 0.06).max(1.0), color);
        }
        ToolbarIcon::Outline => {
            // Classic sidebar panel icon: sidebar rail moves to x=0.60..0.88 in RTL.
            let outer = egui::Rect::from_min_max(p(0.12, 0.16), p(0.88, 0.84));
            let sidebar = rect_m(0.12, 0.16, 0.40, 0.84);
            painter.rect_filled(sidebar, CornerRadius::same(1), color.gamma_multiply(0.18));
            painter.rect_stroke(
                outer,
                CornerRadius::same(2),
                thin_stroke,
                egui::StrokeKind::Inside,
            );
            painter.line_segment([pm(0.40, 0.16), pm(0.40, 0.84)], thin_stroke);
            painter.line_segment([pm(0.20, 0.37), pm(0.32, 0.37)], thin_stroke);
            painter.line_segment([pm(0.20, 0.54), pm(0.32, 0.54)], thin_stroke);
            painter.line_segment([pm(0.51, 0.38), pm(0.78, 0.38)], thin_stroke);
            painter.line_segment([pm(0.51, 0.56), pm(0.70, 0.56)], thin_stroke);
        }
        ToolbarIcon::Sync => {
            painter.line_segment([p(0.32, 0.20), p(0.32, 0.78)], thin_stroke);
            painter.line(vec![p(0.17, 0.63), p(0.32, 0.79), p(0.47, 0.63)], thin_stroke);
            painter.line_segment([p(0.68, 0.80), p(0.68, 0.22)], thin_stroke);
            painter.line(vec![p(0.53, 0.37), p(0.68, 0.21), p(0.83, 0.37)], thin_stroke);
        }
        ToolbarIcon::LineNumbers => {
            for y in [0.27, 0.50, 0.73] {
                painter.line_segment([p(0.14, y), p(0.25, y)], thin_stroke);
                painter.line_segment([p(0.44, y), p(0.86, y)], stroke);
            }
            painter.line_segment(
                [p(0.34, 0.18), p(0.34, 0.82)],
                Stroke::new(thin_stroke.width, color.gamma_multiply(0.5)),
            );
        }
        ToolbarIcon::WordWrap => {
            // A full line, then a line that runs to the edge and hooks back under itself.
            painter.line_segment([p(0.14, 0.26), p(0.86, 0.26)], stroke);
            painter.line(
                vec![
                    p(0.14, 0.50),
                    p(0.72, 0.50),
                    p(0.82, 0.54),
                    p(0.86, 0.62),
                    p(0.82, 0.70),
                    p(0.72, 0.74),
                    p(0.50, 0.74),
                ],
                stroke,
            );
            painter.line(vec![p(0.58, 0.64), p(0.48, 0.74), p(0.58, 0.84)], thin_stroke);
            painter.line_segment([p(0.14, 0.74), p(0.32, 0.74)], stroke);
        }
        ToolbarIcon::Sun => {
            painter.circle_stroke(p(0.50, 0.50), (s * 0.20).max(2.0), stroke);
            for i in 0..8 {
                let angle = (i as f32) * std::f32::consts::FRAC_PI_4;
                let (sin_a, cos_a) = angle.sin_cos();
                let p0 = p(0.50 + cos_a * 0.30, 0.50 + sin_a * 0.30);
                let p1 = p(0.50 + cos_a * 0.42, 0.50 + sin_a * 0.42);
                painter.line_segment([p0, p1], thin_stroke);
            }
        }
        ToolbarIcon::Moon => {
            let mut pts = Vec::with_capacity(14);
            let outer_angles = [
                -1.30_f32, -1.90, -2.50, -3.10, 2.55, 1.95, 1.35, 0.75, 0.25,
            ];
            for a in outer_angles {
                let (sa, ca) = a.sin_cos();
                pts.push(p(0.50 + ca * 0.36, 0.50 + sa * 0.36));
            }
            pts.push(p(0.62, 0.58));
            pts.push(p(0.46, 0.48));
            pts.push(p(0.45, 0.29));
            pts.push(pts[0]);
            painter.line(pts, stroke);
        }
        ToolbarIcon::ChevronDown => {
            painter.line(vec![p(0.22, 0.36), p(0.50, 0.66), p(0.78, 0.36)], stroke);
        }
        ToolbarIcon::Tree => {
            let root = egui::Rect::from_min_max(p(0.14, 0.14), p(0.36, 0.34));
            painter.rect_filled(root, CornerRadius::same(1), color);
            painter.line_segment([p(0.25, 0.34), p(0.25, 0.78)], thin_stroke);
            painter.line_segment([p(0.25, 0.50), p(0.50, 0.50)], thin_stroke);
            painter.line_segment([p(0.25, 0.78), p(0.50, 0.78)], thin_stroke);
            let child1 = egui::Rect::from_min_max(p(0.50, 0.42), p(0.86, 0.58));
            let child2 = egui::Rect::from_min_max(p(0.50, 0.70), p(0.86, 0.86));
            painter.rect_stroke(child1, CornerRadius::same(1), thin_stroke, egui::StrokeKind::Inside);
            painter.rect_stroke(child2, CornerRadius::same(1), thin_stroke, egui::StrokeKind::Inside);
        }
        ToolbarIcon::Diagram => {
            let top = egui::Rect::from_min_max(p(0.32, 0.12), p(0.68, 0.34));
            painter.rect_stroke(top, CornerRadius::same(2), thin_stroke, egui::StrokeKind::Inside);
            painter.line_segment([p(0.50, 0.34), p(0.50, 0.50)], thin_stroke);
            painter.line_segment([p(0.26, 0.50), p(0.74, 0.50)], thin_stroke);
            painter.line_segment([p(0.26, 0.50), p(0.26, 0.64)], thin_stroke);
            painter.line_segment([p(0.74, 0.50), p(0.74, 0.64)], thin_stroke);
            let left = egui::Rect::from_min_max(p(0.10, 0.64), p(0.42, 0.86));
            let right = egui::Rect::from_min_max(p(0.58, 0.64), p(0.90, 0.86));
            painter.rect_stroke(left, CornerRadius::same(2), thin_stroke, egui::StrokeKind::Inside);
            painter.rect_stroke(right, CornerRadius::same(2), thin_stroke, egui::StrokeKind::Inside);
        }
        ToolbarIcon::FormatPretty => {
            painter.line_segment([p(0.14, 0.22), p(0.74, 0.22)], stroke);
            painter.line_segment([p(0.30, 0.41), p(0.86, 0.41)], thin_stroke);
            painter.line_segment([p(0.30, 0.59), p(0.76, 0.59)], thin_stroke);
            painter.line_segment([p(0.14, 0.78), p(0.58, 0.78)], stroke);
        }
        ToolbarIcon::Minify => {
            // Left inward arrow, center compact bar, right inward arrow
            painter.line_segment([p(0.10, 0.50), p(0.36, 0.50)], thin_stroke);
            painter.line(vec![p(0.26, 0.36), p(0.38, 0.50), p(0.26, 0.64)], thin_stroke);
            painter.line_segment([p(0.50, 0.22), p(0.50, 0.78)], bold_stroke);
            painter.line_segment([p(0.90, 0.50), p(0.64, 0.50)], thin_stroke);
            painter.line(vec![p(0.74, 0.36), p(0.62, 0.50), p(0.74, 0.64)], thin_stroke);
        }
        ToolbarIcon::Validate => {
            painter.circle_stroke(p(0.50, 0.50), (s * 0.38).max(3.0), thin_stroke);
            painter.line(
                vec![p(0.30, 0.52), p(0.44, 0.66), p(0.71, 0.35)],
                stroke,
            );
        }
        ToolbarIcon::HeaderRow => {
            let outer = egui::Rect::from_min_max(p(0.12, 0.18), p(0.88, 0.82));
            let header = egui::Rect::from_min_max(p(0.12, 0.18), p(0.88, 0.41));
            painter.rect_filled(header, CornerRadius::same(1), color.gamma_multiply(0.85));
            painter.rect_stroke(outer, CornerRadius::same(2), thin_stroke, egui::StrokeKind::Inside);
            painter.line_segment([p(0.12, 0.41), p(0.88, 0.41)], thin_stroke);
            painter.line_segment([p(0.12, 0.62), p(0.88, 0.62)], thin_stroke);
            painter.line_segment([p(0.42, 0.41), p(0.42, 0.82)], thin_stroke);
            painter.line_segment([p(0.68, 0.41), p(0.68, 0.82)], thin_stroke);
        }
        ToolbarIcon::Delimiter => {
            painter.line_segment([p(0.24, 0.18), p(0.24, 0.82)], stroke);
            painter.line_segment([p(0.76, 0.18), p(0.76, 0.82)], stroke);
            painter.circle_filled(p(0.50, 0.46), (s * 0.09).max(1.3), color);
            painter.line_segment([p(0.52, 0.52), p(0.44, 0.68)], thin_stroke);
        }
        ToolbarIcon::Font => {
            // Classic serif 'T' typeface icon: top bar with hanging serifs, stem, and foot serif.
            painter.line(
                vec![
                    p(0.18, 0.34),
                    p(0.18, 0.18),
                    p(0.82, 0.18),
                    p(0.82, 0.34),
                ],
                stroke,
            );
            painter.line_segment([p(0.50, 0.18), p(0.50, 0.82)], bold_stroke);
            painter.line_segment([p(0.32, 0.82), p(0.68, 0.82)], stroke);
        }
        ToolbarIcon::Globe => {
            let r = (s * 0.38).max(3.0);
            painter.circle_stroke(p(0.50, 0.50), r, thin_stroke);
            painter.line_segment([p(0.12, 0.50), p(0.88, 0.50)], thin_stroke);
            painter.line_segment([p(0.50, 0.12), p(0.50, 0.88)], thin_stroke);
            painter.line(
                vec![
                    p(0.50, 0.12),
                    p(0.35, 0.30),
                    p(0.31, 0.50),
                    p(0.35, 0.70),
                    p(0.50, 0.88),
                ],
                thin_stroke,
            );
            painter.line(
                vec![
                    p(0.50, 0.12),
                    p(0.65, 0.30),
                    p(0.69, 0.50),
                    p(0.65, 0.70),
                    p(0.50, 0.88),
                ],
                thin_stroke,
            );
        }
        ToolbarIcon::Info => {
            let r = (s * 0.39).max(3.0);
            painter.circle_stroke(p(0.50, 0.50), r, thin_stroke);
            painter.circle_filled(p(0.50, 0.31), (s * 0.065).max(1.1), color);
            painter.line_segment([p(0.50, 0.45), p(0.50, 0.70)], bold_stroke);
        }
    }
}

fn toolbar_separator(ui: &mut Ui, color: Color32, height: f32) {
    let (rect, _) = ui.allocate_exact_size(vec2(SEP_W, height), Sense::hover());
    ui.painter().vline(
        rect.center().x,
        rect.top() + 5.0..=rect.bottom() - 5.0,
        Stroke::new(1.0, color.gamma_multiply(0.55)),
    );
}

/// Build a single-line, ellipsis-truncated, BiDi-aware galley for an Outline row.
fn outline_galley(
    ui: &Ui,
    text: &str,
    font_id: FontId,
    color: Color32,
    text_dir: TextDir,
    max_width: f32,
) -> Arc<egui::Galley> {
    if !needs_ui_bidi_shaping(text, text_dir) {
        let mut job = LayoutJob::single_section(
            text.to_owned(),
            TextFormat::simple(font_id, color),
        );
        job.wrap = TextWrapping {
            max_width,
            max_rows: 1,
            break_anywhere: true,
            overflow_character: Some('…'),
        };
        return ui.fonts_mut(|f| f.layout_job(job));
    }

    let full = ui_galley(ui, text, font_id.clone(), color, text_dir);
    if full.size().x <= max_width {
        return full;
    }

    // Truncate in logical grapheme-safe order before BiDi shaping so RTL headings preserve their
    // beginning and place the ellipsis at the logical end.
    let mut lo = 0usize;
    let mut hi = text.chars().count();
    let mut best: Option<Arc<egui::Galley>> = None;
    while lo < hi {
        let mid = lo + (hi - lo).div_ceil(2);
        let prefix = bidi::truncate_grapheme_safe(text, mid).trim_end();
        let candidate = format!("{prefix}…");
        let galley = ui_galley(ui, &candidate, font_id.clone(), color, text_dir);
        if galley.size().x <= max_width {
            lo = mid;
            best = Some(galley);
        } else {
            hi = mid - 1;
        }
    }

    best.unwrap_or_else(|| ui_galley(ui, "…", font_id, color, text_dir))
}

/// Render the collapsible Outline (Table of Contents) panel.
pub fn render_outline_panel(
    ui: &mut Ui,
    headings: &[HeadingAnchor],
    active_line: usize,
    palette: &ThemePalette,
    i18n: &I18n,
) -> Option<ToolbarAction> {
    const BASE_PAD_START: f32 = 10.0;
    const PAD_END: f32 = 8.0;
    const INDENT_STEP: f32 = 12.0;

    let mut action = None;
    let ui_dir = i18n.direction();
    let is_rtl = ui_dir.is_rtl();

    if headings.is_empty() {
        ui.add_space(8.0);
        ui.with_layout(egui::Layout::top_down(bidi::start_align(is_rtl)), |ui| {
            let mut fmt = TextFormat::simple(
                FontId::proportional(12.5),
                palette.ui.text_muted.to_color32(),
            );
            fmt.italics = true;
            ui.label(ui_widget_text_fmt(i18n.t("outline.empty"), fmt, ui_dir));
        });
        return None;
    }

    let active_idx = headings
        .iter()
        .rposition(|h| h.line <= active_line);
    let min_level = headings.iter().map(|h| h.level).min().unwrap_or(1);
    let row_h = if is_rtl { 26.0 } else { 25.0 };

    let accent = palette.ui.accent.to_color32();
    let active_bg = lerp_color(palette.ui.bg_panel.to_color32(), accent, 0.12);
    let hover_bg = palette.ui.hover_bg.to_color32();
    let text_primary = palette.ui.text_primary.to_color32();
    let text_muted = palette.ui.text_muted.to_color32();
    let text_secondary = lerp_color(text_muted, text_primary, 0.45);
    let guide_color = palette.ui.border.to_color32().gamma_multiply(0.35);

    ScrollArea::vertical()
        .id_salt("mymd_outline_scroll")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 2.0;

            for (idx, heading) in headings.iter().enumerate() {
                let is_active = active_idx == Some(idx);
                let depth = heading.level.saturating_sub(min_level) as usize;
                if idx > 0 && depth == 0 {
                    ui.add_space(2.0);
                }

                let title_text = if heading.title.trim().is_empty() {
                    i18n.t("outline.untitled")
                } else {
                    heading.title.as_str()
                };

                let row_w = ui.available_width().max(48.0);
                let (rect, resp) = ui.allocate_exact_size(vec2(row_w, row_h), Sense::click());
                if resp.hovered() {
                    ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                }

                if ui.is_rect_visible(rect) {
                    let painter = ui.painter();
                    let bg = if is_active {
                        active_bg
                    } else if resp.hovered() {
                        hover_bg
                    } else {
                        Color32::TRANSPARENT
                    };
                    if bg != Color32::TRANSPARENT {
                        painter.rect_filled(rect, CornerRadius::same(5), bg);
                    }

                    // Active rail anchored flush to the panel's start edge.
                    if is_active {
                        let indicator = if is_rtl {
                            Rect::from_min_max(
                                pos2(rect.right() - 4.0, rect.top() + 4.0),
                                pos2(rect.right() - 1.5, rect.bottom() - 4.0),
                            )
                        } else {
                            Rect::from_min_max(
                                pos2(rect.left() + 1.5, rect.top() + 4.0),
                                pos2(rect.left() + 4.0, rect.bottom() - 4.0),
                            )
                        };
                        painter.rect_filled(indicator, CornerRadius::same(1), accent);
                    }

                    let max_indent = (rect.width() * 0.40).min(60.0);
                    let indent = ((depth as f32) * INDENT_STEP).min(max_indent);

                    // Subtle vertical hierarchy guide lines inside nested rows.
                    if depth >= 1 {
                        let text_start = if is_rtl {
                            rect.right() - BASE_PAD_START - indent
                        } else {
                            rect.left() + BASE_PAD_START + indent
                        };
                        for g in 0..depth {
                            let gx = if is_rtl {
                                (rect.right() - BASE_PAD_START - (g as f32) * INDENT_STEP - 4.0)
                                    .round()
                                    - 0.5
                            } else {
                                (rect.left() + BASE_PAD_START + (g as f32) * INDENT_STEP + 4.0)
                                    .round()
                                    + 0.5
                            };
                            let inside_gutter = if is_rtl {
                                gx > text_start + 2.0
                            } else {
                                gx < text_start - 2.0
                            };
                            if inside_gutter {
                                painter.vline(
                                    gx,
                                    rect.top()..=rect.bottom(),
                                    Stroke::new(1.0, guide_color),
                                );
                            }
                        }
                    }

                    let font_size = match depth {
                        0 => 13.0,
                        1 => 12.5,
                        _ => 12.0,
                    };
                    let color = if is_active {
                        accent
                    } else if resp.hovered() {
                        text_primary
                    } else if depth == 0 {
                        text_primary
                    } else if depth == 1 {
                        text_secondary
                    } else {
                        text_muted
                    };

                    let max_text_w = (rect.width() - BASE_PAD_START - PAD_END - indent).max(24.0);
                    let heading_dir =
                        bidi::detect_paragraph_dir(title_text, DirHint::Auto, ui_dir);
                    let galley = outline_galley(
                        ui,
                        title_text,
                        FontId::proportional(font_size),
                        color,
                        heading_dir,
                        max_text_w,
                    );

                    let (text_clip, text_x) = if is_rtl {
                        (
                            Rect::from_min_max(
                                pos2(rect.left() + PAD_END, rect.top()),
                                pos2(rect.right() - BASE_PAD_START - indent, rect.bottom()),
                            ),
                            rect.right() - BASE_PAD_START - indent - galley.size().x,
                        )
                    } else {
                        (
                            Rect::from_min_max(
                                pos2(rect.left() + BASE_PAD_START + indent, rect.top()),
                                pos2(rect.right() - PAD_END, rect.bottom()),
                            ),
                            rect.left() + BASE_PAD_START + indent,
                        )
                    };
                    let text_y = rect.center().y - galley.size().y * 0.5;
                    painter
                        .with_clip_rect(ui.clip_rect().intersect(text_clip))
                        .galley(pos2(text_x, text_y), galley, color);
                }

                let line_str = heading.line.to_string();
                let tooltip = i18n.tf(
                    "outline.line_tooltip",
                    &[("line", &line_str), ("title", title_text)],
                );
                if with_tooltip(resp, &tooltip, ui_dir).clicked() {
                    action = Some(ToolbarAction::JumpToHeading {
                        slug: heading.slug.clone(),
                        byte_offset: heading.byte_offset,
                    });
                }
            }
        });

    action
}

/// Fallback reserved width on the first frame before dynamic status-bar measurement runs.
const STATUS_RESERVED_FALLBACK: f32 = 520.0;

/// Drop characters from the front of `text` until it fits `max_width`.
fn elide_start(ui: &Ui, text: &str, size: f32, max_width: f32) -> String {
    let width = |s: String| {
        ui.painter()
            .layout_no_wrap(s, FontId::proportional(size), Color32::WHITE)
            .size()
            .x
    };
    if width(text.to_owned()) <= max_width {
        return text.to_owned();
    }
    let starts: Vec<usize> = text.char_indices().map(|(i, _)| i).collect();
    let first_fit =
        starts.partition_point(|&i| width(format!("…{}", &text[i..])) > max_width);
    format!("…{}", starts.get(first_fit).map_or("", |&i| &text[i..]))
}

#[allow(clippy::too_many_arguments)]
pub fn render_status_bar(
    ui: &mut Ui,
    doc: &Document,
    line_col: (usize, usize),
    active_palette: &ThemePalette,
    zoom: ZoomState,
    structured_status: Option<(&str, bool)>,
    indent: Option<IndentStyle>,
    update_state: &UpdateState,
    content_direction: DirHint,
    doc_has_rtl: bool,
    i18n: &I18n,
) -> Vec<ToolbarAction> {
    let mut actions = Vec::new();
    let ui_colors = &active_palette.ui;
    let ui_dir = i18n.direction();
    let is_rtl = ui_dir.is_rtl();

    let reserve_id = Id::unique("mymd_status_bar_non_path_w");
    let prev_reserved = ui
        .ctx()
        .data(|d| d.get_temp::<f32>(reserve_id))
        .unwrap_or(STATUS_RESERVED_FALLBACK);

    bidi::horizontal_row(ui, is_rtl, |ui| {
        ui.spacing_mut().item_spacing.x = 10.0;
        let bar_total_w = ui.available_width();

        // Start cluster: file path + dirty indicator + Ln/Col + indent + word/char counts + optional structured status
        let path_display = doc
            .path
            .as_ref()
            .map(|p| p.display().to_string())
            .unwrap_or_else(|| doc.display_title());

        // Leave room for measured non-path items; the end of a path identifies the file.
        let max_path_w = (bar_total_w - prev_reserved).max(90.0);
        let shown = elide_start(ui, &path_display, 12.5, max_path_w);
        let elided = shown != path_display;
        let shown_isolated = if is_rtl {
            bidi::ltr_isolate(&shown)
        } else {
            shown
        };
        let path_resp = ui.label(ui_widget_text(
            &shown_isolated,
            FontId::proportional(12.5),
            ui_colors.text_primary.to_color32(),
            ui_dir,
        ));
        if elided {
            let full_isolated = if is_rtl {
                bidi::ltr_isolate(&path_display)
            } else {
                path_display
            };
            with_tooltip(path_resp, &full_isolated, ui_dir);
        }
        let after_path_edge = if is_rtl {
            ui.cursor().right()
        } else {
            ui.cursor().left()
        };

        if doc.is_dirty() {
            ui.label(ui_widget_text(
                i18n.t("status_bar.modified"),
                FontId::proportional(12.0),
                ui_colors.warning.to_color32(),
                ui_dir,
            ));
        }

        status_sep(ui, ui_colors.border.to_color32());

        let line_str = line_col.0.to_string();
        let col_str = line_col.1.to_string();
        let pos_text = i18n.tf(
            "status_bar.cursor_pos",
            &[("line", &line_str), ("col", &col_str)],
        );
        let pos_btn = Button::new(ui_widget_text(
            &pos_text,
            FontId::proportional(12.5),
            ui_colors.text_muted.to_color32(),
            ui_dir,
        ))
        .frame_when_inactive(false)
        .corner_radius(CornerRadius::same(4));
        let prev_pad_pos = ui.spacing().button_padding;
        ui.spacing_mut().button_padding = vec2(4.0, 1.0);
        let goto_tip = if is_rtl {
            format!(
                "{} ({})",
                i18n.t("edit_menu.go_to_line"),
                bidi::ltr_isolate("Ctrl+G")
            )
        } else {
            format!("{} (Ctrl+G)", i18n.t("edit_menu.go_to_line"))
        };
        let pos_resp = with_tooltip(ui.add(pos_btn), &goto_tip, ui_dir);
        ui.spacing_mut().button_padding = prev_pad_pos;
        if pos_resp.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
        if pos_resp.clicked() {
            actions.push(ToolbarAction::Edit(EditAction::GoToLine));
        }

        if let Some(style) = indent {
            status_sep(ui, ui_colors.border.to_color32());
            let label = match style {
                IndentStyle::Tabs => i18n.t("status_bar.indent_tabs").to_owned(),
                IndentStyle::Spaces(n) => {
                    i18n.tf("status_bar.indent_spaces", &[("count", &n.to_string())])
                }
            };
            ui.label(ui_widget_text(
                &label,
                FontId::proportional(12.5),
                ui_colors.text_muted.to_color32(),
                ui_dir,
            ));
        }

        if bar_total_w >= 640.0 {
            status_sep(ui, ui_colors.border.to_color32());

            let words_str = doc.stats.words.to_string();
            let chars_str = doc.stats.chars.to_string();
            let stats_text = i18n.tf(
                "status_bar.stats",
                &[("words", &words_str), ("chars", &chars_str)],
            );
            ui.label(ui_widget_text(
                &stats_text,
                FontId::proportional(12.5),
                ui_colors.text_muted.to_color32(),
                ui_dir,
            ));
        }

        if let Some((summary, has_error)) = structured_status {
            status_sep(ui, ui_colors.border.to_color32());
            let color = if has_error {
                ui_colors.danger.to_color32()
            } else {
                ui_colors.success.to_color32()
            };
            ui.label(ui_widget_text(summary, FontId::proportional(12.5), color, ui_dir));
        }

        let start_meta_w = if is_rtl {
            (after_path_edge - ui.cursor().right()).max(0.0)
        } else {
            (ui.cursor().left() - after_path_edge).max(0.0)
        };

        // End cluster: zoom pill + clickable FileType switcher + encoding + optional direction pill + updater
        let end_resp = ui.with_layout(bidi::opposite_row_layout(is_rtl), |ui| {
            let end_edge = if is_rtl {
                ui.cursor().left()
            } else {
                ui.cursor().right()
            };
            ui.spacing_mut().item_spacing.x = 6.0;

            // Zoom Pill: visual order is ALWAYS [ − | 100% | + ]
            Frame::new()
                .fill(ui_colors.bg_elevated.to_color32())
                .stroke(Stroke::new(1.0, ui_colors.border.to_color32()))
                .corner_radius(CornerRadius::same(12))
                .inner_margin(Margin::symmetric(5, 2))
                .show(ui, |ui| {
                    ui.spacing_mut().item_spacing.x = 2.0;
                    ui.spacing_mut().button_padding = vec2(6.0, 2.0);

                    let can_zoom_in = zoom.factor < MAX_ZOOM - 1e-4;
                    let can_zoom_out = zoom.factor > MIN_ZOOM + 1e-4;

                    // The pill inherits the end cluster's direction, so a right-to-left
                    // parent gets the parts back to front. A nested left-to-right layout
                    // would instead start at the far left of the remaining row.
                    let mut parts = [ZoomPart::Out, ZoomPart::Reset, ZoomPart::In];
                    if ui.layout().prefer_right_to_left() {
                        parts.reverse();
                    }
                    for part in parts {
                        let (resp, tooltip_key, action) = match part {
                            ZoomPart::Reset => {
                                let pct_btn = Button::new(
                                    RichText::new(format!("{}%", zoom.percent()))
                                        .size(12.0)
                                        .color(ui_colors.text_primary.to_color32()),
                                )
                                .fill(Color32::TRANSPARENT)
                                .stroke(Stroke::NONE);
                                (
                                    ui.add(pct_btn),
                                    "status_bar.zoom_reset_tooltip",
                                    ToolbarAction::ZoomReset,
                                )
                            }
                            ZoomPart::Out | ZoomPart::In => {
                                let (icon, enabled, tooltip_key, action) =
                                    if part == ZoomPart::Out {
                                        (
                                            UiIcon::Minus,
                                            can_zoom_out,
                                            "status_bar.zoom_out_tooltip",
                                            ToolbarAction::ZoomOut,
                                        )
                                    } else {
                                        (
                                            UiIcon::Plus,
                                            can_zoom_in,
                                            "status_bar.zoom_in_tooltip",
                                            ToolbarAction::ZoomIn,
                                        )
                                    };
                                let btn = Button::new(ui_icons::atom(
                                    icon,
                                    12.0,
                                    ui_colors.text_primary.to_color32(),
                                ))
                                .frame_when_inactive(false)
                                .corner_radius(CornerRadius::same(8))
                                .min_size(vec2(18.0, 18.0));
                                (ui.add_enabled(enabled, btn), tooltip_key, action)
                            }
                        };
                        if with_tooltip(resp, i18n.t(tooltip_key), ui_dir).clicked() {
                            actions.push(action);
                        }
                    }
                });

            status_sep(ui, ui_colors.border.to_color32());

            let current_ft = doc.file_type();
            let ft_color = ui_colors.text_muted.to_color32();
            let ft_label = ui_widget_text(
                current_ft.localized_name(i18n),
                FontId::proportional(12.5),
                ft_color,
                ui_dir,
            );
            let ft_chev = ui_icons::atom(UiIcon::ChevronDown, 11.0, ft_color);
            let ft_btn = if is_rtl {
                Button::new((ft_chev, ft_label))
            } else {
                Button::new((ft_label, ft_chev))
            }
            .frame_when_inactive(false)
            .corner_radius(CornerRadius::same(4));
            let prev_pad = ui.spacing().button_padding;
            let prev_icon_gap = ui.spacing().icon_spacing;
            ui.spacing_mut().button_padding = vec2(5.0, 1.0);
            ui.spacing_mut().icon_spacing = 3.0;
            show_menu_button(
                ui,
                ft_btn,
                PopupCloseBehavior::CloseOnClick,
                is_rtl,
                |ui| {
                    ui.spacing_mut().button_padding = prev_pad;
                    ui.spacing_mut().icon_spacing = prev_icon_gap;
                    ui.set_min_width(140.0);
                    for ft in [
                        FileType::Markdown,
                        FileType::Mermaid,
                        FileType::Json,
                        FileType::Xml,
                        FileType::Csv,
                        FileType::PlainText,
                    ] {
                        if ui
                            .selectable_label(
                                current_ft == ft,
                                ui_menu_text(ui, ft.localized_name(i18n), ui_dir),
                            )
                            .clicked()
                        {
                            if current_ft != ft {
                                actions.push(ToolbarAction::SetFileType(ft));
                            }
                            ui.close();
                        }
                    }
                    ui.menu_button(ui_menu_text(ui, i18n.t("file_type.code"), ui_dir), |ui| {
                        if let Some(lang) = code_lang_list(ui, Some(current_ft)) {
                            let ft = FileType::Code(lang);
                            if current_ft != ft {
                                actions.push(ToolbarAction::SetFileType(ft));
                            }
                            ui.close();
                        }
                    });
                },
            );

            status_sep(ui, ui_colors.border.to_color32());
            render_encoding_menu(
                ui,
                doc,
                ui_colors.text_muted.to_color32(),
                prev_pad,
                prev_icon_gap,
                i18n,
                &mut actions,
            );

            if should_show_direction_pill(current_ft, is_rtl, doc_has_rtl, content_direction) {
                status_sep(ui, ui_colors.border.to_color32());
                render_direction_status_pill(
                    ui,
                    content_direction,
                    ui_colors.text_muted.to_color32(),
                    prev_pad,
                    prev_icon_gap,
                    i18n,
                    &mut actions,
                );
            }

            ui.spacing_mut().button_padding = prev_pad;
            ui.spacing_mut().icon_spacing = prev_icon_gap;

            if let Some(status_action) =
                render_update_status_item(ui, update_state, active_palette, i18n)
            {
                actions.push(status_action);
            }

            if is_rtl {
                (ui.cursor().left() - end_edge).max(0.0)
            } else {
                (end_edge - ui.cursor().right()).max(0.0)
            }
        });
        let measured_reserve = start_meta_w + end_resp.inner + 28.0;
        ui.ctx()
            .data_mut(|d| d.insert_temp(reserve_id, measured_reserve));
    });

    actions
}

/// Compact conditional status-bar direction pill (`Auto ▾` / `LTR ▾` / `RTL ▾`) for Markdown files.
fn render_direction_status_pill(
    ui: &mut Ui,
    current: DirHint,
    color: Color32,
    menu_padding: egui::Vec2,
    menu_icon_gap: f32,
    i18n: &I18n,
    actions: &mut Vec<ToolbarAction>,
) {
    let ui_dir = i18n.direction();
    let is_rtl = ui_dir.is_rtl();
    let short_label = match current {
        DirHint::Auto => i18n.t("csv_delimiter.auto"),
        DirHint::Ltr => "LTR",
        DirHint::Rtl => "RTL",
    };
    let text = ui_widget_text(short_label, FontId::proportional(12.5), color, ui_dir);
    let chev = ui_icons::atom(UiIcon::ChevronDown, 11.0, color);
    let button = if is_rtl {
        Button::new((chev, text))
    } else {
        Button::new((text, chev))
    }
    .frame_when_inactive(false)
    .corner_radius(CornerRadius::same(4));
    let (resp, _) = show_menu_button(
        ui,
        button,
        PopupCloseBehavior::CloseOnClick,
        is_rtl,
        |ui| {
            ui.spacing_mut().button_padding = menu_padding;
            ui.spacing_mut().icon_spacing = menu_icon_gap;
            render_direction_menu_items(ui, current, i18n, actions);
        },
    );
    with_tooltip(resp, i18n.t("menu.direction"), ui_dir);
}

/// The status-bar encoding button ("UTF-8 ▾", "Big5 ▾") and its menu: Reopen with Encoding
/// and Save as UTF-8.
fn render_encoding_menu(
    ui: &mut Ui,
    doc: &Document,
    color: Color32,
    menu_padding: egui::Vec2,
    menu_icon_gap: f32,
    i18n: &I18n,
    actions: &mut Vec<ToolbarAction>,
) {
    let ui_dir = i18n.direction();
    let is_rtl = ui_dir.is_rtl();
    let current = doc.encoding();
    let label = current.label_with_bom(doc.has_bom());
    let text = RichText::new(label.as_str()).size(12.5).color(color);
    let chev = ui_icons::atom(UiIcon::ChevronDown, 11.0, color);
    let button = if is_rtl {
        Button::new((chev, text))
    } else {
        Button::new((text, chev))
    }
    .frame_when_inactive(false)
    .corner_radius(CornerRadius::same(4));
    let (resp, _) = show_menu_button(
        ui,
        button,
        PopupCloseBehavior::CloseOnClick,
        is_rtl,
        |ui| {
            ui.spacing_mut().button_padding = menu_padding;
            ui.spacing_mut().icon_spacing = menu_icon_gap;
            ui.set_min_width(180.0);

            let has_path = doc.path.is_some();
            let can_reopen = has_path && !doc.is_dirty();
            let reopen = ui.add_enabled_ui(can_reopen, |ui| {
                ui.menu_button(ui_menu_text(ui, i18n.t("encoding.reopen_with"), ui_dir), |ui| {
                    ui.set_min_width(150.0);
                    for enc in TextEncoding::choices() {
                        if ui.selectable_label(enc == current, enc.label()).clicked() {
                            actions.push(ToolbarAction::ReopenWithEncoding(enc));
                            ui.close();
                        }
                    }
                });
            });
            if !can_reopen {
                let why = if has_path {
                    i18n.t("encoding.reopen_needs_save")
                } else {
                    i18n.t("encoding.reopen_needs_file")
                };
                with_disabled_tooltip(reopen.response, why, ui_dir);
            }

            let plain_utf8 = current == TextEncoding::Utf8 && !doc.has_bom();
            let can_save_utf8 = has_path && !plain_utf8;
            let save_utf8_disabled_reason = if !has_path {
                i18n.t("encoding.reopen_needs_file")
            } else {
                i18n.t("encoding.save_as_utf8_hint")
            };
            let save_resp = ui.add_enabled(
                can_save_utf8,
                Button::new(ui_menu_text(ui, i18n.t("encoding.save_as_utf8"), ui_dir)),
            );
            let save_resp = with_tooltip(save_resp, i18n.t("encoding.save_as_utf8_hint"), ui_dir);
            let save_resp = with_disabled_tooltip(save_resp, save_utf8_disabled_reason, ui_dir);
            if save_resp.clicked() {
                actions.push(ToolbarAction::SaveAsUtf8);
                ui.close();
            }
        },
    );
    let enc_for_tip = if is_rtl {
        bidi::ltr_isolate(&label)
    } else {
        label
    };
    let tip = i18n.tf("encoding.tooltip", &[("encoding", &enc_for_tip)]);
    with_tooltip(resp, &tip, ui_dir);
}

/// Scrollable language list; returns the clicked language.
fn code_lang_list(ui: &mut Ui, current: Option<FileType>) -> Option<CodeLang> {
    let mut picked = None;
    ui.set_min_width(140.0);
    egui::ScrollArea::vertical().max_height(360.0).show(ui, |ui| {
        for &lang in CodeLang::ALL {
            let selected = current == Some(FileType::Code(lang));
            if ui.selectable_label(selected, lang.display_name()).clicked() {
                picked = Some(lang);
            }
        }
    });
    picked
}

fn blend_tint(base: Color32, accent: Color32, alpha: u8) -> Color32 {
    let a = alpha as u16;
    let inv = 255 - a;
    Color32::from_rgb(
        ((base.r() as u16 * inv + accent.r() as u16 * a) / 255) as u8,
        ((base.g() as u16 * inv + accent.g() as u16 * a) / 255) as u8,
        ((base.b() as u16 * inv + accent.b() as u16 * a) / 255) as u8,
    )
}

fn render_update_status_item(
    ui: &mut Ui,
    state: &UpdateState,
    palette: &ThemePalette,
    i18n: &I18n,
) -> Option<ToolbarAction> {
    struct StatusVisual {
        label: String,
        dot_color: Color32,
        text_color: Color32,
        show_spinner: bool,
        clickable: bool,
        tooltip: String,
    }

    let vis = match state {
        UpdateState::Checking { manual: true } => StatusVisual {
            label: i18n.t("update.status_checking").to_owned(),
            dot_color: palette.ui.accent.to_color32(),
            text_color: palette.ui.text_muted.to_color32(),
            show_spinner: true,
            clickable: false,
            tooltip: i18n.t("update.banner_checking").to_owned(),
        },
        UpdateState::UpToDate => StatusVisual {
            label: i18n.t("update.status_up_to_date").to_owned(),
            dot_color: palette.ui.text_muted.to_color32(),
            text_color: palette.ui.text_muted.to_color32(),
            show_spinner: false,
            clickable: true,
            tooltip: i18n.tf("update.toast_up_to_date", &[("version", CURRENT_VERSION)]),
        },
        UpdateState::Available(m) => StatusVisual {
            label: i18n.tf("update.status_available", &[("version", &m.version)]),
            dot_color: palette.ui.accent.to_color32(),
            text_color: palette.ui.accent.to_color32(),
            show_spinner: false,
            clickable: true,
            tooltip: i18n.t("update.status_tooltip").to_owned(),
        },
        UpdateState::Downloading {
            downloaded, total, ..
        } => {
            let label = match total {
                Some(t) if *t > 0 => {
                    let pct = ((*downloaded as f32 / *t as f32).clamp(0.0, 1.0) * 100.0).round()
                        as u32;
                    let pct_str = pct.to_string();
                    i18n.tf("update.status_updating_pct", &[("pct", &pct_str)])
                }
                _ => i18n.t("update.status_updating").to_owned(),
            };
            StatusVisual {
                label,
                dot_color: palette.ui.accent.to_color32(),
                text_color: palette.ui.accent.to_color32(),
                show_spinner: true,
                clickable: true,
                tooltip: i18n.t("update.status_tooltip").to_owned(),
            }
        }
        UpdateState::ReadyToInstall { manifest, .. } => StatusVisual {
            label: i18n.tf("update.status_ready", &[("version", &manifest.version)]),
            dot_color: palette.ui.success.to_color32(),
            text_color: palette.ui.success.to_color32(),
            show_spinner: false,
            clickable: true,
            tooltip: i18n.t("update.status_tooltip").to_owned(),
        },
        UpdateState::Installing { version } => StatusVisual {
            label: i18n.t("update.status_installing").to_owned(),
            dot_color: palette.ui.accent.to_color32(),
            text_color: palette.ui.accent.to_color32(),
            show_spinner: true,
            clickable: true,
            tooltip: i18n.tf("update.banner_installing", &[("version", version)]),
        },
        UpdateState::Succeeded { to_version, .. } => StatusVisual {
            label: i18n.tf("update.status_succeeded", &[("version", to_version)]),
            dot_color: palette.ui.success.to_color32(),
            text_color: palette.ui.success.to_color32(),
            show_spinner: false,
            clickable: true,
            tooltip: i18n.t("update.status_tooltip").to_owned(),
        },
        UpdateState::Error { .. } => StatusVisual {
            label: i18n.t("update.status_failed").to_owned(),
            dot_color: palette.ui.danger.to_color32(),
            text_color: palette.ui.danger.to_color32(),
            show_spinner: false,
            clickable: true,
            tooltip: i18n.t("update.status_tooltip").to_owned(),
        },
        UpdateState::Idle | UpdateState::Checking { manual: false } => {
            return None;
        }
    };

    let ui_dir = i18n.direction();
    let is_rtl = ui_dir.is_rtl();
    status_sep(ui, palette.ui.border.to_color32());

    let mut clicked = false;
    bidi::horizontal_row(ui, is_rtl, |ui| {
        ui.spacing_mut().item_spacing.x = 5.0;
        if vis.show_spinner {
            ui.add(egui::Spinner::new().size(11.0).color(vis.dot_color));
        } else {
            let (dot_rect, _) = ui.allocate_exact_size(vec2(6.0, 12.0), Sense::hover());
            ui.painter().circle_filled(dot_rect.center(), 3.0, vis.dot_color);
        }

        if vis.clickable {
            let btn = Button::new(ui_widget_text(
                &vis.label,
                FontId::proportional(12.0),
                vis.text_color,
                ui_dir,
            ))
            .fill(Color32::TRANSPARENT)
            .stroke(Stroke::NONE)
            .corner_radius(CornerRadius::same(4));
            let prev_pad = ui.spacing().button_padding;
            ui.spacing_mut().button_padding = vec2(3.0, 1.0);
            let resp = with_tooltip(ui.add(btn), &vis.tooltip, ui_dir);
            if resp.clicked() {
                clicked = true;
            }
            ui.spacing_mut().button_padding = prev_pad;
        } else {
            let resp = ui.label(ui_widget_text(
                &vis.label,
                FontId::proportional(12.0),
                vis.text_color,
                ui_dir,
            ));
            with_tooltip(resp, &vis.tooltip, ui_dir);
        }
    });

    clicked.then_some(ToolbarAction::ToggleUpdateStatus)
}

fn status_sep(ui: &mut Ui, color: Color32) {
    let (rect, _) = ui.allocate_exact_size(vec2(2.0, 14.0), Sense::hover());
    ui.painter().vline(
        rect.center().x,
        rect.top() + 1.0..=rect.bottom() - 1.0,
        Stroke::new(1.0, color),
    );
}

/// Render the centered unsaved-changes confirmation modal.
pub fn render_dirty_modal(
    ctx: &egui::Context,
    pending: &PendingAction,
    doc_title: &str,
    palette: &ThemePalette,
    i18n: &I18n,
) -> Option<ModalAction> {
    let mut choice: Option<ModalAction> = None;
    let ui_dir = i18n.direction();
    let is_rtl = ui_dir.is_rtl();

    let frame = Frame::new()
        .fill(palette.ui.bg_elevated.to_color32())
        .stroke(Stroke::new(1.0, palette.ui.border.to_color32()))
        .corner_radius(CornerRadius::same(8))
        .inner_margin(Margin::same(18));

    let modal_resp = Modal::new(Id::unique("mymd_unsaved_changes_modal"))
        .frame(frame)
        .show(ctx, |ui| {
            ui.set_min_width(340.0);
            ui.set_max_width(440.0);

            ui.with_layout(egui::Layout::top_down(bidi::start_align(is_rtl)), |ui| {
                ui.label(ui_widget_text(
                    i18n.t("modal.unsaved_title"),
                    FontId::proportional(17.0),
                    palette.ui.text_primary.to_color32(),
                    ui_dir,
                ));
                ui.add_space(8.0);
                let action_desc = pending.description(i18n);
                let body = i18n.tf(
                    "modal.unsaved_body",
                    &[("title", doc_title), ("action", &action_desc)],
                );
                let wrap_w = ui.available_width().max(300.0);
                ui.add(
                    Label::new(ui_wrapped_widget_text(
                        ui,
                        &body,
                        FontId::proportional(13.5),
                        palette.ui.text_muted.to_color32(),
                        wrap_w,
                        ui_dir,
                    ))
                    .wrap(),
                );
            });
            ui.add_space(16.0);

            ui.with_layout(bidi::opposite_row_layout(is_rtl), |ui| {
                ui.spacing_mut().item_spacing.x = 8.0;

                let save_btn = Button::new(ui_widget_text(
                    i18n.t("modal.save"),
                    FontId::proportional(13.0),
                    palette.ui.accent_text.to_color32(),
                    ui_dir,
                ))
                .min_size(vec2(76.0, 28.0))
                .fill(palette.ui.accent.to_color32())
                .stroke(Stroke::NONE)
                .corner_radius(CornerRadius::same(4));
                if ui.add(save_btn).clicked() {
                    choice = Some(ModalAction::Save);
                }

                let discard_btn = Button::new(ui_widget_text(
                    i18n.t("modal.discard"),
                    FontId::proportional(13.0),
                    palette.ui.danger.to_color32(),
                    ui_dir,
                ))
                .min_size(vec2(76.0, 28.0))
                .fill(palette.ui.bg_panel.to_color32())
                .stroke(Stroke::new(1.0, palette.ui.danger.to_color32()))
                .corner_radius(CornerRadius::same(4));
                if ui.add(discard_btn).clicked() {
                    choice = Some(ModalAction::Discard);
                }

                let cancel_btn = Button::new(ui_widget_text(
                    i18n.t("modal.cancel"),
                    FontId::proportional(13.0),
                    palette.ui.text_primary.to_color32(),
                    ui_dir,
                ))
                .min_size(vec2(76.0, 28.0))
                .fill(palette.ui.bg_panel.to_color32())
                .stroke(Stroke::new(1.0, palette.ui.border.to_color32()))
                .corner_radius(CornerRadius::same(4));
                if ui.add(cancel_btn).clicked() {
                    choice = Some(ModalAction::Cancel);
                }
            });
        });

    if choice.is_none() && modal_resp.should_close() {
        choice = Some(ModalAction::Cancel);
    }

    choice
}

/// Render a confirmation modal before loading a file larger than the warning threshold.
/// Returns `Some(true)` to open anyway, `Some(false)` to cancel.
pub fn render_large_file_modal(
    ctx: &egui::Context,
    file_name: &str,
    size_bytes: u64,
    palette: &ThemePalette,
    i18n: &I18n,
) -> Option<bool> {
    let mut choice: Option<bool> = None;
    let ui_dir = i18n.direction();
    let is_rtl = ui_dir.is_rtl();
    let size_mb = format!("{:.1} MB", size_bytes as f64 / (1024.0 * 1024.0));
    let size_display = if is_rtl {
        bidi::ltr_isolate(&size_mb)
    } else {
        size_mb
    };

    let frame = Frame::new()
        .fill(palette.ui.bg_elevated.to_color32())
        .stroke(Stroke::new(1.0, palette.ui.border.to_color32()))
        .corner_radius(CornerRadius::same(8))
        .inner_margin(Margin::same(18));

    let modal_resp = Modal::new(Id::unique("mymd_large_file_modal"))
        .frame(frame)
        .show(ctx, |ui| {
            ui.set_min_width(340.0);
            ui.set_max_width(440.0);

            ui.with_layout(egui::Layout::top_down(bidi::start_align(is_rtl)), |ui| {
                ui.label(ui_widget_text(
                    i18n.t("modal.large_file_title"),
                    FontId::proportional(17.0),
                    palette.ui.text_primary.to_color32(),
                    ui_dir,
                ));
                ui.add_space(8.0);
                let body = i18n.tf(
                    "modal.large_file_body",
                    &[("name", file_name), ("size", &size_display)],
                );
                let wrap_w = ui.available_width().max(300.0);
                ui.add(
                    Label::new(ui_wrapped_widget_text(
                        ui,
                        &body,
                        FontId::proportional(13.5),
                        palette.ui.text_muted.to_color32(),
                        wrap_w,
                        ui_dir,
                    ))
                    .wrap(),
                );
            });
            ui.add_space(16.0);

            ui.with_layout(bidi::opposite_row_layout(is_rtl), |ui| {
                ui.spacing_mut().item_spacing.x = 8.0;

                let open_btn = Button::new(ui_widget_text(
                    i18n.t("modal.large_file_open"),
                    FontId::proportional(13.0),
                    palette.ui.accent_text.to_color32(),
                    ui_dir,
                ))
                .min_size(vec2(96.0, 28.0))
                .fill(palette.ui.accent.to_color32())
                .stroke(Stroke::NONE)
                .corner_radius(CornerRadius::same(4));
                if ui.add(open_btn).clicked() {
                    choice = Some(true);
                }

                let cancel_btn = Button::new(ui_widget_text(
                    i18n.t("modal.cancel"),
                    FontId::proportional(13.0),
                    palette.ui.text_primary.to_color32(),
                    ui_dir,
                ))
                .min_size(vec2(76.0, 28.0))
                .fill(palette.ui.bg_panel.to_color32())
                .stroke(Stroke::new(1.0, palette.ui.border.to_color32()))
                .corner_radius(CornerRadius::same(4));
                if ui.add(cancel_btn).clicked() {
                    choice = Some(false);
                }
            });
        });

    if choice.is_none() && modal_resp.should_close() {
        choice = Some(false);
    }

    choice
}

/// Non-blocking banner shown when Hot Exit restored unsaved edits onto a file that also changed
/// externally on disk.
pub fn render_disk_conflict_banner(
    ui: &mut Ui,
    file_name: &str,
    palette: &ThemePalette,
    i18n: &I18n,
) -> Option<DiskConflictAction> {
    let mut action = None;
    let ui_dir = i18n.direction();
    let is_rtl = ui_dir.is_rtl();
    let warn = palette.ui.warning.to_color32();
    let bg = palette.ui.bg_elevated.to_color32();
    let text_primary = palette.ui.text_primary.to_color32();

    Frame::new()
        .fill(bg)
        .stroke(Stroke::new(1.0, warn.linear_multiply(0.6)))
        .inner_margin(Margin::symmetric(12, 6))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            bidi::horizontal_wrapped_row(ui, is_rtl, |ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                ui.label(RichText::new("!").strong().size(13.0).color(warn));
                let msg = i18n.tf("session.disk_conflict_banner", &[("name", file_name)]);
                ui.label(ui_widget_text(
                    &msg,
                    FontId::proportional(12.5),
                    text_primary,
                    ui_dir,
                ));
                if ui
                    .small_button(ui_menu_text(ui, i18n.t("session.conflict_compare"), ui_dir))
                    .clicked()
                {
                    action = Some(DiskConflictAction::CompareWithSaved);
                }
                if ui
                    .small_button(ui_menu_text(ui, i18n.t("session.conflict_reload"), ui_dir))
                    .clicked()
                {
                    action = Some(DiskConflictAction::ReloadFromDisk);
                }
                if ui
                    .small_button(ui_menu_text(ui, i18n.t("session.conflict_dismiss"), ui_dir))
                    .clicked()
                {
                    action = Some(DiskConflictAction::Dismiss);
                }
            });
        });
    action
}

/// Render the centered About modal displaying author, MIT license, and Third-Party Notices.
pub fn render_about_modal(
    ctx: &egui::Context,
    active_tab: &mut AboutTab,
    tpn_filter: &mut String,
    update_state: &UpdateState,
    palette: &ThemePalette,
    i18n: &I18n,
) -> Option<AboutModalAction> {
    let mut choice: Option<AboutModalAction> = None;
    let ui_dir = i18n.direction();
    let is_rtl = ui_dir.is_rtl();

    let frame = Frame::new()
        .fill(palette.ui.bg_elevated.to_color32())
        .stroke(Stroke::new(1.0, palette.ui.border.to_color32()))
        .corner_radius(CornerRadius::same(8))
        .inner_margin(Margin::same(18));

    let modal_resp = Modal::new(Id::unique("mymd_about_modal"))
        .frame(frame)
        .show(ctx, |ui| {
            ui.set_min_width(520.0);
            ui.set_max_width(640.0);

            // Header: title + version badge
            bidi::horizontal_row(ui, is_rtl, |ui| {
                ui.label(ui_widget_text(
                    i18n.t("about.title"),
                    FontId::proportional(18.0),
                    palette.ui.text_primary.to_color32(),
                    ui_dir,
                ));
                ui.add_space(6.0);
                let version_text = i18n.tf("about.version", &[("version", APP_VERSION)]);
                Frame::new()
                    .fill(palette.ui.bg_panel.to_color32())
                    .stroke(Stroke::new(1.0, palette.ui.border.to_color32()))
                    .corner_radius(CornerRadius::same(10))
                    .inner_margin(Margin::symmetric(8, 2))
                    .show(ui, |ui| {
                        ui.label(ui_widget_text(
                            &version_text,
                            FontId::proportional(11.5),
                            palette.ui.accent.to_color32(),
                            ui_dir,
                        ));
                    });
            });

            ui.add_space(6.0);
            bidi::horizontal_wrapped_row(ui, is_rtl, |ui| {
                ui.spacing_mut().item_spacing.x = 12.0;
                let author_text = i18n.tf("about.author", &[("author", APP_AUTHOR)]);
                ui.label(ui_widget_text(
                    &author_text,
                    FontId::proportional(13.0),
                    palette.ui.text_primary.to_color32(),
                    ui_dir,
                ));
                ui.label(
                    RichText::new("·")
                        .size(13.0)
                        .color(palette.ui.text_muted.to_color32()),
                );
                let lic_text = i18n.tf("about.license_label", &[("license", APP_LICENSE_NAME)]);
                ui.label(ui_widget_text(
                    &lic_text,
                    FontId::proportional(13.0),
                    palette.ui.text_muted.to_color32(),
                    ui_dir,
                ));
            });

            ui.add_space(12.0);

            // Tab switcher: License | Third-Party Notices
            bidi::horizontal_row(ui, is_rtl, |ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                for (tab, key) in [
                    (AboutTab::License, "about.tab_license"),
                    (AboutTab::ThirdPartyNotices, "about.tab_tpn"),
                ] {
                    let is_active = *active_tab == tab;
                    let (fill, fg, stroke_col) = if is_active {
                        (
                            palette.ui.accent.to_color32(),
                            palette.ui.accent_text.to_color32(),
                            palette.ui.accent.to_color32(),
                        )
                    } else {
                        (
                            palette.ui.bg_panel.to_color32(),
                            palette.ui.text_primary.to_color32(),
                            palette.ui.border.to_color32(),
                        )
                    };
                    let btn = Button::new(ui_widget_text(
                        i18n.t(key),
                        FontId::proportional(12.5),
                        fg,
                        ui_dir,
                    ))
                    .min_size(vec2(0.0, 28.0))
                    .fill(fill)
                    .stroke(Stroke::new(1.0, stroke_col))
                    .corner_radius(CornerRadius::same(5));
                    if ui.add(btn).clicked() {
                        *active_tab = tab;
                    }
                }
            });

            ui.add_space(8.0);

            // Optional filter bar for Third-Party Notices
            if *active_tab == AboutTab::ThirdPartyNotices {
                bidi::horizontal_row(ui, is_rtl, |ui| {
                    let hint = ui_widget_text(
                        i18n.t("about.filter_tpn_hint"),
                        FontId::proportional(12.5),
                        palette.ui.text_muted.to_color32(),
                        ui_dir,
                    );
                    ui.add(
                        egui::TextEdit::singleline(tpn_filter)
                            .hint_text(hint)
                            .align(bidi::start_align2(is_rtl))
                            .desired_width(ui.available_width() - 32.0),
                    );
                    if !tpn_filter.is_empty()
                        && ui
                            .add(
                                Button::new(ui_icons::atom(
                                    UiIcon::Close,
                                    12.0,
                                    palette.ui.text_primary.to_color32(),
                                ))
                                .min_size(vec2(22.0, 22.0)),
                            )
                            .clicked()
                    {
                        tpn_filter.clear();
                    }
                });
                ui.add_space(6.0);
            }

            // Scrollable text viewer card (English legal notices remain LTR)
            let text_frame = Frame::new()
                .fill(palette.ui.bg_panel.to_color32())
                .stroke(Stroke::new(1.0, palette.ui.border.to_color32()))
                .corner_radius(CornerRadius::same(6))
                .inner_margin(Margin::same(12));

            text_frame.show(ui, |ui| {
                let scroll_h = if *active_tab == AboutTab::ThirdPartyNotices {
                    290.0
                } else {
                    320.0
                };
                ScrollArea::vertical()
                    .id_salt(("mymd_about_scroll", *active_tab as u8))
                    .max_height(scroll_h)
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        ui.set_min_width(ui.available_width());
                        match *active_tab {
                            AboutTab::License => {
                                ui.add(
                                    Label::new(
                                        RichText::new(LICENSE_TEXT)
                                            .font(FontId::monospace(12.0))
                                            .color(palette.ui.text_primary.to_color32()),
                                    )
                                    .wrap()
                                    .selectable(true),
                                );
                            }
                            AboutTab::ThirdPartyNotices => {
                                let query = tpn_filter.trim().to_lowercase();
                                let display: std::borrow::Cow<'_, str> = if query.is_empty() {
                                    std::borrow::Cow::Borrowed(THIRD_PARTY_NOTICES_TEXT)
                                } else {
                                    let filtered = THIRD_PARTY_NOTICES_TEXT
                                        .lines()
                                        .filter(|line| line.to_lowercase().contains(&query))
                                        .collect::<Vec<_>>()
                                        .join("\n");
                                    std::borrow::Cow::Owned(filtered)
                                };
                                ui.add(
                                    Label::new(
                                        RichText::new(display.as_ref())
                                            .font(FontId::monospace(11.5))
                                            .color(palette.ui.text_primary.to_color32()),
                                    )
                                    .wrap()
                                    .selectable(true),
                                );
                            }
                        }
                    });
            });

            ui.add_space(14.0);

            // Footer buttons (primary confirm leftmost at trailing edge in RTL)
            ui.with_layout(bidi::opposite_row_layout(is_rtl), |ui| {
                ui.spacing_mut().item_spacing.x = 8.0;

                let close_btn = Button::new(ui_widget_text(
                    i18n.t("about.close"),
                    FontId::proportional(13.0),
                    palette.ui.accent_text.to_color32(),
                    ui_dir,
                ))
                .min_size(vec2(80.0, 28.0))
                .fill(palette.ui.accent.to_color32())
                .stroke(Stroke::NONE)
                .corner_radius(CornerRadius::same(4));
                if ui.add(close_btn).clicked() {
                    choice = Some(AboutModalAction::Close);
                }

                let (copy_key, copy_action) = match *active_tab {
                    AboutTab::License => ("about.copy_license", AboutModalAction::CopyLicense),
                    AboutTab::ThirdPartyNotices => ("about.copy_tpn", AboutModalAction::CopyTpn),
                };
                let copy_btn = Button::new(ui_widget_text(
                    i18n.t(copy_key),
                    FontId::proportional(13.0),
                    palette.ui.text_primary.to_color32(),
                    ui_dir,
                ))
                .min_size(vec2(96.0, 28.0))
                .fill(palette.ui.bg_panel.to_color32())
                .stroke(Stroke::new(1.0, palette.ui.border.to_color32()))
                .corner_radius(CornerRadius::same(4));
                if ui.add(copy_btn).clicked() {
                    choice = Some(copy_action);
                }

                let (check_text, check_enabled) = match update_state {
                    UpdateState::Checking { .. } => (i18n.t("update.checking_short"), false),
                    UpdateState::Downloading { .. } | UpdateState::Installing { .. } => {
                        (i18n.t("update.updating_short"), false)
                    }
                    _ => (i18n.t("update.btn_check"), true),
                };
                let check_btn = Button::new(ui_widget_text(
                    check_text,
                    FontId::proportional(13.0),
                    palette.ui.text_primary.to_color32(),
                    ui_dir,
                ))
                .min_size(vec2(116.0, 28.0))
                .fill(palette.ui.bg_panel.to_color32())
                .stroke(Stroke::new(1.0, palette.ui.border.to_color32()))
                .corner_radius(CornerRadius::same(4));
                if ui.add_enabled(check_enabled, check_btn).clicked() {
                    choice = Some(AboutModalAction::CheckForUpdates);
                }
            });
        });

    if choice.is_none() && modal_resp.should_close() {
        choice = Some(AboutModalAction::Close);
    }

    choice
}

/// Whether the floating Zen Mode HUD pill should be shown at full visibility.
pub fn zen_hud_should_be_visible(
    entered_elapsed_secs: Option<f32>,
    pointer_pos: Option<egui::Pos2>,
    viewport_top: f32,
    last_pill_rect: Option<Rect>,
) -> bool {
    if entered_elapsed_secs.is_some_and(|e| e < ZEN_HUD_INTRO_SECS) {
        return true;
    }
    if let Some(pos) = pointer_pos {
        if pos.y <= viewport_top + ZEN_HUD_TOP_STRIP_H {
            return true;
        }
        if last_pill_rect.is_some_and(|r| r.expand(8.0).contains(pos)) {
            return true;
        }
    }
    false
}

/// Render the auto-fading floating Zen Mode HUD pill anchored top-end (`Order::Foreground`).
pub fn render_zen_hud_pill(
    ctx: &egui::Context,
    entered_at: Option<Instant>,
    palette: &ThemePalette,
    i18n: &I18n,
) -> Option<ZenHudAction> {
    let ui_dir = i18n.direction();
    let is_rtl = ui_dir.is_rtl();
    let pill_rect_id = Id::unique("mymd_zen_hud_rect");
    let alpha_id = Id::unique("mymd_zen_hud_alpha");
    let last_pill_rect = ctx.data(|d| d.get_temp::<Rect>(pill_rect_id));
    let pointer_pos = ctx.input(|i| i.pointer.hover_pos().or_else(|| i.pointer.interact_pos()));
    let viewport_top = ctx.content_rect().top();
    let elapsed = entered_at.map(|t| t.elapsed().as_secs_f32());

    if let Some(secs) = elapsed
        && secs < ZEN_HUD_INTRO_SECS
    {
        ctx.request_repaint_after(std::time::Duration::from_secs_f32(
            (ZEN_HUD_INTRO_SECS - secs).max(0.016),
        ));
    }

    let want_visible =
        zen_hud_should_be_visible(elapsed, pointer_pos, viewport_top, last_pill_rect);
    let target_alpha = if want_visible { 1.0 } else { 0.0 };
    let anim_time = if elapsed.is_some_and(|e| e < 0.08) {
        0.0
    } else if want_visible {
        0.16
    } else {
        0.26
    };
    let alpha = ctx.animate_value_with_time(alpha_id, target_alpha, anim_time);

    if alpha <= 0.01 {
        return None;
    }

    let mut action = None;
    let bg = palette.ui.bg_elevated.to_color32().gamma_multiply(alpha);
    let border = palette.ui.border.to_color32().gamma_multiply(alpha);
    let text_primary = palette.ui.text_primary.to_color32().gamma_multiply(alpha);
    let shadow = match palette.mode {
        ThemeMode::Dark => egui::Shadow {
            offset: [0, 4],
            blur: 14,
            spread: 0,
            color: Color32::from_black_alpha((96.0 * alpha).round() as u8),
        },
        ThemeMode::Light => egui::Shadow {
            offset: [0, 4],
            blur: 12,
            spread: 0,
            color: Color32::from_black_alpha((28.0 * alpha).round() as u8),
        },
    };

    let anchor_align = bidi::top_corner_align2(is_rtl, true);
    let anchor_offset = if is_rtl {
        vec2(ZEN_HUD_INSET, ZEN_HUD_INSET)
    } else {
        vec2(-ZEN_HUD_INSET, ZEN_HUD_INSET)
    };

    let area_resp = egui::Area::new(Id::unique("mymd_zen_hud_pill"))
        .order(Order::Foreground)
        .anchor(anchor_align, anchor_offset)
        .interactable(alpha >= 0.2)
        .show(ctx, |ui| {
            Frame::new()
                .fill(bg)
                .stroke(Stroke::new(1.0, border))
                .corner_radius(CornerRadius::same(18))
                .inner_margin(Margin::symmetric(8, 4))
                .shadow(shadow)
                .show(ui, |ui| {
                    // LTR: [Sun/Moon | ZenExit + Exit Zen (Esc)]
                    // RTL: [Exit Zen (Esc) + ZenExit | Sun/Moon]
                    bidi::horizontal_row(ui, is_rtl, |ui| {
                        ui.spacing_mut().item_spacing.x = 6.0;

                        // Quick Light/Dark mode toggle
                        let (mode_icon, mode_tooltip) = match palette.mode {
                            ThemeMode::Dark => {
                                (ToolbarIcon::Sun, i18n.t("toolbar.switch_to_light"))
                            }
                            ThemeMode::Light => {
                                (ToolbarIcon::Moon, i18n.t("toolbar.switch_to_dark"))
                            }
                        };
                        let (mode_rect, mode_resp) =
                            ui.allocate_exact_size(vec2(24.0, 24.0), Sense::click());
                        if ui.is_rect_visible(mode_rect) {
                            if mode_resp.is_pointer_button_down_on() {
                                ui.painter().rect_filled(
                                    mode_rect,
                                    CornerRadius::same(12),
                                    palette.ui.selection_bg.to_color32().gamma_multiply(alpha),
                                );
                            } else if mode_resp.hovered() {
                                ui.painter().rect_filled(
                                    mode_rect,
                                    CornerRadius::same(12),
                                    palette.ui.hover_bg.to_color32().gamma_multiply(alpha),
                                );
                            }
                            paint_toolbar_icon(
                                ui.painter(),
                                Rect::from_center_size(mode_rect.center(), Vec2::splat(14.0)),
                                mode_icon,
                                text_primary,
                                is_rtl,
                            );
                        }
                        if with_tooltip(mode_resp, mode_tooltip, ui_dir).clicked() {
                            action = Some(ZenHudAction::ToggleThemeMode);
                        }

                        // Subtle divider
                        let (sep_rect, _) =
                            ui.allocate_exact_size(vec2(1.0, 16.0), Sense::hover());
                        ui.painter().vline(
                            sep_rect.center().x,
                            sep_rect.y_range(),
                            Stroke::new(1.0, border.gamma_multiply(0.75)),
                        );

                        // Exit Zen (Esc) button with collapse-corners SVG icon
                        let exit_label = i18n.t("zen.exit_button");
                        let font = FontId::proportional(12.0);
                        let galley = ui_galley(ui, exit_label, font, text_primary, ui_dir);
                        let icon_sz = 13.5;
                        let pad_x = 8.0;
                        let gap = 5.0;
                        let exit_w = (pad_x * 2.0 + icon_sz + gap + galley.size().x).ceil();
                        let (exit_rect, exit_resp) =
                            ui.allocate_exact_size(vec2(exit_w, 24.0), Sense::click());
                        if ui.is_rect_visible(exit_rect) {
                            if exit_resp.is_pointer_button_down_on() {
                                ui.painter().rect_filled(
                                    exit_rect,
                                    CornerRadius::same(12),
                                    palette.ui.selection_bg.to_color32().gamma_multiply(alpha),
                                );
                            } else if exit_resp.hovered() {
                                ui.painter().rect_filled(
                                    exit_rect,
                                    CornerRadius::same(12),
                                    palette.ui.hover_bg.to_color32().gamma_multiply(alpha),
                                );
                            }
                            let cy = exit_rect.center().y;
                            let icon_cx =
                                bidi::inline_start_x(exit_rect, pad_x + icon_sz * 0.5, is_rtl);
                            ui_icons::paint(
                                ui,
                                UiIcon::ZenExit,
                                pos2(icon_cx, cy),
                                icon_sz,
                                text_primary,
                            );
                            let text_x = if is_rtl {
                                exit_rect.right() - pad_x - icon_sz - gap - galley.size().x
                            } else {
                                exit_rect.left() + pad_x + icon_sz + gap
                            };
                            ui.painter().galley(
                                pos2(text_x, cy - galley.size().y * 0.5),
                                galley,
                                text_primary,
                            );
                        }
                        if with_tooltip(exit_resp, i18n.t("zen.exit_tooltip"), ui_dir).clicked() {
                            action = Some(ZenHudAction::ExitZen);
                        }
                    });
                });
        });

    ctx.data_mut(|d| d.insert_temp(pill_rect_id, area_resp.response.rect));
    action
}

/// Render bottom-end auto-fading toast notification cards and prune expired entries.
pub fn render_toasts(
    ctx: &egui::Context,
    toasts: &mut Vec<ToastNotification>,
    bottom_offset: f32,
    palette: &ThemePalette,
    ui_dir: TextDir,
) {
    toasts.retain(|t| t.elapsed_secs() < TOAST_LIFETIME_SECS);
    if toasts.is_empty() {
        return;
    }

    ctx.request_repaint();
    let is_rtl = ui_dir.is_rtl();
    let anchor_align = bidi::bottom_corner_align2(is_rtl, true);
    let anchor_offset = if is_rtl {
        vec2(16.0, -38.0 - bottom_offset)
    } else {
        vec2(-16.0, -38.0 - bottom_offset)
    };

    egui::Area::new(Id::unique("mymd_toast_overlay"))
        .order(Order::Tooltip)
        .anchor(anchor_align, anchor_offset)
        .interactable(false)
        .show(ctx, |ui| {
            ui.spacing_mut().item_spacing.y = 6.0;
            for toast in toasts.iter() {
                let alpha = toast.opacity();
                let accent = match toast.level {
                    ToastLevel::Info => palette.ui.accent.to_color32(),
                    ToastLevel::Success => palette.ui.success.to_color32(),
                    ToastLevel::Warning => palette.ui.warning.to_color32(),
                    ToastLevel::Error => palette.ui.danger.to_color32(),
                };
                let bg = palette
                    .ui
                    .bg_elevated
                    .to_color32()
                    .gamma_multiply(alpha);
                let border = palette.ui.border.to_color32().gamma_multiply(alpha);
                let text = palette.ui.text_primary.to_color32().gamma_multiply(alpha);
                let accent_alpha = accent.gamma_multiply(alpha);

                Frame::new()
                    .fill(bg)
                    .stroke(Stroke::new(1.0, border))
                    .corner_radius(CornerRadius::same(6))
                    .inner_margin(Margin::symmetric(12, 8))
                    .show(ui, |ui| {
                        ui.set_max_width(340.0);
                        bidi::horizontal_row(ui, is_rtl, |ui| {
                            let (dot_rect, _) =
                                ui.allocate_exact_size(vec2(8.0, 14.0), Sense::hover());
                            ui.painter().circle_filled(dot_rect.center(), 4.0, accent_alpha);
                            let wrap_w = (340.0_f32 - 24.0 - 16.0).max(120.0);
                            ui.add(
                                Label::new(ui_wrapped_widget_text(
                                    ui,
                                    &toast.message,
                                    FontId::proportional(12.5),
                                    text,
                                    wrap_w,
                                    ui_dir,
                                ))
                                .wrap(),
                            );
                        });
                    });
            }
        });
}

fn render_status_badge(
    ui: &mut Ui,
    label: &str,
    color: Color32,
    bg_base: Color32,
    ui_dir: TextDir,
) {
    let fill = blend_tint(bg_base, color, 38);
    Frame::new()
        .fill(fill)
        .stroke(Stroke::new(1.0, color.linear_multiply(0.65)))
        .corner_radius(CornerRadius::same(8))
        .inner_margin(Margin::symmetric(6, 1))
        .show(ui, |ui| {
            ui.label(ui_widget_text(label, FontId::proportional(10.5), color, ui_dir));
        });
}

/// Render a subtle, interactive floating toast card anchored bottom-end above the status bar
/// for update states that require actions or detailed information (available, downloading,
/// ready to install, installing, post-update confirmation, or error details).
///
/// Returns `(action, card_height_px)` so standard auto-fading toasts stack cleanly above it.
pub fn render_update_toast(
    ctx: &egui::Context,
    state: &UpdateState,
    palette: &ThemePalette,
    i18n: &I18n,
) -> (Option<UpdateToastAction>, f32) {
    if !matches!(
        state,
        UpdateState::Available(_)
            | UpdateState::Downloading { .. }
            | UpdateState::ReadyToInstall { .. }
            | UpdateState::Installing { .. }
            | UpdateState::Succeeded { .. }
            | UpdateState::Error { .. }
    ) {
        return (None, 0.0);
    }

    let ui_dir = i18n.direction();
    let is_rtl = ui_dir.is_rtl();
    let accent_color = match state {
        UpdateState::ReadyToInstall { .. } | UpdateState::Succeeded { .. } => {
            palette.ui.success.to_color32()
        }
        UpdateState::Error { .. } => palette.ui.danger.to_color32(),
        _ => palette.ui.accent.to_color32(),
    };
    let border_color = blend_tint(palette.ui.border.to_color32(), accent_color, 85);

    let mut action: Option<UpdateToastAction> = None;
    let anchor_align = bidi::bottom_corner_align2(is_rtl, true);
    let anchor_offset = if is_rtl {
        vec2(16.0, -38.0)
    } else {
        vec2(-16.0, -38.0)
    };

    let area_resp = egui::Area::new(Id::unique("mymd_update_toast_card"))
        .order(Order::Foreground)
        .anchor(anchor_align, anchor_offset)
        .interactable(true)
        .show(ctx, |ui| {
            Frame::new()
                .fill(palette.ui.bg_elevated.to_color32())
                .stroke(Stroke::new(1.0, border_color))
                .corner_radius(CornerRadius::same(8))
                .inner_margin(Margin::symmetric(12, 10))
                .shadow(egui::Shadow {
                    offset: [0, 3],
                    blur: 10,
                    spread: 0,
                    color: Color32::from_black_alpha(45),
                })
                .show(ui, |ui| {
                    ui.set_min_width(280.0);
                    ui.set_max_width(360.0);
                    ui.spacing_mut().item_spacing = vec2(6.0, 6.0);

                    let (badge_key, show_spinner, allow_close) = match state {
                        UpdateState::Available(_) => ("update.badge_available", false, true),
                        UpdateState::Downloading { .. } => ("update.badge_updating", true, true),
                        UpdateState::ReadyToInstall { .. } => ("update.badge_ready", false, true),
                        UpdateState::Installing { .. } => ("update.badge_updating", true, false),
                        UpdateState::Succeeded { .. } => ("update.badge_success", false, true),
                        UpdateState::Error { .. } => ("update.badge_failed", false, true),
                        _ => unreachable!(),
                    };

                    // Header row: [spinner?] [badge] ... [×] (mirrored in RTL so × is on left edge)
                    bidi::horizontal_row(ui, is_rtl, |ui| {
                        if show_spinner {
                            ui.add(egui::Spinner::new().size(13.0).color(accent_color));
                        }
                        render_status_badge(
                            ui,
                            i18n.t(badge_key),
                            accent_color,
                            palette.ui.bg_panel.to_color32(),
                            ui_dir,
                        );

                        if allow_close {
                            ui.with_layout(bidi::opposite_row_layout(is_rtl), |ui| {
                                let close_resp = ui_icons::ghost_button(
                                    ui,
                                    UiIcon::Close,
                                    12.5,
                                    vec2(20.0, 20.0),
                                    palette,
                                );
                                if with_tooltip(close_resp, i18n.t("about.close"), ui_dir).clicked()
                                {
                                    action = Some(UpdateToastAction::Dismiss);
                                }
                            });
                        }
                    });

                    let wrap_w = ui.available_width().max(240.0);
                    let text_primary = palette.ui.text_primary.to_color32();

                    // Body + action buttons per state
                    match state {
                        UpdateState::Available(manifest) => {
                            let size_str = if manifest.size_bytes > 0 {
                                let formatted = format_bytes(manifest.size_bytes);
                                if is_rtl {
                                    format!(" ({})", bidi::ltr_isolate(&formatted))
                                } else {
                                    format!(" ({formatted})")
                                }
                            } else {
                                String::new()
                            };
                            let msg = i18n.tf(
                                "update.banner_available",
                                &[("version", &manifest.version), ("size", &size_str)],
                            );
                            ui.with_layout(
                                egui::Layout::top_down(bidi::start_align(is_rtl)),
                                |ui| {
                                    ui.add(
                                        Label::new(ui_wrapped_widget_text(
                                            ui,
                                            &msg,
                                            FontId::proportional(12.5),
                                            text_primary,
                                            wrap_w,
                                            ui_dir,
                                        ))
                                        .wrap(),
                                    );
                                },
                            );

                            ui.horizontal_wrapped(|ui| {
                                let dl_btn = Button::new(ui_widget_text(
                                    i18n.t("update.btn_download"),
                                    FontId::proportional(12.0),
                                    palette.ui.accent_text.to_color32(),
                                    ui_dir,
                                ))
                                .min_size(vec2(0.0, 24.0))
                                .fill(palette.ui.accent.to_color32())
                                .stroke(Stroke::NONE)
                                .corner_radius(CornerRadius::same(4));
                                if ui.add(dl_btn).clicked() {
                                    action = Some(UpdateToastAction::Download);
                                }

                                if !manifest.notes.trim().is_empty() {
                                    let notes_btn = Button::new(ui_widget_text(
                                        i18n.t("update.btn_notes"),
                                        FontId::proportional(12.0),
                                        text_primary,
                                        ui_dir,
                                    ))
                                    .min_size(vec2(0.0, 24.0))
                                    .fill(palette.ui.bg_panel.to_color32())
                                    .stroke(Stroke::new(1.0, palette.ui.border.to_color32()))
                                    .corner_radius(CornerRadius::same(4));
                                    if ui.add(notes_btn).clicked() {
                                        action = Some(UpdateToastAction::ShowNotes);
                                    }
                                }

                                let skip_btn = Button::new(ui_widget_text(
                                    i18n.t("update.btn_skip"),
                                    FontId::proportional(12.0),
                                    palette.ui.text_muted.to_color32(),
                                    ui_dir,
                                ))
                                .min_size(vec2(0.0, 24.0))
                                .fill(Color32::TRANSPARENT)
                                .stroke(Stroke::NONE);
                                if ui.add(skip_btn).clicked() {
                                    action = Some(UpdateToastAction::SkipVersion);
                                }
                            });
                        }
                        UpdateState::Downloading {
                            manifest,
                            downloaded,
                            total,
                        } => {
                            let title = i18n.tf(
                                "update.banner_downloading",
                                &[("version", &manifest.version)],
                            );
                            ui.with_layout(
                                egui::Layout::top_down(bidi::start_align(is_rtl)),
                                |ui| {
                                    ui.add(
                                        Label::new(ui_wrapped_widget_text(
                                            ui,
                                            &title,
                                            FontId::proportional(12.5),
                                            text_primary,
                                            wrap_w,
                                            ui_dir,
                                        ))
                                        .wrap(),
                                    );
                                },
                            );

                            let (fraction, progress_label) = match total {
                                Some(total_bytes) if *total_bytes > 0 => {
                                    let frac =
                                        (*downloaded as f32 / *total_bytes as f32).clamp(0.0, 1.0);
                                    let pct = (frac * 100.0).round() as u32;
                                    let label = format!(
                                        "{} / {} ({pct}%)",
                                        format_bytes(*downloaded),
                                        format_bytes(*total_bytes)
                                    );
                                    (frac, label)
                                }
                                _ => (0.0, format_bytes(*downloaded)),
                            };

                            let bar = egui::ProgressBar::new(fraction)
                                .desired_width(ui.available_width())
                                .desired_height(16.0)
                                .fill(palette.ui.accent.to_color32())
                                .text(
                                    RichText::new(progress_label)
                                        .size(11.0)
                                        .color(text_primary),
                                )
                                .animate(total.is_none());
                            ui.add(bar);

                            ui.horizontal(|ui| {
                                let cancel_btn = Button::new(ui_widget_text(
                                    i18n.t("modal.cancel"),
                                    FontId::proportional(12.0),
                                    text_primary,
                                    ui_dir,
                                ))
                                .min_size(vec2(0.0, 24.0))
                                .fill(palette.ui.bg_panel.to_color32())
                                .stroke(Stroke::new(1.0, palette.ui.border.to_color32()))
                                .corner_radius(CornerRadius::same(4));
                                if ui.add(cancel_btn).clicked() {
                                    action = Some(UpdateToastAction::CancelDownload);
                                }
                            });
                        }
                        UpdateState::ReadyToInstall { manifest, msi_path } => {
                            let msg = i18n
                                .tf("update.banner_ready", &[("version", &manifest.version)]);
                            ui.with_layout(
                                egui::Layout::top_down(bidi::start_align(is_rtl)),
                                |ui| {
                                    ui.add(
                                        Label::new(ui_wrapped_widget_text(
                                            ui,
                                            &msg,
                                            FontId::proportional(12.5),
                                            text_primary,
                                            wrap_w,
                                            ui_dir,
                                        ))
                                        .wrap(),
                                    );
                                },
                            );

                            ui.horizontal_wrapped(|ui| {
                                let install_btn = Button::new(ui_widget_text(
                                    i18n.t("update.btn_install"),
                                    FontId::proportional(12.0),
                                    palette.ui.accent_text.to_color32(),
                                    ui_dir,
                                ))
                                .min_size(vec2(0.0, 24.0))
                                .fill(palette.ui.success.to_color32())
                                .stroke(Stroke::NONE)
                                .corner_radius(CornerRadius::same(4));
                                if ui.add(install_btn).clicked() {
                                    action = Some(UpdateToastAction::Install(msi_path.clone()));
                                }

                                if !manifest.notes.trim().is_empty() {
                                    let notes_btn = Button::new(ui_widget_text(
                                        i18n.t("update.btn_notes"),
                                        FontId::proportional(12.0),
                                        text_primary,
                                        ui_dir,
                                    ))
                                    .min_size(vec2(0.0, 24.0))
                                    .fill(palette.ui.bg_panel.to_color32())
                                    .stroke(Stroke::new(1.0, palette.ui.border.to_color32()))
                                    .corner_radius(CornerRadius::same(4));
                                    if ui.add(notes_btn).clicked() {
                                        action = Some(UpdateToastAction::ShowNotes);
                                    }
                                }

                                let later_btn = Button::new(ui_widget_text(
                                    i18n.t("update.btn_later"),
                                    FontId::proportional(12.0),
                                    palette.ui.text_muted.to_color32(),
                                    ui_dir,
                                ))
                                .min_size(vec2(0.0, 24.0))
                                .fill(Color32::TRANSPARENT)
                                .stroke(Stroke::NONE);
                                if ui.add(later_btn).clicked() {
                                    action = Some(UpdateToastAction::Dismiss);
                                }
                            });
                        }
                        UpdateState::Installing { version } => {
                            let msg = i18n.tf("update.banner_installing", &[("version", version)]);
                            ui.with_layout(
                                egui::Layout::top_down(bidi::start_align(is_rtl)),
                                |ui| {
                                    ui.add(
                                        Label::new(ui_wrapped_widget_text(
                                            ui,
                                            &msg,
                                            FontId::proportional(12.5),
                                            text_primary,
                                            wrap_w,
                                            ui_dir,
                                        ))
                                        .wrap(),
                                    );
                                },
                            );
                        }
                        UpdateState::Succeeded {
                            from_version,
                            to_version,
                            notes,
                        } => {
                            let msg = i18n.tf(
                                "update.banner_succeeded",
                                &[("from", from_version), ("to", to_version)],
                            );
                            ui.with_layout(
                                egui::Layout::top_down(bidi::start_align(is_rtl)),
                                |ui| {
                                    ui.add(
                                        Label::new(ui_wrapped_widget_text(
                                            ui,
                                            &msg,
                                            FontId::proportional(12.5),
                                            text_primary,
                                            wrap_w,
                                            ui_dir,
                                        ))
                                        .wrap(),
                                    );
                                },
                            );

                            if !notes.trim().is_empty() {
                                ui.horizontal(|ui| {
                                    let notes_btn = Button::new(ui_widget_text(
                                        i18n.t("update.btn_notes"),
                                        FontId::proportional(12.0),
                                        text_primary,
                                        ui_dir,
                                    ))
                                    .min_size(vec2(0.0, 24.0))
                                    .fill(palette.ui.bg_panel.to_color32())
                                    .stroke(Stroke::new(1.0, palette.ui.border.to_color32()))
                                    .corner_radius(CornerRadius::same(4));
                                    if ui.add(notes_btn).clicked() {
                                        action = Some(UpdateToastAction::ShowNotes);
                                    }
                                });
                            }
                        }
                        UpdateState::Error {
                            message,
                            retry_manifest,
                        } => {
                            let msg = i18n.tf("update.banner_error", &[("err", message)]);
                            ui.with_layout(
                                egui::Layout::top_down(bidi::start_align(is_rtl)),
                                |ui| {
                                    ui.add(
                                        Label::new(ui_wrapped_widget_text(
                                            ui,
                                            &msg,
                                            FontId::proportional(12.5),
                                            text_primary,
                                            wrap_w,
                                            ui_dir,
                                        ))
                                        .wrap(),
                                    );
                                },
                            );

                            ui.horizontal(|ui| {
                                let retry_btn = Button::new(ui_widget_text(
                                    i18n.t("update.btn_retry"),
                                    FontId::proportional(12.0),
                                    text_primary,
                                    ui_dir,
                                ))
                                .min_size(vec2(0.0, 24.0))
                                .fill(palette.ui.bg_panel.to_color32())
                                .stroke(Stroke::new(1.0, palette.ui.border.to_color32()))
                                .corner_radius(CornerRadius::same(4));
                                if ui.add(retry_btn).clicked() {
                                    action = Some(if retry_manifest.is_some() {
                                        UpdateToastAction::Download
                                    } else {
                                        UpdateToastAction::RetryCheck
                                    });
                                }

                                let dismiss_btn = Button::new(ui_widget_text(
                                    i18n.t("about.close"),
                                    FontId::proportional(12.0),
                                    palette.ui.text_muted.to_color32(),
                                    ui_dir,
                                ))
                                .min_size(vec2(0.0, 24.0))
                                .fill(Color32::TRANSPARENT)
                                .stroke(Stroke::NONE);
                                if ui.add(dismiss_btn).clicked() {
                                    action = Some(UpdateToastAction::Dismiss);
                                }
                            });
                        }
                        _ => {}
                    }
                });
        });

    (action, area_resp.response.rect.height())
}

/// Render a simple modal displaying release notes for an available or newly installed update.
pub fn render_update_notes_modal(
    ctx: &egui::Context,
    version: &str,
    notes: &str,
    show_download_btn: bool,
    palette: &ThemePalette,
    i18n: &I18n,
) -> Option<UpdateToastAction> {
    let mut choice: Option<UpdateToastAction> = None;
    let ui_dir = i18n.direction();
    let is_rtl = ui_dir.is_rtl();

    let frame = Frame::new()
        .fill(palette.ui.bg_elevated.to_color32())
        .stroke(Stroke::new(1.0, palette.ui.border.to_color32()))
        .corner_radius(CornerRadius::same(8))
        .inner_margin(Margin::same(18));

    let modal_resp = Modal::new(Id::unique("mymd_update_notes_modal"))
        .frame(frame)
        .show(ctx, |ui| {
            ui.set_min_width(440.0);
            ui.set_max_width(560.0);

            ui.with_layout(egui::Layout::top_down(bidi::start_align(is_rtl)), |ui| {
                let title = i18n.tf("update.notes_title", &[("version", version)]);
                ui.label(ui_widget_text(
                    &title,
                    FontId::proportional(16.0),
                    palette.ui.text_primary.to_color32(),
                    ui_dir,
                ));
            });
            ui.add_space(10.0);

            Frame::new()
                .fill(palette.ui.bg_panel.to_color32())
                .stroke(Stroke::new(1.0, palette.ui.border.to_color32()))
                .corner_radius(CornerRadius::same(6))
                .inner_margin(Margin::same(12))
                .show(ui, |ui| {
                    ScrollArea::vertical()
                        .id_salt("mymd_update_notes_scroll")
                        .max_height(260.0)
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            let avail_w = ui.available_width();
                            ui.set_min_width(avail_w);
                            let trimmed = notes.trim();
                            let notes_dir =
                                bidi::detect_paragraph_dir(trimmed, DirHint::Auto, TextDir::Ltr);
                            ui.add(
                                Label::new(ui_wrapped_widget_text(
                                    ui,
                                    trimmed,
                                    FontId::proportional(13.0),
                                    palette.ui.text_primary.to_color32(),
                                    avail_w.max(200.0),
                                    notes_dir,
                                ))
                                .wrap()
                                .selectable(true),
                            );
                        });
                });

            ui.add_space(14.0);
            ui.with_layout(bidi::opposite_row_layout(is_rtl), |ui| {
                ui.spacing_mut().item_spacing.x = 8.0;

                if show_download_btn {
                    let dl_btn = Button::new(ui_widget_text(
                        i18n.t("update.btn_download"),
                        FontId::proportional(13.0),
                        palette.ui.accent_text.to_color32(),
                        ui_dir,
                    ))
                    .min_size(vec2(110.0, 28.0))
                    .fill(palette.ui.accent.to_color32())
                    .stroke(Stroke::NONE)
                    .corner_radius(CornerRadius::same(4));
                    if ui.add(dl_btn).clicked() {
                        choice = Some(UpdateToastAction::Download);
                    }
                }

                let close_btn = Button::new(ui_widget_text(
                    i18n.t("about.close"),
                    FontId::proportional(13.0),
                    palette.ui.text_primary.to_color32(),
                    ui_dir,
                ))
                .min_size(vec2(76.0, 28.0))
                .fill(palette.ui.bg_panel.to_color32())
                .stroke(Stroke::new(1.0, palette.ui.border.to_color32()))
                .corner_radius(CornerRadius::same(4));
                if ui.add(close_btn).clicked() {
                    choice = Some(UpdateToastAction::Dismiss);
                }
            });
        });

    if choice.is_none() && modal_resp.should_close() {
        choice = Some(UpdateToastAction::Dismiss);
    }

    choice
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::Align;

    const ALL_TOOLBAR_ICONS: &[ToolbarIcon] = &[
        ToolbarIcon::File,
        ToolbarIcon::Edit,
        ToolbarIcon::Bold,
        ToolbarIcon::Italic,
        ToolbarIcon::Strike,
        ToolbarIcon::InlineCode,
        ToolbarIcon::Heading(1),
        ToolbarIcon::Heading(2),
        ToolbarIcon::Heading(3),
        ToolbarIcon::Link,
        ToolbarIcon::Image,
        ToolbarIcon::BulletList,
        ToolbarIcon::NumberedList,
        ToolbarIcon::TaskList,
        ToolbarIcon::Quote,
        ToolbarIcon::CodeBlock,
        ToolbarIcon::Table,
        ToolbarIcon::HorizontalRule,
        ToolbarIcon::ViewEditor,
        ToolbarIcon::ViewSplit,
        ToolbarIcon::ViewPreview,
        ToolbarIcon::Outline,
        ToolbarIcon::Sync,
        ToolbarIcon::LineNumbers,
        ToolbarIcon::WordWrap,
        ToolbarIcon::Sun,
        ToolbarIcon::Moon,
        ToolbarIcon::ChevronDown,
        ToolbarIcon::Tree,
        ToolbarIcon::Diagram,
        ToolbarIcon::FormatPretty,
        ToolbarIcon::Minify,
        ToolbarIcon::Validate,
        ToolbarIcon::HeaderRow,
        ToolbarIcon::Delimiter,
        ToolbarIcon::Font,
        ToolbarIcon::Globe,
        ToolbarIcon::Info,
    ];

    #[test]
    fn all_toolbar_icons_paint_cleanly_in_ui() {
        let ctx = egui::Context::default();
        for rtl in [false, true] {
            let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
                let rect = egui::Rect::from_min_size(pos2(0.0, 0.0), Vec2::splat(16.0));
                for &icon in ALL_TOOLBAR_ICONS {
                    paint_toolbar_icon(ui.painter(), rect, icon, Color32::WHITE, rtl);
                }
            });
            assert!(!output.shapes.is_empty());
            output.textures_delta.clear();
        }
    }

    fn profile_contains(profile: ToolbarProfile, pred: impl Fn(&ToolbarItem) -> bool) -> bool {
        profile.groups.iter().any(|g| g.items.iter().any(&pred))
    }

    #[test]
    fn toolbar_profiles_adapt_per_file_type() {
        let md = toolbar_profile_for(FileType::Markdown);
        assert_eq!(md.file_type, FileType::Markdown);
        assert!(profile_contains(md, |item| matches!(item, ToolbarItem::FormatButton { .. })));
        assert!(profile_contains(md, |item| matches!(item, ToolbarItem::ViewModeSegmented)));
        assert!(profile_contains(md, |item| matches!(item, ToolbarItem::OutlineToggle)));
        assert!(profile_contains(md, |item| matches!(item, ToolbarItem::ScrollSyncToggle)));

        for ft in [FileType::Json, FileType::Xml] {
            let prof = toolbar_profile_for(ft);
            assert_eq!(prof.file_type, ft);
            assert!(profile_contains(prof, |item| matches!(
                item,
                ToolbarItem::DataToolButton {
                    action: DataToolAction::PrettyPrint,
                    ..
                }
            )));
            assert!(profile_contains(prof, |item| matches!(
                item,
                ToolbarItem::DataToolButton {
                    action: DataToolAction::Minify,
                    ..
                }
            )));
            assert!(profile_contains(prof, |item| matches!(
                item,
                ToolbarItem::DataToolButton {
                    action: DataToolAction::Validate,
                    ..
                }
            )));
            assert!(profile_contains(prof, |item| matches!(item, ToolbarItem::StructuredModeSegmented)));
            assert!(profile_contains(prof, |item| matches!(item, ToolbarItem::ViewModeSegmented)));
            assert!(profile_contains(prof, |item| matches!(item, ToolbarItem::LineNumbersToggle)));
            assert!(!profile_contains(prof, |item| matches!(
                item,
                ToolbarItem::FormatButton { .. }
                    | ToolbarItem::OutlineToggle
                    | ToolbarItem::ScrollSyncToggle
                    | ToolbarItem::CsvHeaderToggle
                    | ToolbarItem::CsvDelimiterPicker
            )));
        }

        let csv = toolbar_profile_for(FileType::Csv);
        assert_eq!(csv.file_type, FileType::Csv);
        assert!(profile_contains(csv, |item| matches!(item, ToolbarItem::CsvHeaderToggle)));
        assert!(profile_contains(csv, |item| matches!(item, ToolbarItem::CsvDelimiterPicker)));
        assert!(profile_contains(csv, |item| matches!(
            item,
            ToolbarItem::DataToolButton {
                action: DataToolAction::Validate,
                ..
            }
        )));
        assert!(profile_contains(csv, |item| matches!(item, ToolbarItem::StructuredModeSegmented)));
        assert!(profile_contains(csv, |item| matches!(item, ToolbarItem::ViewModeSegmented)));
        assert!(profile_contains(csv, |item| matches!(item, ToolbarItem::LineNumbersToggle)));
        assert!(!profile_contains(csv, |item| matches!(
            item,
            ToolbarItem::DataToolButton {
                action: DataToolAction::PrettyPrint | DataToolAction::Minify,
                ..
            } | ToolbarItem::OutlineToggle
                | ToolbarItem::ScrollSyncToggle
        )));

        let txt = toolbar_profile_for(FileType::PlainText);
        assert_eq!(txt.file_type, FileType::PlainText);
        assert!(!profile_contains(txt, |item| matches!(
            item,
            ToolbarItem::FormatButton { .. }
                | ToolbarItem::DataToolButton { .. }
                | ToolbarItem::StructuredModeSegmented
                | ToolbarItem::CsvHeaderToggle
                | ToolbarItem::CsvDelimiterPicker
                | ToolbarItem::ViewModeSegmented
                | ToolbarItem::OutlineToggle
                | ToolbarItem::ScrollSyncToggle
        )));
        assert!(profile_contains(txt, |item| matches!(item, ToolbarItem::FileMenu)));
        assert!(profile_contains(txt, |item| matches!(item, ToolbarItem::EditMenu)));
        assert!(profile_contains(txt, |item| matches!(item, ToolbarItem::LineNumbersToggle)));
        assert!(profile_contains(txt, |item| matches!(item, ToolbarItem::ThemePicker)));

        for ft in [
            FileType::Markdown,
            FileType::Json,
            FileType::Xml,
            FileType::Csv,
            FileType::Code(CodeLang::Rust),
            FileType::PlainText,
        ] {
            let prof = toolbar_profile_for(ft);
            assert!(
                profile_contains(prof, |item| matches!(item, ToolbarItem::EditMenu)),
                "EditMenu should be present for {ft:?}"
            );
            assert!(
                profile_contains(prof, |item| matches!(item, ToolbarItem::FontPicker)),
                "FontPicker should be present for {ft:?}"
            );
            assert!(
                profile_contains(prof, |item| matches!(item, ToolbarItem::LanguagePicker)),
                "LanguagePicker should be present for {ft:?}"
            );
            assert!(
                profile_contains(prof, |item| matches!(item, ToolbarItem::AboutButton)),
                "AboutButton should be present for {ft:?}"
            );
            assert!(
                profile_contains(prof, |item| matches!(item, ToolbarItem::ZenModeToggle)),
                "ZenModeToggle should be present for {ft:?}"
            );
        }

        // InsertMermaidPicker belongs only to Markdown Band 2, right after group 5 with separator.
        let md_doc_groups: Vec<&ToolbarGroup> = md
            .groups
            .iter()
            .filter(|g| g.band == ToolbarBand::Document)
            .collect();
        assert_eq!(md_doc_groups.len(), 6);
        assert!(md_doc_groups[4].separator_after);
        assert_eq!(md_doc_groups[5].items, &[ToolbarItem::InsertMermaidPicker]);
        assert!(!profile_contains(
            toolbar_profile_for(FileType::PlainText),
            |item| matches!(item, ToolbarItem::InsertMermaidPicker)
        ));
    }

    #[test]
    fn headless_renders_about_modal_for_license_and_tpn_tabs() {
        let registry = ThemeRegistry::new_with_builtins();
        let palette = registry.get("one-dark").clone();
        let i18n = I18n::default();
        let ctx = egui::Context::default();

        assert!(LICENSE_TEXT.contains("MIT License"));
        assert!(LICENSE_TEXT.contains(APP_AUTHOR));
        assert!(THIRD_PARTY_NOTICES_TEXT.contains("eframe"));
        assert!(THIRD_PARTY_NOTICES_TEXT.contains("epaint_default_fonts"));

        for (mut tab, mut filter) in [
            (AboutTab::License, String::new()),
            (AboutTab::ThirdPartyNotices, String::new()),
            (AboutTab::ThirdPartyNotices, "egui".to_owned()),
        ] {
            let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
                let res = render_about_modal(
                    ui.ctx(),
                    &mut tab,
                    &mut filter,
                    &UpdateState::Idle,
                    &palette,
                    &i18n,
                );
                assert_eq!(res, None);
            });
            assert!(!output.shapes.is_empty());
            output.textures_delta.clear();
        }
    }

    #[test]
    fn headless_renders_update_status_toast_and_notes_modal() {
        let registry = ThemeRegistry::new_with_builtins();
        let locales = LocaleRegistry::new_with_builtins();
        let palette = registry.get("one-dark").clone();
        let i18n = locales.build_i18n("en");
        let doc = Document::new_empty();
        let config = AppConfig::default();
        let ctx = egui::Context::default();

        let manifest = crate::updater::UpdateManifest {
            version: "0.5.6".to_owned(),
            arch: "x86_64".to_owned(),
            file_name: "mymd-0.5.6-x86_64.msi".to_owned(),
            size_bytes: 3_530_752,
            sha256: "0".repeat(64),
            download_url: "https://github.com/Kalisala/mymd/releases/download/v0.5.6/mymd-0.5.6-x86_64.msi".to_owned(),
            notes: "Added auto-updater.".to_owned(),
            published_at: String::new(),
        };

        let states = [
            (UpdateState::Checking { manual: true }, false),
            (UpdateState::UpToDate, false),
            (UpdateState::Available(manifest.clone()), true),
            (
                UpdateState::Downloading {
                    manifest: manifest.clone(),
                    downloaded: 1_765_376,
                    total: Some(3_530_752),
                },
                true,
            ),
            (
                UpdateState::Downloading {
                    manifest: manifest.clone(),
                    downloaded: 500_000,
                    total: None,
                },
                true,
            ),
            (
                UpdateState::ReadyToInstall {
                    manifest: manifest.clone(),
                    msi_path: PathBuf::from("mymd-0.5.6-x86_64.msi"),
                },
                true,
            ),
            (
                UpdateState::Installing {
                    version: "0.5.6".to_owned(),
                },
                true,
            ),
            (
                UpdateState::Succeeded {
                    from_version: "0.5.5".to_owned(),
                    to_version: "0.5.6".to_owned(),
                    notes: "Added auto-updater.".to_owned(),
                },
                true,
            ),
            (
                UpdateState::Error {
                    message: "Network timeout".to_owned(),
                    retry_manifest: Some(manifest.clone()),
                },
                true,
            ),
            (
                UpdateState::Error {
                    message: "Update failed (exit code 1603)".to_owned(),
                    retry_manifest: None,
                },
                true,
            ),
        ];

        for (state, expects_toast_card) in states {
            let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
                let status_actions = render_status_bar(
                    ui,
                    &doc,
                    (1, 1),
                    &palette,
                    config.zoom,
                    None,
                    Some(IndentStyle::Spaces(4)),
                    &state,
                    DirHint::Auto,
                    false,
                    &i18n,
                );
                assert!(status_actions.is_empty());

                let (toast_act, toast_h) = render_update_toast(ui.ctx(), &state, &palette, &i18n);
                assert_eq!(toast_act, None);
                if expects_toast_card {
                    assert!(toast_h > 0.0);
                } else {
                    assert_eq!(toast_h, 0.0);
                }
            });
            assert!(!output.shapes.is_empty());
            output.textures_delta.clear();
        }

        let mut modal_out = ctx.run_ui(egui::RawInput::default(), |ui| {
            let res = render_update_notes_modal(
                ui.ctx(),
                &manifest.version,
                &manifest.notes,
                true,
                &palette,
                &i18n,
            );
            assert_eq!(res, None);
        });
        assert!(!modal_out.shapes.is_empty());
        modal_out.textures_delta.clear();
    }

    #[test]
    fn headless_renders_toolbar_and_status_bar_across_all_file_types() {
        let registry = ThemeRegistry::new_with_builtins();
        let locales = LocaleRegistry::new_with_builtins();
        let font_catalog = SystemFontCatalog::default();
        let mut font_picker_state = FontPickerState::default();
        let palette = registry.get("one-dark").clone();
        let config = AppConfig::default();
        let ctx = egui::Context::default();

        for locale_id in ["en", "zh-TW", "ja", "de", "ar", "he"] {
            let i18n = locales.build_i18n(locale_id);
            for ft in [
                FileType::Markdown,
                FileType::Json,
                FileType::Xml,
                FileType::Csv,
                FileType::Code(CodeLang::Rust),
                FileType::PlainText,
            ] {
                let doc = Document::new_empty_with_type(ft);
                let structured_status = (ft.supports_preview() && ft != FileType::Markdown)
                    .then_some(("Valid summary", false));
                let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
                    render_top_toolbar(
                        ui,
                        ft,
                        &config,
                        &registry,
                        &locales,
                        &font_catalog,
                        false,
                        &mut font_picker_state,
                        &palette,
                        &i18n,
                        false,
                        false,
                        &UpdateState::Idle,
                        EditCapabilities::default(),
                        ft.default_structured_mode(),
                        CsvDelimiter::Auto,
                        Some(b','),
                        true,
                        DirHint::Auto,
                        false,
                    );
                    render_status_bar(
                        ui,
                        &doc,
                        (1, 1),
                        &palette,
                        config.zoom,
                        structured_status,
                        None,
                        &UpdateState::Idle,
                        DirHint::Auto,
                        false,
                        &i18n,
                    );
                });
                assert!(!output.shapes.is_empty());
                output.textures_delta.clear();
            }
        }
    }

    #[test]
    fn pack_groups_into_rows_keeps_groups_intact_and_avoids_orphan_separators() {
        // 5 groups with separators between them.
        let groups = vec![
            (110.0, true),
            (82.0, true),
            (54.0, true),
            (82.0, true),
            (110.0, false),
        ];

        // Wide enough for all 5 groups on a single row: 110+14+82+14+54+14+82+14+110 = 494.
        let rows_wide = pack_groups_into_rows(&groups, 600.0);
        assert_eq!(rows_wide, vec![vec![0, 1, 2, 3, 4]]);

        // Narrower (320px): groups 0..=2 fit (110+14+82+14+54 = 274), group 3 pushes to row 2.
        // Crucially, the trailing separator of group 2 is NOT counted at the end of row 1
        // or at the start of row 2.
        let rows_mid = pack_groups_into_rows(&groups, 320.0);
        assert_eq!(rows_mid, vec![vec![0, 1, 2], vec![3, 4]]);

        // Very narrow (140px): each group stays intact on its own row; none is split.
        let rows_narrow = pack_groups_into_rows(&groups, 140.0);
        assert_eq!(rows_narrow, vec![vec![0], vec![1], vec![2], vec![3], vec![4]]);
    }

    #[test]
    fn toolbar_adapts_density_and_fits_viewport_across_widths_and_file_types() {
        let registry = ThemeRegistry::new_with_builtins();
        let locales = LocaleRegistry::new_with_builtins();
        let font_catalog = SystemFontCatalog::default();
        let mut font_picker_state = FontPickerState::default();
        let palette = registry.get("one-dark").clone();
        let config = AppConfig::default();
        let i18n = locales.build_i18n("en");
        let ctx = egui::Context::default();

        // Check Markdown progressive density transitions across widths.
        let md_profile = toolbar_profile_for(FileType::Markdown);
        let left: Vec<&ToolbarGroup> = md_profile
            .groups
            .iter()
            .filter(|g| g.band == ToolbarBand::PrimaryLeft)
            .collect();
        let right: Vec<&ToolbarGroup> = md_profile
            .groups
            .iter()
            .filter(|g| g.band == ToolbarBand::PrimaryRight)
            .collect();
        let mctx = ToolbarMeasureCtx {
            file_type: FileType::Markdown,
            config: &config,
            active_palette: &palette,
            i18n: &i18n,
            is_dirty: false,
            csv_delimiter: CsvDelimiter::Auto,
            detected_csv_delimiter: None,
        };

        let mut densities = Vec::new();
        for width in [1280.0_f32, 960.0, 680.0, 420.0] {
            let mut chosen = None;
            let raw = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(width, 600.0))),
                ..Default::default()
            };
            let mut out = ctx.run_ui(raw, |ui| {
                let inner_w = width - TOOLBAR_PAD_X * 2.0;
                chosen = choose_primary_layout(ui, &left, &right, inner_w, &mctx).map(|(d, _)| d);
            });
            out.textures_delta.clear();
            densities.push(chosen);
        }
        assert_eq!(
            densities,
            vec![
                Some(ToolbarDensity::Spacious),
                Some(ToolbarDensity::Balanced),
                Some(ToolbarDensity::Compact),
                None,
            ],
            "Markdown primary bar should step cleanly Spacious -> Balanced -> Compact -> Wrapped"
        );

        // Render full toolbar at multiple widths and verify height + zero horizontal overflow.
        for width in [1440.0_f32, 1280.0, 960.0, 680.0, 420.0] {
            for ft in [
                FileType::Markdown,
                FileType::Mermaid,
                FileType::Json,
                FileType::Csv,
                FileType::PlainText,
            ] {
                let raw = egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(width, 600.0))),
                    ..Default::default()
                };
                let mut panel_rect = Rect::NOTHING;
                let mut out = ctx.run_ui(raw, |ui| {
                    let resp = egui::Panel::top("test_top_toolbar")
                        .frame(Frame::new().inner_margin(Margin::ZERO))
                        .show_separator_line(false)
                        .show(ui, |ui| {
                            render_top_toolbar(
                                ui,
                                ft,
                                &config,
                                &registry,
                                &locales,
                                &font_catalog,
                                false,
                                &mut font_picker_state,
                                &palette,
                                &i18n,
                                false,
                                false,
                                &UpdateState::Idle,
                                EditCapabilities::default(),
                                ft.default_structured_mode(),
                                CsvDelimiter::Auto,
                                Some(b','),
                                true,
                                DirHint::Auto,
                                false,
                            );
                        });
                    panel_rect = resp.response.rect;
                });
                out.textures_delta.clear();

                // Never overflow past the viewport width at any tested width.
                assert!(
                    panel_rect.right() <= width + 2.0,
                    "toolbar overflowed at width={width} for {ft:?}: right={}",
                    panel_rect.right()
                );

                // At default 1280px, PlainText is a single compact band (~38px),
                // and Markdown/structured types are a clean 2-band ribbon (~73px).
                if (width - 1280.0).abs() < 1.0 {
                    if ft == FileType::PlainText {
                        assert!(
                            panel_rect.height() <= 44.0,
                            "PlainText should be single-band at 1280px, got height={}",
                            panel_rect.height()
                        );
                    } else {
                        assert!(
                            panel_rect.height() <= 80.0,
                            "{ft:?} should fit cleanly in 2 compact bands at 1280px, got height={}",
                            panel_rect.height()
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn toggle_chip_uses_theme_text_color_on_light_themes() {
        let registry = ThemeRegistry::new_with_builtins();
        let light = registry.get("github-light").clone();
        let ctx = egui::Context::default();
        let raw = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(400.0, 100.0))),
            ..Default::default()
        };
        let mut out = ctx.run_ui(raw, |ui| {
            toggle_chip(
                ui,
                ToolbarIcon::LineNumbers,
                "Lines",
                true,
                "Lines",
                false,
                PRIMARY_BTN_H,
                &light,
                TextDir::Ltr,
            );
            toggle_chip(
                ui,
                ToolbarIcon::WordWrap,
                "Wrap",
                false,
                "Wrap",
                false,
                PRIMARY_BTN_H,
                &light,
                TextDir::Ltr,
            );
        });
        let mut text_shapes = 0;
        for clipped in &out.shapes {
            if let egui::Shape::Text(text_shape) = &clipped.shape {
                text_shapes += 1;
                for section in &text_shape.galley.job.sections {
                    assert_ne!(
                        section.format.color,
                        Color32::WHITE,
                        "toggle_chip must bake theme text_color instead of Color32::WHITE"
                    );
                }
            }
        }
        assert!(text_shapes >= 2, "expected painted text shapes for both chips");
        out.textures_delta.clear();
    }

    #[test]
    fn markdown_doc_bar_hides_in_preview_only_and_compare() {
        let registry = ThemeRegistry::new_with_builtins();
        let locales = LocaleRegistry::new_with_builtins();
        let font_catalog = SystemFontCatalog::default();
        let mut font_picker_state = FontPickerState::default();
        let palette = registry.get("one-dark").clone();
        let i18n = locales.build_i18n("en");
        let ctx = egui::Context::default();

        let mut measure_h = |view_mode: ViewMode, compare_active: bool| -> f32 {
            let mut config = AppConfig::default();
            config.view_mode = view_mode;
            let raw = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(1280.0, 600.0))),
                ..Default::default()
            };
            let mut h = 0.0;
            let mut out = ctx.run_ui(raw, |ui| {
                let resp = egui::Panel::top("test_doc_bar_visibility")
                    .frame(Frame::new().inner_margin(Margin::ZERO))
                    .show_separator_line(false)
                    .show(ui, |ui| {
                        render_top_toolbar(
                            ui,
                            FileType::Markdown,
                            &config,
                            &registry,
                            &locales,
                            &font_catalog,
                            false,
                            &mut font_picker_state,
                            &palette,
                            &i18n,
                            false,
                            false,
                            &UpdateState::Idle,
                            EditCapabilities::default(),
                            StructuredViewMode::Tree,
                            CsvDelimiter::Auto,
                            None,
                            true,
                            DirHint::Auto,
                            compare_active,
                        );
                    });
                h = resp.response.rect.height();
            });
            out.textures_delta.clear();
            h
        };

        let split_h = measure_h(ViewMode::Split, false);
        let preview_h = measure_h(ViewMode::PreviewOnly, false);
        let compare_h = measure_h(ViewMode::Split, true);
        assert!(
            split_h > preview_h + 20.0,
            "PreviewOnly should hide Band 2 formatting bar (split={split_h}, preview={preview_h})"
        );
        assert!(
            split_h > compare_h + 20.0,
            "Compare mode should hide Band 2 formatting bar (split={split_h}, compare={compare_h})"
        );
    }

    #[test]
    fn primary_layout_accounts_for_zen_button_width_across_profiles() {
        let registry = ThemeRegistry::new_with_builtins();
        let locales = LocaleRegistry::new_with_builtins();
        let palette = registry.get("one-dark").clone();
        let config = AppConfig::default();
        let i18n = locales.build_i18n("en");
        let ctx = egui::Context::default();

        for ft in [FileType::Markdown, FileType::PlainText, FileType::Code(CodeLang::Rust)] {
            let profile = toolbar_profile_for(ft);
            let left: Vec<&ToolbarGroup> = profile
                .groups
                .iter()
                .filter(|g| g.band == ToolbarBand::PrimaryLeft)
                .collect();
            let right: Vec<&ToolbarGroup> = profile
                .groups
                .iter()
                .filter(|g| g.band == ToolbarBand::PrimaryRight)
                .collect();
            let mctx = ToolbarMeasureCtx {
                file_type: ft,
                config: &config,
                active_palette: &palette,
                i18n: &i18n,
                is_dirty: false,
                csv_delimiter: CsvDelimiter::Auto,
                detected_csv_delimiter: None,
            };

            let mut zen_w = 0.0;
            let mut right_w_spacious = 0.0;
            let mut right_w_without_zen = 0.0;
            let mut chosen_wide = None;
            let mut chosen_tight = None;

            let raw = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(1280.0, 600.0))),
                ..Default::default()
            };
            let mut out = ctx.run_ui(raw, |ui| {
                zen_w = measure_item_width(ui, ToolbarItem::ZenModeToggle, ToolbarDensity::Spacious, &mctx);
                let right_specs: Vec<(f32, bool)> = right
                    .iter()
                    .map(|g| (measure_group_width(ui, g, ToolbarDensity::Spacious, &mctx), g.separator_after))
                    .collect();
                right_w_spacious = measure_single_row_width(&right_specs);

                // Compare width of right cluster without Zen button to ensure Zen width is counted.
                let first_group_without_zen_items: Vec<ToolbarItem> = right[0]
                    .items
                    .iter()
                    .copied()
                    .filter(|&it| it != ToolbarItem::ZenModeToggle)
                    .collect();
                let mut reduced_specs = right_specs.clone();
                if first_group_without_zen_items.is_empty() {
                    reduced_specs.remove(0);
                } else {
                    let w: f32 = first_group_without_zen_items
                        .iter()
                        .map(|&it| measure_item_width(ui, it, ToolbarDensity::Spacious, &mctx))
                        .sum();
                    reduced_specs[0].0 = w;
                }
                right_w_without_zen = measure_single_row_width(&reduced_specs);

                chosen_wide = choose_primary_layout(ui, &left, &right, 1256.0, &mctx);
                // Just barely narrower than Spacious left+gap+right should step down cleanly, not panic.
                let left_specs: Vec<(f32, bool)> = left
                    .iter()
                    .map(|g| (measure_group_width(ui, g, ToolbarDensity::Spacious, &mctx), g.separator_after))
                    .collect();
                let left_w = measure_single_row_width(&left_specs);
                chosen_tight = choose_primary_layout(
                    ui,
                    &left,
                    &right,
                    left_w + MIN_CENTER_GAP + right_w_spacious - 4.0,
                    &mctx,
                );
            });
            out.textures_delta.clear();

            assert_eq!(zen_w, PRIMARY_BTN_H);
            assert!(
                right_w_spacious >= right_w_without_zen + PRIMARY_BTN_H,
                "PrimaryRight width must include Zen button for {ft:?} (with={right_w_spacious}, without={right_w_without_zen})"
            );
            assert_eq!(
                chosen_wide.map(|(d, _)| d),
                Some(ToolbarDensity::Spacious),
                "{ft:?} should fit Spacious at 1280px"
            );
            assert_eq!(
                chosen_tight.map(|(d, _)| d),
                Some(ToolbarDensity::Balanced),
                "{ft:?} should step from Spacious to Balanced right below threshold"
            );
        }
    }

    #[test]
    fn insert_mermaid_picker_compacts_when_narrow_and_zen_hud_visibility_works() {
        let registry = ThemeRegistry::new_with_builtins();
        let locales = LocaleRegistry::new_with_builtins();
        let palette = registry.get("one-dark").clone();
        let config = AppConfig::default();
        let i18n = locales.build_i18n("en");
        let ctx = egui::Context::default();

        let mctx = ToolbarMeasureCtx {
            file_type: FileType::Markdown,
            config: &config,
            active_palette: &palette,
            i18n: &i18n,
            is_dirty: false,
            csv_delimiter: CsvDelimiter::Auto,
            detected_csv_delimiter: None,
        };
        let mut spacious_w = 0.0;
        let mut compact_w = 0.0;
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            spacious_w = measure_item_width(
                ui,
                ToolbarItem::InsertMermaidPicker,
                ToolbarDensity::Spacious,
                &mctx,
            );
            compact_w = measure_item_width(
                ui,
                ToolbarItem::InsertMermaidPicker,
                ToolbarDensity::Compact,
                &mctx,
            );
        });
        out.textures_delta.clear();
        assert!(
            spacious_w > compact_w + 20.0,
            "InsertMermaidPicker should drop its text label in Compact mode (spacious={spacious_w}, compact={compact_w})"
        );

        // Verify Zen HUD visibility predicate across intro timer, top-strip hover, pill hover, and idle.
        let pill_rect = Rect::from_min_max(pos2(1100.0, 12.0), pos2(1268.0, 44.0));
        assert!(zen_hud_should_be_visible(Some(0.5), None, 0.0, None));
        assert!(zen_hud_should_be_visible(Some(2.1), Some(pos2(500.0, 400.0)), 0.0, Some(pill_rect)));
        assert!(!zen_hud_should_be_visible(Some(3.0), Some(pos2(500.0, 400.0)), 0.0, Some(pill_rect)));
        assert!(zen_hud_should_be_visible(Some(3.0), Some(pos2(500.0, 40.0)), 0.0, Some(pill_rect)));
        assert!(zen_hud_should_be_visible(Some(3.0), Some(pos2(1150.0, 48.0)), 0.0, Some(pill_rect)));

        // Verify headless rendering of Zen HUD pill emits shapes during intro.
        let raw = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(1280.0, 720.0))),
            ..Default::default()
        };
        let mut out = ctx.run_ui(raw, |ui| {
            let act = render_zen_hud_pill(ui.ctx(), Some(Instant::now()), &palette, &i18n);
            assert_eq!(act, None);
        });
        assert!(!out.shapes.is_empty());
        out.textures_delta.clear();
    }

    #[test]
    fn should_show_direction_pill_only_for_markdown_when_rtl_or_overridden() {
        assert!(!should_show_direction_pill(FileType::Markdown, false, false, DirHint::Auto));
        assert!(should_show_direction_pill(FileType::Markdown, true, false, DirHint::Auto));
        assert!(should_show_direction_pill(FileType::Markdown, false, true, DirHint::Auto));
        assert!(should_show_direction_pill(FileType::Markdown, false, false, DirHint::Rtl));
        assert!(should_show_direction_pill(FileType::Markdown, false, false, DirHint::Ltr));

        for non_md in [
            FileType::Json,
            FileType::Xml,
            FileType::Csv,
            FileType::Mermaid,
            FileType::PlainText,
            FileType::Code(CodeLang::Rust),
        ] {
            assert!(!should_show_direction_pill(non_md, true, true, DirHint::Rtl));
        }
    }

    #[test]
    fn rtl_toolbar_status_bar_zen_hud_modals_and_toasts_render_cleanly() {
        let registry = ThemeRegistry::new_with_builtins();
        let locales = LocaleRegistry::new_with_builtins();
        let font_catalog = SystemFontCatalog::default();
        let mut font_picker_state = FontPickerState::default();
        let palette = registry.get("one-dark").clone();
        let config = AppConfig::default();
        let ctx = egui::Context::default();

        for locale_id in ["ar", "he"] {
            let i18n = locales.build_i18n(locale_id);
            assert!(i18n.is_rtl());
            let doc = Document::new_empty();
            let headings = vec![
                HeadingAnchor {
                    level: 1,
                    title: "مرحبا بالعالم".to_owned(),
                    slug: "welcome".to_owned(),
                    line: 1,
                    byte_offset: 0,
                },
                HeadingAnchor {
                    level: 2,
                    title: "Section 2".to_owned(),
                    slug: "section-2".to_owned(),
                    line: 10,
                    byte_offset: 32,
                },
            ];
            let mut toasts = vec![ToastNotification::new(
                1,
                format!("تم الحفظ ({})", bidi::ltr_isolate("Ctrl+S")),
                ToastLevel::Success,
            )];

            for width in [1280.0_f32, 960.0, 680.0, 420.0] {
                let raw = egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(width, 720.0))),
                    ..Default::default()
                };
                let mut panel_rect = Rect::NOTHING;
                let mut out = ctx.run_ui(raw, |ui| {
                    let resp = egui::Panel::top(("rtl_toolbar_test", locale_id, width as u32))
                        .frame(Frame::new().inner_margin(Margin::ZERO))
                        .show_separator_line(false)
                        .show(ui, |ui| {
                            render_top_toolbar(
                                ui,
                                FileType::Markdown,
                                &config,
                                &registry,
                                &locales,
                                &font_catalog,
                                false,
                                &mut font_picker_state,
                                &palette,
                                &i18n,
                                true,
                                false,
                                &UpdateState::Idle,
                                EditCapabilities::default(),
                                StructuredViewMode::Tree,
                                CsvDelimiter::Auto,
                                None,
                                true,
                                DirHint::Rtl,
                                false,
                            );
                        });
                    panel_rect = resp.response.rect;
                    render_outline_panel(ui, &headings, 1, &palette, &i18n);
                    render_status_bar(
                        ui,
                        &doc,
                        (12, 4),
                        &palette,
                        config.zoom,
                        None,
                        Some(IndentStyle::Spaces(4)),
                        &UpdateState::Idle,
                        DirHint::Rtl,
                        true,
                        &i18n,
                    );
                    render_disk_conflict_banner(ui, "notes.md", &palette, &i18n);
                    let _ = render_zen_hud_pill(ui.ctx(), Some(Instant::now()), &palette, &i18n);
                    render_toasts(ui.ctx(), &mut toasts, 0.0, &palette, i18n.direction());
                });
                assert!(!out.shapes.is_empty());
                assert!(
                    panel_rect.right() <= width + 2.0,
                    "RTL toolbar ({locale_id}) overflowed at width={width}: right={}",
                    panel_rect.right()
                );
                out.textures_delta.clear();
            }

            // Modals in RTL
            let mut about_tab = AboutTab::License;
            let mut tpn_filter = String::new();
            let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
                let _ = render_dirty_modal(
                    ui.ctx(),
                    &PendingAction::NewFile,
                    "notes.md",
                    &palette,
                    &i18n,
                );
                let _ = render_large_file_modal(
                    ui.ctx(),
                    "huge.md",
                    15 * 1024 * 1024,
                    &palette,
                    &i18n,
                );
                let _ = render_about_modal(
                    ui.ctx(),
                    &mut about_tab,
                    &mut tpn_filter,
                    &UpdateState::Idle,
                    &palette,
                    &i18n,
                );
            });
            assert!(!out.shapes.is_empty());
            out.textures_delta.clear();
        }
    }

    #[test]
    fn ui_widget_text_and_locale_row_shaping_handle_rtl_in_both_ltr_and_rtl_ui() {
        let locales = LocaleRegistry::new_with_builtins();
        let en = locales.build_i18n("en");
        let ar = locales.build_i18n("ar");
        let ar_pack = locales.get("ar");
        let de_pack = locales.get("de");

        assert_eq!(locale_row_text_dir(ar_pack, en.direction()), TextDir::Ltr);
        assert_eq!(locale_row_text_dir(ar_pack, ar.direction()), TextDir::Rtl);
        assert_eq!(locale_row_text_dir(de_pack, ar.direction()), TextDir::Ltr);

        // Arabic locale row display isolates English name cleanly.
        let ar_disp = format_locale_row_display(ar_pack);
        assert!(ar_disp.contains("العربية"));
        assert!(ar_disp.contains("Arabic"));

        // Mixed RTL + isolated Latin shortcut routes through BiDi LayoutJob (controls stripped).
        let mixed = format!("خروج من التركيز ({})", bidi::ltr_isolate("Esc"));
        let wt = ui_widget_text(&mixed, FontId::proportional(12.0), Color32::WHITE, TextDir::Rtl);
        match wt {
            WidgetText::LayoutJob(job) => {
                assert!(!bidi::contains_bidi_control(&job.text));
                assert!(job.text.contains("Esc"));
                assert_eq!(job.halign, Align::LEFT);
            }
            other => panic!("expected LayoutJob for RTL text, got {other:?}"),
        }

        // Pure LTR string uses zero-overhead RichText path.
        let plain = ui_widget_text("File", FontId::proportional(12.0), Color32::WHITE, TextDir::Ltr);
        assert!(matches!(plain, WidgetText::RichText(_)));
    }
}
