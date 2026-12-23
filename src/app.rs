use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use egui::{
    Color32, CornerRadius, CursorIcon, Event, FontId, Frame, FullOutput, Key, KeyboardShortcut,
    Margin, Modifiers, MouseWheelUnit, Order, OutputCommand, Plugin, Rect, ScrollArea, Sense,
    Stroke, UiBuilder, pos2, vec2,
};

use crate::bidi::{self, DirHint};
use crate::compare::{CompareAction, CompareSession, render_compare_view};
use crate::config;
use crate::dnd;
use crate::document::Document;
use crate::editor::diff::SourceDiffIndex;
use crate::editor::code_edit::{CodeCommand, IndentStyle, detect_indent};
use crate::editor::find::FindField;
use crate::editor::EditorContextAction;
use crate::file_tree::{
    FileTree, FileTreeAction, render_file_tree, render_file_tree_header, render_sidebar_tab_bar,
};
use crate::fonts::{FontManager, apply_preview_font_to_style};
use crate::i18n::{I18n, LocaleRegistry};
use crate::knowledge::{BacklinksState, Knowledge, RelatedState, WikiOpen};
use crate::launch::{LaunchArgs, byte_offset_of};
use crate::model::{
    AppConfig, CodeLang, DataToolAction, DropAction, EditAction, EditCapabilities, FileType,
    FormatAction, PendingUpdateRecord, PreviewAction, SidePanelTab, StructuredPreviewAction,
    StructuredViewMode,
    ThemePalette, ViewMode, ZoomState,
};
use crate::preview::mermaid::{
    ExpandedMermaidModal, ExpandedMermaidModalAction, MermaidStyleModalAction,
    StandaloneMermaidAction, compile_mermaid_with_style,
    render_mermaid_style_modal, validate_mermaid,
};
use crate::preview::mermaid_templates::{
    INITIAL_MERMAID_EXAMPLE, find_mermaid_template, upsert_mermaid_init_directive,
};
use crate::preview::renderer::{ResolvedLink, resolve_link_target};
use crate::preview::PreviewMenuContext;
use crate::session::{self, MAX_RECENTLY_CLOSED, SessionState};
use crate::shell_integration;
use crate::single_instance::InstanceListener;
use crate::tab::{
    HydrateOutcome, MAX_HOT_RENDER_TABS, MAX_TOTAL_UNDO_BYTES, ScrollSyncSource, Tab, TabId,
    enforce_shared_undo_budget, evict_cold_tab_caches, find_tab_by_path,
};
use crate::tab_bar::{TabBarAction, TabBarState, render_tab_bar};
use crate::theme::{self, ThemeRegistry};
use crate::toolbar::{
    AboutModalAction, AboutTab, DiskConflictAction, FontPickerState, LICENSE_TEXT, ModalAction,
    PendingAction, THIRD_PARTY_NOTICES_TEXT, ToastLevel, ToastNotification, ToolbarAction,
    UpdateToastAction, ZenHudAction, render_about_modal, render_dirty_modal,
    render_disk_conflict_banner, render_large_file_modal, render_outline_panel, render_status_bar,
    render_toasts, render_top_toolbar, render_update_notes_modal, render_update_toast,
    render_zen_hud_pill, ui_galley, ui_widget_text, ui_widget_text_fmt, ui_wrapped_widget_text,
    with_tooltip,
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
    tabs: Vec<Tab>,
    active_tab: usize,
    tab_bar_state: TabBarState,
    tab_access_seq: u64,
    recently_closed: Vec<PathBuf>,
    persist_session: bool,
    last_saved_session: Option<SessionState>,
    session_dirty_since: Option<Instant>,
    instance_listener: Option<InstanceListener>,
    expanded_mermaid: Option<ExpandedMermaidModal>,
    pending_dirty_action: Option<PendingAction>,
    pending_large_file: Option<(PathBuf, u64)>,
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
    updater: UpdaterController,
    pending_pdf_export: Option<std::sync::mpsc::Receiver<Result<(String, usize), String>>>,
    file_tree: FileTree,
    compare: Option<CompareSession>,
    pending_compare_clipboard: bool,
    knowledge: Knowledge,
    pending_jump: Option<PendingJump>,
    zen_mode: bool,
    zen_entered_at: Option<Instant>,
    cached_doc_has_rtl: Option<(TabId, u64, bool)>,
}

/// Overlay / modal guards that take priority over `Escape` exiting Zen Mode.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct ZenEscapeGuards {
    has_modal: bool,
    compare_open: bool,
    find_or_goto_open: bool,
    autocomplete_open: bool,
    editor_selection_overlay: bool,
    egui_popup_open: bool,
}

impl ZenEscapeGuards {
    fn blocks_zen_exit(self) -> bool {
        self.has_modal
            || self.compare_open
            || self.find_or_goto_open
            || self.autocomplete_open
            || self.editor_selection_overlay
            || self.egui_popup_open
    }
}

fn handle_zen_toggle_shortcut(
    zen_mode: &mut bool,
    entered_at: &mut Option<Instant>,
    has_blocking_modal: bool,
    ctx: &egui::Context,
) -> bool {
    if has_blocking_modal {
        return false;
    }
    let toggled = ctx.input_mut(|i| {
        i.consume_shortcut(&KeyboardShortcut::new(Modifiers::NONE, Key::F11))
            || i.consume_shortcut(&KeyboardShortcut::new(
                Modifiers::COMMAND | Modifiers::SHIFT,
                Key::Z,
            ))
    });
    if toggled {
        if *zen_mode {
            *zen_mode = false;
            *entered_at = None;
        } else {
            *zen_mode = true;
            *entered_at = Some(Instant::now());
        }
        ctx.request_repaint();
    }
    toggled
}

fn handle_zen_escape_transition(
    zen_mode: &mut bool,
    entered_at: &mut Option<Instant>,
    guards: ZenEscapeGuards,
    ctx: &egui::Context,
) -> bool {
    if !*zen_mode || guards.blocks_zen_exit() {
        return false;
    }
    if ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape)) {
        *zen_mode = false;
        *entered_at = None;
        ctx.request_repaint();
        return true;
    }
    false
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
        config: AppConfig,
        locales: LocaleRegistry,
        locale_warnings: Vec<String>,
    ) -> Self {
        let mut launch = LaunchArgs::default();
        if let Some(p) = initial_file {
            launch.file = Some(p.clone());
            launch.files = vec![p];
        }
        Self::new_with_launch(cc, launch, config, locales, locale_warnings, None, true)
    }

    pub fn new_with_launch(
        cc: &eframe::CreationContext<'_>,
        launch: LaunchArgs,
        mut config: AppConfig,
        locales: LocaleRegistry,
        locale_warnings: Vec<String>,
        instance_listener: Option<InstanceListener>,
        persist_session: bool,
    ) -> Self {
        cc.egui_ctx
            .options_mut(|opts| opts.zoom_with_keyboard = false);
        cc.egui_ctx.add_plugin(PreviewSelectionTracker::default());
        if let Some(listener) = &instance_listener {
            listener.attach_egui_context(cc.egui_ctx.clone());
        }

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

        // Restore session lazily (only the active tab is hydrated immediately).
        let mut tabs: Vec<Tab> = Vec::new();
        let mut active_tab = 0usize;
        let mut recently_closed: Vec<PathBuf> = Vec::new();
        let backups_dir = config::backups_dir();

        if persist_session && config.restore_session {
            if let Some(restored) = session::load_session() {
                let mut active_backup_files: HashSet<String> = HashSet::new();
                let mut mapped_active: Option<usize> = None;
                for (orig_idx, entry) in restored.tabs.into_iter().enumerate() {
                    let has_valid_backup = entry.backup.as_ref().is_some_and(|b| {
                        backups_dir
                            .as_deref()
                            .is_some_and(|dir| dir.join(&b.file).is_file())
                    });
                    let has_valid_file = entry.path.as_ref().is_some_and(|p| p.is_file());
                    if !has_valid_backup && !has_valid_file {
                        continue;
                    }
                    if let Some(b) = &entry.backup
                        && has_valid_backup
                    {
                        active_backup_files.insert(b.file.clone());
                    }
                    let new_idx = tabs.len();
                    if orig_idx == restored.active_tab {
                        mapped_active = Some(new_idx);
                    }
                    tabs.push(Tab::from_session_entry(entry, &initial_fonts));
                }
                if let Some(dir) = backups_dir.as_deref() {
                    session::prune_orphaned_backups(dir, &active_backup_files);
                }
                recently_closed = restored.recently_closed;
                if !tabs.is_empty() {
                    active_tab = mapped_active.unwrap_or(tabs.len().saturating_sub(1));
                }
            }
        }

        // Open any CLI files on top of the restored session (focusing if already present).
        let cli_files = launch.all_files();
        let mut last_cli_opened: Option<PathBuf> = None;
        for path in cli_files {
            if let Some(existing) = find_tab_by_path(&tabs, &path) {
                active_tab = existing;
                last_cli_opened = Some(path);
                continue;
            }
            match Document::open(path.clone()) {
                Ok(opened) => {
                    config::push_recent_file(&mut config, path.clone(), MAX_RECENT_FILES);
                    tabs.push(Tab::from_document(opened, false, &initial_fonts));
                    active_tab = tabs.len() - 1;
                    last_cli_opened = Some(path);
                }
                Err(err) => {
                    toasts.push(ToastNotification::new(
                        next_toast_id,
                        err,
                        ToastLevel::Error,
                    ));
                    next_toast_id += 1;
                }
            }
        }

        if tabs.is_empty() {
            tabs.push(Tab::from_document(
                Document::new_welcome(),
                true,
                &initial_fonts,
            ));
            active_tab = 0;
        }

        let mut updater = UpdaterController::new();
        if updater.consume_pending_update_outcome(&mut config) {
            let _ = config::save_config(&config);
        }

        let last_saved_config = config.clone();

        let mut app = Self {
            config,
            last_saved_config,
            themes,
            locales,
            i18n,
            fonts,
            fonts_dirty: false,
            font_picker_state: FontPickerState::default(),
            tabs,
            active_tab,
            tab_bar_state: TabBarState::default(),
            tab_access_seq: 1,
            recently_closed,
            persist_session,
            last_saved_session: None,
            session_dirty_since: None,
            instance_listener,
            expanded_mermaid: None,
            pending_dirty_action: None,
            pending_large_file: None,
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
            updater,
            pending_pdf_export: None,
            file_tree: FileTree::new(),
            compare: None,
            pending_compare_clipboard: false,
            knowledge: Knowledge::spawn(cc.egui_ctx.clone()),
            pending_jump: None,
            zen_mode: false,
            zen_entered_at: None,
            cached_doc_has_rtl: None,
        };

        app.ensure_active_hydrated();
        app.tabs[app.active_tab].last_accessed_seq = app.tab_access_seq;
        if let Some(line) = launch.line
            && let Some(path) = last_cli_opened
        {
            app.pending_jump = Some(PendingJump {
                path,
                target: JumpTarget::Line {
                    line,
                    col: launch.col,
                },
            });
        }
        app
    }

    // -------------------------------------------------------------------------
    // Active tab accessors & lifecycle helpers
    // -------------------------------------------------------------------------

    fn active_tab(&self) -> &Tab {
        &self.tabs[self.active_tab]
    }

    fn active_tab_mut(&mut self) -> &mut Tab {
        &mut self.tabs[self.active_tab]
    }

    fn active_doc(&self) -> &Document {
        self.tabs[self.active_tab]
            .doc()
            .expect("active tab must always be hydrated")
    }

    fn active_doc_mut(&mut self) -> &mut Document {
        self.tabs[self.active_tab]
            .doc_mut()
            .expect("active tab must always be hydrated")
    }

    fn active_doc_has_rtl(&mut self) -> bool {
        let tab = &self.tabs[self.active_tab];
        let Some(doc) = tab.doc() else {
            return false;
        };
        if doc.file_type() != FileType::Markdown {
            return false;
        }
        let key = (tab.id, doc.revision);
        if let Some((cached_id, cached_rev, has_rtl)) = self.cached_doc_has_rtl
            && cached_id == key.0
            && cached_rev == key.1
        {
            return has_rtl;
        }
        let has_rtl = bidi::contains_rtl_char(&doc.content);
        self.cached_doc_has_rtl = Some((key.0, key.1, has_rtl));
        has_rtl
    }

    fn ensure_active_hydrated(&mut self) {
        let backups_dir = config::backups_dir();
        loop {
            if self.tabs.is_empty() {
                let applied = self.fonts.applied().clone();
                self.tabs
                    .push(Tab::from_document(Document::new_empty(), false, &applied));
                self.active_tab = 0;
            }
            if self.active_tab >= self.tabs.len() {
                self.active_tab = self.tabs.len() - 1;
            }
            let applied = self.fonts.applied().clone();
            match self.tabs[self.active_tab].hydrate(backups_dir.as_deref()) {
                Ok(HydrateOutcome::AlreadyLoaded) => {
                    self.tabs[self.active_tab].ensure_caches(&applied);
                    break;
                }
                Ok(HydrateOutcome::LoadedFromDisk) => {
                    self.tabs[self.active_tab].apply_fonts(&applied);
                    self.tabs[self.active_tab].ensure_caches(&applied);
                    break;
                }
                Ok(HydrateOutcome::RestoredFromBackup { disk_conflict }) => {
                    self.tabs[self.active_tab].apply_fonts(&applied);
                    self.tabs[self.active_tab].ensure_caches(&applied);
                    if disk_conflict {
                        let title = self.tabs[self.active_tab].display_title();
                        let msg = self
                            .i18n
                            .tf("session.disk_conflict_toast", &[("name", &title)]);
                        self.push_toast(msg, ToastLevel::Warning);
                    }
                    break;
                }
                Err(err) => {
                    self.push_toast(err, ToastLevel::Error);
                    self.tabs.remove(self.active_tab);
                    if self.active_tab >= self.tabs.len() && !self.tabs.is_empty() {
                        self.active_tab = self.tabs.len() - 1;
                    }
                }
            }
        }
    }

    fn select_tab(&mut self, idx: usize) {
        if idx >= self.tabs.len() {
            return;
        }
        if idx != self.active_tab {
            self.active_tab = idx;
            self.expanded_mermaid = None;
            self.compare = None;
        }
        self.ensure_active_hydrated();
        self.tab_access_seq = self.tab_access_seq.saturating_add(1);
        self.tabs[self.active_tab].last_accessed_seq = self.tab_access_seq;
        let applied = self.fonts.applied().clone();
        self.tabs[self.active_tab].apply_fonts(&applied);
        self.tabs[self.active_tab].ensure_caches(&applied);
        self.tabs[self.active_tab].editor.auto_close = self.config.auto_close_brackets;
        evict_cold_tab_caches(&mut self.tabs, self.active_tab, MAX_HOT_RENDER_TABS);
    }

    fn enforce_undo_budget(&mut self) {
        enforce_shared_undo_budget(&mut self.tabs, self.active_tab, MAX_TOTAL_UNDO_BYTES);
    }

    fn find_tab_index(&self, id: TabId) -> Option<usize> {
        self.tabs.iter().position(|t| t.id == id)
    }

    fn delete_tab_backup(&mut self, idx: usize) {
        if let Some(fname) = self.tabs[idx].backup_filename.take()
            && let Some(dir) = config::backups_dir()
        {
            session::delete_backup(&dir, &fname);
        }
        self.tabs[idx].last_backed_up_revision = None;
        self.tabs[idx].backup_dirty_since = None;
    }

    fn close_tab_immediately(&mut self, idx: usize) {
        if idx >= self.tabs.len() {
            return;
        }
        self.delete_tab_backup(idx);
        if let Some(path) = self.tabs[idx].path().map(Path::to_path_buf) {
            self.recently_closed
                .retain(|p| !config::paths_match(p, &path));
            self.recently_closed.insert(0, path);
            self.recently_closed.truncate(MAX_RECENTLY_CLOSED);
        }
        self.tabs.remove(idx);
        if self.tabs.is_empty() {
            let applied = self.fonts.applied().clone();
            self.tabs
                .push(Tab::from_document(Document::new_empty(), false, &applied));
            self.active_tab = 0;
        } else if idx < self.active_tab {
            self.active_tab -= 1;
        } else if self.active_tab >= self.tabs.len() {
            self.active_tab = self.tabs.len() - 1;
        }
        self.expanded_mermaid = None;
        self.compare = None;
        self.ensure_active_hydrated();
        self.tab_access_seq = self.tab_access_seq.saturating_add(1);
        self.tabs[self.active_tab].last_accessed_seq = self.tab_access_seq;
        evict_cold_tab_caches(&mut self.tabs, self.active_tab, MAX_HOT_RENDER_TABS);
    }

    fn request_close_tab_at(&mut self, idx: usize) {
        if idx >= self.tabs.len() {
            return;
        }
        if self.tabs[idx].is_dirty() {
            let id = self.tabs[idx].id;
            self.select_tab(idx);
            self.pending_dirty_action = Some(PendingAction::CloseTab(id));
        } else {
            self.close_tab_immediately(idx);
        }
    }

    fn request_close_tabs(&mut self, ids: Vec<TabId>) {
        let mut dirty_ids = Vec::new();
        for id in ids {
            if let Some(idx) = self.find_tab_index(id) {
                if self.tabs[idx].is_dirty() {
                    dirty_ids.push(id);
                } else {
                    self.close_tab_immediately(idx);
                }
            }
        }
        if let Some(&first_dirty) = dirty_ids.first()
            && let Some(idx) = self.find_tab_index(first_dirty)
        {
            self.select_tab(idx);
            self.pending_dirty_action = Some(PendingAction::CloseTabs(dirty_ids));
        }
    }

    fn close_saved_tabs(&mut self) {
        let clean_ids: Vec<TabId> = self
            .tabs
            .iter()
            .filter(|t| !t.is_dirty())
            .map(|t| t.id)
            .collect();
        for id in clean_ids {
            if let Some(idx) = self.find_tab_index(id) {
                self.close_tab_immediately(idx);
            }
        }
    }

    fn reopen_last_closed(&mut self) {
        while let Some(path) = self.recently_closed.first().cloned() {
            self.recently_closed.remove(0);
            if path.is_file() {
                self.open_path_checked(path);
                return;
            }
        }
    }

    fn reorder_tab(&mut self, from: usize, to: usize) {
        if from >= self.tabs.len() || to >= self.tabs.len() || from == to {
            return;
        }
        let active_id = self.tabs[self.active_tab].id;
        let tab = self.tabs.remove(from);
        self.tabs.insert(to, tab);
        if let Some(new_active) = self.find_tab_index(active_id) {
            self.active_tab = new_active;
        }
    }

    fn new_tab(&mut self) {
        let applied = self.fonts.applied().clone();
        let tab = Tab::from_document(Document::new_empty(), false, &applied);
        self.tabs.push(tab);
        self.select_tab(self.tabs.len() - 1);
        let msg = self.i18n.t("toast.created_new").to_owned();
        self.push_toast(msg, ToastLevel::Info);
    }

    fn new_tab_with_type(&mut self, ft: FileType) {
        let doc = if ft == FileType::Mermaid {
            Document::new_starter_with_type(ft, INITIAL_MERMAID_EXAMPLE.to_owned())
        } else {
            Document::new_empty_with_type(ft)
        };
        let applied = self.fonts.applied().clone();
        let tab = Tab::from_document(doc, false, &applied);
        self.tabs.push(tab);
        self.select_tab(self.tabs.len() - 1);
        let msg = self.i18n.tf(
            "toast.created_new_type",
            &[("file_type", ft.localized_name(&self.i18n))],
        );
        self.push_toast(msg, ToastLevel::Info);
    }

    /// Check file size against `Document::LARGE_FILE_WARNING_BYTES` before opening a new tab.
    fn open_path_checked(&mut self, path: PathBuf) {
        if let Some(existing) = find_tab_by_path(&self.tabs, &path) {
            self.select_tab(existing);
            return;
        }
        if let Ok(meta) = std::fs::metadata(&path)
            && meta.len() > Document::LARGE_FILE_WARNING_BYTES
        {
            self.pending_large_file = Some((path, meta.len()));
            return;
        }
        self.open_path_now(path);
    }

    fn any_tab_dirty(&self) -> bool {
        self.tabs.iter().any(Tab::is_dirty)
    }

    fn first_dirty_tab_index(&self) -> Option<usize> {
        self.tabs.iter().position(Tab::is_dirty)
    }

    fn build_session_snapshot(&self) -> SessionState {
        let tabs: Vec<_> = self
            .tabs
            .iter()
            .filter(|t| !t.is_replaceable_initial())
            .map(Tab::to_session_entry)
            .collect();
        let active_id = self.tabs.get(self.active_tab).map(|t| t.session_id.as_str());
        let active_tab = active_id
            .and_then(|id| tabs.iter().position(|e| e.id == id))
            .unwrap_or(0);
        SessionState {
            version: session::SESSION_VERSION,
            active_tab,
            tabs,
            recently_closed: self.recently_closed.clone(),
        }
    }

    fn sync_hot_exit_backups(&mut self, force: bool) {
        if !self.persist_session || !self.config.restore_session {
            return;
        }
        let Some(backups_dir) = config::backups_dir() else {
            return;
        };
        let now = Instant::now();
        for tab in &mut self.tabs {
            let Some(doc) = tab.content.doc() else {
                continue;
            };
            if !doc.is_dirty() {
                if let Some(fname) = tab.backup_filename.take() {
                    session::delete_backup(&backups_dir, &fname);
                }
                tab.last_backed_up_revision = None;
                tab.backup_dirty_since = None;
                continue;
            }
            if tab.last_backed_up_revision == Some(doc.revision) && tab.backup_filename.is_some() {
                tab.backup_dirty_since = None;
                continue;
            }
            let dirty_since = *tab.backup_dirty_since.get_or_insert(now);
            let allowed_bg = doc.content.len() <= session::HOT_EXIT_BG_MAX_BYTES
                && dirty_since.elapsed() >= Duration::from_secs(2);
            if force || allowed_bg {
                let fname = tab
                    .backup_filename
                    .clone()
                    .unwrap_or_else(|| session::backup_filename_for(&tab.session_id));
                if session::write_backup(&backups_dir, &fname, &doc.content).is_ok() {
                    tab.backup_filename = Some(fname);
                    tab.last_backed_up_revision = Some(doc.revision);
                    tab.backup_dirty_since = None;
                }
            }
        }
    }

    fn persist_session_if_changed(&mut self, force: bool) {
        if !self.persist_session || !self.config.restore_session {
            return;
        }
        let snapshot = self.build_session_snapshot();
        if self.last_saved_session.as_ref() != Some(&snapshot) {
            let dirty_since = *self.session_dirty_since.get_or_insert_with(Instant::now);
            if force || dirty_since.elapsed() >= Duration::from_millis(500) {
                if session::save_session(&snapshot).is_ok() {
                    self.last_saved_session = Some(snapshot);
                    self.session_dirty_since = None;
                }
            }
        } else {
            self.session_dirty_since = None;
        }
    }

    fn poll_forwarded_launches(&mut self, ctx: &egui::Context) {
        let forwarded = match &self.instance_listener {
            Some(listener) => listener.drain(),
            None => return,
        };
        if forwarded.is_empty() {
            return;
        }
        for launch in forwarded {
            let files = launch.all_files();
            let mut target_path = None;
            for path in files {
                target_path = Some(path.clone());
                self.open_path_checked(path);
            }
            if let Some(line) = launch.line
                && let Some(path) = target_path
            {
                self.pending_jump = Some(PendingJump {
                    path,
                    target: JumpTarget::Line {
                        line,
                        col: launch.col,
                    },
                });
            }
        }
        ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
        ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
        ctx.request_repaint();
    }

    fn handle_tab_bar_actions(&mut self, ctx: &egui::Context, actions: Vec<TabBarAction>) {
        for action in actions {
            match action {
                TabBarAction::Select(idx) => {
                    self.select_tab(idx);
                    ctx.request_repaint();
                }
                TabBarAction::Close(idx) => {
                    self.request_close_tab_at(idx);
                }
                TabBarAction::CloseOthers(keep_idx) => {
                    let ids: Vec<TabId> = self
                        .tabs
                        .iter()
                        .enumerate()
                        .filter(|(i, _)| *i != keep_idx)
                        .map(|(_, t)| t.id)
                        .collect();
                    self.request_close_tabs(ids);
                }
                TabBarAction::CloseToRight(pivot_idx) => {
                    let ids: Vec<TabId> = self
                        .tabs
                        .iter()
                        .enumerate()
                        .filter(|(i, _)| *i > pivot_idx)
                        .map(|(_, t)| t.id)
                        .collect();
                    self.request_close_tabs(ids);
                }
                TabBarAction::CloseSaved => {
                    self.close_saved_tabs();
                }
                TabBarAction::NewTab => {
                    self.new_tab();
                }
                TabBarAction::Reorder { from, to } => {
                    self.reorder_tab(from, to);
                }
                TabBarAction::CopyPath(path) => {
                    ctx.copy_text(path.display().to_string());
                    let msg = self.i18n.t("file_tree.copied_path").to_owned();
                    self.push_toast(msg, ToastLevel::Info);
                }
                TabBarAction::RevealInFileTree(path) => {
                    self.config.show_outline = true;
                    self.config.side_panel_tab = SidePanelTab::Files;
                    self.file_tree.follow_document(ctx, Some(path.as_path()));
                }
                TabBarAction::ReopenClosed => {
                    self.reopen_last_closed();
                }
            }
        }
    }

    fn handle_disk_conflict_action(&mut self, ctx: &egui::Context, action: DiskConflictAction) {
        match action {
            DiskConflictAction::CompareWithSaved => {
                self.start_compare_with_saved();
            }
            DiskConflictAction::ReloadFromDisk => {
                let Some(path) = self.active_doc().path.clone() else {
                    self.active_tab_mut().disk_conflict_warning = false;
                    return;
                };
                match Document::open(path) {
                    Ok(reloaded) => {
                        let idx = self.active_tab;
                        self.delete_tab_backup(idx);
                        let applied = self.fonts.applied().clone();
                        let tab = self.active_tab_mut();
                        tab.content = crate::tab::TabContent::Loaded(reloaded);
                        tab.disk_conflict_warning = false;
                        tab.reset_view_caches(&applied);
                        tab.editor.clear_undo_history(ctx);
                        let msg = self.i18n.t("session.reloaded_from_disk").to_owned();
                        self.push_toast(msg, ToastLevel::Info);
                    }
                    Err(err) => {
                        self.push_toast(err, ToastLevel::Error);
                    }
                }
            }
            DiskConflictAction::Dismiss => {
                self.active_tab_mut().disk_conflict_warning = false;
            }
        }
    }

    /// Place the caret at `line`/`col` (1-based) of the startup document (`mymd file --line N`).
    pub fn queue_jump(&mut self, line: usize, col: Option<usize>) {
        if let Some(path) = self.active_doc().path.clone() {
            self.pending_jump = Some(PendingJump {
                path,
                target: JumpTarget::Line { line, col },
            });
        }
    }

    /// Open `path` in a tab (or focus it if already open) and then jump to `target`.
    fn open_and_jump(&mut self, path: PathBuf, target: Option<JumpTarget>) {
        if let Some(target) = target {
            self.pending_jump = Some(PendingJump {
                path: path.clone(),
                target,
            });
        }
        self.open_path_checked(path);
    }

    /// Apply a queued caret jump once its document is open; drop it if navigation was abandoned.
    fn apply_pending_jump(&mut self, ctx: &egui::Context) {
        let Some(jump) = self.pending_jump.as_ref() else { return };
        let is_open = self
            .active_doc()
            .path
            .as_deref()
            .is_some_and(|p| same_path(p, &jump.path));
        if !is_open {
            if self.pending_dirty_action.is_none() && self.pending_large_file.is_none() {
                self.pending_jump = None;
            }
            return;
        }
        let jump = self.pending_jump.take().unwrap();
        let byte = match jump.target {
            JumpTarget::Line { line, col } => {
                Some(byte_offset_of(&self.active_doc().content, line, col))
            }
            JumpTarget::Heading(name) => {
                let want = name.trim().to_lowercase();
                self.active_doc()
                    .headings
                    .iter()
                    .find(|h| h.title.trim().to_lowercase() == want || h.slug == want)
                    .map(|h| h.byte_offset)
            }
        };
        if let Some(byte) = byte {
            self.ensure_editor_visible();
            let tab = self.active_tab_mut();
            let content = &tab.content.doc().expect("hydrated").content;
            tab.editor.jump_to_byte(content, byte);
            ctx.request_repaint();
        }
    }

    /// Knowledge-engine housekeeping: refresh backlinks / related / completions and follow wikilinks.
    fn tick_knowledge(&mut self, ctx: &egui::Context) {
        let is_markdown = self.active_doc().file_type() == FileType::Markdown;
        let backlinks_visible =
            self.config.show_outline && self.config.side_panel_tab == SidePanelTab::Backlinks;
        let related_visible =
            self.config.show_outline && self.config.side_panel_tab == SidePanelTab::Related;
        let doc_path = self.active_doc().path.clone();
        self.knowledge.tick(
            ctx,
            doc_path.as_deref(),
            is_markdown,
            backlinks_visible,
            related_visible,
        );
        let (notes, rev) = {
            let (n, r) = self.knowledge.wiki_notes();
            (n.to_vec(), r)
        };
        self.active_tab_mut().editor.set_wiki_notes(&notes, rev);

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
                    let base = self.active_doc().base_dir().map(Path::to_path_buf);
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
        let tab = self.active_tab_mut();
        let doc = tab.content.doc().expect("hydrated");
        let key = (doc.saved_generation(), doc.revision);
        let hit = tab
            .cached_preview_diff
            .as_ref()
            .is_some_and(|(gen_id, rev, _)| *gen_id == key.0 && *rev == key.1);
        if !hit {
            let idx = std::sync::Arc::new(SourceDiffIndex::build(
                doc.saved_content(),
                &doc.content,
            ));
            tab.cached_preview_diff = Some((key.0, key.1, idx));
        }
        tab.cached_preview_diff
            .as_ref()
            .map(|(_, _, idx)| std::sync::Arc::clone(idx))
            .filter(|idx| !idx.is_empty())
    }

    /// Indentation shown in the status bar; only code-like files have one worth showing.
    fn current_indent(&mut self) -> Option<IndentStyle> {
        let tab = self.active_tab_mut();
        let doc = tab.content.doc().expect("hydrated");
        let file_type = doc.file_type();
        if matches!(file_type, FileType::Csv | FileType::Markdown | FileType::PlainText) {
            return None;
        }
        let key = (doc.saved_generation(), doc.revision, file_type);
        match tab.cached_indent {
            Some((generation, revision, ft, style)) if (generation, revision, ft) == key => Some(style),
            _ => {
                let style = detect_indent(&doc.content, file_type);
                tab.cached_indent = Some((key.0, key.1, key.2, style));
                Some(style)
            }
        }
    }

    fn active_structured_mode(&self, file_type: FileType) -> StructuredViewMode {
        self.active_tab().active_structured_mode(file_type)
    }

    fn set_active_structured_mode(&mut self, file_type: FileType, mode: StructuredViewMode) {
        self.active_tab_mut()
            .set_active_structured_mode(file_type, mode);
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
            for tab in &mut self.tabs {
                tab.apply_fonts(&applied);
            }
            ctx.request_repaint();
        }
    }

    fn sync_preview_selection(&mut self, ctx: &egui::Context) {
        if let Some(tracker) = ctx.plugin_opt::<PreviewSelectionTracker>() {
            let mut guard = tracker.lock();
            if let Some(settled) = guard.latest_settled_text.take() {
                self.active_tab_mut().cached_preview_selection = Some(settled);
            }
        }

        let has_live_label_sel = ctx
            .plugin_opt::<egui::text_selection::LabelSelectionState>()
            .is_some_and(|p| p.lock().has_selection());
        if !has_live_label_sel && !egui::Popup::is_any_open(ctx) {
            self.active_tab_mut().cached_preview_selection = None;
        }
    }

    fn compute_edit_capabilities(
        &self,
        ctx: &egui::Context,
        file_type: FileType,
        effective_view_mode: ViewMode,
    ) -> EditCapabilities {
        let tab = self.active_tab();
        let doc = tab.doc().expect("hydrated");
        let editor_visible = effective_view_mode != ViewMode::PreviewOnly;
        let has_editor_sel = editor_visible && tab.editor.has_selection();
        let has_preview_sel = tab.cached_preview_selection.is_some();
        EditCapabilities {
            can_undo: editor_visible && tab.editor.can_undo(ctx, &doc.content),
            can_redo: editor_visible && tab.editor.can_redo(ctx, &doc.content),
            can_cut: has_editor_sel,
            can_copy: has_editor_sel || has_preview_sel,
            can_paste: editor_visible,
            can_delete: has_editor_sel,
            can_select_all: editor_visible && !doc.content.is_empty(),
            can_reveal_in_preview: file_type.supports_preview(),
            auto_close: self.config.auto_close_brackets,
        }
    }

    fn reveal_cursor_in_preview(&mut self, ctx: &egui::Context) {
        let file_type = self.active_doc().file_type();
        if !file_type.supports_preview() {
            return;
        }
        if self.config.view_mode == ViewMode::EditorOnly {
            self.config.view_mode = ViewMode::Split;
        }
        let applied = self.fonts.applied().clone();
        let palette = self.active_palette.clone();
        let mermaid_style = self.config.mermaid_style.clone();
        let mut toast_no_element = false;
        {
            let tab = self.active_tab_mut();
            let mode = tab.active_structured_mode(file_type);
            let csv_delim = tab.csv_delimiter;
            let csv_header = tab.csv_has_header;
            let caches = tab.caches.get_or_insert_with(|| crate::tab::TabRenderCaches::new(&applied));
            let doc = match &tab.content {
                crate::tab::TabContent::Loaded(d) => d,
                _ => unreachable!("active tab must be hydrated"),
            };
            let byte_offset = tab.editor.cursor_byte_offset(&doc.content);
            if file_type == FileType::Markdown {
                caches.preview.ensure_parsed(&doc.content, doc.revision);
                if let Some(y) = caches.preview.reveal_byte_offset(byte_offset) {
                    tab.pending_preview_scroll_y = Some(y);
                    tab.suppress_sync_for_jump = true;
                }
            } else if file_type == FileType::Mermaid {
                caches.mermaid_preview.ensure_compiled(
                    &doc.content,
                    doc.revision,
                    &palette,
                    &mermaid_style,
                );
            } else {
                caches.structured_preview.ensure_parsed_for_mode(
                    &doc.content,
                    doc.revision,
                    file_type,
                    mode,
                    csv_delim,
                    csv_header,
                );
                if !caches
                    .structured_preview
                    .reveal_byte_offset(mode, byte_offset)
                {
                    toast_no_element = true;
                }
            }
        }
        if toast_no_element {
            let msg = self.i18n.t("toast.no_preview_element").to_owned();
            self.push_toast(msg, ToastLevel::Info);
        }
        ctx.request_repaint();
    }

    fn handle_edit_action(&mut self, ctx: &egui::Context, action: EditAction) {
        let file_type = self.active_doc().file_type();
        let effective_view_mode = if file_type.supports_preview() {
            self.config.view_mode
        } else {
            ViewMode::EditorOnly
        };
        let editor_visible = effective_view_mode != ViewMode::PreviewOnly;
        let mut modified = false;

        match action {
            EditAction::Undo => {
                if editor_visible {
                    let tab = self.active_tab_mut();
                    let doc = match &mut tab.content {
                        crate::tab::TabContent::Loaded(d) => d,
                        _ => unreachable!(),
                    };
                    if tab.editor.undo(ctx, &mut doc.content) {
                        doc.mark_modified();
                        modified = true;
                    }
                }
            }
            EditAction::Redo => {
                if editor_visible {
                    let tab = self.active_tab_mut();
                    let doc = match &mut tab.content {
                        crate::tab::TabContent::Loaded(d) => d,
                        _ => unreachable!(),
                    };
                    if tab.editor.redo(ctx, &mut doc.content) {
                        doc.mark_modified();
                        modified = true;
                    }
                }
            }
            EditAction::Cut => {
                if editor_visible {
                    let tab = self.active_tab_mut();
                    let doc = match &mut tab.content {
                        crate::tab::TabContent::Loaded(d) => d,
                        _ => unreachable!(),
                    };
                    if tab.editor.cut_selection(ctx, &mut doc.content) {
                        doc.mark_modified();
                        modified = true;
                    }
                }
            }
            EditAction::Copy => {
                let copied_editor = if editor_visible {
                    let tab = self.active_tab();
                    let doc = tab.doc().expect("hydrated");
                    tab.editor.copy_selection(ctx, &doc.content)
                } else {
                    false
                };
                if copied_editor {
                    return;
                }
                if let Some(sel) = self.active_tab().cached_preview_selection.clone() {
                    ctx.copy_text(sel);
                    let msg = self.i18n.t("toast.copied_selection").to_owned();
                    self.push_toast(msg, ToastLevel::Success);
                }
            }
            EditAction::Paste => {
                if editor_visible {
                    let tab = self.active_tab_mut();
                    let content = &tab.content.doc().expect("hydrated").content;
                    tab.editor.request_paste(ctx, content);
                }
            }
            EditAction::Delete => {
                if editor_visible {
                    let tab = self.active_tab_mut();
                    let doc = match &mut tab.content {
                        crate::tab::TabContent::Loaded(d) => d,
                        _ => unreachable!(),
                    };
                    if tab.editor.delete_selection(ctx, &mut doc.content) {
                        doc.mark_modified();
                        modified = true;
                    }
                }
            }
            EditAction::SelectAll => {
                if editor_visible {
                    let tab = self.active_tab_mut();
                    let content = &tab.content.doc().expect("hydrated").content;
                    tab.editor.select_all(ctx, content);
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
                    let tab = self.active_tab_mut();
                    let doc = match &mut tab.content {
                        crate::tab::TabContent::Loaded(d) => d,
                        _ => unreachable!(),
                    };
                    if tab.editor.run_code_command(ctx, &mut doc.content, file_type, cmd) {
                        doc.mark_modified();
                        modified = true;
                    }
                    tab.editor.focus();
                }
            }
            EditAction::GoToLine => self.open_goto_line(ctx),
            EditAction::GoToBracket => {
                if editor_visible {
                    let tab = self.active_tab_mut();
                    let content = &tab.content.doc().expect("hydrated").content;
                    tab.editor.go_to_bracket(ctx, content);
                }
            }
            EditAction::SelectToBracket => {
                if editor_visible {
                    let tab = self.active_tab_mut();
                    let content = &tab.content.doc().expect("hydrated").content;
                    tab.editor.select_to_bracket(ctx, content);
                }
            }
            EditAction::ToggleAutoClose => {
                self.config.auto_close_brackets = !self.config.auto_close_brackets;
                for tab in &mut self.tabs {
                    tab.editor.auto_close = self.config.auto_close_brackets;
                }
            }
            EditAction::TriggerCompletions => {
                if editor_visible && file_type == FileType::Markdown {
                    self.active_tab_mut().editor.trigger_completions();
                }
            }
            EditAction::RevealInPreview => {
                self.reveal_cursor_in_preview(ctx);
            }
        }
        if modified {
            self.enforce_undo_budget();
        }
    }

    fn ensure_editor_visible(&mut self) {
        if self.active_doc().file_type().supports_preview()
            && self.config.view_mode == ViewMode::PreviewOnly
        {
            self.config.view_mode = ViewMode::Split;
        }
    }

    fn open_goto_line(&mut self, ctx: &egui::Context) {
        self.ensure_editor_visible();
        self.active_tab_mut().editor.open_goto_line();
        ctx.request_repaint();
    }

    fn open_find(&mut self, ctx: &egui::Context, field: FindField) {
        // Hits are shown in the editor, so make sure it is on screen.
        self.ensure_editor_visible();
        let tab = self.active_tab_mut();
        let content = &tab.content.doc().expect("hydrated").content;
        tab.editor.close_goto_line();
        tab.editor.open_find(content, field);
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
        let editor_visible = !self.active_doc().file_type().supports_preview()
            || self.config.view_mode != ViewMode::PreviewOnly;

        if goto_line {
            self.open_goto_line(ctx);
        } else if find {
            self.open_find(ctx, FindField::Query);
        } else if replace {
            self.open_find(ctx, FindField::Replacement);
        } else if prev || next {
            if self.active_tab().editor.is_find_open() && editor_visible {
                let tab = self.active_tab_mut();
                let content = &tab.content.doc().expect("hydrated").content;
                tab.editor.find_step(content, next && !prev);
                ctx.request_repaint();
            } else {
                self.open_find(ctx, FindField::Query);
            }
        }

        if editor_visible && self.active_tab().editor.is_goto_line_open() {
            if ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape)) {
                self.active_tab_mut().editor.close_goto_line();
            }
        } else if editor_visible
            && self.active_tab().editor.find_wants_escape(ctx)
            && ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape))
        {
            self.active_tab_mut().editor.close_find();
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
        let dirty_mark = if self.active_doc().is_dirty() { "*" } else { "" };
        let doc_title = self.active_doc().display_title();
        let title = self.i18n.tf(
            "app.window_title_doc",
            &[("title", &doc_title), ("dirty", dirty_mark)],
        );
        if self.last_window_title != title {
            self.last_window_title = title.clone();
            ctx.send_viewport_cmd(egui::ViewportCommand::Title(title));
        }
    }

    fn has_blocking_modal(&self) -> bool {
        self.pending_dirty_action.is_some()
            || self.pending_large_file.is_some()
            || self.show_about_modal
            || self.show_mermaid_style_modal
            || self.updater.show_notes_modal()
            || self.expanded_mermaid.is_some()
    }

    fn enter_zen_mode(&mut self, ctx: &egui::Context) {
        self.zen_mode = true;
        self.zen_entered_at = Some(Instant::now());
        ctx.request_repaint();
    }

    fn exit_zen_mode(&mut self, ctx: &egui::Context) {
        self.zen_mode = false;
        self.zen_entered_at = None;
        ctx.request_repaint();
    }

    fn toggle_zen_mode(&mut self, ctx: &egui::Context) {
        if self.zen_mode {
            self.exit_zen_mode(ctx);
        } else {
            self.enter_zen_mode(ctx);
        }
    }

    fn zen_escape_guards(&self, ctx: &egui::Context) -> ZenEscapeGuards {
        let editor_visible = !self.active_doc().file_type().supports_preview()
            || self.config.view_mode != ViewMode::PreviewOnly;
        let editor = &self.active_tab().editor;
        ZenEscapeGuards {
            has_modal: self.has_blocking_modal(),
            compare_open: self.compare.is_some(),
            find_or_goto_open: editor_visible && (editor.is_find_open() || editor.is_goto_line_open()),
            autocomplete_open: editor_visible && editor.is_popup_open(),
            editor_selection_overlay: editor_visible && editor.has_selection_overlay(),
            egui_popup_open: egui::Popup::is_any_open(ctx),
        }
    }

    fn handle_global_shortcuts(&mut self, ctx: &egui::Context) {
        if self.pending_dirty_action.is_some()
            || self.pending_large_file.is_some()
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

        // Zen / Fullscreen Mode toggle (F11 or Ctrl+Shift+Z)
        if handle_zen_toggle_shortcut(
            &mut self.zen_mode,
            &mut self.zen_entered_at,
            self.expanded_mermaid.is_some(),
            ctx,
        ) {
            return;
        }

        // Tab navigation & management shortcuts (intercepted before editor focus lock captures Tab).
        let close_tab = ctx
            .input_mut(|i| i.consume_shortcut(&KeyboardShortcut::new(Modifiers::COMMAND, Key::W)));
        if close_tab {
            self.request_close_tab_at(self.active_tab);
            return;
        }

        let reopen_closed = ctx.input_mut(|i| {
            i.consume_shortcut(&KeyboardShortcut::new(
                Modifiers::COMMAND | Modifiers::SHIFT,
                Key::T,
            ))
        });
        if reopen_closed {
            self.reopen_last_closed();
            return;
        }

        let prev_tab = ctx.input_mut(|i| {
            i.consume_shortcut(&KeyboardShortcut::new(
                Modifiers::COMMAND | Modifiers::SHIFT,
                Key::Tab,
            )) || i.consume_shortcut(&KeyboardShortcut::new(Modifiers::COMMAND, Key::PageUp))
        });
        if prev_tab && self.tabs.len() > 1 {
            let prev = if self.active_tab == 0 {
                self.tabs.len() - 1
            } else {
                self.active_tab - 1
            };
            self.select_tab(prev);
            ctx.request_repaint();
            return;
        }

        let next_tab = ctx.input_mut(|i| {
            i.consume_shortcut(&KeyboardShortcut::new(Modifiers::COMMAND, Key::Tab))
                || i.consume_shortcut(&KeyboardShortcut::new(Modifiers::COMMAND, Key::PageDown))
        });
        if next_tab && self.tabs.len() > 1 {
            let next = (self.active_tab + 1) % self.tabs.len();
            self.select_tab(next);
            ctx.request_repaint();
            return;
        }

        let num_keys = [
            Key::Num1,
            Key::Num2,
            Key::Num3,
            Key::Num4,
            Key::Num5,
            Key::Num6,
            Key::Num7,
            Key::Num8,
            Key::Num9,
        ];
        for (idx, key) in num_keys.into_iter().enumerate() {
            let hit = ctx.input_mut(|i| {
                i.consume_shortcut(&KeyboardShortcut::new(Modifiers::COMMAND, key))
            });
            if hit && !self.tabs.is_empty() {
                let target = if idx == 8 {
                    self.tabs.len() - 1
                } else {
                    idx.min(self.tabs.len() - 1)
                };
                self.select_tab(target);
                ctx.request_repaint();
                return;
            }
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

        let file_type = self.active_doc().file_type();
        let is_markdown = file_type == FileType::Markdown;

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
        if reveal_in_preview && file_type.supports_preview() {
            self.reveal_cursor_in_preview(ctx);
        }

        let format_structured = ctx.input_mut(|i| {
            i.consume_shortcut(&KeyboardShortcut::new(
                Modifiers::COMMAND | Modifiers::SHIFT,
                Key::F,
            ))
        });
        if format_structured && matches!(file_type, FileType::Json | FileType::Xml) {
            self.handle_data_tool_action(ctx, DataToolAction::PrettyPrint);
        }

        // After Ctrl+Shift+F, which Ctrl+F would otherwise also match.
        self.handle_find_shortcuts(ctx);

        // Escape exits Zen Mode ONLY when no higher-priority overlay is open.
        if self.zen_mode {
            let guards = self.zen_escape_guards(ctx);
            handle_zen_escape_transition(
                &mut self.zen_mode,
                &mut self.zen_entered_at,
                guards,
                ctx,
            );
        }

        let export_pdf = ctx.input_mut(|i| {
            i.consume_shortcut(&KeyboardShortcut::new(
                Modifiers::COMMAND | Modifiers::SHIFT,
                Key::E,
            ))
        });
        if export_pdf {
            self.export_preview_pdf_dialog(ctx);
        }

        // Alt+Z toggles word wrap, as in VS Code.
        if ctx.input_mut(|i| i.consume_shortcut(&KeyboardShortcut::new(Modifiers::ALT, Key::Z))) {
            self.config.word_wrap = !self.config.word_wrap;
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
        let mut modified = false;
        {
            let tab = self.active_tab_mut();
            let doc = match &mut tab.content {
                crate::tab::TabContent::Loaded(d) => d,
                _ => unreachable!(),
            };
            if tab.editor.apply_format_action(&mut doc.content, action) {
                doc.mark_modified();
                modified = true;
            }
        }
        if modified {
            self.enforce_undo_budget();
        }
    }

    fn insert_mermaid_block(&mut self, ctx: &egui::Context, template_id: &str) {
        let Some(tmpl) = find_mermaid_template(template_id) else {
            return;
        };
        self.ensure_editor_visible();
        let mut modified = false;
        {
            let tab = self.active_tab_mut();
            let doc = match &mut tab.content {
                crate::tab::TabContent::Loaded(d) => d,
                _ => unreachable!(),
            };
            if tab.editor.insert_mermaid_block(&mut doc.content, tmpl.source) {
                doc.mark_modified();
                modified = true;
            }
        }
        if modified {
            self.enforce_undo_budget();
            ctx.request_repaint();
        }
    }

    fn handle_data_tool_action(&mut self, ctx: &egui::Context, action: DataToolAction) {
        let file_type = self.active_doc().file_type();
        match action {
            DataToolAction::PrettyPrint | DataToolAction::Minify => {
                let pretty = matches!(action, DataToolAction::PrettyPrint);
                let result = match file_type {
                    FileType::Json => crate::structured::json::format_json(&self.active_doc().content, pretty),
                    FileType::Xml => crate::structured::xml::format_xml(&self.active_doc().content, pretty),
                    _ => return,
                };
                match result {
                    Ok(formatted) => {
                        let ft_name = file_type.localized_name(&self.i18n).to_owned();
                        let mut changed = false;
                        {
                            let tab = self.active_tab_mut();
                            let doc = match &mut tab.content {
                                crate::tab::TabContent::Loaded(d) => d,
                                _ => unreachable!(),
                            };
                            if formatted != doc.content {
                                let old = doc.content.clone();
                                doc.set_content(formatted);
                                tab.editor.record_external_diff(ctx, &old, &doc.content);
                                changed = true;
                            }
                        }
                        if changed {
                            self.enforce_undo_budget();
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
                        let tab = self.active_tab_mut();
                        let content = &tab.content.doc().expect("hydrated").content;
                        tab.editor.jump_to_byte(content, diag.byte_offset);
                    }
                }
            }
            DataToolAction::Validate => {
                let csv_delim = self.active_tab().csv_delimiter;
                let csv_header = self.active_tab().csv_has_header;
                let result = match file_type {
                    FileType::Json => crate::structured::json::validate_json(&self.active_doc().content),
                    FileType::Xml => crate::structured::xml::validate_xml(&self.active_doc().content),
                    FileType::Csv => crate::structured::csv::validate_csv(
                        &self.active_doc().content,
                        csv_delim,
                        csv_header,
                    ),
                    FileType::Mermaid => validate_mermaid(&self.active_doc().content),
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
                        let tab = self.active_tab_mut();
                        let content = &tab.content.doc().expect("hydrated").content;
                        tab.editor.jump_to_byte(content, diag.byte_offset);
                    }
                }
            }
        }
    }

    fn request_new_file(&mut self) {
        self.new_tab();
    }

    fn request_new_file_with_type(&mut self, file_type: FileType) {
        self.new_tab_with_type(file_type);
    }

    fn request_open_dialog(&mut self) {
        self.execute_pending_action(PendingAction::OpenDialog);
    }

    fn request_open_file(&mut self, path: PathBuf) {
        self.open_path_checked(path);
    }

    /// Before saving in a legacy code page, checks that the text fits. If it doesn't, asks
    /// whether to save as UTF-8 instead; `false` means the user declined, so don't save.
    fn confirm_encoding_before_save(&mut self) -> bool {
        let Some(ch) = self.active_doc().unrepresentable_char() else {
            return true;
        };
        let encoding = self.active_doc().encoding().label();
        let ch = ch.to_string();
        let answer = rfd::MessageDialog::new()
            .set_level(rfd::MessageLevel::Warning)
            .set_title(self.i18n.t("encoding.cant_save_title"))
            .set_description(self.i18n.tf(
                "encoding.cant_save_body",
                &[("encoding", &encoding), ("char", &ch)],
            ))
            .set_buttons(rfd::MessageButtons::YesNo)
            .show();
        if answer == rfd::MessageDialogResult::Yes {
            self.active_doc_mut()
                .set_encoding(crate::text_encoding::TextEncoding::Utf8, false);
            true
        } else {
            false
        }
    }

    /// "Reopen with Encoding": re-reads the active file from disk as `encoding`.
    fn reopen_active_with_encoding(
        &mut self,
        ctx: &egui::Context,
        encoding: crate::text_encoding::TextEncoding,
    ) {
        let Some(path) = self.active_doc().path.clone() else {
            return;
        };
        if self.active_doc().is_dirty() {
            let msg = self.i18n.t("encoding.reopen_needs_save").to_owned();
            self.push_toast(msg, ToastLevel::Warning);
            return;
        }
        match Document::open_with_encoding(path, Some(encoding)) {
            Ok(mut reopened) => {
                let applied = self.fonts.applied().clone();
                {
                    let tab = self.active_tab_mut();
                    let doc = match &mut tab.content {
                        crate::tab::TabContent::Loaded(d) => d,
                        _ => unreachable!(),
                    };
                    reopened.file_type_override = doc.file_type_override;
                    let old = std::mem::replace(doc, reopened);
                    tab.editor.record_external_diff(ctx, &old.content, &doc.content);
                    tab.reset_view_caches(&applied);
                }
                self.enforce_undo_budget();
                let msg = self
                    .i18n
                    .tf("toast.reopened_with_encoding", &[("encoding", &encoding.label())]);
                self.push_toast(msg, ToastLevel::Info);
            }
            Err(err) => self.push_toast(err, ToastLevel::Error),
        }
    }

    fn save_current_or_prompt(&mut self) -> bool {
        if !self.confirm_encoding_before_save() {
            return false;
        }
        if self.active_doc().path.is_some() {
            match self.active_doc_mut().save() {
                Ok(()) => {
                    let title = self.active_doc().display_title();
                    if let Some(path) = self.active_doc().path.clone() {
                        config::push_recent_file(&mut self.config, path, MAX_RECENT_FILES);
                    }
                    let idx = self.active_tab;
                    self.delete_tab_backup(idx);
                    self.tabs[idx].disk_conflict_warning = false;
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
        let active_ft = self.active_doc().file_type();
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
            .set_file_name(self.active_doc().display_title());
        if let Some(dir) = self.active_doc().base_dir() {
            dialog = dialog.set_directory(dir);
        }

        let Some(path) = dialog.save_file() else {
            return false;
        };
        if !self.confirm_encoding_before_save() {
            return false;
        }

        match self.active_doc_mut().save_as(path.clone()) {
            Ok(()) => {
                let title = self.active_doc().display_title();
                config::push_recent_file(&mut self.config, path, MAX_RECENT_FILES);
                let idx = self.active_tab;
                self.delete_tab_backup(idx);
                self.tabs[idx].disk_conflict_warning = false;
                self.tabs[idx].is_welcome = false;
                let msg = self.i18n.tf("toast.saved_as", &[("title", &title)]);
                self.push_toast(msg, ToastLevel::Success);
                self.knowledge.invalidate();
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
                self.new_tab();
            }
            PendingAction::NewFileWithType(ft) => {
                self.new_tab_with_type(ft);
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
                if let Some(dir) = self.active_doc().base_dir() {
                    dialog = dialog.set_directory(dir);
                }
                if let Some(paths) = dialog.pick_files() {
                    for path in paths {
                        self.open_path_checked(path);
                    }
                }
            }
            PendingAction::OpenPath(path) => {
                self.open_path_checked(path);
            }
            PendingAction::CloseTab(id) => {
                if let Some(idx) = self.find_tab_index(id) {
                    self.close_tab_immediately(idx);
                }
            }
            PendingAction::CloseTabs(mut ids) => {
                if let Some(first) = ids.first().copied() {
                    ids.remove(0);
                    if let Some(idx) = self.find_tab_index(first) {
                        self.close_tab_immediately(idx);
                    }
                }
                // Continue prompting for any remaining dirty tabs in the batch.
                self.request_close_tabs(ids);
            }
            PendingAction::Exit => {
                // When restore_session is off and multiple tabs are dirty, prompt for the next one.
                if let Some(idx) = self.first_dirty_tab_index() {
                    self.select_tab(idx);
                    self.pending_dirty_action = Some(PendingAction::Exit);
                } else {
                    self.allow_close = true;
                }
            }
            PendingAction::InstallUpdate(msi_path) => {
                if let Some(idx) = self.first_dirty_tab_index() {
                    self.select_tab(idx);
                    self.pending_dirty_action = Some(PendingAction::InstallUpdate(msi_path));
                } else {
                    self.install_downloaded_update(&msi_path);
                }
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
                if self.config.restore_session && self.persist_session {
                    self.sync_hot_exit_backups(true);
                    self.persist_session_if_changed(true);
                    if self.install_downloaded_update(&msi_path) {
                        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                    }
                } else if let Some(dirty_idx) = self.first_dirty_tab_index() {
                    self.select_tab(dirty_idx);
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
                    let applied = self.fonts.applied().clone();
                    for tab in &mut self.tabs {
                        if tab.rebase_path(&old, &new) {
                            tab.reset_view_caches(&applied);
                        }
                    }
                    for recent in &mut self.config.recent_files {
                        if let Some(moved) = rebase(recent) {
                            *recent = moved;
                        }
                    }
                    for closed in &mut self.recently_closed {
                        if let Some(moved) = rebase(closed) {
                            *closed = moved;
                        }
                    }
                }
                FileTreeAction::Deleted(path) => {
                    let mut was_open = false;
                    for tab in &mut self.tabs {
                        if tab.detach_if_deleted(&path) {
                            was_open = true;
                        }
                    }
                    self.config.recent_files.retain(|p| !p.starts_with(&path));
                    self.recently_closed.retain(|p| !p.starts_with(&path));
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
        if let Some(existing) = find_tab_by_path(&self.tabs, &path) {
            self.select_tab(existing);
            return;
        }
        match Document::open(path.clone()) {
            Ok(doc) => {
                let title = doc.display_title();
                let applied = self.fonts.applied().clone();
                let new_tab = Tab::from_document(doc, false, &applied);
                if self.tabs.len() == 1 && self.tabs[0].is_replaceable_initial() {
                    self.tabs[0] = new_tab;
                    self.select_tab(0);
                } else {
                    self.tabs.push(new_tab);
                    self.select_tab(self.tabs.len() - 1);
                }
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
                    let applied = self.fonts.applied().clone();
                    {
                        let tab = self.active_tab_mut();
                        let doc = match &mut tab.content {
                            crate::tab::TabContent::Loaded(d) => d,
                            _ => unreachable!(),
                        };
                        doc.set_file_type_override(ft);
                        if ft == FileType::Mermaid && doc.content.trim().is_empty() {
                            let old = doc.content.clone();
                            doc.set_content(INITIAL_MERMAID_EXAMPLE.to_owned());
                            tab.editor.record_external_diff(ctx, &old, &doc.content);
                        }
                        tab.reset_view_caches(&applied);
                    }
                    let msg = self.i18n.tf(
                        "toast.switched_mode",
                        &[("file_type", ft.localized_name(&self.i18n))],
                    );
                    self.push_toast(msg, ToastLevel::Info);
                }
                ToolbarAction::ReopenWithEncoding(encoding) => {
                    self.reopen_active_with_encoding(ctx, encoding);
                }
                ToolbarAction::SaveAsUtf8 => {
                    let previous = self.active_doc().encoding().label();
                    self.active_doc_mut()
                        .set_encoding(crate::text_encoding::TextEncoding::Utf8, false);
                    if self.save_current_or_prompt() {
                        let msg = self
                            .i18n
                            .tf("toast.converted_to_utf8", &[("encoding", &previous)]);
                        self.push_toast(msg, ToastLevel::Success);
                    }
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
                ToolbarAction::InsertMermaidBlock(id) => {
                    self.insert_mermaid_block(ctx, id);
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
                    let ft = self.active_doc().file_type();
                    self.set_active_structured_mode(ft, mode);
                }
                ToolbarAction::ToggleCsvHeader => {
                    let tab = self.active_tab_mut();
                    tab.csv_has_header = !tab.csv_has_header;
                }
                ToolbarAction::SetCsvDelimiter(delim) => {
                    self.active_tab_mut().csv_delimiter = delim;
                }
                ToolbarAction::SetContentDirection(dir) => {
                    let tab = self.active_tab_mut();
                    if tab.content_direction != dir {
                        tab.content_direction = dir;
                        if let Some(caches) = tab.caches.as_mut() {
                            caches.preview.set_content_direction(dir);
                        }
                        ctx.request_repaint();
                    }
                }
                ToolbarAction::SetViewMode(mode) => {
                    self.config.view_mode = mode;
                    self.compare = None;
                }
                ToolbarAction::ToggleZenMode => {
                    self.toggle_zen_mode(ctx);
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
                ToolbarAction::ToggleWordWrap => {
                    self.config.word_wrap = !self.config.word_wrap;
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
                ToolbarAction::ToggleRestoreSession => {
                    self.config.restore_session = !self.config.restore_session;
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
        if let Some(dir) = self.active_doc().path.as_deref().and_then(Path::parent) {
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
                    let mut changed = false;
                    {
                        let tab = self.active_tab_mut();
                        let doc = match &mut tab.content {
                            crate::tab::TabContent::Loaded(d) => d,
                            _ => unreachable!(),
                        };
                        if new_content != doc.content {
                            let old = doc.content.clone();
                            doc.set_content(new_content);
                            tab.editor.record_external_diff(ctx, &old, &doc.content);
                            changed = true;
                        }
                    }
                    if changed {
                        self.enforce_undo_budget();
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
        let applied = self.fonts.applied().clone();
        let tab = self.active_tab_mut();
        let caches = tab.caches.get_or_insert_with(|| crate::tab::TabRenderCaches::new(&applied));
        let content = &tab.content.doc().expect("hydrated").content;
        tab.editor.jump_to_byte(content, byte_offset);
        if let Some(y) = caches.preview.heading_offset(slug) {
            tab.pending_preview_scroll_y = Some(y);
        }
        tab.suppress_sync_for_jump = true;
    }

    fn jump_to_footnote(&mut self, label: &str, byte_offset: usize, ctx: &egui::Context) {
        let applied = self.fonts.applied().clone();
        let tab = self.active_tab_mut();
        let caches = tab.caches.get_or_insert_with(|| crate::tab::TabRenderCaches::new(&applied));
        let content = &tab.content.doc().expect("hydrated").content;
        tab.editor.jump_to_byte(content, byte_offset);
        if let Some(y) = caches.preview.reveal_footnote(label) {
            tab.pending_preview_scroll_y = Some(y);
        }
        tab.suppress_sync_for_jump = true;
        ctx.request_repaint();
    }

    fn jump_to_preview_block(&mut self, block_idx: usize, byte_offset: usize, ctx: &egui::Context) {
        let applied = self.fonts.applied().clone();
        let tab = self.active_tab_mut();
        let caches = tab.caches.get_or_insert_with(|| crate::tab::TabRenderCaches::new(&applied));
        let content = &tab.content.doc().expect("hydrated").content;
        tab.editor.jump_to_byte(content, byte_offset);
        if let Some(y) = caches.preview.reveal_block_index(block_idx) {
            tab.pending_preview_scroll_y = Some(y);
        }
        tab.suppress_sync_for_jump = true;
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
        {
            let tab = self.active_tab_mut();
            let doc = match &mut tab.content {
                crate::tab::TabContent::Loaded(d) => d,
                _ => unreachable!(),
            };
            let old = doc.content.clone();
            doc.set_content(source.to_owned());
            tab.editor.record_external_diff(ctx, &old, &doc.content);
            if let Some(caches) = tab.caches.as_mut() {
                caches.mermaid_preview.reset();
            }
        }
        self.enforce_undo_budget();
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
        let mut changed = false;
        {
            let tab = self.active_tab_mut();
            let doc = match &mut tab.content {
                crate::tab::TabContent::Loaded(d) => d,
                _ => unreachable!(),
            };
            let updated = upsert_mermaid_init_directive(&doc.content, &directive);
            if updated != doc.content {
                let old = doc.content.clone();
                doc.set_content(updated);
                tab.editor.record_external_diff(ctx, &old, &doc.content);
                changed = true;
            }
        }
        if changed {
            self.enforce_undo_budget();
        }
        let msg = self.i18n.t("toast.mermaid_init_embedded").to_owned();
        self.push_toast(msg, ToastLevel::Success);
        ctx.request_repaint();
    }

    fn export_current_mermaid_svg(&mut self) {
        let stem = self
            .active_doc()
            .path
            .as_ref()
            .and_then(|p| p.file_stem())
            .and_then(|s| s.to_str())
            .unwrap_or("diagram")
            .to_owned();
        let suggested = format!("{stem}.svg");
        if let Some(svg) = self
            .active_tab()
            .caches
            .as_ref()
            .and_then(|c| c.mermaid_preview.current_svg())
            .map(|(svg, _)| svg.to_owned())
        {
            self.export_mermaid_svg_dialog(&svg, &suggested);
            return;
        }
        match compile_mermaid_with_style(
            &self.active_doc().content,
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
        if let Some(dir) = self.active_doc().base_dir() {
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
            .active_doc()
            .path
            .as_deref()
            .and_then(|p| p.file_stem())
            .and_then(|s| s.to_str())
            .filter(|s| !s.trim().is_empty())
            .unwrap_or("Untitled")
            .to_owned();
        let suggested = format!("{stem}.pdf");

        let mut dialog = rfd::FileDialog::new()
            .add_filter(self.i18n.t("dialog.filter_pdf"), &["pdf"])
            .set_file_name(&suggested);
        if let Some(dir) = self.active_doc().base_dir() {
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

        let tab = self.active_tab();
        let doc = tab.doc().expect("hydrated");
        let mut callout_labels = crate::preview::pdf::CalloutLabels::from_i18n(&self.i18n);
        callout_labels.content_direction = tab.content_direction;
        let req = crate::preview::pdf::PdfExportRequest {
            title: stem,
            content: doc.content.clone(),
            file_type: doc.file_type(),
            base_dir: doc.base_dir().map(Path::to_path_buf),
            palette: self.active_palette.clone(),
            mermaid_style: self.config.mermaid_style.clone(),
            csv_delimiter: tab.csv_delimiter,
            csv_has_header: tab.csv_has_header,
            callout_labels,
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
                    let tab = self.active_tab_mut();
                    let content = &tab.content.doc().expect("hydrated").content;
                    tab.editor.jump_to_byte(content, off);
                    tab.suppress_sync_for_jump = true;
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
                    let mut changed = false;
                    {
                        let tab = self.active_tab_mut();
                        let doc = match &mut tab.content {
                            crate::tab::TabContent::Loaded(d) => d,
                            _ => unreachable!(),
                        };
                        let old = doc.content.clone();
                        if doc.toggle_task_at_byte(byte_offset) {
                            tab.editor.record_external_diff(ctx, &old, &doc.content);
                            changed = true;
                        }
                    }
                    if changed {
                        self.enforce_undo_budget();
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
                    let tab = self.active_tab_mut();
                    let content = &tab.content.doc().expect("hydrated").content;
                    tab.editor.jump_to_byte(content, byte_offset);
                    tab.suppress_sync_for_jump = true;
                    ctx.request_repaint();
                }
                PreviewAction::OpenUrl(url)
                    if url.starts_with(crate::preview::ast::WIKILINK_SCHEME) =>
                {
                    let raw = &url[crate::preview::ast::WIKILINK_SCHEME.len()..];
                    let doc_path = self.active_doc().path.clone();
                    self.knowledge.follow_wikilink(doc_path.as_deref(), raw);
                    ctx.request_repaint();
                }
                PreviewAction::OpenUrl(url) => {
                    let base_dir = self.active_doc().base_dir().map(Path::to_path_buf);
                    match resolve_link_target(&url, base_dir.as_deref()) {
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
                PreviewAction::ToggleRemoteImages => {
                    self.config.load_remote_images = !self.config.load_remote_images;
                }
                PreviewAction::EnableRemoteImages => {
                    self.config.load_remote_images = true;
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
                    let tab = self.active_tab_mut();
                    let content = &tab.content.doc().expect("hydrated").content;
                    tab.editor.jump_to_byte(content, off);
                    tab.suppress_sync_for_jump = true;
                    ctx.request_repaint();
                }
                StructuredPreviewAction::CopyText { label, text } => {
                    ctx.copy_text(text);
                    let msg = self.i18n.tf("toast.copied_item", &[("label", &label)]);
                    self.push_toast(msg, ToastLevel::Success);
                }
                StructuredPreviewAction::SetStructuredViewMode(mode) => {
                    let ft = self.active_doc().file_type();
                    self.set_active_structured_mode(ft, mode);
                }
                StructuredPreviewAction::DataTool(dt) => {
                    self.handle_data_tool_action(ctx, dt);
                }
                StructuredPreviewAction::ToggleCsvHeader => {
                    let tab = self.active_tab_mut();
                    tab.csv_has_header = !tab.csv_has_header;
                }
                StructuredPreviewAction::SetCsvDelimiter(delim) => {
                    self.active_tab_mut().csv_delimiter = delim;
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
                    let dnd_galley = ui_galley(
                        ui,
                        self.i18n.t("app.dnd_overlay"),
                        FontId::proportional(20.0),
                        Color32::WHITE,
                        self.i18n.direction(),
                    );
                    let pos = screen.center() - dnd_galley.size() * 0.5;
                    ui.painter().galley(pos, dnd_galley, Color32::WHITE);
                });
        }

        for path in dropped_paths {
            let base_dir = self.active_doc().base_dir().map(Path::to_path_buf);
            match dnd::classify_dropped_path(&path, base_dir.as_deref()) {
                DropAction::OpenMarkdown(md_path) => {
                    self.request_open_file(md_path);
                }
                DropAction::InsertImage { path: img_path, markdown } => {
                    if self.active_doc().file_type() == FileType::Markdown {
                        let inserted = {
                            let tab = self.active_tab_mut();
                            let doc = match &mut tab.content {
                                crate::tab::TabContent::Loaded(d) => d,
                                _ => unreachable!(),
                            };
                            if tab.editor.insert_text_at_cursor(&mut doc.content, &markdown) {
                                doc.mark_modified();
                                true
                            } else {
                                false
                            }
                        };
                        if inserted {
                            self.enforce_undo_budget();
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
            if self.config.restore_session && self.persist_session {
                // Hot Exit: flush unsaved backups + session manifest and exit without prompting.
                self.sync_hot_exit_backups(true);
                self.persist_session_if_changed(true);
                self.persist_config_if_changed(true);
            } else if self.any_tab_dirty() && !self.allow_close {
                ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
                if self.pending_dirty_action.is_none() {
                    if let Some(dirty_idx) = self.first_dirty_tab_index() {
                        self.select_tab(dirty_idx);
                    }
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

        let file_type = self.active_doc().file_type();
        let applied = self.fonts.applied().clone();
        if file_type == FileType::Mermaid {
            let view_mode = self.config.view_mode;
            let palette = &self.active_palette;
            let mermaid_style = &self.config.mermaid_style;
            let i18n = &self.i18n;
            let tab = &mut self.tabs[self.active_tab];
            let doc = tab.content.doc().expect("hydrated");
            let caches = tab.caches.get_or_insert_with(|| crate::tab::TabRenderCaches::new(&applied));
            let mermaid_actions = Frame::new()
                .inner_margin(Margin::symmetric(14, 12))
                .show(ui, |ui| {
                    caches.mermaid_preview.render(
                        ui,
                        &doc.content,
                        doc.revision,
                        view_mode,
                        palette,
                        mermaid_style,
                        zoom,
                        i18n,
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
        let preview_family = applied.preview_family.clone();
        if file_type != FileType::Markdown {
            let structured_actions = if file_type.supports_preview() {
                let mode = self.active_structured_mode(file_type);
                let view_mode = self.config.view_mode;
                let palette = &self.active_palette;
                let i18n = &self.i18n;
                let tab = &mut self.tabs[self.active_tab];
                let csv_delimiter = tab.csv_delimiter;
                let csv_has_header = tab.csv_has_header;
                let doc = tab.content.doc().expect("hydrated");
                let caches = tab.caches.get_or_insert_with(|| crate::tab::TabRenderCaches::new(&applied));
                ui.scope(|ui| {
                    apply_preview_font_to_style(ui.style_mut(), &preview_family);
                    Frame::new()
                        .inner_margin(Margin::symmetric(14, 12))
                        .show(ui, |ui| {
                            caches.structured_preview.render(
                                ui,
                                &doc.content,
                                doc.revision,
                                file_type,
                                mode,
                                view_mode,
                                csv_delimiter,
                                csv_has_header,
                                preview_diff.as_deref(),
                                palette,
                                zoom,
                                i18n,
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
            crate::remote_images::install(ui.ctx());
            self.image_loaders_installed = true;
        }

        let menu_ctx = PreviewMenuContext {
            view_mode: self.config.view_mode,
            show_outline: self.config.show_outline,
            scroll_sync: self.config.scroll_sync,
            load_remote_images: self.config.load_remote_images,
        };
        let zen_mode = self.zen_mode;
        let palette = &self.active_palette;
        let i18n = &self.i18n;
        let tab = &mut self.tabs[self.active_tab];
        let tab_id = tab.id.0;
        let mut scroll_area = ScrollArea::vertical()
            .id_salt(("mymd_preview_scroll", tab_id))
            .wheel_scroll_multiplier(vec2(1.0, 1.6))
            .auto_shrink([false, false]);

        let applied_pending = if let Some(y) = tab.pending_preview_scroll_y.take() {
            scroll_area = scroll_area.vertical_scroll_offset(y.max(0.0));
            true
        } else {
            false
        };

        let mut pane_actions = Vec::new();
        let content_direction = tab.content_direction;
        let caches = tab.caches.get_or_insert_with(|| crate::tab::TabRenderCaches::new(&applied));
        let doc = match &tab.content {
            crate::tab::TabContent::Loaded(d) => d,
            _ => unreachable!(),
        };

        let pane_scope = ui.scope(|ui| {
            apply_preview_font_to_style(ui.style_mut(), &preview_family);
            // Center prose inside a comfortable reading measure in PreviewOnly on wide viewports,
            // with extra vertical & horizontal breathing margins in Zen Mode.
            let max_readable_w = (820.0 * zoom.factor).round();
            let base_horiz: i8 = if zen_mode { 32 } else { 24 };
            let vert_margin: i8 = if zen_mode {
                if menu_ctx.view_mode == ViewMode::PreviewOnly {
                    36
                } else {
                    28
                }
            } else {
                20
            };
            let horiz_margin = if menu_ctx.view_mode == ViewMode::PreviewOnly
                && avail.width() > max_readable_w + (base_horiz as f32) * 2.0
            {
                ((avail.width() - max_readable_w) * 0.5)
                    .round()
                    .clamp(base_horiz as f32, i8::MAX as f32) as i8
            } else {
                base_horiz
            };
            let extra_side_pad = if menu_ctx.view_mode == ViewMode::PreviewOnly
                && avail.width() > max_readable_w + 254.0
            {
                ((avail.width() - max_readable_w) * 0.5 - horiz_margin as f32).max(0.0)
            } else {
                0.0
            };
            let scroll_output = scroll_area.show(ui, |ui| {
                Frame::new()
                    .inner_margin(Margin::symmetric(horiz_margin, vert_margin))
                    .show(ui, |ui| {
                        let mut render_inner = |ui: &mut egui::Ui| {
                            caches.preview.set_load_remote_images(menu_ctx.load_remote_images);
                            caches.preview.set_content_direction(content_direction);
                            caches.preview.render(
                                ui,
                                &doc.content,
                                doc.revision,
                                doc.base_dir(),
                                preview_diff.as_deref(),
                                palette,
                                zoom,
                                i18n,
                            )
                        };
                        if extra_side_pad > 0.5 {
                            let content_w = (ui.available_width() - extra_side_pad * 2.0).max(240.0);
                            ui.horizontal(|ui| {
                                ui.add_space(extra_side_pad);
                                ui.allocate_ui_with_layout(
                                    vec2(content_w, 0.0),
                                    egui::Layout::top_down(egui::Align::Min),
                                    render_inner,
                                )
                                .inner
                            })
                            .inner
                        } else {
                            render_inner(ui)
                        }
                    })
                    .inner
            });
            scroll_output
        });

        let scroll_output = pane_scope.inner;
        pane_actions.extend(scroll_output.inner);

        if let Some(revealed_y) = caches.preview.take_revealed_scroll_y() {
            tab.pending_preview_scroll_y = Some(revealed_y);
            tab.suppress_sync_for_jump = true;
            ui.ctx().request_repaint();
        }

        caches.preview.show_context_menu(
            &pane_scope.response,
            menu_ctx,
            doc.base_dir(),
            &doc.content,
            tab.cached_preview_selection.as_deref(),
            i18n,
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
        self.poll_forwarded_launches(&ctx);
        self.ensure_active_hydrated();
        self.active_tab_mut().editor.auto_close = self.config.auto_close_brackets;

        if self.active_tab().pending_clear_undo {
            self.active_tab_mut().pending_clear_undo = false;
            self.active_tab_mut().editor.clear_undo_history(&ctx);
        }

        self.sync_fonts(&ctx);
        self.sync_preview_selection(&ctx);
        self.sync_theme_visuals(&ctx);
        self.handle_close_guard(&ctx);
        self.poll_pending_compare_clipboard(&ctx);
        self.handle_compare_shortcuts(&ctx);
        self.handle_global_shortcuts(&ctx);
        self.ensure_active_hydrated();

        // Non-blocking auto-updater: deferred startup check, timer expiry, and instant try_recv poll.
        self.updater.maybe_schedule_startup_check(&ctx, &self.config);
        self.updater.tick(&ctx);
        let update_notices = self.updater.poll(&mut self.config);
        self.handle_update_notices(update_notices);
        self.poll_pdf_export();
        self.tick_knowledge(&ctx);
        self.ensure_active_hydrated();

        let file_type = self.active_doc().file_type();
        let structured_mode = self.active_structured_mode(file_type);
        let pre_effective_view_mode = if file_type.supports_preview() {
            self.config.view_mode
        } else {
            ViewMode::EditorOnly
        };
        let edit_caps = self.compute_edit_capabilities(&ctx, file_type, pre_effective_view_mode);
        let mut toolbar_actions = Vec::new();
        let mut tab_bar_actions = Vec::new();

        if !self.zen_mode {
            // 1. Top Toolbar
            let detected_csv_delim = self
                .active_tab()
                .caches
                .as_ref()
                .and_then(|c| c.structured_preview.detected_csv_delimiter());
            let active_is_dirty = self.active_doc().is_dirty();
            let active_csv_delim = self.active_tab().csv_delimiter;
            let active_csv_header = self.active_tab().csv_has_header;
            let active_content_dir = self.active_tab().content_direction;
            egui::Panel::top("mymd_top_toolbar")
                .frame(
                    Frame::new()
                        .fill(self.active_palette.ui.bg_toolbar.to_color32())
                        .inner_margin(Margin::ZERO),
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
                        active_is_dirty,
                        self.file_assoc_registered,
                        self.updater.state(),
                        edit_caps,
                        structured_mode,
                        active_csv_delim,
                        detected_csv_delim,
                        active_csv_header,
                        active_content_dir,
                        self.compare.is_some(),
                    ));
                });

            // 1b. Multi-File Tab Bar
            egui::Panel::top("mymd_tab_bar")
                .frame(Frame::new().fill(self.active_palette.ui.bg_app.to_color32()))
                .show_separator_line(false)
                .show(ui, |ui| {
                    tab_bar_actions = render_tab_bar(
                        ui,
                        &self.tabs,
                        self.active_tab,
                        !self.recently_closed.is_empty(),
                        &mut self.tab_bar_state,
                        &self.active_palette,
                        &self.i18n,
                    );
                });

            // 2. Bottom Status Bar
            let indent = self.current_indent();
            let active_doc_has_rtl = self.active_doc_has_rtl();
            let structured_status = if file_type == FileType::Mermaid {
                self.active_tab()
                    .caches
                    .as_ref()
                    .and_then(|c| {
                        c.mermaid_preview
                            .status_summary()
                            .map(|s| (s, c.mermaid_preview.has_error()))
                    })
            } else if file_type.supports_preview() && file_type != FileType::Markdown {
                self.active_tab()
                    .caches
                    .as_ref()
                    .and_then(|c| {
                        c.structured_preview
                            .status_summary()
                            .map(|s| (s, c.structured_preview.has_error()))
                    })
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
                        self.active_doc(),
                        self.active_tab().line_col,
                        &self.active_palette,
                        self.config.zoom,
                        structured_status,
                        indent,
                        self.updater.state(),
                        active_content_dir,
                        active_doc_has_rtl,
                        &self.i18n,
                    ));
                });
        }

        // 3. Sidebar: Files, Outline and (with the MyMagni engine) Backlinks / Related tabs.
        let backlinks_tab_available = self.knowledge.engine_available();
        let related_tab_available = self.knowledge.semantic_available();
        if self.knowledge.probe_done()
            && ((self.config.side_panel_tab == SidePanelTab::Backlinks && !backlinks_tab_available)
                || (self.config.side_panel_tab == SidePanelTab::Related && !related_tab_available))
        {
            self.config.side_panel_tab = SidePanelTab::Files;
        }
        let files_visible = !self.zen_mode
            && self.config.show_outline
            && self.config.side_panel_tab == SidePanelTab::Files;
        self.file_tree.set_active(&ctx, files_visible);
        if files_visible {
            let active_path = self.active_doc().path.clone();
            self.file_tree.follow_document(&ctx, active_path.as_deref());
            self.file_tree.poll(&ctx);
        }
        let mut tree_actions = Vec::new();
        let mut backlink_click: Option<(PathBuf, usize, usize)> = None;
        let mut related_click: Option<(PathBuf, Option<usize>)> = None;
        if !self.zen_mode && self.config.show_outline {
            let ui_dir = self.i18n.direction();
            let is_rtl = ui_dir.is_rtl();
            let side_panel = if is_rtl {
                egui::Panel::right("mymd_outline_panel")
            } else {
                egui::Panel::left("mymd_outline_panel")
            };
            side_panel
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
                    let mut tabs = vec![
                        (SidePanelTab::Files, self.i18n.t("file_tree.title")),
                        (SidePanelTab::Outline, self.i18n.t("outline.title")),
                    ];
                    if backlinks_tab_available {
                        tabs.push((SidePanelTab::Backlinks, self.i18n.t("backlinks.title")));
                    }
                    if related_tab_available {
                        tabs.push((SidePanelTab::Related, self.i18n.t("related.title")));
                    }
                    render_sidebar_tab_bar(
                        ui,
                        &mut self.config.side_panel_tab,
                        &tabs,
                        palette,
                        ui_dir,
                    );
                    ui.add_space(6.0);
                    let active_title = match self.config.side_panel_tab {
                        SidePanelTab::Files => self.i18n.t("file_tree.title"),
                        SidePanelTab::Outline => self.i18n.t("outline.title"),
                        SidePanelTab::Backlinks => self.i18n.t("backlinks.title"),
                        SidePanelTab::Related => self.i18n.t("related.title"),
                    };
                    // Unified view header: localized view title on the start side, contextual
                    // action icons on the end side so the separator stays fixed across every tab.
                    ui.allocate_ui_with_layout(
                        egui::vec2(ui.available_width(), 24.0),
                        bidi::opposite_row_layout(is_rtl),
                        |ui| {
                            if self.config.side_panel_tab == SidePanelTab::Files {
                                ui.spacing_mut().item_spacing.x = 2.0;
                                render_file_tree_header(
                                    ui,
                                    &mut self.file_tree,
                                    palette,
                                    &self.i18n,
                                );
                            }
                            ui.with_layout(bidi::row_layout(is_rtl), |ui| {
                                ui.add(
                                    egui::Label::new(ui_widget_text(
                                        active_title,
                                        FontId::proportional(11.5),
                                        palette.ui.text_muted.to_color32(),
                                        ui_dir,
                                    ))
                                    .truncate(),
                                );
                            });
                        },
                    );
                    ui.add_space(2.0);
                    ui.separator();
                    let active_doc = self.active_doc();
                    match self.config.side_panel_tab {
                        SidePanelTab::Files => {
                            tree_actions =
                                render_file_tree(ui, &mut self.file_tree, palette, &self.i18n);
                        }
                        SidePanelTab::Outline if file_type.supports_outline() => {
                            if let Some(act) = render_outline_panel(
                                ui,
                                &active_doc.headings,
                                self.active_tab().line_col.0,
                                palette,
                                &self.i18n,
                            ) {
                                toolbar_actions.push(act);
                            }
                        }
                        SidePanelTab::Outline => {
                            ui.add_space(8.0);
                            ui.with_layout(
                                egui::Layout::top_down(bidi::start_align(is_rtl)),
                                |ui| {
                                    let mut fmt = egui::TextFormat::simple(
                                        FontId::proportional(12.5),
                                        palette.ui.text_muted.to_color32(),
                                    );
                                    fmt.italics = true;
                                    ui.label(ui_widget_text_fmt(
                                        self.i18n.t("outline.unsupported"),
                                        fmt,
                                        ui_dir,
                                    ));
                                },
                            );
                        }
                        SidePanelTab::Backlinks => {
                            backlink_click = render_backlinks_panel(
                                ui,
                                &self.knowledge.backlinks,
                                self.knowledge.annotations.as_ref(),
                                file_type == FileType::Markdown && active_doc.path.is_some(),
                                palette,
                                &self.i18n,
                            );
                        }
                        SidePanelTab::Related => {
                            related_click = render_related_panel(
                                ui,
                                &self.knowledge.related,
                                file_type == FileType::Markdown && active_doc.path.is_some(),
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

        // Apply tab bar & toolbar/outline/status actions before rendering central panes.
        self.handle_tab_bar_actions(&ctx, tab_bar_actions);
        self.handle_toolbar_actions(&ctx, toolbar_actions);
        self.ensure_active_hydrated();

        let file_type = self.active_doc().file_type();
        let active_structured_mode = self.active_structured_mode(file_type);
        self.active_tab_mut()
            .editor
            .set_active_structured_mode(active_structured_mode);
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
        let mut conflict_action = None;
        let mut editor_modified_doc = false;

        // 4. Central Content Area
        {
            let tab = self.active_tab_mut();
            let doc = tab.content.doc().expect("hydrated");
            tab.editor
                .sync_diff_baseline(doc.saved_content(), doc.saved_generation());
        }
        egui::CentralPanel::no_frame().show(ui, |ui| {
            // Optional Hot Exit external-disk-conflict banner above editor/preview.
            if self.compare.is_none() && self.active_tab().disk_conflict_warning {
                let title = self.active_doc().display_title();
                conflict_action = render_disk_conflict_banner(
                    ui,
                    &title,
                    &self.active_palette,
                    &self.i18n,
                );
            }

            let avail = ui.available_rect_before_wrap();
            self.content_pane_rect = Some(avail);
            ui.painter().rect_filled(
                avail,
                CornerRadius::ZERO,
                self.active_palette.ui.bg_app.to_color32(),
            );

            if let Some(session) = self.compare.as_mut() {
                let tab = &self.tabs[self.active_tab];
                let doc = tab.doc().expect("hydrated");
                let editor_font_family = tab.editor.active_font_family();
                compare_actions = render_compare_view(
                    ui,
                    session,
                    doc,
                    &self.active_palette,
                    self.config.zoom,
                    self.config.show_line_numbers,
                    &editor_font_family,
                    &self.i18n,
                );
            } else {
                match effective_view_mode {
                    ViewMode::EditorOnly => {
                        let tab = &mut self.tabs[self.active_tab];
                        let csv_delimiter = tab.csv_delimiter;
                        let csv_has_header = tab.csv_has_header;
                        let doc = match &mut tab.content {
                            crate::tab::TabContent::Loaded(d) => d,
                            _ => unreachable!(),
                        };
                        let base_dir = doc.path.as_deref().and_then(Path::parent);
                        tab.editor.set_word_wrap(self.config.word_wrap);
                        let ed_out = if self.zen_mode {
                            ui.painter().rect_filled(
                                avail,
                                CornerRadius::ZERO,
                                self.active_palette.editor.bg.to_color32(),
                            );
                            let max_editor_w = match file_type {
                                FileType::Markdown | FileType::PlainText => {
                                    (880.0 * self.config.zoom.factor).round()
                                }
                                _ => (1080.0 * self.config.zoom.factor).round(),
                            };
                            let pad_x = if avail.width() > max_editor_w + 64.0 {
                                ((avail.width() - max_editor_w) * 0.5).floor()
                            } else if avail.width() > 480.0 {
                                24.0
                            } else {
                                0.0
                            };
                            let pad_y = if avail.height() > 240.0 { 16.0 } else { 0.0 };
                            let zen_rect = Rect::from_min_max(
                                pos2(avail.left() + pad_x, avail.top() + pad_y),
                                pos2(avail.right() - pad_x, avail.bottom() - pad_y),
                            );
                            let out = ui
                                .scope_builder(
                                    UiBuilder::new()
                                        .id_salt("mymd_zen_editor")
                                        .max_rect(zen_rect),
                                    |ui| {
                                        ui.set_clip_rect(zen_rect);
                                        tab.editor.show_for_file_type(
                                            ui,
                                            &mut doc.content,
                                            file_type,
                                            csv_delimiter,
                                            csv_has_header,
                                            base_dir,
                                            &doc.headings,
                                            &self.active_palette,
                                            self.config.zoom,
                                            self.config.show_line_numbers,
                                            &self.i18n,
                                        )
                                    },
                                )
                                .inner;
                            ui.advance_cursor_after_rect(avail);
                            out
                        } else {
                            tab.editor.show_for_file_type(
                                ui,
                                &mut doc.content,
                                file_type,
                                csv_delimiter,
                                csv_has_header,
                                base_dir,
                                &doc.headings,
                                &self.active_palette,
                                self.config.zoom,
                                self.config.show_line_numbers,
                                &self.i18n,
                            )
                        };
                        if ed_out.changed {
                            doc.mark_modified();
                            editor_modified_doc = true;
                        }
                        editor_context_actions = ed_out.context_actions;
                        tab.line_col = ed_out.line_col;
                        tab.last_editor_scroll_y = ed_out.scroll_offset_y;
                        tab.applied_editor_sync = false;
                        tab.suppress_sync_for_jump = false;
                    }
                    ViewMode::PreviewOnly => {
                        let pane = self.render_preview_pane(ui, self.config.zoom);
                        preview_actions = pane.preview_actions;
                        structured_actions = pane.structured_actions;
                        mermaid_actions = pane.mermaid_actions;
                        let tab = self.active_tab_mut();
                        tab.last_preview_scroll_y = pane.scroll_y;
                        tab.last_preview_content_h = pane.content_h;
                        tab.last_preview_viewport_h = pane.viewport_h;
                        tab.suppress_sync_for_jump = false;
                    }
                    ViewMode::Split => {
                        let is_rtl = self.i18n.is_rtl();
                        self.config.split_ratio = self.config.split_ratio.clamp(0.2, 0.8);
                        let (editor_rect, splitter_rect, preview_rect) =
                            compute_split_rects(avail, self.config.split_ratio, is_rtl);

                        // Editor pane (left in LTR, right in RTL)
                        let ed_out = {
                            let tab = &mut self.tabs[self.active_tab];
                            let csv_delimiter = tab.csv_delimiter;
                            let csv_has_header = tab.csv_has_header;
                            let doc = match &mut tab.content {
                                crate::tab::TabContent::Loaded(d) => d,
                                _ => unreachable!(),
                            };
                            let base_dir = doc.path.as_deref().and_then(Path::parent);
                            tab.editor.set_word_wrap(self.config.word_wrap);
                            let out = ui
                                .scope_builder(
                                    UiBuilder::new()
                                        .id_salt("mymd_split_editor")
                                        .max_rect(editor_rect),
                                    |ui| {
                                        ui.set_clip_rect(editor_rect);
                                        tab.editor.show_for_file_type(
                                            ui,
                                            &mut doc.content,
                                            file_type,
                                            csv_delimiter,
                                            csv_has_header,
                                            base_dir,
                                            &doc.headings,
                                            &self.active_palette,
                                            self.config.zoom,
                                            self.config.show_line_numbers,
                                            &self.i18n,
                                        )
                                    },
                                )
                                .inner;
                            if out.changed {
                                doc.mark_modified();
                                editor_modified_doc = true;
                            }
                            tab.line_col = out.line_col;
                            out
                        };
                        editor_context_actions = ed_out.context_actions;

                        // Compute same-frame Editor -> Preview scroll sync BEFORE rendering preview.
                        let scroll_sync_active =
                            file_type.supports_scroll_sync() && self.config.scroll_sync;
                        let max_editor =
                            (ed_out.content_height - ed_out.viewport_height).max(0.0);
                        let (jumped, editor_moved, editor_drove_sync) = {
                            let tab = self.active_tab_mut();
                            let applied_editor_sync = std::mem::take(&mut tab.applied_editor_sync);
                            let jumped = std::mem::take(&mut tab.suppress_sync_for_jump)
                                || ed_out.scroll_jumped;
                            if ed_out.scroll_jumped {
                                tab.suppress_sync_for_jump = true;
                            }
                            let editor_moved = !applied_editor_sync
                                && (ed_out.scroll_offset_y - tab.last_editor_scroll_y).abs() > 0.5;
                            let pointer_pos = ctx.input(|i| i.pointer.hover_pos());
                            let pointer_in_preview =
                                pointer_pos.is_some_and(|p| preview_rect.contains(p));
                            let mut editor_drove_sync = false;

                            if scroll_sync_active && !jumped && editor_moved && !pointer_in_preview {
                                let max_preview_est = (tab.last_preview_content_h
                                    - tab.last_preview_viewport_h)
                                    .max(0.0);
                                if max_preview_est > 0.0 || ed_out.scroll_offset_y <= 0.5 {
                                    let ratio = if max_editor > 0.0 {
                                        (ed_out.scroll_offset_y / max_editor).clamp(0.0, 1.0)
                                    } else {
                                        0.0
                                    };
                                    tab.pending_preview_scroll_y = Some(ratio * max_preview_est);
                                    tab.scroll_sync_source = Some(ScrollSyncSource::Editor);
                                    editor_drove_sync = true;
                                }
                            }
                            (jumped, editor_moved, editor_drove_sync)
                        };

                        // Center: Draggable 6px Splitter (double-click resets 50/50)
                        let splitter_resp = ui.interact(
                            splitter_rect,
                            ui.scope_id().with("mymd_split_divider"),
                            Sense::click_and_drag(),
                        );
                        if splitter_resp.hovered() || splitter_resp.dragged() {
                            ui.set_cursor_icon(CursorIcon::ResizeHorizontal);
                        }
                        if splitter_resp.double_clicked() {
                            self.config.split_ratio = 0.5;
                        } else if splitter_resp.dragged() {
                            if let Some(pointer) = splitter_resp.interact_pointer_pos() {
                                self.config.split_ratio =
                                    compute_split_drag_ratio(avail, pointer.x, is_rtl);
                            }
                        }

                        let active_splitter = splitter_resp.hovered() || splitter_resp.dragged();
                        let splitter_bg = if active_splitter {
                            self.active_palette.ui.accent.to_color32().gamma_multiply(0.25)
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
                        if active_splitter {
                            let grip = Rect::from_center_size(
                                splitter_rect.center(),
                                vec2(3.0, 28.0),
                            );
                            ui.painter().rect_filled(
                                grip,
                                CornerRadius::same(2),
                                self.active_palette.ui.accent.to_color32(),
                            );
                        }

                        // Preview pane (right in LTR, left in RTL)
                        let pane = ui
                            .scope_builder(
                                UiBuilder::new()
                                    .id_salt("mymd_split_preview")
                                    .max_rect(preview_rect),
                                |ui| {
                                    ui.set_clip_rect(preview_rect);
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

                        let tab = self.active_tab_mut();
                        tab.last_preview_content_h = preview_content_h;
                        tab.last_preview_viewport_h = preview_viewport_h;
                        let max_preview = (preview_content_h - preview_viewport_h).max(0.0);

                        if scroll_sync_active && !jumped && !editor_drove_sync {
                            let preview_moved = !applied_preview_sync
                                && (preview_y - tab.last_preview_scroll_y).abs() > 0.5;
                            if preview_moved {
                                let ratio = if max_preview > 0.0 {
                                    (preview_y / max_preview).clamp(0.0, 1.0)
                                } else {
                                    0.0
                                };
                                tab.editor.set_scroll_y(ratio * max_editor);
                                tab.applied_editor_sync = true;
                                tab.scroll_sync_source = Some(ScrollSyncSource::Preview);
                            } else if editor_moved && max_preview > 0.0 {
                                let ratio = if max_editor > 0.0 {
                                    (ed_out.scroll_offset_y / max_editor).clamp(0.0, 1.0)
                                } else {
                                    0.0
                                };
                                tab.pending_preview_scroll_y = Some(ratio * max_preview);
                                tab.scroll_sync_source = Some(ScrollSyncSource::Editor);
                            }
                        }

                        tab.last_editor_scroll_y = ed_out.scroll_offset_y;
                        tab.last_preview_scroll_y = preview_y;
                    }
                }
            }
        });

        if editor_modified_doc {
            self.enforce_undo_budget();
        }
        if let Some(act) = conflict_action {
            self.handle_disk_conflict_action(&ctx, act);
        }
        self.handle_compare_actions(&ctx, compare_actions);
        self.handle_editor_context_actions(&ctx, editor_context_actions);
        self.handle_preview_actions(&ctx, preview_actions);
        self.handle_structured_preview_actions(&ctx, structured_actions);
        self.handle_mermaid_actions(&ctx, mermaid_actions);
        self.handle_drag_and_drop(&ctx);

        // Large-file (>10 MB) confirmation modal
        if let Some((path, size_bytes)) = self.pending_large_file.clone() {
            let name = path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| path.display().to_string());
            if let Some(open_anyway) = render_large_file_modal(
                &ctx,
                &name,
                size_bytes,
                &self.active_palette,
                &self.i18n,
            ) {
                self.pending_large_file = None;
                if open_anyway {
                    self.open_path_now(path);
                }
            }
        }

        // Unsaved-changes modal
        if let Some(pending) = self.pending_dirty_action.clone() {
            let active_title = self.active_doc().display_title();
            if let Some(choice) = render_dirty_modal(
                &ctx,
                &pending,
                &active_title,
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
                        if closes_app {
                            // Discard this dirty tab's changes so exit/update can advance to the next dirty tab (if any).
                            let idx = self.active_tab;
                            self.close_tab_immediately(idx);
                        }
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

        // Floating Zen Mode HUD pill (anchored top-right, auto-fading)
        let any_modal_open = self.has_blocking_modal();
        if self.zen_mode
            && !any_modal_open
            && let Some(hud_action) = render_zen_hud_pill(
                &ctx,
                self.zen_entered_at,
                &self.active_palette,
                &self.i18n,
            )
        {
            match hud_action {
                ZenHudAction::ToggleThemeMode => {
                    let target = self
                        .themes
                        .toggle_mode_target(&self.config.theme_id)
                        .to_owned();
                    self.config.theme_id = target;
                    self.sync_theme_visuals(&ctx);
                }
                ZenHudAction::ExitZen => self.exit_zen_mode(&ctx),
            }
        }

        // Floating interactive update toast card (anchored bottom-right above status bar)
        let mut toast_bottom_offset = 0.0_f32;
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
        render_toasts(
            &ctx,
            &mut self.toasts,
            toast_bottom_offset,
            &self.active_palette,
            self.i18n.direction(),
        );

        self.sync_native_window_theme(&ctx, frame);
        self.update_window_title(&ctx);
        self.persist_config_if_changed(false);
        self.sync_hot_exit_backups(false);
        self.persist_session_if_changed(false);
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.sync_hot_exit_backups(true);
        self.persist_session_if_changed(true);
        self.persist_config_if_changed(true);
    }
}

/// Compute `(editor_rect, splitter_rect, preview_rect)` inside `avail` for `ViewMode::Split`.
///
/// In LTR: `[Editor | Splitter | Preview]`.
/// In RTL: `[Preview | Splitter | Editor]`, where `split_ratio` always represents Editor's share.
pub(crate) fn compute_split_rects(
    avail: Rect,
    split_ratio: f32,
    is_rtl: bool,
) -> (Rect, Rect, Rect) {
    let usable_w = (avail.width() - SPLITTER_WIDTH).max(2.0);
    let ratio = split_ratio.clamp(0.2, 0.8);
    let editor_w = usable_w * ratio;
    if is_rtl {
        let editor_left = (avail.right() - editor_w).max(avail.left());
        let splitter_left = (editor_left - SPLITTER_WIDTH).max(avail.left());
        let preview_rect = Rect::from_min_max(avail.min, pos2(splitter_left, avail.bottom()));
        let splitter_rect = Rect::from_min_max(
            pos2(splitter_left, avail.top()),
            pos2(editor_left, avail.bottom()),
        );
        let editor_rect = Rect::from_min_max(pos2(editor_left, avail.top()), avail.max);
        (editor_rect, splitter_rect, preview_rect)
    } else {
        let editor_right = (avail.left() + editor_w).min(avail.right());
        let splitter_right = (editor_right + SPLITTER_WIDTH).min(avail.right());
        let editor_rect = Rect::from_min_max(avail.min, pos2(editor_right, avail.bottom()));
        let splitter_rect = Rect::from_min_max(
            pos2(editor_right, avail.top()),
            pos2(splitter_right, avail.bottom()),
        );
        let preview_rect = Rect::from_min_max(pos2(splitter_right, avail.top()), avail.max);
        (editor_rect, splitter_rect, preview_rect)
    }
}

/// Compute updated `split_ratio` (always Editor's share, clamped to `[0.2, 0.8]`) when dragging
/// the split divider to `pointer_x` inside `avail`.
pub(crate) fn compute_split_drag_ratio(avail: Rect, pointer_x: f32, is_rtl: bool) -> f32 {
    let usable_w = (avail.width() - SPLITTER_WIDTH).max(2.0);
    let raw = if is_rtl {
        (avail.right() - pointer_x) / usable_w
    } else {
        (pointer_x - avail.left()) / usable_w
    };
    raw.clamp(0.2, 0.8)
}

fn same_path(a: &Path, b: &Path) -> bool {
    if a == b {
        return true;
    }
    let norm = |p: &Path| p.to_string_lossy().replace('/', "\\").to_lowercase();
    norm(a) == norm(b)
}

/// Sidebar list of notes linking to the current document. Returns a clicked (path, line, col).
fn blend_tint(base: Color32, tint: Color32, alpha: u8) -> Color32 {
    let a = alpha as u16;
    let inv = 255 - a;
    Color32::from_rgb(
        ((base.r() as u16 * inv + tint.r() as u16 * a) / 255) as u8,
        ((base.g() as u16 * inv + tint.g() as u16 * a) / 255) as u8,
        ((base.b() as u16 * inv + tint.b() as u16 * a) / 255) as u8,
    )
}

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
    let ui_dir = i18n.direction();
    let is_rtl = ui_dir.is_rtl();
    let muted = palette.ui.text_muted.to_color32();
    let accent_pill_bg = blend_tint(
        palette.ui.bg_panel.to_color32(),
        palette.ui.accent.to_color32(),
        36,
    );
    let hint = i18n.t("backlinks.annotations_hint");
    ui.add_space(6.0);
    if has_tags {
        let chip_layout = if is_rtl {
            egui::Layout::right_to_left(egui::Align::Min).with_main_wrap(true)
        } else {
            egui::Layout::left_to_right(egui::Align::Min).with_main_wrap(true)
        };
        let resp = ui
            .with_layout(chip_layout, |ui| {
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
                        (accent_pill_bg, palette.ui.accent.to_color32())
                    } else {
                        (palette.ui.hover_bg.to_color32(), muted)
                    };
                    Frame::new()
                        .fill(fill)
                        .corner_radius(4.0)
                        .inner_margin(Margin::symmetric(6, 2))
                        .show(ui, |ui| {
                            let tag_text = format!("#{tag}");
                            ui.label(ui_widget_text(
                                &tag_text,
                                FontId::proportional(11.0),
                                fg,
                                ui_dir,
                            ));
                        });
                }
            })
            .response;
        with_tooltip(resp, hint, ui_dir);
    }
    if let Some(note) = &annotations.note {
        ui.add_space(4.0);
        let lines: Vec<&str> = note.body.lines().take(6).collect();
        let mut text = lines.join("\n");
        if note.body.lines().count() > 6 {
            text.push_str("\n…");
        }
        let wrap_w = ui.available_width().max(40.0);
        let resp = ui
            .with_layout(egui::Layout::top_down(bidi::start_align(is_rtl)), |ui| {
                ui.add(
                    egui::Label::new(ui_wrapped_widget_text(
                        ui,
                        &text,
                        FontId::proportional(11.8),
                        palette.ui.text_primary.to_color32(),
                        wrap_w,
                        ui_dir,
                    ))
                    .wrap(),
                )
            })
            .inner;
        with_tooltip(resp, hint, ui_dir);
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
    let ui_dir = i18n.direction();
    let is_rtl = ui_dir.is_rtl();
    let muted = palette.ui.text_muted.to_color32();
    let note = |ui: &mut egui::Ui, text: &str| {
        ui.add_space(8.0);
        ui.with_layout(egui::Layout::top_down(bidi::start_align(is_rtl)), |ui| {
            let mut fmt = egui::TextFormat::simple(FontId::proportional(12.5), muted);
            fmt.italics = true;
            ui.label(ui_widget_text_fmt(text, fmt, ui_dir));
        });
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
            let wrap_w = ui.available_width().max(40.0);
            ui.with_layout(egui::Layout::top_down(bidi::start_align(is_rtl)), |ui| {
                ui.add(
                    egui::Label::new(ui_wrapped_widget_text(
                        ui,
                        msg,
                        FontId::proportional(11.0),
                        muted,
                        wrap_w,
                        ui_dir,
                    ))
                    .wrap(),
                );
            });
            return None;
        }
        BacklinksState::Ready(resp) => resp,
    };

    ui.add_space(2.0);
    let count = resp.backlinks.len().to_string();
    let count_text = i18n.tf("backlinks.count", &[("count", &count)]);
    ui.with_layout(egui::Layout::top_down(bidi::start_align(is_rtl)), |ui| {
        ui.label(ui_widget_text(
            &count_text,
            FontId::proportional(11.5),
            muted,
            ui_dir,
        ));
    });
    if resp.backlinks.is_empty() {
        note(ui, i18n.t("backlinks.empty"));
        return None;
    }

    let mut clicked = None;
    let card_border = palette.ui.border.to_color32().gamma_multiply(0.5);
    let card_hover_bg = palette.ui.hover_bg.to_color32();
    let card_bg = palette.ui.bg_elevated.to_color32().gamma_multiply(0.55);
    ScrollArea::vertical()
        .id_salt("mymd_backlinks_scroll")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 4.0;
            let mut last_source: Option<&str> = None;
            for (idx, b) in resp.backlinks.iter().enumerate() {
                if last_source != Some(b.source_full_path.as_str()) {
                    last_source = Some(b.source_full_path.as_str());
                    if idx > 0 {
                        ui.add_space(4.0);
                    }
                    let title = ui_widget_text(
                        &b.source_title,
                        FontId::proportional(12.5),
                        palette.ui.accent.to_color32(),
                        ui_dir,
                    );
                    let r = ui
                        .with_layout(egui::Layout::top_down(bidi::start_align(is_rtl)), |ui| {
                            ui.add(egui::Label::new(title).sense(Sense::click()))
                        })
                        .inner;
                    let path_tip = if is_rtl {
                        bidi::ltr_isolate(&b.source_full_path)
                    } else {
                        b.source_full_path.clone()
                    };
                    let r = with_tooltip(r, &path_tip, ui_dir);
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
                let card_id = ui.make_persistent_id(("mymd_backlink_card", idx));
                let was_hovered = ui.ctx().data(|d| d.get_temp::<bool>(card_id)).unwrap_or(false);
                let frame_resp = Frame::new()
                    .fill(if was_hovered { card_hover_bg } else { card_bg })
                    .stroke(Stroke::new(1.0, card_border))
                    .corner_radius(CornerRadius::same(6))
                    .inner_margin(Margin::symmetric(8, 5))
                    .show(ui, |ui| {
                        let card_w = ui.available_width().max(40.0);
                        ui.set_min_width(card_w);
                        let line_tok = format!("L{}", b.link.line);
                        let needs_bidi = is_rtl || bidi::contains_rtl_char(&b.link.context);
                        let line_span_text = if needs_bidi {
                            format!("{}  ", bidi::ltr_isolate(&line_tok))
                        } else {
                            format!("{line_tok}  ")
                        };
                        let spans = [
                            bidi::StyledSpan::new(
                                line_span_text,
                                egui::TextFormat {
                                    font_id: FontId::monospace(11.0),
                                    color: muted,
                                    ..Default::default()
                                },
                            ),
                            bidi::StyledSpan::new(
                                b.link.context.clone(),
                                egui::TextFormat {
                                    font_id: FontId::proportional(11.8),
                                    color: palette.ui.text_primary.to_color32(),
                                    ..Default::default()
                                },
                            ),
                        ];
                        let job = ui.fonts_mut(|f| {
                            bidi::build_bidi_layout_job(
                                f,
                                &spans,
                                card_w,
                                DirHint::Auto,
                                ui_dir,
                                is_rtl.then_some(egui::Align::RIGHT),
                            )
                        });
                        ui.with_layout(egui::Layout::top_down(bidi::start_align(is_rtl)), |ui| {
                            ui.add(egui::Label::new(job).wrap().selectable(false));
                        });
                    })
                    .response;
                let line_tip = i18n.tf(
                    "backlinks.line_tooltip",
                    &[("line", &b.link.line.to_string())],
                );
                let click_resp = with_tooltip(
                    ui.interact(frame_resp.rect, card_id, Sense::click()),
                    &line_tip,
                    ui_dir,
                );
                ui.ctx()
                    .data_mut(|d| d.insert_temp(card_id, click_resp.hovered()));
                if click_resp.hovered() {
                    ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                }
                if click_resp.clicked() {
                    clicked = Some((
                        PathBuf::from(&b.source_full_path),
                        b.link.line as usize,
                        b.link.col as usize,
                    ));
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
    let ui_dir = i18n.direction();
    let is_rtl = ui_dir.is_rtl();
    let muted = palette.ui.text_muted.to_color32();
    let note = |ui: &mut egui::Ui, text: &str| {
        ui.add_space(8.0);
        let wrap_w = ui.available_width().max(40.0);
        ui.with_layout(egui::Layout::top_down(bidi::start_align(is_rtl)), |ui| {
            let mut fmt = egui::TextFormat::simple(FontId::proportional(12.2), muted);
            fmt.italics = true;
            let span = bidi::StyledSpan::new(text, fmt);
            let job = ui.fonts_mut(|f| {
                bidi::build_bidi_layout_job(
                    f,
                    &[span],
                    wrap_w,
                    DirHint::Auto,
                    ui_dir,
                    Some(bidi::start_align(is_rtl)),
                )
            });
            ui.add(egui::Label::new(job).wrap());
        });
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
            let wrap_w = ui.available_width().max(40.0);
            ui.with_layout(egui::Layout::top_down(bidi::start_align(is_rtl)), |ui| {
                ui.add(
                    egui::Label::new(ui_wrapped_widget_text(
                        ui,
                        msg,
                        FontId::proportional(11.0),
                        muted,
                        wrap_w,
                        ui_dir,
                    ))
                    .wrap(),
                );
            });
            return None;
        }
        RelatedState::Ready(resp) => resp,
    };

    ui.add_space(2.0);
    let count = resp.items.len().to_string();
    let count_text = i18n.tf("related.count", &[("count", &count)]);
    ui.with_layout(egui::Layout::top_down(bidi::start_align(is_rtl)), |ui| {
        ui.label(ui_widget_text(
            &count_text,
            FontId::proportional(11.5),
            muted,
            ui_dir,
        ));
    });
    if !resp.semantic_available {
        ui.add_space(3.0);
        let wrap_w = ui.available_width().max(40.0);
        ui.with_layout(egui::Layout::top_down(bidi::start_align(is_rtl)), |ui| {
            let mut fmt = egui::TextFormat::simple(FontId::proportional(11.2), muted);
            fmt.italics = true;
            let span = bidi::StyledSpan::new(i18n.t("related.semantic_off"), fmt);
            let job = ui.fonts_mut(|f| {
                bidi::build_bidi_layout_job(
                    f,
                    &[span],
                    wrap_w,
                    DirHint::Auto,
                    ui_dir,
                    Some(bidi::start_align(is_rtl)),
                )
            });
            ui.add(egui::Label::new(job).wrap());
        });
    }
    if resp.items.is_empty() {
        note(ui, i18n.t("related.empty"));
        return None;
    }

    let mut clicked = None;
    let card_border = palette.ui.border.to_color32().gamma_multiply(0.5);
    let card_hover_bg = palette.ui.hover_bg.to_color32();
    let card_bg = palette.ui.bg_elevated.to_color32().gamma_multiply(0.55);
    let accent_pill_bg = blend_tint(
        palette.ui.bg_panel.to_color32(),
        palette.ui.accent.to_color32(),
        36,
    );
    let chip_layout = if is_rtl {
        egui::Layout::right_to_left(egui::Align::Min).with_main_wrap(true)
    } else {
        egui::Layout::left_to_right(egui::Align::Min).with_main_wrap(true)
    };
    ScrollArea::vertical()
        .id_salt("mymd_related_scroll")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 6.0;
            for (idx, item) in resp.items.iter().enumerate() {
                let display_name = Path::new(&item.full_path)
                    .file_stem()
                    .or_else(|| Path::new(&item.full_path).file_name())
                    .map(|s| s.to_string_lossy().into_owned())
                    .unwrap_or_else(|| item.rel_path.clone());
                let card_id = ui.make_persistent_id(("mymd_related_card", idx));
                let was_hovered = ui.ctx().data(|d| d.get_temp::<bool>(card_id)).unwrap_or(false);
                let frame_resp = Frame::new()
                    .fill(if was_hovered { card_hover_bg } else { card_bg })
                    .stroke(Stroke::new(1.0, card_border))
                    .corner_radius(CornerRadius::same(6))
                    .inner_margin(Margin::symmetric(8, 6))
                    .show(ui, |ui| {
                        let card_w = ui.available_width().max(40.0);
                        ui.set_min_width(card_w);
                        ui.spacing_mut().item_spacing.y = 3.0;
                        let title = ui_widget_text(
                            &display_name,
                            FontId::proportional(12.5),
                            palette.ui.accent.to_color32(),
                            ui_dir,
                        );
                        ui.with_layout(egui::Layout::top_down(bidi::start_align(is_rtl)), |ui| {
                            ui.add(egui::Label::new(title).truncate().selectable(false));
                        });

                        // Reason pills + anchor
                        ui.with_layout(chip_layout, |ui| {
                            ui.spacing_mut().item_spacing = egui::vec2(4.0, 2.0);
                            for reason in &item.reasons {
                                let (label, accent) = match reason {
                                    magni_proto::RelatedReason::Similar => {
                                        let text = match item.similarity {
                                            Some(sim) => {
                                                let pct = format!(
                                                    "~{}%",
                                                    (sim.clamp(0.0, 1.0) * 100.0).round() as u32
                                                );
                                                if is_rtl {
                                                    format!(
                                                        "{} {}",
                                                        i18n.t("related.reason_similar"),
                                                        bidi::ltr_isolate(&pct)
                                                    )
                                                } else {
                                                    format!(
                                                        "{} {pct}",
                                                        i18n.t("related.reason_similar")
                                                    )
                                                }
                                            }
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
                                    (accent_pill_bg, palette.ui.accent.to_color32())
                                } else {
                                    (palette.ui.hover_bg.to_color32(), muted)
                                };
                                Frame::new()
                                    .fill(fill)
                                    .corner_radius(4.0)
                                    .inner_margin(Margin::symmetric(5, 1))
                                    .show(ui, |ui| {
                                        ui.add(
                                            egui::Label::new(ui_widget_text(
                                                &label,
                                                FontId::proportional(10.8),
                                                fg,
                                                ui_dir,
                                            ))
                                            .selectable(false),
                                        );
                                    });
                            }
                            if let Some(anchor) = item.anchor.as_deref().filter(|a| !a.is_empty()) {
                                let anchor_text = format!("· {anchor}");
                                ui.add(
                                    egui::Label::new(ui_widget_text(
                                        &anchor_text,
                                        FontId::proportional(11.0),
                                        muted,
                                        ui_dir,
                                    ))
                                    .selectable(false),
                                );
                            }
                        });

                        if let Some(snippet) = item.snippet.as_deref().filter(|s| !s.is_empty()) {
                            ui.with_layout(
                                egui::Layout::top_down(bidi::start_align(is_rtl)),
                                |ui| {
                                    ui.add(
                                        egui::Label::new(ui_wrapped_widget_text(
                                            ui,
                                            snippet,
                                            FontId::proportional(11.6),
                                            palette.ui.text_primary.to_color32(),
                                            card_w,
                                            ui_dir,
                                        ))
                                        .wrap()
                                        .selectable(false),
                                    );
                                },
                            );
                        }
                    })
                    .response;
                let path_tip = if is_rtl {
                    bidi::ltr_isolate(&item.full_path)
                } else {
                    item.full_path.clone()
                };
                let click_resp = with_tooltip(
                    ui.interact(frame_resp.rect, card_id, Sense::click()),
                    &path_tip,
                    ui_dir,
                );
                ui.ctx()
                    .data_mut(|d| d.insert_temp(card_id, click_resp.hovered()));
                if click_resp.hovered() {
                    ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                }
                if click_resp.clicked() {
                    clicked = Some((
                        PathBuf::from(&item.full_path),
                        item.line.map(|l| l as usize),
                    ));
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

    #[test]
    fn zen_mode_toggles_via_f11_and_ctrl_shift_z_and_respects_escape_priority() {
        let ctx = egui::Context::default();
        let mut zen_mode = false;
        let mut entered_at: Option<Instant> = None;

        let press_key = |ctx: &egui::Context,
                         key: Key,
                         modifiers: Modifiers,
                         f: &mut dyn FnMut(&egui::Context)| {
            let raw = egui::RawInput {
                events: vec![
                    Event::ModifiersChanged(modifiers),
                    Event::Key {
                        key,
                        physical_key: None,
                        pressed: true,
                        repeat: false,
                        modifiers,
                    },
                ],
                ..Default::default()
            };
            let mut out = ctx.run_ui(raw, |ui| f(ui.ctx()));
            out.textures_delta.clear();
        };

        // 1. F11 enters Zen Mode and sets initial HUD timestamp.
        press_key(&ctx, Key::F11, Modifiers::NONE, &mut |c| {
            assert!(handle_zen_toggle_shortcut(
                &mut zen_mode,
                &mut entered_at,
                false,
                c
            ));
        });
        assert!(zen_mode);
        assert!(entered_at.is_some());

        // 2. Ctrl+Shift+Z exits Zen Mode and clears timestamp.
        press_key(
            &ctx,
            Key::Z,
            Modifiers::COMMAND | Modifiers::SHIFT,
            &mut |c| {
                assert!(handle_zen_toggle_shortcut(
                    &mut zen_mode,
                    &mut entered_at,
                    false,
                    c
                ));
            },
        );
        assert!(!zen_mode);
        assert!(entered_at.is_none());

        // 3. Blocking modal prevents toggling Zen Mode.
        press_key(&ctx, Key::F11, Modifiers::NONE, &mut |c| {
            assert!(!handle_zen_toggle_shortcut(
                &mut zen_mode,
                &mut entered_at,
                true,
                c
            ));
        });
        assert!(!zen_mode);

        // 4. Re-enter via Ctrl+Shift+Z.
        press_key(
            &ctx,
            Key::Z,
            Modifiers::COMMAND | Modifiers::SHIFT,
            &mut |c| {
                assert!(handle_zen_toggle_shortcut(
                    &mut zen_mode,
                    &mut entered_at,
                    false,
                    c
                ));
            },
        );
        assert!(zen_mode);

        // 5. Escape must NOT exit Zen Mode (and must NOT consume Escape) while any higher-priority
        //    overlay is active (modal, Compare, Find/Replace, autocomplete popup, selection overlay,
        //    or egui popup).
        let blocking_cases = [
            ZenEscapeGuards {
                has_modal: true,
                ..Default::default()
            },
            ZenEscapeGuards {
                compare_open: true,
                ..Default::default()
            },
            ZenEscapeGuards {
                find_or_goto_open: true,
                ..Default::default()
            },
            ZenEscapeGuards {
                autocomplete_open: true,
                ..Default::default()
            },
            ZenEscapeGuards {
                editor_selection_overlay: true,
                ..Default::default()
            },
            ZenEscapeGuards {
                egui_popup_open: true,
                ..Default::default()
            },
        ];
        for guards in blocking_cases {
            press_key(&ctx, Key::Escape, Modifiers::NONE, &mut |c| {
                assert!(!handle_zen_escape_transition(
                    &mut zen_mode,
                    &mut entered_at,
                    guards,
                    c
                ));
                // Verify Escape remains unconsumed for the higher-priority overlay.
                assert!(c.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape)));
            });
            assert!(
                zen_mode,
                "Zen Mode must stay active when Escape is blocked by {guards:?}"
            );
        }

        // 6. With no higher-priority overlay open, Escape exits Zen Mode cleanly.
        press_key(&ctx, Key::Escape, Modifiers::NONE, &mut |c| {
            assert!(handle_zen_escape_transition(
                &mut zen_mode,
                &mut entered_at,
                ZenEscapeGuards::default(),
                c
            ));
        });
        assert!(!zen_mode);
        assert!(entered_at.is_none());
    }

    #[test]
    fn split_pane_rects_and_drag_ratio_mirror_cleanly_in_rtl() {
        let avail = Rect::from_min_max(pos2(100.0, 40.0), pos2(1106.0, 800.0));
        // usable_w = 1006 - 6 = 1000.0

        // LTR at 0.3: Editor on left (300px), Splitter (6px), Preview on right (700px)
        let (ed_ltr, split_ltr, prev_ltr) = compute_split_rects(avail, 0.3, false);
        assert!((ed_ltr.left() - 100.0).abs() < 1e-4);
        assert!((ed_ltr.width() - 300.0).abs() < 1e-4);
        assert!((split_ltr.left() - 400.0).abs() < 1e-4);
        assert!((split_ltr.width() - SPLITTER_WIDTH).abs() < 1e-4);
        assert!((prev_ltr.left() - 406.0).abs() < 1e-4);
        assert!((prev_ltr.right() - 1106.0).abs() < 1e-4);
        assert!((prev_ltr.width() - 700.0).abs() < 1e-4);

        // RTL at 0.3: Preview on left (700px), Splitter (6px), Editor on right (300px)
        let (ed_rtl, split_rtl, prev_rtl) = compute_split_rects(avail, 0.3, true);
        assert!((prev_rtl.left() - 100.0).abs() < 1e-4);
        assert!((prev_rtl.width() - 700.0).abs() < 1e-4);
        assert!((split_rtl.left() - 800.0).abs() < 1e-4);
        assert!((split_rtl.width() - SPLITTER_WIDTH).abs() < 1e-4);
        assert!((ed_rtl.left() - 806.0).abs() < 1e-4);
        assert!((ed_rtl.right() - 1106.0).abs() < 1e-4);
        assert!((ed_rtl.width() - 300.0).abs() < 1e-4);

        // Scroll-sync hit-test invariant: pointer in left half hits Editor in LTR, Preview in RTL.
        let left_point = pos2(200.0, 200.0);
        let right_point = pos2(1000.0, 200.0);
        assert!(ed_ltr.contains(left_point) && !prev_ltr.contains(left_point));
        assert!(prev_rtl.contains(left_point) && !ed_rtl.contains(left_point));
        assert!(prev_ltr.contains(right_point) && !ed_ltr.contains(right_point));
        assert!(ed_rtl.contains(right_point) && !prev_rtl.contains(right_point));

        // Drag ratio calculation (Editor's share) and clamping to [0.2, 0.8]
        // Dragging splitter leftward (smaller pointer_x) shrinks Editor in LTR, grows Editor in RTL.
        let r_ltr_left = compute_split_drag_ratio(avail, 400.0, false);
        let r_rtl_left = compute_split_drag_ratio(avail, 400.0, true);
        assert!((r_ltr_left - 0.3).abs() < 1e-4);
        assert!((r_rtl_left - 0.706).abs() < 1e-3);

        // Extreme clamping
        assert_eq!(compute_split_drag_ratio(avail, 50.0, false), 0.2);
        assert_eq!(compute_split_drag_ratio(avail, 1500.0, false), 0.8);
        assert_eq!(compute_split_drag_ratio(avail, 50.0, true), 0.8);
        assert_eq!(compute_split_drag_ratio(avail, 1500.0, true), 0.2);
    }

    #[test]
    fn headless_renders_backlinks_and_related_panels_in_rtl_locales() {
        let ctx = egui::Context::default();
        let themes = ThemeRegistry::new_with_builtins();
        let locales = LocaleRegistry::new_with_builtins();
        let palette = themes.get("one-dark");
        let annotations = magni_proto::FileAnnotations {
            full_path: "C:/vault/target.md".into(),
            volume_id: "v1".into(),
            rel_path: "target.md".into(),
            tags: vec!["مهم".into(), "rust".into()],
            file_tags: vec!["doc".into()],
            note: Some(magni_proto::FileNote {
                body: "ملاحظة اختبارية على الملف".into(),
                updated_ms: 0,
            }),
            highlights: vec![],
            missing: false,
        };
        let backlinks = BacklinksState::Ready(magni_proto::BacklinksResponse {
            full_path: "C:/vault/target.md".into(),
            collection_root: "C:/vault".into(),
            backlinks: vec![magni_proto::Backlink {
                source_full_path: "C:/vault/arabic_note.md".into(),
                source_rel_path: "arabic_note.md".into(),
                source_title: "ملاحظة عربية".into(),
                link: magni_proto::NoteLink {
                    kind: magni_proto::LinkKind::Wiki,
                    target: "target".into(),
                    anchor: None,
                    alias: None,
                    line: 12,
                    col: 3,
                    context: "انظر [[target]] للمزيد من التفاصيل".into(),
                },
            }],
            elapsed_us: 100,
        });
        let related = RelatedState::Ready(magni_proto::RelatedResponse {
            items: vec![magni_proto::RelatedItem {
                full_path: "C:/vault/مقال.md".into(),
                rel_path: "مقال.md".into(),
                score: 0.04,
                similarity: Some(0.87),
                reasons: vec![
                    magni_proto::RelatedReason::Similar,
                    magni_proto::RelatedReason::LinksTo,
                ],
                line: Some(5),
                anchor: Some("مقدمة".into()),
                snippet: Some("نص عربي مع Rust في المنتصف".into()),
            }],
            semantic_available: true,
        });

        for locale_id in ["ar", "he"] {
            let i18n = locales.build_i18n(locale_id);
            let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
                egui::Panel::right(("test_rtl_sidebar", locale_id)).show(ui, |ui| {
                    let _ = render_backlinks_panel(
                        ui,
                        &backlinks,
                        Some(&annotations),
                        true,
                        palette,
                        &i18n,
                    );
                    let _ = render_related_panel(ui, &related, true, palette, &i18n);
                });
            });
            assert!(!out.shapes.is_empty());
            out.textures_delta.clear();
        }
    }
}
