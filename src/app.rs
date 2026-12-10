use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use egui::{
    Align2, Color32, CornerRadius, CursorIcon, Event, FontId, Frame, FullOutput, Key,
    KeyboardShortcut, Margin, Modifiers, MouseWheelUnit, Order, OutputCommand, Plugin, Rect,
    ScrollArea, Sense, Stroke, UiBuilder, pos2, vec2,
};

use crate::compare::{CompareAction, CompareSession, render_compare_view};
use crate::config;
use crate::dnd;
use crate::document::Document;
use crate::editor::diff::SourceDiffIndex;
use crate::editor::code_edit::{CodeCommand, IndentStyle, detect_indent};
use crate::editor::find::FindField;
use crate::editor::{EditorContextAction, EditorState};
use crate::file_tree::{FileTree, FileTreeAction, render_file_tree, render_file_tree_header};
use crate::fonts::{FontManager, apply_preview_font_to_style};
use crate::i18n::{I18n, LocaleRegistry};
use crate::knowledge::{BacklinksState, Knowledge, RelatedState, WikiOpen};
use crate::launch::byte_offset_of;
use crate::model::{
    AppConfig, CodeLang, CsvDelimiter, DataToolAction, DropAction, EditAction, EditCapabilities, FileType,
    FormatAction, PendingUpdateRecord, PreviewAction, SidePanelTab, StructuredPreviewAction,
    StructuredViewMode,
    ThemePalette, ViewMode, ZoomState,
};
use crate::preview::mermaid::{
    ExpandedMermaidModal, ExpandedMermaidModalAction, MermaidStyleModalAction,
    StandaloneMermaidAction, StandaloneMermaidPreview, compile_mermaid_with_style,
    render_mermaid_style_modal, validate_mermaid,
};
use crate::preview::mermaid_templates::{
    INITIAL_MERMAID_EXAMPLE, find_mermaid_template, upsert_mermaid_init_directive,
};
use crate::preview::renderer::{ResolvedLink, resolve_link_target};
use crate::preview::{PreviewCache, PreviewMenuContext};
use crate::shell_integration;
use crate::structured::StructuredPreviewCache;
use crate::theme::{self, ThemeRegistry};
use crate::toolbar::{
    AboutModalAction, AboutTab, FontPickerState, LICENSE_TEXT, ModalAction, PendingAction,
    THIRD_PARTY_NOTICES_TEXT, ToastLevel, ToastNotification, ToolbarAction, UpdateToastAction,
    render_about_modal, render_dirty_modal, render_outline_panel, render_status_bar,
    render_toasts, render_top_toolbar, render_update_notes_modal, render_update_toast,
};
use crate::updater::{CURRENT_VERSION, UpdateNotice, UpdaterController, launch_msi_installer};

const MAX_RECENT_FILES: usize = 10;
const SPLITTER_WIDTH: f32 = 6.0;

#[derive(Default)]
struct PreviewSelectionTracker {
    latest_settled_text: Option<String>,
}

impl Plugin for PreviewSelectionTracker {
    fn debug_name(&self) -> &'static str {
        "MyMdPreviewSelectionTracker"
    }

    fn output_hook(&mut self, _ctx: &egui::Context, output: &mut FullOutput) {
        for cmd in &output.platform_output.commands {
            if let OutputCommand::TextSelectionSettled(text) = cmd
                && !text.is_empty()
            {
                self.latest_settled_text = Some(text.clone());
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ScrollSyncSource {
    Editor,
    Preview,
}

struct PreviewPaneOutput {
    preview_actions: Vec<PreviewAction>,
    structured_actions: Vec<StructuredPreviewAction>,
    mermaid_actions: Vec<StandaloneMermaidAction>,
    scroll_y: f32,
    content_h: f32,
    viewport_h: f32,
    applied_pending: bool,
}

pub struct MyMdApp {
    config: AppConfig,
    last_saved_config: AppConfig,
    themes: ThemeRegistry,
    locales: LocaleRegistry,
    i18n: I18n,
    fonts: FontManager,
    fonts_dirty: bool,
    font_picker_state: FontPickerState,
    doc: Document,
    editor: EditorState,
    preview: PreviewCache,
    structured_preview: StructuredPreviewCache,
    mermaid_preview: StandaloneMermaidPreview,
    expanded_mermaid: Option<ExpandedMermaidModal>,
    json_view_mode: StructuredViewMode,
    xml_view_mode: StructuredViewMode,
    csv_view_mode: StructuredViewMode,
    csv_delimiter: CsvDelimiter,
    csv_has_header: bool,
    line_col: (usize, usize),
    last_editor_scroll_y: f32,
    last_preview_scroll_y: f32,
    last_preview_content_h: f32,
    last_preview_viewport_h: f32,
    pending_preview_scroll_y: Option<f32>,
    applied_editor_sync: bool,
    suppress_sync_for_jump: bool,
    scroll_sync_source: Option<ScrollSyncSource>,
    pending_dirty_action: Option<PendingAction>,
    show_about_modal: bool,
    show_mermaid_style_modal: bool,
    about_tab: AboutTab,
    about_tpn_filter: String,
    toasts: Vec<ToastNotification>,
    next_toast_id: u64,
    active_palette: ThemePalette,
    last_applied_theme_id: String,
    last_applied_native_theme_id: String,
    native_theme_synced_after_focus: bool,
    last_window_title: String,
    config_dirty_since: Option<Instant>,
    zoom_wheel_accum: f32,
    allow_close: bool,
    content_pane_rect: Option<Rect>,
    image_loaders_installed: bool,
    file_assoc_registered: bool,
    cached_preview_selection: Option<String>,
    cached_preview_diff: Option<(u64, u64, std::sync::Arc<SourceDiffIndex>)>,
    cached_indent: Option<(u64, u64, FileType, IndentStyle)>,
    pending_clear_undo: bool,
    updater: UpdaterController,
    pending_pdf_export: Option<std::sync::mpsc::Receiver<Result<(String, usize), String>>>,
    file_tree: FileTree,
    compare: Option<CompareSession>,
    pending_compare_clipboard: bool,
    knowledge: Knowledge,
    pending_jump: Option<PendingJump>,
}

/// Where to put the caret once `path` is the open document (after launch or link navigation).
#[derive(Debug, Clone)]
struct PendingJump {
    path: PathBuf,
    target: JumpTarget,
}

#[derive(Debug, Clone)]
enum JumpTarget {
    Line { line: usize, col: Option<usize> },
    Heading(String),
}

impl MyMdApp {
    pub fn new(cc: &eframe::CreationContext<'_>, initial_file: Option<PathBuf>) -> Self {
        let config = config::load_config();
        let (locales, locale_warnings) = LocaleRegistry::load_default();
        Self::new_with_startup(cc, initial_file, config, locales, locale_warnings)
    }

    pub fn new_with_startup(
        cc: &eframe::CreationContext<'_>,
        initial_file: Option<PathBuf>,
        mut config: AppConfig,
        locales: LocaleRegistry,
        locale_warnings: Vec<String>,
    ) -> Self {
        cc.egui_ctx
            .options_mut(|opts| opts.zoom_with_keyboard = false);
        cc.egui_ctx.add_plugin(PreviewSelectionTracker::default());

        let mut themes = ThemeRegistry::new_with_builtins();
        let mut toasts = Vec::new();
        let mut next_toast_id = 1u64;

        for warning in locale_warnings {
            toasts.push(ToastNotification::new(
                next_toast_id,
                warning,
                ToastLevel::Warning,
            ));
            next_toast_id += 1;
        }

        let resolved_locale = locales.get(&config.locale).id.clone();
        config.locale = resolved_locale.clone();
        let i18n = locales.build_i18n(&resolved_locale);

        if let Some(themes_dir) = config::themes_dir() {
            for warning in themes.load_custom_themes_from(&themes_dir) {
                toasts.push(ToastNotification::new(
                    next_toast_id,
                    warning,
                    ToastLevel::Warning,
                ));
                next_toast_id += 1;
            }
        }

        let resolved_id = themes.get(&config.theme_id).id.clone();
        config.theme_id = resolved_id.clone();
        let active_palette = themes.get(&resolved_id).clone();
        theme::apply_egui_visuals(&cc.egui_ctx, &active_palette);
        theme::apply_native_window_theme(cc, &active_palette);
        theme::install_windows_modifier_key_hook(cc);

        let mut fonts = FontManager::new();
        let initial_fonts = fonts.apply_to_context(&cc.egui_ctx, None, None);
        fonts.start_scan(cc.egui_ctx.clone());

        let mut editor = EditorState::new();
        editor.set_font(initial_fonts.editor_family, initial_fonts.generation);
        let mut preview = PreviewCache::new();
        preview.set_fonts(
            initial_fonts.preview_family,
            initial_fonts.preview_bold_family,
            initial_fonts.preview_inline_code_scale,
            initial_fonts.generation,
        );

        let doc = if let Some(path) = initial_file {
            match Document::open(path.clone()) {
                Ok(opened) => {
                    config::push_recent_file(&mut config, path, MAX_RECENT_FILES);
                    opened
                }
                Err(err) => {
                    toasts.push(ToastNotification::new(
                        next_toast_id,
                        err,
                        ToastLevel::Error,
                    ));
                    next_toast_id += 1;
                    Document::new_welcome()
                }
            }
        } else {
            Document::new_welcome()
        };

        let mut updater = UpdaterController::new();
        if updater.consume_pending_update_outcome(&mut config) {
            let _ = config::save_config(&config);
        }

        let last_saved_config = config.clone();

        Self {
            config,
            last_saved_config,
            themes,
            locales,
            i18n,
            fonts,
            fonts_dirty: false,
            font_picker_state: FontPickerState::default(),
            doc,
            editor,
            preview,
            structured_preview: StructuredPreviewCache::new(),
            mermaid_preview: StandaloneMermaidPreview::new(),
            expanded_mermaid: None,
            json_view_mode: StructuredViewMode::Tree,
            xml_view_mode: StructuredViewMode::Tree,
            csv_view_mode: StructuredViewMode::Table,
            csv_delimiter: CsvDelimiter::Auto,
            csv_has_header: true,
            line_col: (1, 1),
            last_editor_scroll_y: 0.0,
            last_preview_scroll_y: 0.0,
            last_preview_content_h: 0.0,
            last_preview_viewport_h: 0.0,
            pending_preview_scroll_y: None,
            applied_editor_sync: false,
            suppress_sync_for_jump: false,
            scroll_sync_source: None,
            pending_dirty_action: None,
            show_about_modal: false,
            show_mermaid_style_modal: false,
            about_tab: AboutTab::License,
            about_tpn_filter: String::new(),
            toasts,
            next_toast_id,
            active_palette,
            last_applied_theme_id: resolved_id.clone(),
            last_applied_native_theme_id: resolved_id,
            native_theme_synced_after_focus: false,
            last_window_title: String::new(),
            config_dirty_since: None,
            zoom_wheel_accum: 0.0,
            allow_close: false,
            content_pane_rect: None,
            image_loaders_installed: false,
            file_assoc_registered: shell_integration::is_registered(),
            cached_preview_selection: None,
            cached_preview_diff: None,
            cached_indent: None,
            pending_clear_undo: false,
            updater,
            pending_pdf_export: None,
            file_tree: FileTree::new(),
            compare: None,
            pending_compare_clipboard: false,
            knowledge: Knowledge::spawn(cc.egui_ctx.clone()),
            pending_jump: None,
        }
    }

    /// Place the caret at `line`/`col` (1-based) of the startup document (`mymd file --line N`).
    pub fn queue_jump(&mut self, line: usize, col: Option<usize>) {
        if let Some(path) = self.doc.path.clone() {
            self.pending_jump = Some(PendingJump {
                path,
                target: JumpTarget::Line { line, col },
            });
        }
    }

    /// Open `path` (respecting the unsaved-changes prompt) and then jump to `target`.
    fn open_and_jump(&mut self, path: PathBuf, target: Option<JumpTarget>) {
        let already_open = self
            .doc
            .path
            .as_deref()
            .is_some_and(|p| same_path(p, &path));
        if let Some(target) = target {
            self.pending_jump = Some(PendingJump {
                path: path.clone(),
                target,
            });
        }
        if !already_open {
            self.request_open_file(path);
        }
    }

    /// Apply a queued caret jump once its document is open; drop it if navigation was abandoned.
    fn apply_pending_jump(&mut self, ctx: &egui::Context) {
        let Some(jump) = self.pending_jump.as_ref() else { return };
        let is_open = self
            .doc
            .path
            .as_deref()
            .is_some_and(|p| same_path(p, &jump.path));
        if !is_open {
            if self.pending_dirty_action.is_none() {
                self.pending_jump = None;
            }
            return;
        }
        let jump = self.pending_jump.take().unwrap();
        let byte = match jump.target {
            JumpTarget::Line { line, col } => Some(byte_offset_of(&self.doc.content, line, col)),
            JumpTarget::Heading(name) => {
                let want = name.trim().to_lowercase();
                self.doc
                    .headings
                    .iter()
                    .find(|h| h.title.trim().to_lowercase() == want || h.slug == want)
                    .map(|h| h.byte_offset)
            }
        };
        if let Some(byte) = byte {
            self.ensure_editor_visible();
            self.editor.jump_to_byte(&self.doc.content, byte);
            ctx.request_repaint();
        }
    }

    /// Knowledge-engine housekeeping: refresh backlinks / related / completions and follow wikilinks.
    fn tick_knowledge(&mut self, ctx: &egui::Context) {
        let is_markdown = self.doc.file_type() == FileType::Markdown;
        let backlinks_visible =
            self.config.show_outline && self.config.side_panel_tab == SidePanelTab::Backlinks;
        let related_visible =
            self.config.show_outline && self.config.side_panel_tab == SidePanelTab::Related;
        self.knowledge.tick(
            ctx,
            self.doc.path.as_deref(),
            is_markdown,
            backlinks_visible,
            related_visible,
        );
        let (notes, rev) = self.knowledge.wiki_notes();
        self.editor.set_wiki_notes(notes, rev);

        for open in self.knowledge.take_opens() {
            match open {
                WikiOpen::Open { path, anchor } => {
                    if path.is_file() {
                        self.open_and_jump(path, anchor.map(JumpTarget::Heading));
                    } else {
                        let msg = self.i18n.tf(
                            "backlinks.not_found",
                            &[("target", &path.display().to_string())],
                        );
                        self.push_toast(msg, ToastLevel::Warning);
                    }
                }
                WikiOpen::Ambiguous { target, candidates } => {
                    // Show candidates relative to the current note's folder when possible.
                    let base = self.doc.base_dir().map(Path::to_path_buf);
                    let list = candidates
                        .iter()
                        .map(|c| {
                            base.as_deref()
                                .and_then(|b| Path::new(c).strip_prefix(b).ok())
                                .map(|r| r.display().to_string())
                                .unwrap_or_else(|| c.clone())
                        })
                        .collect::<Vec<_>>()
                        .join("\n");
                    let msg = self.i18n.tf(
                        "backlinks.ambiguous",
                        &[("target", &target), ("candidates", &list)],
                    );
                    self.push_toast(msg, ToastLevel::Warning);
                }
                WikiOpen::NotFound { target } => {
                    let msg = self.i18n.tf("backlinks.not_found", &[("target", &target)]);
                    self.push_toast(msg, ToastLevel::Warning);
                }
            }
        }
        self.apply_pending_jump(ctx);
    }

    fn current_preview_diff(&mut self) -> Option<std::sync::Arc<SourceDiffIndex>> {
        let key = (self.doc.saved_generation(), self.doc.revision);
        let hit = self
            .cached_preview_diff
            .as_ref()
            .is_some_and(|(gen_id, rev, _)| *gen_id == key.0 && *rev == key.1);
        if !hit {
            let idx = std::sync::Arc::new(SourceDiffIndex::build(
                self.doc.saved_content(),
                &self.doc.content,
            ));
            self.cached_preview_diff = Some((key.0, key.1, idx));
        }
        self.cached_preview_diff
            .as_ref()
            .map(|(_, _, idx)| std::sync::Arc::clone(idx))
            .filter(|idx| !idx.is_empty())
    }

    /// Indentation shown in the status bar; only code-like files have one worth showing.
    fn current_indent(&mut self) -> Option<IndentStyle> {
        let file_type = self.doc.file_type();
        if matches!(file_type, FileType::Csv | FileType::Markdown | FileType::PlainText) {
            return None;
        }
        let key = (self.doc.saved_generation(), self.doc.revision, file_type);
        match self.cached_indent {
            Some((generation, revision, ft, style)) if (generation, revision, ft) == key => Some(style),
            _ => {
                let style = detect_indent(&self.doc.content, file_type);
                self.cached_indent = Some((key.0, key.1, key.2, style));
                Some(style)
            }
        }
    }

    fn active_structured_mode(&self, file_type: FileType) -> StructuredViewMode {
        match file_type {
            FileType::Json => self.json_view_mode,
            FileType::Xml => self.xml_view_mode,
            FileType::Csv => self.csv_view_mode,
            _ => file_type.default_structured_mode(),
        }
    }

    fn set_active_structured_mode(&mut self, file_type: FileType, mode: StructuredViewMode) {
        match file_type {
            FileType::Json => self.json_view_mode = mode,
            FileType::Xml => self.xml_view_mode = mode,
            FileType::Csv => self.csv_view_mode = mode,
            _ => {}
        }
    }

    fn sync_fonts(&mut self, ctx: &egui::Context) {
        if self.fonts.poll_scan()
            && (self.config.editor_font.is_some() || self.config.preview_font.is_some())
        {
            self.fonts_dirty = true;
        }
        if self.fonts_dirty {
            self.fonts_dirty = false;
            let applied = self.fonts.apply_to_context(
                ctx,
                self.config.editor_font.as_deref(),
                self.config.preview_font.as_deref(),
            );
            self.editor
                .set_font(applied.editor_family, applied.generation);
            self.preview.set_fonts(
                applied.preview_family,
                applied.preview_bold_family,
                applied.preview_inline_code_scale,
                applied.generation,
            );
            self.structured_preview.invalidate_font_cache();
            ctx.request_repaint();
        }
    }

    fn reset_document_view_state(&mut self) {
        let find = self.editor.take_find_for_new_document();
        let applied = self.fonts.applied().clone();
        self.editor = EditorState::new();
        self.editor
            .set_font(applied.editor_family, applied.generation);
        self.editor.restore_find(find);
        self.preview = PreviewCache::new();
        self.preview.set_fonts(
            applied.preview_family,
            applied.preview_bold_family,
            applied.preview_inline_code_scale,
            applied.generation,
        );
        self.structured_preview = StructuredPreviewCache::new();
        self.mermaid_preview.reset();
        self.expanded_mermaid = None;
        self.csv_delimiter = CsvDelimiter::Auto;
        self.line_col = (1, 1);
        self.last_editor_scroll_y = 0.0;
        self.last_preview_scroll_y = 0.0;
        self.last_preview_content_h = 0.0;
        self.last_preview_viewport_h = 0.0;
        self.pending_preview_scroll_y = Some(0.0);
        self.applied_editor_sync = false;
        self.suppress_sync_for_jump = false;
        self.scroll_sync_source = None;
        self.cached_preview_selection = None;
        self.pending_clear_undo = true;
    }

    fn sync_preview_selection(&mut self, ctx: &egui::Context) {
        if let Some(tracker) = ctx.plugin_opt::<PreviewSelectionTracker>() {
            let mut guard = tracker.lock();
            if let Some(settled) = guard.latest_settled_text.take() {
                self.cached_preview_selection = Some(settled);
            }
        }

        let has_live_label_sel = ctx
            .plugin_opt::<egui::text_selection::LabelSelectionState>()
            .is_some_and(|p| p.lock().has_selection());
        if !has_live_label_sel && !egui::Popup::is_any_open(ctx) {
            self.cached_preview_selection = None;
        }
    }

    fn compute_edit_capabilities(
        &self,
        ctx: &egui::Context,
        file_type: FileType,
        effective_view_mode: ViewMode,
    ) -> EditCapabilities {
        let editor_visible = effective_view_mode != ViewMode::PreviewOnly;
        let has_editor_sel = editor_visible && self.editor.has_selection();
        let has_preview_sel = self.cached_preview_selection.is_some();
        EditCapabilities {
            can_undo: editor_visible && self.editor.can_undo(ctx, &self.doc.content),
            can_redo: editor_visible && self.editor.can_redo(ctx, &self.doc.content),
            can_cut: has_editor_sel,
            can_copy: has_editor_sel || has_preview_sel,
            can_paste: editor_visible,
            can_delete: has_editor_sel,
            can_select_all: editor_visible && !self.doc.content.is_empty(),
            can_reveal_in_preview: file_type.supports_preview(),
            auto_close: self.config.auto_close_brackets,
        }
    }

    fn reveal_cursor_in_preview(&mut self, ctx: &egui::Context) {
        let file_type = self.doc.file_type();
        if !file_type.supports_preview() {
            return;
        }
        if self.config.view_mode == ViewMode::EditorOnly {
            self.config.view_mode = ViewMode::Split;
        }
        let byte_offset = self.editor.cursor_byte_offset(&self.doc.content);
        if file_type == FileType::Markdown {
            self.preview
                .ensure_parsed(&self.doc.content, self.doc.revision);
            if let Some(y) = self.preview.reveal_byte_offset(byte_offset) {
                self.pending_preview_scroll_y = Some(y);
                self.suppress_sync_for_jump = true;
            }
        } else if file_type == FileType::Mermaid {
            self.mermaid_preview.ensure_compiled(
                &self.doc.content,
                self.doc.revision,
                &self.active_palette,
                &self.config.mermaid_style,
            );
        } else {
            let mode = self.active_structured_mode(file_type);
            self.structured_preview.ensure_parsed_for_mode(
                &self.doc.content,
                self.doc.revision,
                file_type,
                mode,
                self.csv_delimiter,
                self.csv_has_header,
            );
            if !self
                .structured_preview
                .reveal_byte_offset(mode, byte_offset)
            {
                let msg = self.i18n.t("toast.no_preview_element").to_owned();
                self.push_toast(msg, ToastLevel::Info);
            }
        }
        ctx.request_repaint();
    }

    fn handle_edit_action(&mut self, ctx: &egui::Context, action: EditAction) {
        let file_type = self.doc.file_type();
        let effective_view_mode = if file_type.supports_preview() {
            self.config.view_mode
        } else {
            ViewMode::EditorOnly
        };
        let editor_visible = effective_view_mode != ViewMode::PreviewOnly;

        match action {
            EditAction::Undo => {
                if editor_visible && self.editor.undo(ctx, &mut self.doc.content) {
                    self.doc.mark_modified();
                }
            }
            EditAction::Redo => {
                if editor_visible && self.editor.redo(ctx, &mut self.doc.content) {
                    self.doc.mark_modified();
                }
            }
            EditAction::Cut => {
                if editor_visible && self.editor.cut_selection(ctx, &mut self.doc.content) {
                    self.doc.mark_modified();
                }
            }
            EditAction::Copy => {
                if editor_visible && self.editor.copy_selection(ctx, &self.doc.content) {
                    return;
                }
                if let Some(sel) = self.cached_preview_selection.clone() {
                    ctx.copy_text(sel);
                    let msg = self.i18n.t("toast.copied_selection").to_owned();
                    self.push_toast(msg, ToastLevel::Success);
                }
            }
            EditAction::Paste => {
                if editor_visible {
                    self.editor.request_paste(ctx, &self.doc.content);
                }
            }
            EditAction::Delete => {
                if editor_visible && self.editor.delete_selection(ctx, &mut self.doc.content) {
                    self.doc.mark_modified();
                }
            }
            EditAction::SelectAll => {
                if editor_visible {
                    self.editor.select_all(ctx, &self.doc.content);
                }
            }
            EditAction::Find => self.open_find(ctx, FindField::Query),
            EditAction::Replace => self.open_find(ctx, FindField::Replacement),
            EditAction::Indent
            | EditAction::Outdent
            | EditAction::ToggleComment
            | EditAction::MoveLineUp
            | EditAction::MoveLineDown
            | EditAction::DuplicateLine => {
                let cmd = match action {
                    EditAction::Indent => CodeCommand::Indent,
                    EditAction::Outdent => CodeCommand::Outdent,
                    EditAction::ToggleComment => CodeCommand::ToggleComment,
                    EditAction::MoveLineUp => CodeCommand::MoveUp,
                    EditAction::MoveLineDown => CodeCommand::MoveDown,
                    _ => CodeCommand::Duplicate,
                };
                if editor_visible {
                    let content = &mut self.doc.content;
                    if self.editor.run_code_command(ctx, content, file_type, cmd) {
                        self.doc.mark_modified();
                    }
                    self.editor.focus();
                }
            }
            EditAction::GoToLine => self.open_goto_line(ctx),
            EditAction::GoToBracket => {
                if editor_visible {
                    self.editor.go_to_bracket(ctx, &self.doc.content);
                }
            }
            EditAction::SelectToBracket => {
                if editor_visible {
                    self.editor.select_to_bracket(ctx, &self.doc.content);
                }
            }
            EditAction::ToggleAutoClose => {
                self.config.auto_close_brackets = !self.config.auto_close_brackets;
                self.editor.auto_close = self.config.auto_close_brackets;
            }
            EditAction::TriggerCompletions => {
                if editor_visible && file_type == FileType::Markdown {
                    self.editor.trigger_completions();
                }
            }
            EditAction::RevealInPreview => {
                self.reveal_cursor_in_preview(ctx);
            }
        }
    }

    fn ensure_editor_visible(&mut self) {
        if self.doc.file_type().supports_preview() && self.config.view_mode == ViewMode::PreviewOnly
        {
            self.config.view_mode = ViewMode::Split;
        }
    }

    fn open_goto_line(&mut self, ctx: &egui::Context) {
        self.ensure_editor_visible();
        self.editor.open_goto_line();
        ctx.request_repaint();
    }

    fn open_find(&mut self, ctx: &egui::Context, field: FindField) {
        // Hits are shown in the editor, so make sure it is on screen.
        self.ensure_editor_visible();
        self.editor.close_goto_line();
        self.editor.open_find(&self.doc.content, field);
        ctx.request_repaint();
    }

    fn handle_find_shortcuts(&mut self, ctx: &egui::Context) {
        if self.expanded_mermaid.is_some() {
            return;
        }
        let pressed =
            |mods, key| ctx.input_mut(|i| i.consume_shortcut(&KeyboardShortcut::new(mods, key)));
        let find = pressed(Modifiers::COMMAND, Key::F);
        let replace = pressed(Modifiers::COMMAND, Key::H);
        let goto_line = pressed(Modifiers::COMMAND, Key::G);
        // Shift+F3 must precede F3.
        let prev = pressed(Modifiers::SHIFT, Key::F3);
        let next = pressed(Modifiers::NONE, Key::F3);
        let editor_visible = !self.doc.file_type().supports_preview()
            || self.config.view_mode != ViewMode::PreviewOnly;

        if goto_line {
            self.open_goto_line(ctx);
        } else if find {
            self.open_find(ctx, FindField::Query);
        } else if replace {
            self.open_find(ctx, FindField::Replacement);
        } else if prev || next {
            if self.editor.is_find_open() && editor_visible {
                self.editor.find_step(&self.doc.content, next && !prev);
                ctx.request_repaint();
            } else {
                self.open_find(ctx, FindField::Query);
            }
        }

        if editor_visible && self.editor.is_goto_line_open() {
            if ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape)) {
                self.editor.close_goto_line();
            }
        } else if editor_visible
            && self.editor.find_wants_escape(ctx)
            && ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape))
        {
            self.editor.close_find();
        }
    }

    fn handle_editor_context_actions(
        &mut self,
        ctx: &egui::Context,
        actions: Vec<EditorContextAction>,
    ) {
        for act in actions {
            match act {
                EditorContextAction::Edit(e) => self.handle_edit_action(ctx, e),
                EditorContextAction::Format(fmt) => self.apply_format(ctx, fmt),
                EditorContextAction::DataTool(dt) => self.handle_data_tool_action(ctx, dt),
            }
        }
    }

    fn push_toast(&mut self, message: impl Into<String>, level: ToastLevel) {
        let id = self.next_toast_id;
        self.next_toast_id = self.next_toast_id.saturating_add(1);
        self.toasts.push(ToastNotification::new(id, message, level));
    }

    fn sync_theme_visuals(&mut self, ctx: &egui::Context) {
        let resolved_id = self.themes.get(&self.config.theme_id).id.clone();
        if resolved_id != self.config.theme_id {
            self.config.theme_id = resolved_id.clone();
        }
        if self.last_applied_theme_id != resolved_id {
            self.active_palette = self.themes.get(&resolved_id).clone();
            theme::apply_egui_visuals(ctx, &self.active_palette);
            self.last_applied_theme_id = resolved_id;
            ctx.request_repaint();
        }
    }

    fn persist_config_if_changed(&mut self, force: bool) {
        if self.config != self.last_saved_config {
            let dirty_since = *self.config_dirty_since.get_or_insert_with(Instant::now);
            if force || dirty_since.elapsed() >= Duration::from_millis(500) {
                if config::save_config(&self.config).is_ok() {
                    self.last_saved_config = self.config.clone();
                    self.config_dirty_since = None;
                }
            }
        } else {
            self.config_dirty_since = None;
        }
    }

    fn sync_native_window_theme(&mut self, ctx: &egui::Context, frame: &eframe::Frame) {
        let focused = ctx.input(|i| i.viewport().focused == Some(true));
        let needs_post_focus_sync = !self.native_theme_synced_after_focus && focused;
        if self.last_applied_native_theme_id != self.active_palette.id || needs_post_focus_sync {
            theme::apply_native_window_theme(frame, &self.active_palette);
            self.last_applied_native_theme_id = self.active_palette.id.clone();
            if focused {
                self.native_theme_synced_after_focus = true;
            }
        }
    }

    fn update_window_title(&mut self, ctx: &egui::Context) {
        let dirty_mark = if self.doc.is_dirty() { "*" } else { "" };
        let doc_title = self.doc.display_title();
        let title = self.i18n.tf(
            "app.window_title_doc",
            &[("title", &doc_title), ("dirty", dirty_mark)],
        );
        if self.last_window_title != title {
            self.last_window_title = title.clone();
            ctx.send_viewport_cmd(egui::ViewportCommand::Title(title));
        }
    }

    fn handle_global_shortcuts(&mut self, ctx: &egui::Context) {
        if self.pending_dirty_action.is_some()
            || self.show_about_modal
            || self.show_mermaid_style_modal
            || self.updater.show_notes_modal()
        {
            return;
        }

        // Keep global egui scale at 1.0 since MyMD handles content zoom via ZoomState.
        if (ctx.zoom_factor() - 1.0).abs() > 1e-4 {
            ctx.set_zoom_factor(1.0);
        }

        // Ctrl+Shift+S must precede Ctrl+S.
        let save_as = ctx.input_mut(|i| {
            i.consume_shortcut(&KeyboardShortcut::new(
                Modifiers::COMMAND | Modifiers::SHIFT,
                Key::S,
            ))
        });
        if save_as {
            self.save_as_with_dialog();
            return;
        }

        let save = ctx
            .input_mut(|i| i.consume_shortcut(&KeyboardShortcut::new(Modifiers::COMMAND, Key::S)));
        if save {
            self.save_current_or_prompt();
            return;
        }

        let new_file = ctx
            .input_mut(|i| i.consume_shortcut(&KeyboardShortcut::new(Modifiers::COMMAND, Key::N)));
        if new_file {
            self.request_new_file();
            return;
        }

        let open_file = ctx
            .input_mut(|i| i.consume_shortcut(&KeyboardShortcut::new(Modifiers::COMMAND, Key::O)));
        if open_file {
            self.request_open_dialog();
            return;
        }

        let is_markdown = self.doc.file_type() == FileType::Markdown;

        let bold = ctx
            .input_mut(|i| i.consume_shortcut(&KeyboardShortcut::new(Modifiers::COMMAND, Key::B)));
        if bold && is_markdown {
            self.apply_format(ctx, FormatAction::Bold);
        }

        let italic = ctx
            .input_mut(|i| i.consume_shortcut(&KeyboardShortcut::new(Modifiers::COMMAND, Key::I)));
        if italic && is_markdown {
            self.apply_format(ctx, FormatAction::Italic);
        }

        let link = ctx
            .input_mut(|i| i.consume_shortcut(&KeyboardShortcut::new(Modifiers::COMMAND, Key::K)));
        if link && is_markdown {
            self.apply_format(ctx, FormatAction::Link);
        }

        let reveal_in_preview = ctx.input_mut(|i| {
            i.consume_shortcut(&KeyboardShortcut::new(
                Modifiers::COMMAND | Modifiers::SHIFT,
                Key::R,
            ))
        });
        if reveal_in_preview && self.doc.file_type().supports_preview() {
            self.reveal_cursor_in_preview(ctx);
        }

        let format_structured = ctx.input_mut(|i| {
            i.consume_shortcut(&KeyboardShortcut::new(
                Modifiers::COMMAND | Modifiers::SHIFT,
                Key::F,
            ))
        });
        if format_structured && matches!(self.doc.file_type(), FileType::Json | FileType::Xml) {
            self.handle_data_tool_action(ctx, DataToolAction::PrettyPrint);
        }

        // After Ctrl+Shift+F, which Ctrl+F would otherwise also match.
        self.handle_find_shortcuts(ctx);

        let export_pdf = ctx.input_mut(|i| {
            i.consume_shortcut(&KeyboardShortcut::new(
                Modifiers::COMMAND | Modifiers::SHIFT,
                Key::E,
            ))
        });
        if export_pdf {
            self.export_preview_pdf_dialog(ctx);
        }

        // Content zoom keyboard shortcuts (Ctrl+=, Ctrl++, Ctrl+-, Ctrl+0)
        let zoom_reset = ctx.input_mut(|i| {
            i.consume_shortcut(&KeyboardShortcut::new(Modifiers::COMMAND, Key::Num0))
        });
        if zoom_reset {
            self.config.zoom.reset();
        }

        let zoom_in = ctx.input_mut(|i| {
            i.consume_shortcut(&KeyboardShortcut::new(Modifiers::COMMAND, Key::Plus))
                || i.consume_shortcut(&KeyboardShortcut::new(Modifiers::COMMAND, Key::Equals))
                || i.consume_shortcut(&KeyboardShortcut::new(
                    Modifiers::COMMAND | Modifiers::SHIFT,
                    Key::Plus,
                ))
                || i.consume_shortcut(&KeyboardShortcut::new(
                    Modifiers::COMMAND | Modifiers::SHIFT,
                    Key::Equals,
                ))
        });
        if zoom_in {
            self.config.zoom.zoom_in();
        }

        let zoom_out = ctx.input_mut(|i| {
            i.consume_shortcut(&KeyboardShortcut::new(Modifiers::COMMAND, Key::Minus))
        });
        if zoom_out {
            self.config.zoom.zoom_out();
        }

        // Ctrl + Mouse Wheel over editor or preview pane (discrete 10% steps)
        let ctrl_held = ctx.input(|i| i.modifiers.command || i.modifiers.ctrl);
        if !ctrl_held {
            self.zoom_wheel_accum = 0.0;
        }

        let pointer_in_content = self.content_pane_rect.is_some_and(|rect| {
            ctx.input(|i| {
                i.pointer
                    .hover_pos()
                    .is_some_and(|pos| rect.contains(pos))
            })
        });

        if ctrl_held && pointer_in_content {
            let mut line_steps = 0i32;
            let mut point_delta = 0.0_f32;
            let mut consumed_wheel = false;

            ctx.input(|i| {
                for event in &i.raw.events {
                    match event {
                        Event::MouseWheel {
                            unit,
                            delta,
                            modifiers,
                            ..
                        } if modifiers.command || modifiers.ctrl => {
                            consumed_wheel = true;
                            match unit {
                                MouseWheelUnit::Line | MouseWheelUnit::Page => {
                                    if delta.y > 0.0 {
                                        line_steps += 1;
                                    } else if delta.y < 0.0 {
                                        line_steps -= 1;
                                    }
                                }
                                MouseWheelUnit::Point => {
                                    point_delta += delta.y;
                                }
                            }
                        }
                        Event::Zoom(factor) if (*factor - 1.0).abs() > 1e-4 => {
                            consumed_wheel = true;
                            point_delta += (*factor - 1.0) * 300.0;
                        }
                        _ => {}
                    }
                }
            });

            if consumed_wheel {
                ctx.input_mut(|i| {
                    i.smooth_scroll_delta = egui::Vec2::ZERO;
                });
            }

            if line_steps > 0 {
                for _ in 0..line_steps {
                    self.config.zoom.zoom_in();
                }
            } else if line_steps < 0 {
                for _ in 0..(-line_steps) {
                    self.config.zoom.zoom_out();
                }
            }

            if point_delta.abs() > 1e-4 {
                self.zoom_wheel_accum += point_delta;
                while self.zoom_wheel_accum >= 36.0 {
                    self.config.zoom.zoom_in();
                    self.zoom_wheel_accum -= 36.0;
                }
                while self.zoom_wheel_accum <= -36.0 {
                    self.config.zoom.zoom_out();
                    self.zoom_wheel_accum += 36.0;
                }
            }
        }
    }

    fn apply_format(&mut self, _ctx: &egui::Context, action: FormatAction) {
        if self.editor.apply_format_action(&mut self.doc.content, action) {
            self.doc.mark_modified();
        }
    }

    fn handle_data_tool_action(&mut self, ctx: &egui::Context, action: DataToolAction) {
        match action {
            DataToolAction::PrettyPrint | DataToolAction::Minify => {
                let pretty = matches!(action, DataToolAction::PrettyPrint);
                let result = match self.doc.file_type() {
                    FileType::Json => crate::structured::json::format_json(&self.doc.content, pretty),
                    FileType::Xml => crate::structured::xml::format_xml(&self.doc.content, pretty),
                    _ => return,
                };
                match result {
                    Ok(formatted) => {
                        let ft_name = self.doc.file_type().localized_name(&self.i18n).to_owned();
                        if formatted != self.doc.content {
                            let old = self.doc.content.clone();
                            self.doc.set_content(formatted);
                            self.editor
                                .record_external_diff(ctx, &old, &self.doc.content);
                        }
                        let key = if pretty {
                            "toast.formatted_doc"
                        } else {
                            "toast.minified_doc"
                        };
                        let msg = self.i18n.tf(key, &[("file_type", &ft_name)]);
                        self.push_toast(msg, ToastLevel::Success);
                    }
                    Err(diag) => {
                        let line_s = diag.line.to_string();
                        let col_s = diag.col.to_string();
                        let msg = self.i18n.tf(
                            "toast.diag_error",
                            &[
                                ("line", &line_s),
                                ("col", &col_s),
                                ("message", &diag.message),
                            ],
                        );
                        self.push_toast(msg, ToastLevel::Error);
                        self.editor.jump_to_byte(&self.doc.content, diag.byte_offset);
                    }
                }
            }
            DataToolAction::Validate => {
                let result = match self.doc.file_type() {
                    FileType::Json => crate::structured::json::validate_json(&self.doc.content),
                    FileType::Xml => crate::structured::xml::validate_xml(&self.doc.content),
                    FileType::Csv => crate::structured::csv::validate_csv(
                        &self.doc.content,
                        self.csv_delimiter,
                        self.csv_has_header,
                    ),
                    FileType::Mermaid => validate_mermaid(&self.doc.content),
                    _ => return,
                };
                match result {
                    Ok(msg) => {
                        self.push_toast(msg, ToastLevel::Success);
                    }
                    Err(diag) => {
                        let line_s = diag.line.to_string();
                        let col_s = diag.col.to_string();
                        let msg = self.i18n.tf(
                            "toast.diag_error",
                            &[
                                ("line", &line_s),
                                ("col", &col_s),
                                ("message", &diag.message),
                            ],
                        );
                        self.push_toast(msg, ToastLevel::Error);
                        self.editor.jump_to_byte(&self.doc.content, diag.byte_offset);
                    }
                }
            }
        }
    }

    fn request_new_file(&mut self) {
        if self.doc.is_dirty() {
            self.pending_dirty_action = Some(PendingAction::NewFile);
        } else {
            self.execute_pending_action(PendingAction::NewFile);
        }
    }

    fn request_new_file_with_type(&mut self, file_type: FileType) {
        if self.doc.is_dirty() {
            self.pending_dirty_action = Some(PendingAction::NewFileWithType(file_type));
        } else {
            self.execute_pending_action(PendingAction::NewFileWithType(file_type));
        }
    }

    fn request_open_dialog(&mut self) {
        if self.doc.is_dirty() {
            self.pending_dirty_action = Some(PendingAction::OpenDialog);
        } else {
            self.execute_pending_action(PendingAction::OpenDialog);
        }
    }

    fn request_open_file(&mut self, path: PathBuf) {
        if self.doc.is_dirty() {
            self.pending_dirty_action = Some(PendingAction::OpenPath(path));
        } else {
            self.execute_pending_action(PendingAction::OpenPath(path));
        }
    }

    fn save_current_or_prompt(&mut self) -> bool {
        if self.doc.path.is_some() {
            match self.doc.save() {
                Ok(()) => {
                    let title = self.doc.display_title();
                    if let Some(path) = self.doc.path.clone() {
                        config::push_recent_file(&mut self.config, path, MAX_RECENT_FILES);
                    }
                    let msg = self.i18n.tf("toast.saved", &[("title", &title)]);
                    self.push_toast(msg, ToastLevel::Success);
                    self.knowledge.invalidate();
                    true
                }
                Err(err) => {
                    self.push_toast(err, ToastLevel::Error);
                    false
                }
            }
        } else {
            self.save_as_with_dialog()
        }
    }

    fn save_as_with_dialog(&mut self) -> bool {
        let all_filters: &[(FileType, &str, &[&str])] = &[
            (
                FileType::Markdown,
                self.i18n.t("dialog.filter_markdown"),
                &["md", "markdown", "mdown", "mkd", "mdx"],
            ),
            (
                FileType::Mermaid,
                self.i18n.t("dialog.filter_mermaid"),
                &["mmd", "mermaid"],
            ),
            (
                FileType::Json,
                self.i18n.t("dialog.filter_json"),
                &["json", "geojson"],
            ),
            (
                FileType::Xml,
                self.i18n.t("dialog.filter_xml"),
                &["xml", "xhtml", "xsd", "xsl", "xslt"],
            ),
            (
                FileType::Csv,
                self.i18n.t("dialog.filter_csv"),
                &["csv", "tsv"],
            ),
            (
                FileType::PlainText,
                self.i18n.t("dialog.filter_plain_text"),
                &["txt"],
            ),
        ];
        let active_ft = self.doc.file_type();
        let mut dialog = rfd::FileDialog::new();
        if let FileType::Code(lang) = active_ft {
            dialog = dialog.add_filter(lang.display_name(), lang.extensions());
        }
        for &(ft, label, exts) in all_filters {
            if ft == active_ft {
                dialog = dialog.add_filter(label, exts);
            }
        }
        for &(ft, label, exts) in all_filters {
            if ft != active_ft {
                dialog = dialog.add_filter(label, exts);
            }
        }
        dialog = dialog
            .add_filter(self.i18n.t("dialog.filter_all"), &["*"])
            .set_file_name(self.doc.display_title());
        if let Some(dir) = self.doc.base_dir() {
            dialog = dialog.set_directory(dir);
        }

        let Some(path) = dialog.save_file() else {
            return false;
        };

        match self.doc.save_as(path.clone()) {
            Ok(()) => {
                let title = self.doc.display_title();
                config::push_recent_file(&mut self.config, path, MAX_RECENT_FILES);
                let msg = self.i18n.tf("toast.saved_as", &[("title", &title)]);
                self.push_toast(msg, ToastLevel::Success);
                true
            }
            Err(err) => {
                self.push_toast(err, ToastLevel::Error);
                false
            }
        }
    }

    fn execute_pending_action(&mut self, action: PendingAction) {
        match action {
            PendingAction::NewFile => {
                self.doc = Document::new_empty();
                self.reset_document_view_state();
                let msg = self.i18n.t("toast.created_new").to_owned();
                self.push_toast(msg, ToastLevel::Info);
            }
            PendingAction::NewFileWithType(ft) => {
                self.doc = if ft == FileType::Mermaid {
                    Document::new_starter_with_type(ft, INITIAL_MERMAID_EXAMPLE.to_owned())
                } else {
                    Document::new_empty_with_type(ft)
                };
                self.reset_document_view_state();
                let msg = self.i18n.tf(
                    "toast.created_new_type",
                    &[("file_type", ft.localized_name(&self.i18n))],
                );
                self.push_toast(msg, ToastLevel::Info);
            }
            PendingAction::OpenDialog => {
                let code_exts: Vec<&str> = CodeLang::ALL
                    .iter()
                    .flat_map(|lang| lang.extensions())
                    .copied()
                    .collect();
                let mut supported_exts = vec![
                    "md", "markdown", "mdown", "mkd", "mdx", "mmd", "mermaid", "json", "geojson",
                    "xml", "xhtml", "xsd", "xsl", "xslt", "csv", "tsv", "txt",
                ];
                supported_exts.extend(&code_exts);
                let mut dialog = rfd::FileDialog::new()
                    .add_filter(self.i18n.t("dialog.filter_supported"), &supported_exts)
                    .add_filter(
                        self.i18n.t("dialog.filter_markdown"),
                        &["md", "markdown", "mdown", "mkd", "mdx"],
                    )
                    .add_filter(
                        self.i18n.t("dialog.filter_mermaid"),
                        &["mmd", "mermaid"],
                    )
                    .add_filter(self.i18n.t("dialog.filter_json"), &["json", "geojson"])
                    .add_filter(
                        self.i18n.t("dialog.filter_xml"),
                        &["xml", "xhtml", "xsd", "xsl", "xslt"],
                    )
                    .add_filter(self.i18n.t("dialog.filter_csv"), &["csv", "tsv"])
                    .add_filter(self.i18n.t("dialog.filter_code"), &code_exts)
                    .add_filter(self.i18n.t("dialog.filter_all"), &["*"]);
                if let Some(dir) = self.doc.base_dir() {
                    dialog = dialog.set_directory(dir);
                }
                if let Some(path) = dialog.pick_file() {
                    self.open_path_now(path);
                }
            }
            PendingAction::OpenPath(path) => {
                self.open_path_now(path);
            }
            PendingAction::Exit => {
                self.allow_close = true;
            }
            PendingAction::InstallUpdate(msi_path) => {
                self.install_downloaded_update(&msi_path);
            }
        }
    }

    fn handle_update_notices(&mut self, notices: Vec<UpdateNotice>) {
        for notice in notices {
            match notice {
                UpdateNotice::UpToDate => {
                    let msg = self
                        .i18n
                        .tf("update.toast_up_to_date", &[("version", CURRENT_VERSION)]);
                    self.push_toast(msg, ToastLevel::Info);
                }
                UpdateNotice::FeedNotConfigured => {
                    let msg = self.i18n.t("update.toast_not_configured").to_owned();
                    self.push_toast(msg, ToastLevel::Warning);
                }
                UpdateNotice::DownloadCancelled => {
                    let msg = self.i18n.t("update.toast_cancelled").to_owned();
                    self.push_toast(msg, ToastLevel::Info);
                }
            }
        }
    }

    fn trigger_manual_update_check(&mut self, ctx: &egui::Context) {
        if let Some(notice) = self.updater.check_now(ctx, &self.config) {
            self.handle_update_notices(vec![notice]);
        }
    }

    fn install_downloaded_update(&mut self, msi_path: &Path) -> bool {
        let (to_version, notes) = self
            .updater
            .current_manifest()
            .map(|m| (m.version.clone(), m.notes.clone()))
            .unwrap_or_else(|| (CURRENT_VERSION.to_owned(), String::new()));

        self.config.pending_update = Some(PendingUpdateRecord {
            from_version: CURRENT_VERSION.to_owned(),
            to_version: to_version.clone(),
            notes,
        });
        self.persist_config_if_changed(true);

        match launch_msi_installer(msi_path) {
            Ok(()) => {
                self.updater.mark_installing(to_version);
                self.allow_close = true;
                true
            }
            Err(err) => {
                self.config.pending_update = None;
                self.persist_config_if_changed(true);
                self.updater.mark_install_failed(err);
                false
            }
        }
    }

    fn handle_update_toast_action(&mut self, ctx: &egui::Context, action: UpdateToastAction) {
        match action {
            UpdateToastAction::Download => {
                self.updater.start_download(ctx);
            }
            UpdateToastAction::CancelDownload => {
                self.updater.cancel_download();
            }
            UpdateToastAction::RetryCheck => {
                self.trigger_manual_update_check(ctx);
            }
            UpdateToastAction::Install(msi_path) => {
                if self.doc.is_dirty() {
                    self.pending_dirty_action = Some(PendingAction::InstallUpdate(msi_path));
                } else if self.install_downloaded_update(&msi_path) {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
            }
            UpdateToastAction::ShowNotes => {
                self.updater.set_show_notes_modal(true);
            }
            UpdateToastAction::SkipVersion => {
                self.updater.skip_current_version(&mut self.config);
                self.persist_config_if_changed(true);
            }
            UpdateToastAction::Dismiss => {
                self.updater.dismiss_update_toast();
            }
        }
    }

    fn handle_file_tree_actions(&mut self, ctx: &egui::Context, actions: Vec<FileTreeAction>) {
        for action in actions {
            match action {
                FileTreeAction::Open(path) => self.request_open_file(path),
                FileTreeAction::CompareWithCurrent(path) => self.start_compare_with_file(path),
                FileTreeAction::Renamed { old, new } => {
                    let rebase = |p: &Path| crate::file_tree::ops::rebase_path(p, &old, &new);
                    if let Some(moved) = self.doc.path.as_deref().and_then(rebase) {
                        let type_before = self.doc.file_type();
                        self.doc.path = Some(moved);
                        if self.doc.file_type() != type_before {
                            // A new extension means a new language or preview; start fresh views.
                            self.preview = PreviewCache::new();
                            self.structured_preview = StructuredPreviewCache::new();
                            self.mermaid_preview.reset();
                        }
                    }
                    for recent in &mut self.config.recent_files {
                        if let Some(moved) = rebase(recent) {
                            *recent = moved;
                        }
                    }
                }
                FileTreeAction::Deleted(path) => {
                    let was_open = self.doc.path.as_deref().is_some_and(|p| p.starts_with(&path));
                    if was_open {
                        self.doc.detach_from_disk();
                    }
                    self.config.recent_files.retain(|p| !p.starts_with(&path));
                    let name = path
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_default();
                    let key = if was_open {
                        "file_tree.deleted_open"
                    } else {
                        "file_tree.deleted"
                    };
                    let msg = self.i18n.tf(key, &[("name", &name)]);
                    self.push_toast(msg, ToastLevel::Info);
                }
                FileTreeAction::CopyPath(path) => {
                    ctx.copy_text(path.display().to_string());
                    let msg = self.i18n.t("file_tree.copied_path").to_owned();
                    self.push_toast(msg, ToastLevel::Info);
                }
                FileTreeAction::Toast { message, error } => {
                    let level = if error { ToastLevel::Error } else { ToastLevel::Info };
                    self.push_toast(message, level);
                }
            }
        }
    }

    fn open_path_now(&mut self, path: PathBuf) {
        match Document::open(path.clone()) {
            Ok(doc) => {
                let title = doc.display_title();
                self.doc = doc;
                self.reset_document_view_state();
                config::push_recent_file(&mut self.config, path, MAX_RECENT_FILES);
                let msg = self.i18n.tf("toast.opened", &[("title", &title)]);
                self.push_toast(msg, ToastLevel::Success);
            }
            Err(err) => {
                self.push_toast(err, ToastLevel::Error);
            }
        }
    }

    fn handle_toolbar_actions(&mut self, ctx: &egui::Context, actions: Vec<ToolbarAction>) {
        for action in actions {
            match action {
                ToolbarAction::NewFile => self.request_new_file(),
                ToolbarAction::NewFileWithType(ft) => self.request_new_file_with_type(ft),
                ToolbarAction::SetFileType(ft) => {
                    self.doc.set_file_type_override(ft);
                    if ft == FileType::Markdown {
                        self.structured_preview = StructuredPreviewCache::new();
                        self.mermaid_preview.reset();
                    } else if ft == FileType::Mermaid {
                        self.preview = PreviewCache::new();
                        self.structured_preview = StructuredPreviewCache::new();
                        self.mermaid_preview.reset();
                        if self.doc.content.trim().is_empty() {
                            let old = self.doc.content.clone();
                            self.doc.set_content(INITIAL_MERMAID_EXAMPLE.to_owned());
                            self.editor
                                .record_external_diff(ctx, &old, &self.doc.content);
                        }
                    } else {
                        self.preview = PreviewCache::new();
                        self.mermaid_preview.reset();
                    }
                    let msg = self.i18n.tf(
                        "toast.switched_mode",
                        &[("file_type", ft.localized_name(&self.i18n))],
                    );
                    self.push_toast(msg, ToastLevel::Info);
                }
                ToolbarAction::OpenFile => self.request_open_dialog(),
                ToolbarAction::OpenRecent(path) => self.request_open_file(path),
                ToolbarAction::ClearRecent => {
                    self.config.recent_files.clear();
                    let msg = self.i18n.t("toast.cleared_recent").to_owned();
                    self.push_toast(msg, ToastLevel::Info);
                }
                ToolbarAction::Save => {
                    self.save_current_or_prompt();
                }
                ToolbarAction::SaveAs => {
                    self.save_as_with_dialog();
                }
                ToolbarAction::RegisterFileAssociations => {
                    match shell_integration::register_file_associations() {
                        Ok(count) => {
                            self.file_assoc_registered = true;
                            let count_s = count.to_string();
                            let msg = self
                                .i18n
                                .tf("toast.assoc_registered", &[("count", &count_s)]);
                            self.push_toast(msg, ToastLevel::Success);
                        }
                        Err(err) => {
                            self.push_toast(err, ToastLevel::Error);
                        }
                    }
                }
                ToolbarAction::UnregisterFileAssociations => {
                    match shell_integration::unregister_file_associations() {
                        Ok(_) => {
                            self.file_assoc_registered = false;
                            let msg = self.i18n.t("toast.assoc_unregistered").to_owned();
                            self.push_toast(msg, ToastLevel::Info);
                        }
                        Err(err) => {
                            self.push_toast(err, ToastLevel::Error);
                        }
                    }
                }
                ToolbarAction::Edit(act) => self.handle_edit_action(ctx, act),
                ToolbarAction::Format(fmt) => self.apply_format(ctx, fmt),
                ToolbarAction::DataTool(act) => self.handle_data_tool_action(ctx, act),
                ToolbarAction::LoadMermaidStarter => {
                    let name = self.i18n.t("mermaid.starter_example").to_owned();
                    self.load_mermaid_source(ctx, INITIAL_MERMAID_EXAMPLE, &name);
                }
                ToolbarAction::LoadMermaidTemplate(id) => {
                    if let Some(tmpl) = find_mermaid_template(id) {
                        self.load_mermaid_source(ctx, tmpl.source, tmpl.name);
                    }
                }
                ToolbarAction::SelectMermaidTheme(preset) => {
                    self.config.mermaid_style.theme = preset;
                    if !self.config.mermaid_style.custom_enabled {
                        self.config
                            .mermaid_style
                            .seed_custom_from_preset(&self.active_palette);
                    }
                }
                ToolbarAction::OpenMermaidStyleModal => {
                    self.show_mermaid_style_modal = true;
                }
                ToolbarAction::EmbedMermaidInitDirective => {
                    self.embed_mermaid_init_directive(ctx);
                }
                ToolbarAction::ExportMermaidSvg => self.export_current_mermaid_svg(),
                ToolbarAction::ExportPdf => self.export_preview_pdf_dialog(ctx),
                ToolbarAction::CompareWithFile => self.open_compare_file_dialog(),
                ToolbarAction::CompareWithSaved => self.start_compare_with_saved(),
                ToolbarAction::CompareWithClipboard => self.request_compare_with_clipboard(ctx),
                ToolbarAction::SetStructuredViewMode(mode) => {
                    self.set_active_structured_mode(self.doc.file_type(), mode);
                }
                ToolbarAction::ToggleCsvHeader => {
                    self.csv_has_header = !self.csv_has_header;
                }
                ToolbarAction::SetCsvDelimiter(delim) => {
                    self.csv_delimiter = delim;
                }
                ToolbarAction::SetViewMode(mode) => {
                    self.config.view_mode = mode;
                    self.compare = None;
                }
                ToolbarAction::ToggleOutline => {
                    self.config.show_outline = !self.config.show_outline;
                }
                ToolbarAction::ToggleScrollSync => {
                    self.config.scroll_sync = !self.config.scroll_sync;
                }
                ToolbarAction::ToggleLineNumbers => {
                    self.config.show_line_numbers = !self.config.show_line_numbers;
                }
                ToolbarAction::SelectEditorFont(font) => {
                    // Enforce strictly equal-width fonts for the edit area.
                    let validated = font.and_then(|name| {
                        self.fonts
                            .catalog()
                            .find_editor_font(&name)
                            .map(|entry| entry.family.clone())
                    });
                    if self.config.editor_font != validated {
                        self.config.editor_font = validated;
                        self.fonts_dirty = true;
                        self.persist_config_if_changed(true);
                        ctx.request_repaint();
                    }
                }
                ToolbarAction::SelectPreviewFont(font) => {
                    let validated = font.and_then(|name| {
                        self.fonts
                            .catalog()
                            .find_preview_font(&name)
                            .map(|entry| entry.family.clone())
                    });
                    if self.config.preview_font != validated {
                        self.config.preview_font = validated;
                        self.fonts_dirty = true;
                        self.persist_config_if_changed(true);
                        ctx.request_repaint();
                    }
                }
                ToolbarAction::ResetFonts => {
                    if self.config.editor_font.is_some() || self.config.preview_font.is_some() {
                        self.config.editor_font = None;
                        self.config.preview_font = None;
                        self.fonts_dirty = true;
                        self.persist_config_if_changed(true);
                        ctx.request_repaint();
                    }
                }
                ToolbarAction::RefreshSystemFonts => {
                    self.fonts.start_scan(ctx.clone());
                }
                ToolbarAction::SelectTheme(id) => {
                    self.config.theme_id = id;
                    self.sync_theme_visuals(ctx);
                }
                ToolbarAction::ImportTheme => self.import_theme_dialog(ctx),
                ToolbarAction::ExportTheme => self.export_theme_dialog(),
                ToolbarAction::ToggleThemeMode => {
                    let target = self
                        .themes
                        .toggle_mode_target(&self.config.theme_id)
                        .to_owned();
                    self.config.theme_id = target;
                    self.sync_theme_visuals(ctx);
                }
                ToolbarAction::SelectLocale(id) => {
                    let resolved = self.locales.get(&id).id.clone();
                    self.config.locale = resolved.clone();
                    self.i18n = self.locales.build_i18n(&resolved);
                    self.persist_config_if_changed(true);
                    let name = self.i18n.native_name().to_owned();
                    let msg = self.i18n.tf("toast.language_switched", &[("name", &name)]);
                    self.push_toast(msg, ToastLevel::Success);
                    ctx.request_repaint();
                }
                ToolbarAction::ImportLocale => self.import_locale_dialog(ctx),
                ToolbarAction::ExportLocale => self.export_locale_dialog(),
                ToolbarAction::ReloadLocales => self.reload_locales(ctx),
                ToolbarAction::CheckForUpdates => self.trigger_manual_update_check(ctx),
                ToolbarAction::ToggleAutoCheckUpdates => {
                    self.config.auto_check_updates = !self.config.auto_check_updates;
                    self.persist_config_if_changed(true);
                }
                ToolbarAction::ToggleUpdateStatus => {
                    self.updater.handle_status_click();
                }
                ToolbarAction::ShowAbout => {
                    self.show_about_modal = true;
                }
                ToolbarAction::JumpToHeading { slug, byte_offset } => {
                    self.jump_to_heading(&slug, byte_offset);
                }
                ToolbarAction::ZoomIn => self.config.zoom.zoom_in(),
                ToolbarAction::ZoomOut => self.config.zoom.zoom_out(),
                ToolbarAction::ZoomReset => self.config.zoom.reset(),
            }
        }
    }

    fn open_compare_file_dialog(&mut self) {
        let mut dialog = rfd::FileDialog::new();
        if let Some(dir) = self.doc.path.as_deref().and_then(Path::parent) {
            dialog = dialog.set_directory(dir);
        }
        if let Some(path) = dialog.pick_file() {
            self.start_compare_with_file(path);
        }
    }

    fn start_compare_with_file(&mut self, path: PathBuf) {
        match std::fs::read_to_string(&path) {
            Ok(raw) => {
                let normalized = raw.strip_prefix('\u{feff}').unwrap_or(&raw).replace("\r\n", "\n");
                if let Some(session) = self.compare.as_mut() {
                    session.set_file(path, normalized);
                } else {
                    self.compare = Some(CompareSession::with_file(path, normalized));
                }
            }
            Err(err) => {
                let path_s = path.display().to_string();
                let err_s = err.to_string();
                let msg = self.i18n.tf(
                    "toast.compare_open_failed",
                    &[("path", &path_s), ("error", &err_s)],
                );
                self.push_toast(msg, ToastLevel::Error);
            }
        }
    }

    fn start_compare_with_saved(&mut self) {
        self.compare = Some(CompareSession::with_saved_baseline());
    }

    fn request_compare_with_clipboard(&mut self, ctx: &egui::Context) {
        self.pending_compare_clipboard = true;
        ctx.send_viewport_cmd(egui::ViewportCommand::RequestPaste);
    }

    fn poll_pending_compare_clipboard(&mut self, ctx: &egui::Context) {
        if !self.pending_compare_clipboard {
            return;
        }
        let mut pasted: Option<String> = None;
        ctx.input_mut(|i| {
            let mut idx = 0;
            while idx < i.events.len() {
                if let Event::Paste(text) = &i.events[idx] {
                    pasted = Some(text.clone());
                    i.events.remove(idx);
                    break;
                }
                idx += 1;
            }
        });
        if let Some(raw) = pasted {
            self.pending_compare_clipboard = false;
            let normalized = raw.replace("\r\n", "\n");
            self.compare = Some(CompareSession::with_clipboard(normalized));
        }
    }

    fn handle_compare_shortcuts(&mut self, ctx: &egui::Context) {
        let Some(session) = self.compare.as_mut() else {
            return;
        };
        if ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape)) {
            self.compare = None;
            return;
        }
        if ctx.input_mut(|i| {
            i.consume_key(Modifiers::SHIFT, Key::F7)
                || i.consume_key(Modifiers::ALT | Modifiers::SHIFT, Key::F5)
        }) {
            session.prev_hunk();
        } else if ctx.input_mut(|i| {
            i.consume_key(Modifiers::NONE, Key::F7) || i.consume_key(Modifiers::ALT, Key::F5)
        }) {
            session.next_hunk();
        }
    }

    fn handle_compare_actions(&mut self, ctx: &egui::Context, actions: Vec<CompareAction>) {
        for action in actions {
            match action {
                CompareAction::Close => {
                    self.compare = None;
                }
                CompareAction::PickFile => {
                    self.open_compare_file_dialog();
                }
                CompareAction::CompareWithSaved => {
                    self.start_compare_with_saved();
                }
                CompareAction::CompareWithClipboard => {
                    self.request_compare_with_clipboard(ctx);
                }
                CompareAction::ApplyHunkToCurrent { new_content } => {
                    if new_content != self.doc.content {
                        let old = self.doc.content.clone();
                        self.doc.set_content(new_content);
                        self.editor
                            .record_external_diff(ctx, &old, &self.doc.content);
                        self.push_toast(
                            self.i18n.t("toast.compare_hunk_applied").to_owned(),
                            ToastLevel::Success,
                        );
                    }
                }
                CompareAction::CopyPatch(patch) => {
                    ctx.copy_text(patch);
                    self.push_toast(
                        self.i18n.t("toast.compare_patch_copied").to_owned(),
                        ToastLevel::Success,
                    );
                }
            }
        }
    }

    fn reload_locales(&mut self, ctx: &egui::Context) {
        let (reg, warnings) = LocaleRegistry::load_default();
        self.locales = reg;
        for warning in warnings {
            self.push_toast(warning, ToastLevel::Warning);
        }
        let resolved = self.locales.get(&self.config.locale).id.clone();
        self.config.locale = resolved.clone();
        self.i18n = self.locales.build_i18n(&resolved);
        let count_s = self.locales.all().len().to_string();
        let msg = self.i18n.tf("toast.locales_reloaded", &[("count", &count_s)]);
        self.push_toast(msg, ToastLevel::Info);
        ctx.request_repaint();
    }

    fn import_locale_dialog(&mut self, ctx: &egui::Context) {
        let Some(path) = rfd::FileDialog::new()
            .add_filter(self.i18n.t("dialog.filter_locale_toml"), &["toml"])
            .pick_file()
        else {
            return;
        };

        let raw = match std::fs::read_to_string(&path) {
            Ok(s) => s,
            Err(err) => {
                let err_s = err.to_string();
                let msg = self.i18n.tf("toast.locale_read_error", &[("err", &err_s)]);
                self.push_toast(msg, ToastLevel::Error);
                return;
            }
        };

        match self.locales.import_locale_toml(&raw, Some(path)) {
            Ok(id) => {
                if let Some(dir) = config::locales_dir() {
                    if let Err(err) = self.locales.save_custom_locale_to_dir(&id, &raw, &dir) {
                        self.push_toast(err, ToastLevel::Warning);
                    }
                }
                self.config.locale = id.clone();
                self.i18n = self.locales.build_i18n(&id);
                self.persist_config_if_changed(true);
                let name = self.i18n.native_name().to_owned();
                let msg = self.i18n.tf("toast.locale_imported", &[("name", &name)]);
                self.push_toast(msg, ToastLevel::Success);
                ctx.request_repaint();
            }
            Err(err) => {
                self.push_toast(err, ToastLevel::Error);
            }
        }
    }

    fn export_locale_dialog(&mut self) {
        let locale_id = self.i18n.locale_id().to_owned();
        let locale_name = self.i18n.native_name().to_owned();
        let mut dialog = rfd::FileDialog::new()
            .add_filter(self.i18n.t("dialog.filter_locale_toml"), &["toml"])
            .set_file_name(format!("{locale_id}.toml"));
        if let Some(dir) = config::locales_dir() {
            let _ = std::fs::create_dir_all(&dir);
            dialog = dialog.set_directory(&dir);
        }

        let Some(path) = dialog.save_file() else {
            return;
        };

        match self.locales.export_locale_toml(&locale_id) {
            Ok(toml_str) => match std::fs::write(&path, toml_str) {
                Ok(()) => {
                    let msg = self
                        .i18n
                        .tf("toast.locale_exported", &[("name", &locale_name)]);
                    self.push_toast(msg, ToastLevel::Success);
                }
                Err(err) => {
                    let err_s = err.to_string();
                    let msg = self
                        .i18n
                        .tf("toast.locale_export_error", &[("err", &err_s)]);
                    self.push_toast(msg, ToastLevel::Error);
                }
            },
            Err(err) => self.push_toast(err, ToastLevel::Error),
        }
    }

    fn jump_to_heading(&mut self, slug: &str, byte_offset: usize) {
        self.editor.jump_to_byte(&self.doc.content, byte_offset);
        if let Some(y) = self.preview.heading_offset(slug) {
            self.pending_preview_scroll_y = Some(y);
        }
        self.suppress_sync_for_jump = true;
    }

    fn jump_to_footnote(&mut self, label: &str, byte_offset: usize, ctx: &egui::Context) {
        self.editor.jump_to_byte(&self.doc.content, byte_offset);
        if let Some(y) = self.preview.reveal_footnote(label) {
            self.pending_preview_scroll_y = Some(y);
        }
        self.suppress_sync_for_jump = true;
        ctx.request_repaint();
    }

    fn jump_to_preview_block(&mut self, block_idx: usize, byte_offset: usize, ctx: &egui::Context) {
        self.editor.jump_to_byte(&self.doc.content, byte_offset);
        if let Some(y) = self.preview.reveal_block_index(block_idx) {
            self.pending_preview_scroll_y = Some(y);
        }
        self.suppress_sync_for_jump = true;
        ctx.request_repaint();
    }

    fn import_theme_dialog(&mut self, ctx: &egui::Context) {
        let Some(path) = rfd::FileDialog::new()
            .add_filter(self.i18n.t("dialog.filter_theme_json"), &["json"])
            .pick_file()
        else {
            return;
        };

        let raw = match std::fs::read_to_string(&path) {
            Ok(s) => s,
            Err(err) => {
                let err_s = err.to_string();
                let msg = self.i18n.tf("toast.theme_read_error", &[("err", &err_s)]);
                self.push_toast(msg, ToastLevel::Error);
                return;
            }
        };

        match self.themes.import_theme_json(&raw) {
            Ok(id) => {
                if let Some(dir) = config::themes_dir() {
                    if let Err(err) = self.themes.save_custom_theme_to_dir(&id, &dir) {
                        self.push_toast(err, ToastLevel::Warning);
                    }
                }
                let theme_name = self.themes.get(&id).name.clone();
                self.config.theme_id = id;
                self.last_applied_theme_id.clear();
                self.last_applied_native_theme_id.clear();
                self.sync_theme_visuals(ctx);
                self.persist_config_if_changed(true);
                let msg = self.i18n.tf("toast.theme_imported", &[("name", &theme_name)]);
                self.push_toast(msg, ToastLevel::Success);
            }
            Err(err) => {
                self.push_toast(err, ToastLevel::Error);
            }
        }
    }

    fn export_theme_dialog(&mut self) {
        let palette = self.active_palette.clone();
        let mut dialog = rfd::FileDialog::new()
            .add_filter(self.i18n.t("dialog.filter_theme_json"), &["json"])
            .set_file_name(format!("{}.json", palette.id));
        if let Some(dir) = config::themes_dir() {
            let _ = std::fs::create_dir_all(&dir);
            dialog = dialog.set_directory(&dir);
        }

        let Some(path) = dialog.save_file() else {
            return;
        };

        match self.themes.export_theme_json(&palette.id) {
            Ok(json) => match std::fs::write(&path, json) {
                Ok(()) => {
                    let msg = self
                        .i18n
                        .tf("toast.theme_exported", &[("name", &palette.name)]);
                    self.push_toast(msg, ToastLevel::Success);
                }
                Err(err) => {
                    let err_s = err.to_string();
                    let msg = self.i18n.tf("toast.theme_export_error", &[("err", &err_s)]);
                    self.push_toast(msg, ToastLevel::Error);
                }
            },
            Err(err) => self.push_toast(err, ToastLevel::Error),
        }
    }

    fn load_mermaid_source(&mut self, ctx: &egui::Context, source: &str, name: &str) {
        let old = self.doc.content.clone();
        self.doc.set_content(source.to_owned());
        self.editor
            .record_external_diff(ctx, &old, &self.doc.content);
        self.mermaid_preview.reset();
        let msg = self
            .i18n
            .tf("toast.mermaid_template_loaded", &[("name", name)]);
        self.push_toast(msg, ToastLevel::Info);
        ctx.request_repaint();
    }

    fn embed_mermaid_init_directive(&mut self, ctx: &egui::Context) {
        let directive = self
            .config
            .mermaid_style
            .to_init_directive(&self.active_palette);
        let updated = upsert_mermaid_init_directive(&self.doc.content, &directive);
        if updated != self.doc.content {
            let old = self.doc.content.clone();
            self.doc.set_content(updated);
            self.editor
                .record_external_diff(ctx, &old, &self.doc.content);
        }
        let msg = self.i18n.t("toast.mermaid_init_embedded").to_owned();
        self.push_toast(msg, ToastLevel::Success);
        ctx.request_repaint();
    }

    fn export_current_mermaid_svg(&mut self) {
        let stem = self
            .doc
            .path
            .as_ref()
            .and_then(|p| p.file_stem())
            .and_then(|s| s.to_str())
            .unwrap_or("diagram");
        let suggested = format!("{stem}.svg");
        if let Some((svg, _)) = self.mermaid_preview.current_svg() {
            let svg = svg.to_owned();
            self.export_mermaid_svg_dialog(&svg, &suggested);
            return;
        }
        match compile_mermaid_with_style(
            &self.doc.content,
            &self.active_palette,
            Some(&self.config.mermaid_style),
        ) {
            Ok(compiled) => self.export_mermaid_svg_dialog(&compiled.svg, &suggested),
            Err(err) => {
                let msg = self
                    .i18n
                    .tf("mermaid.parse_error", &[("message", &err.message)]);
                self.push_toast(msg, ToastLevel::Error);
            }
        }
    }

    fn export_mermaid_svg_dialog(&mut self, svg: &str, suggested_name: &str) {
        let mut dialog = rfd::FileDialog::new()
            .add_filter(self.i18n.t("dialog.filter_svg"), &["svg"])
            .set_file_name(suggested_name);
        if let Some(dir) = self.doc.base_dir() {
            dialog = dialog.set_directory(dir);
        }
        let Some(path) = dialog.save_file() else {
            return;
        };
        let filename = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or(suggested_name)
            .to_owned();
        match std::fs::write(&path, svg.as_bytes()) {
            Ok(()) => {
                let msg = self
                    .i18n
                    .tf("toast.svg_exported", &[("name", &filename)]);
                self.push_toast(msg, ToastLevel::Success);
            }
            Err(err) => {
                let err_s = err.to_string();
                let msg = self
                    .i18n
                    .tf("toast.svg_export_error", &[("err", &err_s)]);
                self.push_toast(msg, ToastLevel::Error);
            }
        }
    }

    fn export_preview_pdf_dialog(&mut self, ctx: &egui::Context) {
        if self.pending_pdf_export.is_some() {
            return;
        }
        let stem = self
            .doc
            .path
            .as_deref()
            .and_then(|p| p.file_stem())
            .and_then(|s| s.to_str())
            .filter(|s| !s.trim().is_empty())
            .unwrap_or("Untitled");
        let suggested = format!("{stem}.pdf");

        let mut dialog = rfd::FileDialog::new()
            .add_filter(self.i18n.t("dialog.filter_pdf"), &["pdf"])
            .set_file_name(&suggested);
        if let Some(dir) = self.doc.base_dir() {
            dialog = dialog.set_directory(dir);
        }
        let Some(mut path) = dialog.save_file() else {
            return;
        };
        if path.extension().is_none() {
            path.set_extension("pdf");
        }
        let filename = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or(&suggested)
            .to_owned();

        let req = crate::preview::pdf::PdfExportRequest {
            title: stem.to_owned(),
            content: self.doc.content.clone(),
            file_type: self.doc.file_type(),
            base_dir: self.doc.base_dir().map(Path::to_path_buf),
            palette: self.active_palette.clone(),
            mermaid_style: self.config.mermaid_style.clone(),
            csv_delimiter: self.csv_delimiter,
            csv_has_header: self.csv_has_header,
            callout_labels: crate::preview::pdf::CalloutLabels::from_i18n(&self.i18n),
        };

        let (tx, rx) = std::sync::mpsc::channel();
        self.pending_pdf_export = Some(rx);
        self.push_toast(
            self.i18n.t("toast.pdf_exporting").to_owned(),
            ToastLevel::Info,
        );

        let ctx_clone = ctx.clone();
        std::thread::spawn(move || {
            let outcome = crate::preview::pdf::export_preview_to_pdf(&req).and_then(|res| {
                std::fs::write(&path, &res.bytes)
                    .map(|()| (filename, res.page_count))
                    .map_err(|e| e.to_string())
            });
            let _ = tx.send(outcome);
            ctx_clone.request_repaint();
        });
    }

    fn poll_pdf_export(&mut self) {
        let Some(rx) = self.pending_pdf_export.as_ref() else {
            return;
        };
        match rx.try_recv() {
            Ok(Ok((filename, pages))) => {
                self.pending_pdf_export = None;
                let pages_s = pages.to_string();
                let msg = self
                    .i18n
                    .tf("toast.pdf_exported", &[("name", &filename), ("pages", &pages_s)]);
                self.push_toast(msg, ToastLevel::Success);
            }
            Ok(Err(err)) => {
                self.pending_pdf_export = None;
                let msg = self.i18n.tf("toast.pdf_export_error", &[("err", &err)]);
                self.push_toast(msg, ToastLevel::Error);
            }
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                self.pending_pdf_export = None;
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => {}
        }
    }

    fn handle_mermaid_actions(
        &mut self,
        ctx: &egui::Context,
        actions: Vec<StandaloneMermaidAction>,
    ) {
        for action in actions {
            match action {
                StandaloneMermaidAction::JumpToByte(off) => {
                    if self.config.view_mode == ViewMode::PreviewOnly {
                        self.config.view_mode = ViewMode::Split;
                    }
                    self.editor.jump_to_byte(&self.doc.content, off);
                    self.suppress_sync_for_jump = true;
                    ctx.request_repaint();
                }
                StandaloneMermaidAction::CopyText { label, text } => {
                    ctx.copy_text(text);
                    let msg = self.i18n.tf("toast.copied_item", &[("label", &label)]);
                    self.push_toast(msg, ToastLevel::Success);
                }
                StandaloneMermaidAction::ExportSvg {
                    svg,
                    suggested_name,
                } => {
                    self.export_mermaid_svg_dialog(&svg, &suggested_name);
                }
                StandaloneMermaidAction::ExportPdf => {
                    self.export_preview_pdf_dialog(ctx);
                }
                StandaloneMermaidAction::LoadStarterExample => {
                    let name = self.i18n.t("mermaid.starter_example").to_owned();
                    self.load_mermaid_source(ctx, INITIAL_MERMAID_EXAMPLE, &name);
                }
                StandaloneMermaidAction::Validate => {
                    self.handle_data_tool_action(ctx, DataToolAction::Validate);
                }
                StandaloneMermaidAction::SetViewMode(mode) => {
                    self.config.view_mode = mode;
                }
                StandaloneMermaidAction::ZoomIn => self.config.zoom.zoom_in(),
                StandaloneMermaidAction::ZoomOut => self.config.zoom.zoom_out(),
                StandaloneMermaidAction::ZoomReset => self.config.zoom.reset(),
            }
        }
    }

    fn handle_preview_actions(&mut self, ctx: &egui::Context, actions: Vec<PreviewAction>) {
        for action in actions {
            match action {
                PreviewAction::ToggleTask { byte_offset } => {
                    let old = self.doc.content.clone();
                    if self.doc.toggle_task_at_byte(byte_offset) {
                        self.editor
                            .record_external_diff(ctx, &old, &self.doc.content);
                    }
                }
                PreviewAction::JumpToHeading { slug, byte_offset } => {
                    self.jump_to_heading(&slug, byte_offset);
                }
                PreviewAction::JumpToFootnote { label, byte_offset } => {
                    self.jump_to_footnote(&label, byte_offset, ctx);
                }
                PreviewAction::JumpToBlock {
                    block_idx,
                    byte_offset,
                } => {
                    self.jump_to_preview_block(block_idx, byte_offset, ctx);
                }
                PreviewAction::JumpToByte(byte_offset) => {
                    if self.config.view_mode == ViewMode::PreviewOnly {
                        self.config.view_mode = ViewMode::Split;
                    }
                    self.editor.jump_to_byte(&self.doc.content, byte_offset);
                    self.suppress_sync_for_jump = true;
                    ctx.request_repaint();
                }
                PreviewAction::OpenUrl(url)
                    if url.starts_with(crate::preview::ast::WIKILINK_SCHEME) =>
                {
                    let raw = &url[crate::preview::ast::WIKILINK_SCHEME.len()..];
                    self.knowledge.follow_wikilink(self.doc.path.as_deref(), raw);
                    ctx.request_repaint();
                }
                PreviewAction::OpenUrl(url) => {
                    match resolve_link_target(&url, self.doc.base_dir()) {
                        ResolvedLink::ExternalUrl(target) => {
                            if shell_integration::open_external_url(&target).is_err() {
                                let msg = self
                                    .i18n
                                    .tf("toast.invalid_link_target", &[("url", url.trim())]);
                                self.push_toast(msg, ToastLevel::Error);
                            }
                        }
                        ResolvedLink::OpenLocalFile(path) => {
                            self.request_open_file(path);
                        }
                        ResolvedLink::Invalid => {
                            let msg = self
                                .i18n
                                .tf("toast.invalid_link_target", &[("url", url.trim())]);
                            self.push_toast(msg, ToastLevel::Error);
                        }
                    }
                }
                PreviewAction::CopyCode(code) => {
                    ctx.copy_text(code);
                    let msg = self.i18n.t("toast.copied_code_block").to_owned();
                    self.push_toast(msg, ToastLevel::Success);
                }
                PreviewAction::CopyText { label, text } => {
                    ctx.copy_text(text);
                    let msg = self.i18n.tf("toast.copied_item", &[("label", &label)]);
                    self.push_toast(msg, ToastLevel::Success);
                }
                PreviewAction::ExportMermaidSvg {
                    svg,
                    suggested_name,
                } => {
                    self.export_mermaid_svg_dialog(&svg, &suggested_name);
                }
                PreviewAction::ExpandMermaid { code, title } => {
                    self.expanded_mermaid = Some(ExpandedMermaidModal::new(title, code));
                }
                PreviewAction::SetViewMode(mode) => {
                    self.config.view_mode = mode;
                }
                PreviewAction::ToggleOutline => {
                    self.config.show_outline = !self.config.show_outline;
                }
                PreviewAction::ToggleScrollSync => {
                    self.config.scroll_sync = !self.config.scroll_sync;
                }
                PreviewAction::ExportPdf => {
                    self.export_preview_pdf_dialog(ctx);
                }
                PreviewAction::ZoomIn => self.config.zoom.zoom_in(),
                PreviewAction::ZoomOut => self.config.zoom.zoom_out(),
                PreviewAction::ZoomReset => self.config.zoom.reset(),
            }
        }
    }

    fn handle_structured_preview_actions(
        &mut self,
        ctx: &egui::Context,
        actions: Vec<StructuredPreviewAction>,
    ) {
        for action in actions {
            match action {
                StructuredPreviewAction::JumpToByte(off) => {
                    if self.config.view_mode == ViewMode::PreviewOnly {
                        self.config.view_mode = ViewMode::Split;
                    }
                    self.editor.jump_to_byte(&self.doc.content, off);
                    self.suppress_sync_for_jump = true;
                    ctx.request_repaint();
                }
                StructuredPreviewAction::CopyText { label, text } => {
                    ctx.copy_text(text);
                    let msg = self.i18n.tf("toast.copied_item", &[("label", &label)]);
                    self.push_toast(msg, ToastLevel::Success);
                }
                StructuredPreviewAction::SetStructuredViewMode(mode) => {
                    self.set_active_structured_mode(self.doc.file_type(), mode);
                }
                StructuredPreviewAction::DataTool(dt) => {
                    self.handle_data_tool_action(ctx, dt);
                }
                StructuredPreviewAction::ToggleCsvHeader => {
                    self.csv_has_header = !self.csv_has_header;
                }
                StructuredPreviewAction::SetCsvDelimiter(delim) => {
                    self.csv_delimiter = delim;
                }
                StructuredPreviewAction::SetViewMode(mode) => {
                    self.config.view_mode = mode;
                }
                StructuredPreviewAction::ExportPdf => {
                    self.export_preview_pdf_dialog(ctx);
                }
                StructuredPreviewAction::ZoomIn => self.config.zoom.zoom_in(),
                StructuredPreviewAction::ZoomOut => self.config.zoom.zoom_out(),
                StructuredPreviewAction::ZoomReset => self.config.zoom.reset(),
            }
        }
    }

    fn handle_drag_and_drop(&mut self, ctx: &egui::Context) {
        let accent = self.active_palette.ui.accent.to_color32();
        let (is_hovering, dropped_paths): (bool, Vec<PathBuf>) = ctx.input(|i| {
            let hovering = !i.raw.hovered_files.is_empty();
            let paths = i
                .raw
                .dropped_files
                .iter()
                .map(|f| f.path().to_path_buf())
                .collect();
            (hovering, paths)
        });

        if is_hovering {
            let screen = ctx.content_rect();
            egui::Area::new(egui::Id::unique("mymd_dnd_overlay"))
                .order(Order::Foreground)
                .fixed_pos(screen.min)
                .interactable(false)
                .show(ctx, |ui| {
                    let painter = ui.painter();
                    painter.rect_filled(
                        screen,
                        CornerRadius::ZERO,
                        Color32::from_rgba_unmultiplied(15, 20, 30, 175),
                    );
                    painter.rect_stroke(
                        screen.shrink(14.0),
                        CornerRadius::same(12),
                        Stroke::new(2.0, accent),
                        egui::StrokeKind::Inside,
                    );
                    painter.text(
                        screen.center(),
                        Align2::CENTER_CENTER,
                        self.i18n.t("app.dnd_overlay"),
                        FontId::proportional(20.0),
                        Color32::WHITE,
                    );
                });
        }

        for path in dropped_paths {
            match dnd::classify_dropped_path(&path, self.doc.base_dir()) {
                DropAction::OpenMarkdown(md_path) => {
                    self.request_open_file(md_path);
                }
                DropAction::InsertImage { path: img_path, markdown } => {
                    if self.doc.file_type() == FileType::Markdown {
                        if self
                            .editor
                            .insert_text_at_cursor(&mut self.doc.content, &markdown)
                        {
                            self.doc.mark_modified();
                            let name = img_path
                                .file_name()
                                .and_then(|n| n.to_str())
                                .unwrap_or("image");
                            let msg = self.i18n.tf("toast.inserted_image", &[("name", name)]);
                            self.push_toast(msg, ToastLevel::Success);
                        }
                    } else {
                        let msg = self.i18n.t("toast.image_markdown_only").to_owned();
                        self.push_toast(msg, ToastLevel::Warning);
                    }
                }
                DropAction::Unsupported { reason, .. } => {
                    self.push_toast(reason, ToastLevel::Error);
                }
            }
        }
    }

    fn handle_close_guard(&mut self, ctx: &egui::Context) {
        if ctx.input(|i| i.viewport().close_requested()) {
            if self.doc.is_dirty() && !self.allow_close {
                ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
                if self.pending_dirty_action.is_none() {
                    self.pending_dirty_action = Some(PendingAction::Exit);
                }
            } else {
                self.persist_config_if_changed(true);
            }
        }
    }

    fn render_preview_pane(&mut self, ui: &mut egui::Ui, zoom: ZoomState) -> PreviewPaneOutput {
        let avail = ui.available_rect_before_wrap();
        ui.painter().rect_filled(
            avail,
            CornerRadius::ZERO,
            self.active_palette.preview.bg.to_color32(),
        );

        let file_type = self.doc.file_type();
        if file_type == FileType::Mermaid {
            let mermaid_actions = Frame::new()
                .inner_margin(Margin::symmetric(14, 12))
                .show(ui, |ui| {
                    self.mermaid_preview.render(
                        ui,
                        &self.doc.content,
                        self.doc.revision,
                        self.config.view_mode,
                        &self.active_palette,
                        &self.config.mermaid_style,
                        zoom,
                        &self.i18n,
                    )
                })
                .inner;
            return PreviewPaneOutput {
                preview_actions: Vec::new(),
                structured_actions: Vec::new(),
                mermaid_actions,
                scroll_y: 0.0,
                content_h: 0.0,
                viewport_h: 0.0,
                applied_pending: false,
            };
        }

        let preview_diff = self.current_preview_diff();
        let preview_family = self.fonts.applied().preview_family.clone();
        if file_type != FileType::Markdown {
            let structured_actions = if file_type.supports_preview() {
                let mode = self.active_structured_mode(file_type);
                ui.scope(|ui| {
                    apply_preview_font_to_style(ui.style_mut(), &preview_family);
                    Frame::new()
                        .inner_margin(Margin::symmetric(14, 12))
                        .show(ui, |ui| {
                            self.structured_preview.render(
                                ui,
                                &self.doc.content,
                                self.doc.revision,
                                file_type,
                                mode,
                                self.config.view_mode,
                                self.csv_delimiter,
                                self.csv_has_header,
                                preview_diff.as_deref(),
                                &self.active_palette,
                                zoom,
                                &self.i18n,
                            )
                        })
                        .inner
                })
                .inner
            } else {
                Vec::new()
            };
            return PreviewPaneOutput {
                preview_actions: Vec::new(),
                structured_actions,
                mermaid_actions: Vec::new(),
                scroll_y: 0.0,
                content_h: 0.0,
                viewport_h: 0.0,
                applied_pending: false,
            };
        }

        if !self.image_loaders_installed {
            egui_extras::install_image_loaders(ui.ctx());
            self.image_loaders_installed = true;
        }

        let mut scroll_area = ScrollArea::vertical()
            .id_salt("mymd_preview_scroll")
            .wheel_scroll_multiplier(vec2(1.0, 1.6))
            .auto_shrink([false, false]);

        let applied_pending = if let Some(y) = self.pending_preview_scroll_y.take() {
            scroll_area = scroll_area.vertical_scroll_offset(y.max(0.0));
            true
        } else {
            false
        };

        let mut pane_actions = Vec::new();
        let menu_ctx = PreviewMenuContext {
            view_mode: self.config.view_mode,
            show_outline: self.config.show_outline,
            scroll_sync: self.config.scroll_sync,
        };

        let pane_scope = ui.scope(|ui| {
            apply_preview_font_to_style(ui.style_mut(), &preview_family);
            let scroll_output = scroll_area.show(ui, |ui| {
                Frame::new()
                    .inner_margin(Margin::symmetric(24, 18))
                    .show(ui, |ui| {
                        self.preview.render(
                            ui,
                            &self.doc.content,
                            self.doc.revision,
                            self.doc.base_dir(),
                            preview_diff.as_deref(),
                            &self.active_palette,
                            zoom,
                            &self.i18n,
                        )
                    })
                    .inner
            });
            scroll_output
        });

        let scroll_output = pane_scope.inner;
        pane_actions.extend(scroll_output.inner);

        if let Some(revealed_y) = self.preview.take_revealed_scroll_y() {
            self.pending_preview_scroll_y = Some(revealed_y);
            self.suppress_sync_for_jump = true;
            ui.ctx().request_repaint();
        }

        self.preview.show_context_menu(
            &pane_scope.response,
            menu_ctx,
            self.doc.base_dir(),
            &self.doc.content,
            self.cached_preview_selection.as_deref(),
            &self.i18n,
            &mut pane_actions,
        );

        let scroll_y = scroll_output.state.clamped_offset().y;
        let content_h = scroll_output.content_size.y;
        let viewport_h = scroll_output.inner_rect.height();

        PreviewPaneOutput {
            preview_actions: pane_actions,
            structured_actions: Vec::new(),
            mermaid_actions: Vec::new(),
            scroll_y,
            content_h,
            viewport_h,
            applied_pending,
        }
    }
}

impl eframe::App for MyMdApp {
    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.editor.auto_close = self.config.auto_close_brackets;

        if self.pending_clear_undo {
            self.pending_clear_undo = false;
            self.editor.clear_undo_history(&ctx);
        }

        self.sync_fonts(&ctx);
        self.sync_preview_selection(&ctx);
        self.sync_theme_visuals(&ctx);
        self.handle_close_guard(&ctx);
        self.poll_pending_compare_clipboard(&ctx);
        self.handle_compare_shortcuts(&ctx);
        self.handle_global_shortcuts(&ctx);

        // Non-blocking auto-updater: deferred startup check, timer expiry, and instant try_recv poll.
        self.updater.maybe_schedule_startup_check(&ctx, &self.config);
        self.updater.tick(&ctx);
        let update_notices = self.updater.poll(&mut self.config);
        self.handle_update_notices(update_notices);
        self.poll_pdf_export();
        self.tick_knowledge(&ctx);

        let file_type = self.doc.file_type();
        let structured_mode = self.active_structured_mode(file_type);
        let pre_effective_view_mode = if file_type.supports_preview() {
            self.config.view_mode
        } else {
            ViewMode::EditorOnly
        };
        let edit_caps = self.compute_edit_capabilities(&ctx, file_type, pre_effective_view_mode);
        let mut toolbar_actions = Vec::new();

        // 1. Top Toolbar
        egui::Panel::top("mymd_top_toolbar")
            .frame(
                Frame::new()
                    .fill(self.active_palette.ui.bg_toolbar.to_color32())
                    .inner_margin(Margin::symmetric(12, 7)),
            )
            .show_separator_line(true)
            .show(ui, |ui| {
                toolbar_actions.extend(render_top_toolbar(
                    ui,
                    file_type,
                    &self.config,
                    &self.themes,
                    &self.locales,
                    self.fonts.catalog(),
                    self.fonts.is_scanning(),
                    &mut self.font_picker_state,
                    &self.active_palette,
                    &self.i18n,
                    self.doc.is_dirty(),
                    self.file_assoc_registered,
                    self.updater.state(),
                    edit_caps,
                    structured_mode,
                    self.csv_delimiter,
                    self.structured_preview.detected_csv_delimiter(),
                    self.csv_has_header,
                ));
            });

        // 2. Bottom Status Bar
        let indent = self.current_indent();
        let structured_status = if file_type == FileType::Mermaid {
            self.mermaid_preview
                .status_summary()
                .map(|s| (s, self.mermaid_preview.has_error()))
        } else if file_type.supports_preview() && file_type != FileType::Markdown {
            self.structured_preview
                .status_summary()
                .map(|s| (s, self.structured_preview.has_error()))
        } else {
            None
        };
        egui::Panel::bottom("mymd_status_bar")
            .frame(
                Frame::new()
                    .fill(self.active_palette.ui.bg_toolbar.to_color32())
                    .inner_margin(Margin::symmetric(12, 6)),
            )
            .show_separator_line(true)
            .show(ui, |ui| {
                toolbar_actions.extend(render_status_bar(
                    ui,
                    &self.doc,
                    self.line_col,
                    &self.active_palette,
                    self.config.zoom,
                    structured_status,
                    indent,
                    self.updater.state(),
                    &self.i18n,
                ));
            });

        // 3. Left sidebar: Files, Outline and (with the MyMagni engine) Backlinks / Related tabs.
        let backlinks_tab_available = self.knowledge.engine_available();
        let related_tab_available = self.knowledge.semantic_available();
        if self.knowledge.probe_done()
            && ((self.config.side_panel_tab == SidePanelTab::Backlinks && !backlinks_tab_available)
                || (self.config.side_panel_tab == SidePanelTab::Related && !related_tab_available))
        {
            self.config.side_panel_tab = SidePanelTab::Files;
        }
        let files_visible =
            self.config.show_outline && self.config.side_panel_tab == SidePanelTab::Files;
        self.file_tree.set_active(&ctx, files_visible);
        if files_visible {
            self.file_tree.follow_document(&ctx, self.doc.path.as_deref());
            self.file_tree.poll(&ctx);
        }
        let mut tree_actions = Vec::new();
        let mut backlink_click: Option<(PathBuf, usize, usize)> = None;
        let mut related_click: Option<(PathBuf, Option<usize>)> = None;
        if self.config.show_outline {
            egui::Panel::left("mymd_outline_panel")
                .resizable(true)
                .default_size(240.0)
                .min_size(160.0)
                .max_size(480.0)
                .frame(
                    Frame::new()
                        .fill(self.active_palette.ui.bg_panel.to_color32())
                        .inner_margin(Margin::symmetric(10, 8)),
                )
                .show_separator_line(true)
                .show(ui, |ui| {
                    let palette = &self.active_palette;
                    let mut header_on_own_row = false;
                    let mut tabs = vec![
                        (SidePanelTab::Files, "file_tree.title"),
                        (SidePanelTab::Outline, "outline.title"),
                    ];
                    if backlinks_tab_available {
                        tabs.push((SidePanelTab::Backlinks, "backlinks.title"));
                    }
                    if related_tab_available {
                        tabs.push((SidePanelTab::Related, "related.title"));
                    }
                    let multi_row_tabs = tabs.len() >= 4;
                    if multi_row_tabs {
                        ui.horizontal_wrapped(|ui| {
                            ui.spacing_mut().item_spacing.x = 6.0;
                            ui.spacing_mut().item_spacing.y = 2.0;
                            for (tab, key) in &tabs {
                                let active = self.config.side_panel_tab == *tab;
                                let color = if active {
                                    palette.ui.text_primary
                                } else {
                                    palette.ui.text_muted
                                };
                                let label = egui::RichText::new(self.i18n.t(key))
                                    .size(11.5)
                                    .strong()
                                    .color(color.to_color32());
                                if ui.selectable_label(active, label).clicked() {
                                    self.config.side_panel_tab = *tab;
                                }
                            }
                        });
                        if self.config.side_panel_tab == SidePanelTab::Files {
                            header_on_own_row = true;
                        }
                    } else {
                        ui.horizontal(|ui| {
                            for (tab, key) in &tabs {
                                let active = self.config.side_panel_tab == *tab;
                                let color = if active {
                                    palette.ui.text_primary
                                } else {
                                    palette.ui.text_muted
                                };
                                let label = egui::RichText::new(self.i18n.t(key))
                                    .size(11.5)
                                    .strong()
                                    .color(color.to_color32());
                                if ui.selectable_label(active, label).clicked() {
                                    self.config.side_panel_tab = *tab;
                                }
                            }
                            if self.config.side_panel_tab == SidePanelTab::Files {
                                // With three tabs a narrow sidebar has no room for the file tree's
                                // header buttons; they then move to their own row below.
                                if ui.available_width() >= FILE_TREE_HEADER_MIN_WIDTH {
                                    ui.with_layout(
                                        egui::Layout::right_to_left(egui::Align::Center),
                                        |ui| {
                                            ui.spacing_mut().item_spacing.x = 2.0;
                                            render_file_tree_header(
                                                ui,
                                                &mut self.file_tree,
                                                palette,
                                                &self.i18n,
                                            );
                                        },
                                    );
                                } else {
                                    header_on_own_row = true;
                                }
                            }
                        });
                    }
                    if header_on_own_row {
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.spacing_mut().item_spacing.x = 2.0;
                            render_file_tree_header(ui, &mut self.file_tree, palette, &self.i18n);
                        });
                    }
                    ui.separator();
                    match self.config.side_panel_tab {
                        SidePanelTab::Files => {
                            tree_actions =
                                render_file_tree(ui, &mut self.file_tree, palette, &self.i18n);
                        }
                        SidePanelTab::Outline if file_type.supports_outline() => {
                            if let Some(act) = render_outline_panel(
                                ui,
                                &self.doc.headings,
                                palette,
                                &self.i18n,
                            ) {
                                toolbar_actions.push(act);
                            }
                        }
                        SidePanelTab::Outline => {
                            ui.add_space(8.0);
                            ui.label(
                                egui::RichText::new(self.i18n.t("outline.unsupported"))
                                    .italics()
                                    .size(12.5)
                                    .color(palette.ui.text_muted.to_color32()),
                            );
                        }
                        SidePanelTab::Backlinks => {
                            backlink_click = render_backlinks_panel(
                                ui,
                                &self.knowledge.backlinks,
                                self.knowledge.annotations.as_ref(),
                                file_type == FileType::Markdown && self.doc.path.is_some(),
                                palette,
                                &self.i18n,
                            );
                        }
                        SidePanelTab::Related => {
                            related_click = render_related_panel(
                                ui,
                                &self.knowledge.related,
                                file_type == FileType::Markdown && self.doc.path.is_some(),
                                palette,
                                &self.i18n,
                            );
                        }
                    }
                });
        }
        self.handle_file_tree_actions(&ctx, tree_actions);
        if let Some((path, line, col)) = backlink_click {
            self.open_and_jump(
                path,
                Some(JumpTarget::Line {
                    line,
                    col: Some(col),
                }),
            );
        }
        if let Some((path, line)) = related_click {
            if is_rich_external_doc(&path) {
                open_in_os_default(&path);
            } else {
                self.open_and_jump(
                    path,
                    line.map(|line| JumpTarget::Line { line, col: None }),
                );
            }
        }

        // Apply toolbar/outline/status actions before rendering central panes.
        self.handle_toolbar_actions(&ctx, toolbar_actions);

        let file_type = self.doc.file_type();
        let active_structured_mode = self.active_structured_mode(file_type);
        self.editor.set_active_structured_mode(active_structured_mode);
        let effective_view_mode = if file_type.supports_preview() {
            self.config.view_mode
        } else {
            ViewMode::EditorOnly
        };
        let mut editor_context_actions = Vec::new();
        let mut preview_actions = Vec::new();
        let mut structured_actions = Vec::new();
        let mut mermaid_actions = Vec::new();
        let mut compare_actions = Vec::new();

        // 4. Central Content Area
        self.editor
            .sync_diff_baseline(self.doc.saved_content(), self.doc.saved_generation());
        egui::CentralPanel::no_frame().show(ui, |ui| {
            let avail = ui.available_rect_before_wrap();
            self.content_pane_rect = Some(avail);
            ui.painter().rect_filled(
                avail,
                CornerRadius::ZERO,
                self.active_palette.ui.bg_app.to_color32(),
            );

            if let Some(session) = self.compare.as_mut() {
                let editor_font_family = self.editor.active_font_family();
                compare_actions = render_compare_view(
                    ui,
                    session,
                    &self.doc,
                    &self.active_palette,
                    self.config.zoom,
                    self.config.show_line_numbers,
                    &editor_font_family,
                    &self.i18n,
                );
            } else {
                match effective_view_mode {
                ViewMode::EditorOnly => {
                    let base_dir = self.doc.path.as_deref().and_then(Path::parent);
                    let ed_out = self.editor.show_for_file_type(
                        ui,
                        &mut self.doc.content,
                        file_type,
                        self.csv_delimiter,
                        self.csv_has_header,
                        base_dir,
                        &self.doc.headings,
                        &self.active_palette,
                        self.config.zoom,
                        self.config.show_line_numbers,
                        &self.i18n,
                    );
                    if ed_out.changed {
                        self.doc.mark_modified();
                    }
                    editor_context_actions = ed_out.context_actions;
                    self.line_col = ed_out.line_col;
                    self.last_editor_scroll_y = ed_out.scroll_offset_y;
                    self.applied_editor_sync = false;
                    self.suppress_sync_for_jump = false;
                }
                ViewMode::PreviewOnly => {
                    let pane = self.render_preview_pane(ui, self.config.zoom);
                    preview_actions = pane.preview_actions;
                    structured_actions = pane.structured_actions;
                    mermaid_actions = pane.mermaid_actions;
                    self.last_preview_scroll_y = pane.scroll_y;
                    self.last_preview_content_h = pane.content_h;
                    self.last_preview_viewport_h = pane.viewport_h;
                    self.suppress_sync_for_jump = false;
                }
                ViewMode::Split => {
                    let total_w = avail.width();
                    let usable_w = (total_w - SPLITTER_WIDTH).max(2.0);
                    self.config.split_ratio = self.config.split_ratio.clamp(0.2, 0.8);
                    let left_w = usable_w * self.config.split_ratio;

                    let left_rect = Rect::from_min_max(
                        avail.min,
                        pos2((avail.left() + left_w).min(avail.right()), avail.bottom()),
                    );
                    let splitter_rect = Rect::from_min_max(
                        pos2(left_rect.right(), avail.top()),
                        pos2(
                            (left_rect.right() + SPLITTER_WIDTH).min(avail.right()),
                            avail.bottom(),
                        ),
                    );
                    let right_rect = Rect::from_min_max(
                        pos2(splitter_rect.right(), avail.top()),
                        avail.max,
                    );

                    // Left: Editor pane
                    let base_dir = self.doc.path.as_deref().and_then(Path::parent);
                    let ed_out = ui
                        .scope_builder(
                            UiBuilder::new()
                                .id_salt("mymd_split_editor")
                                .max_rect(left_rect),
                            |ui| {
                                ui.set_clip_rect(left_rect);
                                self.editor.show_for_file_type(
                                    ui,
                                    &mut self.doc.content,
                                    file_type,
                                    self.csv_delimiter,
                                    self.csv_has_header,
                                    base_dir,
                                    &self.doc.headings,
                                    &self.active_palette,
                                    self.config.zoom,
                                    self.config.show_line_numbers,
                                    &self.i18n,
                                )
                            },
                        )
                        .inner;
                    if ed_out.changed {
                        self.doc.mark_modified();
                    }
                    editor_context_actions = ed_out.context_actions;
                    self.line_col = ed_out.line_col;

                    // Compute same-frame Editor -> Preview scroll sync BEFORE rendering preview.
                    let scroll_sync_active =
                        file_type.supports_scroll_sync() && self.config.scroll_sync;
                    let applied_editor_sync = std::mem::take(&mut self.applied_editor_sync);
                    let jumped = std::mem::take(&mut self.suppress_sync_for_jump) || ed_out.scroll_jumped;
                    if ed_out.scroll_jumped {
                        self.suppress_sync_for_jump = true;
                    }
                    let max_editor =
                        (ed_out.content_height - ed_out.viewport_height).max(0.0);
                    let editor_moved = !applied_editor_sync
                        && (ed_out.scroll_offset_y - self.last_editor_scroll_y).abs() > 0.5;
                    let pointer_pos = ctx.input(|i| i.pointer.hover_pos());
                    let pointer_in_preview = pointer_pos.is_some_and(|p| right_rect.contains(p));
                    let mut editor_drove_sync = false;

                    if scroll_sync_active && !jumped && editor_moved && !pointer_in_preview {
                        let max_preview_est =
                            (self.last_preview_content_h - self.last_preview_viewport_h).max(0.0);
                        if max_preview_est > 0.0 || ed_out.scroll_offset_y <= 0.5 {
                            let ratio = if max_editor > 0.0 {
                                (ed_out.scroll_offset_y / max_editor).clamp(0.0, 1.0)
                            } else {
                                0.0
                            };
                            self.pending_preview_scroll_y = Some(ratio * max_preview_est);
                            self.scroll_sync_source = Some(ScrollSyncSource::Editor);
                            editor_drove_sync = true;
                        }
                    }

                    // Center: Draggable 6px Splitter
                    let splitter_resp = ui.interact(
                        splitter_rect,
                        ui.scope_id().with("mymd_split_divider"),
                        Sense::drag(),
                    );
                    if splitter_resp.hovered() || splitter_resp.dragged() {
                        ui.set_cursor_icon(CursorIcon::ResizeHorizontal);
                    }
                    if splitter_resp.dragged() {
                        if let Some(pointer) = splitter_resp.interact_pointer_pos() {
                            let new_ratio =
                                ((pointer.x - avail.left()) / usable_w).clamp(0.2, 0.8);
                            self.config.split_ratio = new_ratio;
                        }
                    }

                    let active_splitter = splitter_resp.hovered() || splitter_resp.dragged();
                    let splitter_bg = if active_splitter {
                        self.active_palette.ui.accent.to_color32().gamma_multiply(0.35)
                    } else {
                        self.active_palette.ui.bg_toolbar.to_color32()
                    };
                    ui.painter()
                        .rect_filled(splitter_rect, CornerRadius::ZERO, splitter_bg);
                    let line_color = if active_splitter {
                        self.active_palette.ui.accent.to_color32()
                    } else {
                        self.active_palette.ui.border.to_color32()
                    };
                    ui.painter().vline(
                        splitter_rect.center().x,
                        splitter_rect.top()..=splitter_rect.bottom(),
                        Stroke::new(1.0, line_color),
                    );

                    // Right: Preview pane
                    let pane = ui
                        .scope_builder(
                            UiBuilder::new()
                                .id_salt("mymd_split_preview")
                                .max_rect(right_rect),
                            |ui| {
                                ui.set_clip_rect(right_rect);
                                self.render_preview_pane(ui, self.config.zoom)
                            },
                        )
                        .inner;
                    preview_actions = pane.preview_actions;
                    structured_actions = pane.structured_actions;
                    mermaid_actions = pane.mermaid_actions;
                    let preview_y = pane.scroll_y;
                    let preview_content_h = pane.content_h;
                    let preview_viewport_h = pane.viewport_h;
                    let applied_preview_sync = pane.applied_pending;

                    ui.advance_cursor_after_rect(avail);

                    self.last_preview_content_h = preview_content_h;
                    self.last_preview_viewport_h = preview_viewport_h;
                    let max_preview = (preview_content_h - preview_viewport_h).max(0.0);

                    if scroll_sync_active && !jumped && !editor_drove_sync {
                        let preview_moved = !applied_preview_sync
                            && (preview_y - self.last_preview_scroll_y).abs() > 0.5;
                        if preview_moved {
                            let ratio = if max_preview > 0.0 {
                                (preview_y / max_preview).clamp(0.0, 1.0)
                            } else {
                                0.0
                            };
                            self.editor.set_scroll_y(ratio * max_editor);
                            self.applied_editor_sync = true;
                            self.scroll_sync_source = Some(ScrollSyncSource::Preview);
                        } else if editor_moved && max_preview > 0.0 {
                            let ratio = if max_editor > 0.0 {
                                (ed_out.scroll_offset_y / max_editor).clamp(0.0, 1.0)
                            } else {
                                0.0
                            };
                            self.pending_preview_scroll_y = Some(ratio * max_preview);
                            self.scroll_sync_source = Some(ScrollSyncSource::Editor);
                        }
                    }

                    self.last_editor_scroll_y = ed_out.scroll_offset_y;
                    self.last_preview_scroll_y = preview_y;
                }
                }
            }
        });

        self.handle_compare_actions(&ctx, compare_actions);
        self.handle_editor_context_actions(&ctx, editor_context_actions);
        self.handle_preview_actions(&ctx, preview_actions);
        self.handle_structured_preview_actions(&ctx, structured_actions);
        self.handle_mermaid_actions(&ctx, mermaid_actions);
        self.handle_drag_and_drop(&ctx);

        // Unsaved-changes modal
        if let Some(pending) = self.pending_dirty_action.clone() {
            if let Some(choice) = render_dirty_modal(
                &ctx,
                &pending,
                &self.doc.display_title(),
                &self.active_palette,
                &self.i18n,
            ) {
                match choice {
                    ModalAction::Save => {
                        if self.save_current_or_prompt() {
                            self.pending_dirty_action = None;
                            let closes_app = matches!(
                                pending,
                                PendingAction::Exit | PendingAction::InstallUpdate(_)
                            );
                            self.execute_pending_action(pending);
                            if closes_app && self.allow_close {
                                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                            }
                        }
                    }
                    ModalAction::Discard => {
                        self.pending_dirty_action = None;
                        let closes_app = matches!(
                            pending,
                            PendingAction::Exit | PendingAction::InstallUpdate(_)
                        );
                        self.execute_pending_action(pending);
                        if closes_app && self.allow_close {
                            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                        }
                    }
                    ModalAction::Cancel => {
                        self.pending_dirty_action = None;
                        self.allow_close = false;
                    }
                }
            }
        }

        // About modal (License & Third-Party Notices)
        if self.show_about_modal && self.pending_dirty_action.is_none() {
            if let Some(action) = render_about_modal(
                &ctx,
                &mut self.about_tab,
                &mut self.about_tpn_filter,
                self.updater.state(),
                &self.active_palette,
                &self.i18n,
            ) {
                match action {
                    AboutModalAction::CopyLicense => {
                        ctx.copy_text(LICENSE_TEXT.to_owned());
                        let msg = self.i18n.t("about.copied_license").to_owned();
                        self.push_toast(msg, ToastLevel::Success);
                    }
                    AboutModalAction::CopyTpn => {
                        ctx.copy_text(THIRD_PARTY_NOTICES_TEXT.to_owned());
                        let msg = self.i18n.t("about.copied_tpn").to_owned();
                        self.push_toast(msg, ToastLevel::Success);
                    }
                    AboutModalAction::CheckForUpdates => {
                        self.show_about_modal = false;
                        self.trigger_manual_update_check(&ctx);
                    }
                    AboutModalAction::Close => {
                        self.show_about_modal = false;
                    }
                }
            }
        }

        // Update Release Notes modal
        if self.updater.show_notes_modal()
            && self.pending_dirty_action.is_none()
            && !self.show_about_modal
            && let Some((ver, notes, show_download_btn)) = self
                .updater
                .notes_preview()
                .map(|(v, n, d)| (v.to_owned(), n.to_owned(), d))
        {
            if let Some(action) = render_update_notes_modal(
                &ctx,
                &ver,
                &notes,
                show_download_btn,
                &self.active_palette,
                &self.i18n,
            ) {
                match action {
                    UpdateToastAction::Download => {
                        self.updater.set_show_notes_modal(false);
                        self.updater.start_download(&ctx);
                    }
                    _ => {
                        self.updater.set_show_notes_modal(false);
                    }
                }
            }
        }

        // Mermaid Theme & Custom Styling modal
        if self.show_mermaid_style_modal
            && self.pending_dirty_action.is_none()
            && !self.show_about_modal
        {
            if let Some(action) = render_mermaid_style_modal(
                &ctx,
                &mut self.config.mermaid_style,
                &self.active_palette,
                &self.i18n,
            ) {
                match action {
                    MermaidStyleModalAction::EmbedInitDirective => {
                        self.embed_mermaid_init_directive(&ctx);
                    }
                    MermaidStyleModalAction::Close => {
                        self.show_mermaid_style_modal = false;
                    }
                }
            }
        }

        // Expanded Mermaid pan/zoom modal
        if self.pending_dirty_action.is_none()
            && !self.show_about_modal
            && !self.show_mermaid_style_modal
        {
            let modal_style = (file_type == FileType::Mermaid).then_some(&self.config.mermaid_style);
            let modal_action = self.expanded_mermaid.as_mut().and_then(|modal| {
                modal.show(&ctx, &self.active_palette, modal_style, &self.i18n)
            });
            if let Some(action) = modal_action {
                match action {
                    ExpandedMermaidModalAction::Close => {
                        self.expanded_mermaid = None;
                    }
                    ExpandedMermaidModalAction::CopySource(code) => {
                        ctx.copy_text(code);
                        let label = self.i18n.t("mermaid.label_source").to_owned();
                        let msg = self.i18n.tf("toast.copied_item", &[("label", &label)]);
                        self.push_toast(msg, ToastLevel::Success);
                    }
                    ExpandedMermaidModalAction::CopySvg(svg) => {
                        ctx.copy_text(svg);
                        let label = self.i18n.t("mermaid.label_svg").to_owned();
                        let msg = self.i18n.tf("toast.copied_item", &[("label", &label)]);
                        self.push_toast(msg, ToastLevel::Success);
                    }
                    ExpandedMermaidModalAction::ExportSvg {
                        svg,
                        suggested_name,
                    } => {
                        self.export_mermaid_svg_dialog(&svg, &suggested_name);
                    }
                }
            }
        }

        // Floating interactive update toast card (anchored bottom-right above status bar)
        let mut toast_bottom_offset = 0.0_f32;
        let any_modal_open = self.pending_dirty_action.is_some()
            || self.show_about_modal
            || self.updater.show_notes_modal()
            || self.show_mermaid_style_modal
            || self.expanded_mermaid.is_some();
        if !any_modal_open && self.updater.should_show_update_toast() {
            let (toast_action, card_h) = render_update_toast(
                &ctx,
                self.updater.state(),
                &self.active_palette,
                &self.i18n,
            );
            if card_h > 0.0 {
                toast_bottom_offset = card_h + 8.0;
            }
            if let Some(action) = toast_action {
                self.handle_update_toast_action(&ctx, action);
            }
        }

        // Standard auto-fading toast notifications (stacked cleanly above any update toast card)
        render_toasts(&ctx, &mut self.toasts, toast_bottom_offset, &self.active_palette);

        self.sync_native_window_theme(&ctx, frame);
        self.update_window_title(&ctx);
        self.persist_config_if_changed(false);
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.persist_config_if_changed(true);
    }
}

/// Width the file tree's header buttons need beside the sidebar tabs.
const FILE_TREE_HEADER_MIN_WIDTH: f32 = 100.0;

fn same_path(a: &Path, b: &Path) -> bool {
    if a == b {
        return true;
    }
    let norm = |p: &Path| p.to_string_lossy().replace('/', "\\").to_lowercase();
    norm(a) == norm(b)
}

/// Sidebar list of notes linking to the current document. Returns a clicked (path, line, col).
/// MyMagni tags (accent) and file tags (muted) as chips, plus the file note; read-only.
fn render_annotations(
    ui: &mut egui::Ui,
    annotations: &magni_proto::FileAnnotations,
    palette: &ThemePalette,
    i18n: &I18n,
) {
    let has_tags = !annotations.tags.is_empty() || !annotations.file_tags.is_empty();
    if !has_tags && annotations.note.is_none() {
        return;
    }
    let muted = palette.ui.text_muted.to_color32();
    let hint = i18n.t("backlinks.annotations_hint");
    ui.add_space(6.0);
    if has_tags {
        let resp = ui
            .horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = egui::vec2(4.0, 4.0);
                let user_keys: Vec<String> =
                    annotations.tags.iter().map(|t| t.to_lowercase()).collect();
                let chips = annotations.tags.iter().map(|t| (t, true)).chain(
                    annotations
                        .file_tags
                        .iter()
                        .filter(|t| !user_keys.contains(&t.to_lowercase()))
                        .map(|t| (t, false)),
                );
                for (tag, user) in chips {
                    let (fill, fg) = if user {
                        (palette.ui.selection_bg.to_color32(), palette.ui.accent.to_color32())
                    } else {
                        (palette.ui.hover_bg.to_color32(), muted)
                    };
                    Frame::new()
                        .fill(fill)
                        .corner_radius(3.0)
                        .inner_margin(Margin::symmetric(5, 1))
                        .show(ui, |ui| {
                            ui.label(egui::RichText::new(format!("#{tag}")).size(11.5).color(fg));
                        });
                }
            })
            .response;
        resp.on_hover_text(hint);
    }
    if let Some(note) = &annotations.note {
        ui.add_space(4.0);
        let lines: Vec<&str> = note.body.lines().take(6).collect();
        let mut text = lines.join("\n");
        if note.body.lines().count() > 6 {
            text.push_str("\n…");
        }
        ui.add(
            egui::Label::new(
                egui::RichText::new(text)
                    .size(11.8)
                    .color(palette.ui.text_primary.to_color32()),
            )
            .wrap(),
        )
        .on_hover_text(hint);
    }
    ui.add_space(4.0);
    ui.separator();
}

fn render_backlinks_panel(
    ui: &mut egui::Ui,
    state: &BacklinksState,
    annotations: Option<&magni_proto::FileAnnotations>,
    has_note: bool,
    palette: &ThemePalette,
    i18n: &I18n,
) -> Option<(PathBuf, usize, usize)> {
    let muted = palette.ui.text_muted.to_color32();
    let note = |ui: &mut egui::Ui, text: &str| {
        ui.add_space(8.0);
        ui.label(egui::RichText::new(text).italics().size(12.5).color(muted));
    };
    if !has_note {
        note(ui, i18n.t("backlinks.unsupported"));
        return None;
    }
    if let Some(a) = annotations {
        render_annotations(ui, a, palette, i18n);
    }
    let resp = match state {
        BacklinksState::Idle | BacklinksState::Loading => {
            note(ui, i18n.t("backlinks.loading"));
            return None;
        }
        BacklinksState::Unavailable(msg) => {
            note(ui, i18n.t("backlinks.not_in_collection"));
            ui.add_space(4.0);
            ui.label(egui::RichText::new(msg).size(11.0).color(muted));
            return None;
        }
        BacklinksState::Ready(resp) => resp,
    };

    ui.add_space(2.0);
    let count = resp.backlinks.len().to_string();
    ui.label(
        egui::RichText::new(i18n.tf("backlinks.count", &[("count", &count)]))
            .size(11.5)
            .color(muted),
    );
    if resp.backlinks.is_empty() {
        note(ui, i18n.t("backlinks.empty"));
        return None;
    }

    let mut clicked = None;
    ScrollArea::vertical()
        .id_salt("mymd_backlinks_scroll")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            let mut last_source: Option<&str> = None;
            for b in &resp.backlinks {
                if last_source != Some(b.source_full_path.as_str()) {
                    last_source = Some(b.source_full_path.as_str());
                    ui.add_space(6.0);
                    let title = egui::RichText::new(&b.source_title)
                        .size(12.8)
                        .strong()
                        .color(palette.ui.accent.to_color32());
                    let r = ui
                        .add(egui::Label::new(title).sense(Sense::click()))
                        .on_hover_text(&b.source_full_path);
                    if r.clicked() {
                        clicked = Some((
                            PathBuf::from(&b.source_full_path),
                            b.link.line as usize,
                            b.link.col as usize,
                        ));
                    }
                    if r.hovered() {
                        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                    }
                }
                let line = egui::RichText::new(format!("{}  {}", b.link.line, b.link.context))
                    .size(11.8)
                    .color(palette.ui.text_primary.to_color32());
                let r = ui
                    .add(egui::Label::new(line).wrap().sense(Sense::click()))
                    .on_hover_text(i18n.tf(
                        "backlinks.line_tooltip",
                        &[("line", &b.link.line.to_string())],
                    ));
                if r.clicked() {
                    clicked = Some((
                        PathBuf::from(&b.source_full_path),
                        b.link.line as usize,
                        b.link.col as usize,
                    ));
                }
                if r.hovered() {
                    ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                }
            }
        });
    clicked
}

fn is_rich_external_doc(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase())
        .is_some_and(|e| matches!(e.as_str(), "pdf" | "docx" | "xlsx" | "pptx"))
}

fn open_in_os_default(path: &Path) {
    if !path.exists() {
        return;
    }
    #[cfg(windows)]
    {
        let _ = std::process::Command::new("cmd")
            .args(["/C", "start", ""])
            .arg(path)
            .spawn();
    }
    #[cfg(target_os = "macos")]
    {
        let _ = std::process::Command::new("open").arg(path).spawn();
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let _ = std::process::Command::new("xdg-open").arg(path).spawn();
    }
}

fn render_related_panel(
    ui: &mut egui::Ui,
    state: &RelatedState,
    has_note: bool,
    palette: &ThemePalette,
    i18n: &I18n,
) -> Option<(PathBuf, Option<usize>)> {
    let muted = palette.ui.text_muted.to_color32();
    let note = |ui: &mut egui::Ui, text: &str| {
        ui.add_space(8.0);
        ui.add(
            egui::Label::new(egui::RichText::new(text).italics().size(12.2).color(muted)).wrap(),
        );
    };
    if !has_note {
        note(ui, i18n.t("related.unsupported"));
        return None;
    }
    let resp = match state {
        RelatedState::Idle | RelatedState::Loading => {
            note(ui, i18n.t("related.loading"));
            return None;
        }
        RelatedState::Unavailable(msg) => {
            note(ui, i18n.t("related.not_indexed"));
            ui.add_space(4.0);
            ui.add(egui::Label::new(egui::RichText::new(msg).size(11.0).color(muted)).wrap());
            return None;
        }
        RelatedState::Ready(resp) => resp,
    };

    ui.add_space(2.0);
    let count = resp.items.len().to_string();
    ui.label(
        egui::RichText::new(i18n.tf("related.count", &[("count", &count)]))
            .size(11.5)
            .color(muted),
    );
    if !resp.semantic_available {
        ui.add_space(3.0);
        ui.add(
            egui::Label::new(
                egui::RichText::new(i18n.t("related.semantic_off"))
                    .italics()
                    .size(11.2)
                    .color(muted),
            )
            .wrap(),
        );
    }
    if resp.items.is_empty() {
        note(ui, i18n.t("related.empty"));
        return None;
    }

    let mut clicked = None;
    ScrollArea::vertical()
        .id_salt("mymd_related_scroll")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            for item in &resp.items {
                ui.add_space(7.0);
                let display_name = Path::new(&item.full_path)
                    .file_stem()
                    .or_else(|| Path::new(&item.full_path).file_name())
                    .map(|s| s.to_string_lossy().into_owned())
                    .unwrap_or_else(|| item.rel_path.clone());
                let title = egui::RichText::new(&display_name)
                    .size(12.8)
                    .strong()
                    .color(palette.ui.accent.to_color32());
                let r = ui
                    .add(egui::Label::new(title).sense(Sense::click()))
                    .on_hover_text(&item.full_path);
                if r.clicked() {
                    clicked = Some((
                        PathBuf::from(&item.full_path),
                        item.line.map(|l| l as usize),
                    ));
                }
                if r.hovered() {
                    ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                }

                // Reason pills + anchor
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = egui::vec2(4.0, 2.0);
                    for reason in &item.reasons {
                        let (label, accent) = match reason {
                            magni_proto::RelatedReason::Similar => {
                                let text = match item.similarity {
                                    Some(sim) => format!(
                                        "{} ~{}%",
                                        i18n.t("related.reason_similar"),
                                        (sim.clamp(0.0, 1.0) * 100.0).round() as u32
                                    ),
                                    None => i18n.t("related.reason_similar").to_string(),
                                };
                                (text, true)
                            }
                            magni_proto::RelatedReason::LinksTo => {
                                (i18n.t("related.reason_links_to").to_string(), false)
                            }
                            magni_proto::RelatedReason::LinkedFrom => {
                                (i18n.t("related.reason_linked_from").to_string(), false)
                            }
                        };
                        let (fill, fg) = if accent {
                            (
                                palette.ui.selection_bg.to_color32(),
                                palette.ui.accent.to_color32(),
                            )
                        } else {
                            (palette.ui.hover_bg.to_color32(), muted)
                        };
                        Frame::new()
                            .fill(fill)
                            .corner_radius(3.0)
                            .inner_margin(Margin::symmetric(5, 1))
                            .show(ui, |ui| {
                                ui.label(egui::RichText::new(label).size(10.8).color(fg));
                            });
                    }
                    if let Some(anchor) = item.anchor.as_deref().filter(|a| !a.is_empty()) {
                        ui.label(
                            egui::RichText::new(format!("· {anchor}"))
                                .size(11.0)
                                .color(muted),
                        );
                    }
                });

                if let Some(snippet) = item.snippet.as_deref().filter(|s| !s.is_empty()) {
                    let text = egui::RichText::new(snippet)
                        .size(11.6)
                        .color(palette.ui.text_primary.to_color32());
                    let sr = ui.add(egui::Label::new(text).wrap().sense(Sense::click()));
                    if sr.clicked() {
                        clicked = Some((
                            PathBuf::from(&item.full_path),
                            item.line.map(|l| l as usize),
                        ));
                    }
                    if sr.hovered() {
                        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                    }
                }
            }
        });
    clicked
}

#[cfg(test)]
mod related_tests {
    use super::*;
    use crate::i18n::I18n;
    use crate::theme::ThemeRegistry;

    #[test]
    fn headless_renders_related_panel_across_states() {
        let ctx = egui::Context::default();
        let themes = ThemeRegistry::new_with_builtins();
        let palette = themes.get("one-dark");
        let i18n = I18n::default();
        let ready = RelatedState::Ready(magni_proto::RelatedResponse {
            items: vec![
                magni_proto::RelatedItem {
                    full_path: "C:/vault/cat_fr.md".into(),
                    rel_path: "cat_fr.md".into(),
                    score: 0.032,
                    similarity: Some(0.89),
                    reasons: vec![
                        magni_proto::RelatedReason::Similar,
                        magni_proto::RelatedReason::LinkedFrom,
                    ],
                    line: Some(3),
                    anchor: Some("Le Chat".into()),
                    snippet: Some("Le chat dort sur le canapé.".into()),
                },
                magni_proto::RelatedItem {
                    full_path: "C:/vault/report.pdf".into(),
                    rel_path: "report.pdf".into(),
                    score: 0.015,
                    similarity: Some(0.75),
                    reasons: vec![magni_proto::RelatedReason::Similar],
                    line: Some(1),
                    anchor: Some("Page 2".into()),
                    snippet: None,
                },
            ],
            semantic_available: true,
        });
        let link_only = RelatedState::Ready(magni_proto::RelatedResponse {
            items: vec![],
            semantic_available: false,
        });
        for (has_note, state) in [
            (false, RelatedState::Idle),
            (true, RelatedState::Loading),
            (true, RelatedState::Unavailable("not indexed".into())),
            (true, ready),
            (true, link_only),
        ] {
            let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
                egui::Panel::left("test_related").show(ui, |ui| {
                    let _ = render_related_panel(ui, &state, has_note, palette, &i18n);
                });
            });
            out.textures_delta.clear();
        }
        assert!(is_rich_external_doc(Path::new("C:/vault/report.pdf")));
        assert!(!is_rich_external_doc(Path::new("C:/vault/cat_fr.md")));
    }
}
