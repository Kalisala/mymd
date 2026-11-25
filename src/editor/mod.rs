pub mod highlighter;
pub mod popup;

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::path::Path;
use std::sync::Arc;

use egui::text::{CCursor, CCursorRange, LayoutJob};
use egui::{Align, CornerRadius, EventFilter, FontId, Rect, ScrollArea, SurrenderFocusOn, pos2, vec2};

use crate::intellisense::{apply_completion, compute_completions};
use crate::model::{
    CompletionItem, CompletionRequest, CompletionResult, CsvDelimiter, FileType, FormatAction,
    HeadingAnchor, ThemePalette, ZoomState, byte_to_char, char_to_byte, cursor_line_col,
};

#[derive(Debug, Clone, Copy, Default)]
pub struct EditorOutput {
    pub changed: bool,
    pub cursor_char: usize,
    pub line_col: (usize, usize),
    pub scroll_offset_y: f32,
    pub content_height: f32,
    pub viewport_height: f32,
}

#[derive(Debug, Clone)]
struct CachedEditorLayoutJob {
    text_len: usize,
    text_hash: u64,
    wrap_width_px: u32,
    zoom_percent: u32,
    theme_id: String,
    file_type: FileType,
    csv_delimiter: CsvDelimiter,
    csv_has_header: bool,
    job: Arc<LayoutJob>,
}

impl CachedEditorLayoutJob {
    #[allow(clippy::too_many_arguments)]
    fn matches(
        &self,
        text: &str,
        text_hash: u64,
        wrap_width_px: u32,
        zoom_percent: u32,
        theme_id: &str,
        file_type: FileType,
        csv_delimiter: CsvDelimiter,
        csv_has_header: bool,
    ) -> bool {
        self.text_len == text.len()
            && self.text_hash == text_hash
            && self.wrap_width_px == wrap_width_px
            && self.zoom_percent == zoom_percent
            && self.theme_id == theme_id
            && self.file_type == file_type
            && self.csv_delimiter == csv_delimiter
            && self.csv_has_header == csv_has_header
            && self.job.text == text
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct CachedTextMeta {
    text_hash: u64,
    text_len: usize,
    line_count: usize,
    char_count: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct CachedCursorPos {
    text_hash: u64,
    text_len: usize,
    cursor_char: usize,
    line_col: (usize, usize),
}

fn hash_str(s: &str) -> u64 {
    let mut hasher = DefaultHasher::new();
    s.hash(&mut hasher);
    hasher.finish()
}

#[derive(Debug, Default)]
pub struct EditorState {
    cursor_char: usize,
    selection_range: Option<(usize, usize)>,
    pending_cursor: Option<(usize, usize)>,
    pending_scroll_y: Option<f32>,
    last_scroll_y: f32,
    last_content_height: f32,
    last_viewport_height: f32,
    popup_open: bool,
    popup_dismissed_at_cursor: Option<usize>,
    selected_idx: usize,
    cached_completions: Option<CompletionResult>,
    last_text_len: usize,
    pending_focus: bool,
    pending_scroll_to_cursor: bool,
    scroll_popup_to_selected: bool,
    cached_layout_job: Option<CachedEditorLayoutJob>,
    cached_text_meta: Option<CachedTextMeta>,
    cached_cursor_pos: Option<CachedCursorPos>,
}

impl EditorState {
    pub fn new() -> Self {
        Self::default()
    }

    fn resolve_text_meta(&mut self, text: &str, text_hash: u64) -> (usize, usize) {
        if let Some(meta) = self.cached_text_meta {
            if meta.text_hash == text_hash && meta.text_len == text.len() {
                return (meta.line_count, meta.char_count);
            }
        }
        let line_count = text.bytes().filter(|&b| b == b'\n').count() + 1;
        let char_count = text.chars().count();
        self.cached_text_meta = Some(CachedTextMeta {
            text_hash,
            text_len: text.len(),
            line_count,
            char_count,
        });
        (line_count, char_count)
    }

    fn resolve_line_col(
        &mut self,
        text: &str,
        text_hash: u64,
        cursor_char: usize,
    ) -> (usize, usize) {
        if let Some(cached) = self.cached_cursor_pos {
            if cached.text_hash == text_hash
                && cached.text_len == text.len()
                && cached.cursor_char == cursor_char
            {
                return cached.line_col;
            }
        }
        let line_col = cursor_line_col(text, cursor_char);
        self.cached_cursor_pos = Some(CachedCursorPos {
            text_hash,
            text_len: text.len(),
            cursor_char,
            line_col,
        });
        line_col
    }

    #[allow(clippy::too_many_arguments)]
    pub fn show(
        &mut self,
        ui: &mut egui::Ui,
        text: &mut String,
        base_dir: Option<&Path>,
        headings: &[HeadingAnchor],
        palette: &ThemePalette,
        zoom: ZoomState,
        show_line_numbers: bool,
    ) -> EditorOutput {
        self.show_for_file_type(
            ui,
            text,
            FileType::Markdown,
            CsvDelimiter::Auto,
            true,
            base_dir,
            headings,
            palette,
            zoom,
            show_line_numbers,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn show_for_file_type(
        &mut self,
        ui: &mut egui::Ui,
        text: &mut String,
        file_type: FileType,
        csv_delimiter: CsvDelimiter,
        csv_has_header: bool,
        base_dir: Option<&Path>,
        headings: &[HeadingAnchor],
        palette: &ThemePalette,
        zoom: ZoomState,
        show_line_numbers: bool,
    ) -> EditorOutput {
        let mut changed = false;
        let editor_id = ui.scope_id().with("mymd_editor_text_edit");
        let popup_id = ui.scope_id().with("mymd_editor_completion_popup");
        let is_markdown = file_type == FileType::Markdown;

        if !is_markdown {
            self.popup_open = false;
            self.cached_completions = None;
        }

        // 1. Intercept popup keys BEFORE TextEdit processes input (Markdown only).
        let keys = if is_markdown {
            popup::intercept_popup_keys(ui.ctx(), self.popup_open)
        } else {
            popup::PopupKeyEvents::default()
        };
        if keys.dismiss {
            self.popup_open = false;
            self.popup_dismissed_at_cursor = Some(self.cursor_char);
        }

        self.scroll_popup_to_selected = false;
        if is_markdown && self.popup_open {
            if let Some(result) = &self.cached_completions {
                let len = result.items.len();
                if len > 0 {
                    if keys.move_up {
                        self.selected_idx = if self.selected_idx == 0 {
                            len - 1
                        } else {
                            self.selected_idx - 1
                        };
                        self.scroll_popup_to_selected = true;
                    }
                    if keys.move_down {
                        self.selected_idx = (self.selected_idx + 1) % len;
                        self.scroll_popup_to_selected = true;
                    }
                }
            }

            if keys.accept {
                let accepted_item = self
                    .cached_completions
                    .as_ref()
                    .and_then(|res| res.items.get(self.selected_idx))
                    .cloned();
                if let Some(item) = accepted_item {
                    self.accept_completion_item(text, &item);
                    changed = true;
                } else {
                    self.popup_open = false;
                }
            }
        }

        let mut text_hash = hash_str(text);
        let (mut line_count, mut max_chars) = self.resolve_text_meta(text, text_hash);

        // Apply any pending cursor / focus before TextEdit::show loads its state.
        if let Some((start_char, end_char)) = self.pending_cursor.take() {
            let start_c = CCursor::new(start_char.min(max_chars));
            let end_c = CCursor::new(end_char.min(max_chars));
            let mut te_state = egui::TextEdit::load_state(ui.ctx(), editor_id).unwrap_or_default();
            te_state
                .cursor
                .set_char_range(Some(CCursorRange::two(start_c, end_c)));
            te_state.store(ui.ctx(), editor_id);
        }
        if self.pending_focus {
            self.pending_focus = false;
            ui.memory_mut(|mem| mem.request_focus(editor_id));
        }

        // Avoid surrendering focus from TextEdit when clicking an item in the floating popup.
        let popup_layer = popup::popup_layer_id(popup_id);
        let pointer_on_popup = self.popup_open
            && ui
                .ctx()
                .pointer_interact_pos()
                .and_then(|pos| ui.ctx().layer_id_at(pos))
                == Some(popup_layer);
        let prev_surrender = ui
            .ctx()
            .options(|opts| opts.input_options.surrender_focus_on);
        if pointer_on_popup {
            ui.ctx().options_mut(|opts| {
                opts.input_options.surrender_focus_on = SurrenderFocusOn::Never;
            });
        }

        let editor_bg = palette.editor.bg.to_color32();
        let avail_rect = ui.available_rect_before_wrap();
        ui.painter().rect_filled(avail_rect, CornerRadius::ZERO, editor_bg);

        let mut scroll_area = ScrollArea::vertical()
            .id_salt(ui.scope_id().with("mymd_editor_scroll"))
            .wheel_scroll_multiplier(vec2(1.0, 1.6))
            .auto_shrink([false, false]);
        if let Some(y) = self.pending_scroll_y.take() {
            scroll_area = scroll_area.vertical_scroll_offset(y);
        }

        let base_font_size = zoom.scaled(14.5).round().max(8.0);
        let digits = ((line_count as f64).log10().floor() as usize + 1).max(3);
        let gutter_width = if show_line_numbers {
            (digits as f32) * (base_font_size * 0.62) + 18.0
        } else {
            0.0
        };

        let zoom_percent = zoom.percent();
        let active_line_for_gutter = self.resolve_line_col(text, text_hash, self.cursor_char).0;
        let cursor_char_snapshot = self.cursor_char;
        let popup_open = self.popup_open;
        let cached_job_slot = &mut self.cached_layout_job;

        let scroll_output = scroll_area.show(ui, |ui| {
            let min_viewport_h = ui.available_height().max(120.0);
            let mut te_output_opt = None;
            let mut gutter_x_range: Option<(f32, f32)> = None;

            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = 0.0;

                if show_line_numbers {
                    let gutter_rect = ui.allocate_space(vec2(gutter_width, 1.0)).1;
                    gutter_x_range = Some((gutter_rect.left(), gutter_rect.right()));
                }

                let editor_width = ui.available_width().max(40.0);
                let mut layouter = |ui: &egui::Ui, buf: &dyn egui::TextBuffer, wrap_width: f32| {
                    let s = buf.as_str();
                    let wrap_width_px = wrap_width.max(0.0).round() as u32;
                    let buf_hash = hash_str(s);
                    if let Some(cached) = cached_job_slot.as_ref() {
                        if cached.matches(
                            s,
                            buf_hash,
                            wrap_width_px,
                            zoom_percent,
                            &palette.id,
                            file_type,
                            csv_delimiter,
                            csv_has_header,
                        ) {
                            let job = (*cached.job).clone();
                            return ui.fonts_mut(|f| f.layout_job(job));
                        }
                    }

                    let job = highlighter::build_layout_job(
                        s,
                        file_type,
                        csv_delimiter,
                        csv_has_header,
                        wrap_width,
                        palette,
                        zoom,
                    );
                    *cached_job_slot = Some(CachedEditorLayoutJob {
                        text_len: s.len(),
                        text_hash: buf_hash,
                        wrap_width_px,
                        zoom_percent,
                        theme_id: palette.id.clone(),
                        file_type,
                        csv_delimiter,
                        csv_has_header,
                        job: Arc::new(job.clone()),
                    });
                    ui.fonts_mut(|f| f.layout_job(job))
                };

                let te_output = egui::TextEdit::multiline(text)
                    .id(editor_id)
                    .desired_width(f32::INFINITY)
                    .min_size(vec2(editor_width, min_viewport_h))
                    .frame(egui::Frame::NONE)
                    .margin(egui::Margin::symmetric(8, 6))
                    .lock_focus(true)
                    .event_filter(EventFilter {
                        horizontal_arrows: true,
                        vertical_arrows: true,
                        tab: true,
                        escape: popup_open && file_type == FileType::Markdown,
                    })
                    .layouter(&mut layouter)
                    .show(ui);

                te_output_opt = Some(te_output);
            });

            let te_output = te_output_opt.expect("TextEdit always runs inside horizontal_top");

            if let Some((gutter_left, gutter_right)) = gutter_x_range {
                let editor_rect = te_output.response.rect;
                let gutter_rect = Rect::from_min_max(
                    pos2(gutter_left, editor_rect.top()),
                    pos2(gutter_right, editor_rect.bottom().max(editor_rect.top() + min_viewport_h)),
                );
                draw_line_number_gutter(
                    ui,
                    gutter_rect,
                    &te_output,
                    active_line_for_gutter,
                    cursor_char_snapshot,
                    palette,
                    base_font_size,
                );
            }

            te_output
        });

        ui.ctx().options_mut(|opts| {
            opts.input_options.surrender_focus_on = prev_surrender;
        });

        let te_output = scroll_output.inner;
        let te_changed = te_output.response.changed();
        if te_changed {
            changed = true;
            text_hash = hash_str(text);
            (line_count, max_chars) = self.resolve_text_meta(text, text_hash);
            let _ = line_count;
        }

        // Update scroll metrics.
        self.last_scroll_y = scroll_output.state.clamped_offset().y;
        self.last_content_height = scroll_output.content_size.y;
        self.last_viewport_height = scroll_output.inner_rect.height();

        // Update cursor & selection from TextEditOutput.
        let prev_cursor = self.cursor_char;
        if let Some(range) = te_output.cursor_range {
            let primary = range.primary.index.0.min(max_chars);
            let secondary = range.secondary.index.0.min(max_chars);
            self.cursor_char = primary;
            self.selection_range = if primary != secondary {
                Some((primary.min(secondary), primary.max(secondary)))
            } else {
                None
            };
        } else if self.cursor_char > max_chars {
            self.cursor_char = max_chars;
        }

        if self.pending_scroll_to_cursor {
            self.pending_scroll_to_cursor = false;
            let caret_local = te_output
                .galley
                .pos_from_cursor(CCursor::new(self.cursor_char));
            let caret_screen = caret_local.translate(te_output.galley_pos.to_vec2());
            ui.scroll_to_rect(caret_screen.expand(8.0), Some(Align::Center));
        }

        // Reset dismissal if cursor moved away from dismissed position.
        if let Some(dismissed_at) = self.popup_dismissed_at_cursor {
            if self.cursor_char != dismissed_at || te_changed {
                self.popup_dismissed_at_cursor = None;
            }
        }

        let text_len_changed = text.len() != self.last_text_len;
        self.last_text_len = text.len();

        let has_focus = te_output.response.has_focus();
        let should_query = is_markdown
            && (keys.explicit_trigger
                || (has_focus
                    && (te_changed
                        || text_len_changed
                        || (self.popup_open && self.cursor_char != prev_cursor))));

        if !is_markdown {
            self.popup_open = false;
            self.cached_completions = None;
        } else if should_query {
            let is_dismissed_here =
                !keys.explicit_trigger && self.popup_dismissed_at_cursor == Some(self.cursor_char);
            if is_dismissed_here {
                self.popup_open = false;
            } else {
                let req = CompletionRequest {
                    text: text.as_str(),
                    cursor_char: self.cursor_char,
                    base_dir,
                    headings,
                    explicit: keys.explicit_trigger,
                };
                if let Some(result) = compute_completions(&req) {
                    if result.items.is_empty() {
                        self.popup_open = false;
                        self.cached_completions = None;
                    } else {
                        let trigger_changed = self
                            .cached_completions
                            .as_ref()
                            .is_none_or(|prev| prev.trigger != result.trigger);
                        if trigger_changed || self.selected_idx >= result.items.len() {
                            self.selected_idx = 0;
                        }
                        self.cached_completions = Some(result);
                        self.popup_open = true;
                    }
                } else {
                    self.popup_open = false;
                    self.cached_completions = None;
                }
            }
        } else if !has_focus && !pointer_on_popup {
            self.popup_open = false;
        }

        // Render completion popup anchored at the caret screen rect.
        if self.popup_open {
            if let Some(result) = self.cached_completions.clone() {
                let caret_local = te_output
                    .galley
                    .pos_from_cursor(CCursor::new(self.cursor_char));
                let caret_screen = caret_local.translate(te_output.galley_pos.to_vec2());

                if let Some(clicked_idx) = popup::show_completion_popup(
                    ui.ctx(),
                    popup_id,
                    caret_screen,
                    &result,
                    &mut self.selected_idx,
                    self.scroll_popup_to_selected,
                    palette,
                ) {
                    if let Some(item) = result.items.get(clicked_idx) {
                        self.accept_completion_item(text, item);
                        text_hash = hash_str(text);
                        let (_, new_max_chars) = self.resolve_text_meta(text, text_hash);
                        max_chars = new_max_chars;
                        let new_cc = CCursor::new(self.cursor_char.min(max_chars));
                        let mut te_state =
                            egui::TextEdit::load_state(ui.ctx(), editor_id).unwrap_or_default();
                        te_state
                            .cursor
                            .set_char_range(Some(CCursorRange::one(new_cc)));
                        te_state.store(ui.ctx(), editor_id);
                        ui.memory_mut(|mem| mem.request_focus(editor_id));
                        ui.ctx().request_repaint();
                        changed = true;
                    }
                }
            }
        }

        let line_col = self.resolve_line_col(text, text_hash, self.cursor_char);
        EditorOutput {
            changed,
            cursor_char: self.cursor_char,
            line_col,
            scroll_offset_y: self.last_scroll_y,
            content_height: self.last_content_height,
            viewport_height: self.last_viewport_height,
        }
    }

    fn accept_completion_item(&mut self, text: &mut String, item: &CompletionItem) {
        let (new_text, new_cursor) = apply_completion(text, item);
        *text = new_text;
        let max_chars = text.chars().count();
        self.cursor_char = new_cursor.min(max_chars);
        self.selection_range = None;
        self.pending_cursor = Some((self.cursor_char, self.cursor_char));
        self.pending_focus = true;
        self.popup_open = false;
        self.cached_completions = None;
        self.popup_dismissed_at_cursor = None;
        self.selected_idx = 0;
        self.last_text_len = text.len();
    }

    fn active_char_range(&self, text: &str) -> (usize, usize) {
        let char_len = text.chars().count();
        if let Some((a, b)) = self.selection_range {
            let start = a.min(b).min(char_len);
            let end = a.max(b).min(char_len);
            (start, end)
        } else {
            let c = self.cursor_char.min(char_len);
            (c, c)
        }
    }

    pub fn apply_format_action(&mut self, text: &mut String, action: FormatAction) -> bool {
        let (start_char, end_char) = self.active_char_range(text);
        let start_byte = char_to_byte(text, start_char);
        let end_byte = char_to_byte(text, end_char);
        let has_selection = start_char < end_char;

        match action {
            FormatAction::Bold
            | FormatAction::Italic
            | FormatAction::Strikethrough
            | FormatAction::InlineCode => {
                let (prefix, suffix, placeholder) = match action {
                    FormatAction::Bold => ("**", "**", "bold text"),
                    FormatAction::Italic => ("*", "*", "italic text"),
                    FormatAction::Strikethrough => ("~~", "~~", "strikethrough"),
                    FormatAction::InlineCode => ("`", "`", "code"),
                    _ => unreachable!(),
                };
                let prefix_chars = prefix.chars().count();
                if has_selection {
                    let selected = text[start_byte..end_byte].to_owned();
                    let selected_chars = selected.chars().count();
                    let replacement = format!("{prefix}{selected}{suffix}");
                    text.replace_range(start_byte..end_byte, &replacement);
                    let inner_start = start_char + prefix_chars;
                    let inner_end = inner_start + selected_chars;
                    self.cursor_char = inner_end;
                    self.selection_range = Some((inner_start, inner_end));
                    self.pending_cursor = Some((inner_start, inner_end));
                } else {
                    let replacement = format!("{prefix}{placeholder}{suffix}");
                    text.insert_str(start_byte, &replacement);
                    let inner_start = start_char + prefix_chars;
                    let inner_end = inner_start + placeholder.chars().count();
                    self.cursor_char = inner_end;
                    self.selection_range = Some((inner_start, inner_end));
                    self.pending_cursor = Some((inner_start, inner_end));
                }
                self.pending_focus = true;
                true
            }
            FormatAction::Heading(level) => {
                let level = level.clamp(1, 6) as usize;
                let line_start_byte = text[..start_byte].rfind('\n').map_or(0, |idx| idx + 1);
                let line_start_char = byte_to_char(text, line_start_byte);
                let rest = &text[line_start_byte..];
                let existing_hashes = rest.bytes().take_while(|&b| b == b'#').count();
                let new_prefix = format!("{} ", "#".repeat(level));
                let new_prefix_chars = level + 1;

                if existing_hashes > 0
                    && existing_hashes <= 6
                    && rest.as_bytes().get(existing_hashes) == Some(&b' ')
                {
                    let old_prefix_len = existing_hashes + 1;
                    text.replace_range(
                        line_start_byte..line_start_byte + old_prefix_len,
                        &new_prefix,
                    );
                    let delta = new_prefix_chars as isize - old_prefix_len as isize;
                    let new_cursor = ((self.cursor_char as isize) + delta)
                        .max((line_start_char + new_prefix_chars) as isize)
                        as usize;
                    self.cursor_char = new_cursor;
                    self.selection_range = None;
                    self.pending_cursor = Some((new_cursor, new_cursor));
                } else {
                    text.insert_str(line_start_byte, &new_prefix);
                    let new_cursor = if self.cursor_char >= line_start_char {
                        self.cursor_char + new_prefix_chars
                    } else {
                        line_start_char + new_prefix_chars
                    };
                    self.cursor_char = new_cursor;
                    self.selection_range = None;
                    self.pending_cursor = Some((new_cursor, new_cursor));
                }
                self.pending_focus = true;
                true
            }
            FormatAction::Link | FormatAction::Image => {
                let bang = if matches!(action, FormatAction::Image) {
                    "!"
                } else {
                    ""
                };
                let placeholder = if matches!(action, FormatAction::Image) {
                    "alt text"
                } else {
                    "link text"
                };
                let bang_chars = bang.chars().count();
                if has_selection {
                    let selected = text[start_byte..end_byte].to_owned();
                    let selected_chars = selected.chars().count();
                    let replacement = format!("{bang}[{selected}](url)");
                    text.replace_range(start_byte..end_byte, &replacement);
                    let url_start = start_char + bang_chars + 1 + selected_chars + 2;
                    let url_end = url_start + 3;
                    self.cursor_char = url_end;
                    self.selection_range = Some((url_start, url_end));
                    self.pending_cursor = Some((url_start, url_end));
                } else {
                    let replacement = format!("{bang}[{placeholder}](url)");
                    text.insert_str(start_byte, &replacement);
                    let inner_start = start_char + bang_chars + 1;
                    let inner_end = inner_start + placeholder.chars().count();
                    self.cursor_char = inner_end;
                    self.selection_range = Some((inner_start, inner_end));
                    self.pending_cursor = Some((inner_start, inner_end));
                }
                self.pending_focus = true;
                true
            }
            FormatAction::BulletList
            | FormatAction::NumberedList
            | FormatAction::TaskList
            | FormatAction::Blockquote => {
                self.apply_line_prefix(text, start_byte, end_byte, action);
                self.pending_focus = true;
                true
            }
            FormatAction::CodeBlock => {
                let needs_leading_nl =
                    start_byte > 0 && !text[..start_byte].ends_with('\n');
                let leading = if needs_leading_nl { "\n" } else { "" };
                let leading_chars = leading.chars().count();

                if has_selection {
                    let selected = text[start_byte..end_byte].to_owned();
                    let needs_trailing_nl = !selected.ends_with('\n');
                    let trailing = if needs_trailing_nl { "\n" } else { "" };
                    let replacement = format!("{leading}```\n{selected}{trailing}```\n");
                    text.replace_range(start_byte..end_byte, &replacement);
                    let inner_start = start_char + leading_chars + 4;
                    let inner_end = inner_start + selected.chars().count();
                    self.cursor_char = inner_end;
                    self.selection_range = Some((inner_start, inner_end));
                    self.pending_cursor = Some((inner_start, inner_end));
                } else {
                    let replacement = format!("{leading}```\n\n```\n");
                    text.insert_str(start_byte, &replacement);
                    let inside = start_char + leading_chars + 4;
                    self.cursor_char = inside;
                    self.selection_range = None;
                    self.pending_cursor = Some((inside, inside));
                }
                self.pending_focus = true;
                true
            }
            FormatAction::Table => {
                let needs_leading_nl =
                    start_byte > 0 && !text[..start_byte].ends_with('\n');
                let leading = if needs_leading_nl { "\n" } else { "" };
                let leading_chars = leading.chars().count();
                let snippet = format!(
                    "{leading}| Column 1 | Column 2 |\n| --- | --- |\n| Cell 1 | Cell 2 |\n"
                );
                text.replace_range(start_byte..end_byte, &snippet);
                let col1_start = start_char + leading_chars + 2;
                let col1_end = col1_start + "Column 1".chars().count();
                self.cursor_char = col1_end;
                self.selection_range = Some((col1_start, col1_end));
                self.pending_cursor = Some((col1_start, col1_end));
                self.pending_focus = true;
                true
            }
            FormatAction::HorizontalRule => {
                let needs_leading_nl =
                    start_byte > 0 && !text[..start_byte].ends_with('\n');
                let leading = if needs_leading_nl { "\n" } else { "" };
                let snippet = format!("{leading}---\n");
                let snippet_chars = snippet.chars().count();
                text.replace_range(start_byte..end_byte, &snippet);
                let new_cursor = start_char + snippet_chars;
                self.cursor_char = new_cursor;
                self.selection_range = None;
                self.pending_cursor = Some((new_cursor, new_cursor));
                self.pending_focus = true;
                true
            }
        }
    }

    fn apply_line_prefix(
        &mut self,
        text: &mut String,
        start_byte: usize,
        end_byte: usize,
        action: FormatAction,
    ) {
        let block_start = text[..start_byte].rfind('\n').map_or(0, |idx| idx + 1);
        let effective_end = if end_byte > start_byte && text[..end_byte].ends_with('\n') {
            end_byte - 1
        } else {
            end_byte
        };
        let block_end = text[effective_end..]
            .find('\n')
            .map_or(text.len(), |rel| effective_end + rel);

        let slice = &text[block_start..block_end];
        let lines: Vec<&str> = slice.split('\n').collect();
        let mut rebuilt = String::with_capacity(slice.len() + lines.len() * 6);
        let mut added_total_chars = 0usize;

        for (i, line) in lines.iter().enumerate() {
            if i > 0 {
                rebuilt.push('\n');
            }
            let prefix = match action {
                FormatAction::BulletList => "- ".to_owned(),
                FormatAction::NumberedList => format!("{}. ", i + 1),
                FormatAction::TaskList => "- [ ] ".to_owned(),
                FormatAction::Blockquote => "> ".to_owned(),
                _ => String::new(),
            };
            added_total_chars += prefix.chars().count();
            rebuilt.push_str(&prefix);
            rebuilt.push_str(line);
        }

        let block_start_char = byte_to_char(text, block_start);
        text.replace_range(block_start..block_end, &rebuilt);

        if start_byte == end_byte {
            let new_cursor = byte_to_char(text, start_byte).max(block_start_char) + added_total_chars;
            let clamped = new_cursor.min(text.chars().count());
            self.cursor_char = clamped;
            self.selection_range = None;
            self.pending_cursor = Some((clamped, clamped));
        } else {
            let new_end = block_start_char + rebuilt.chars().count();
            self.cursor_char = new_end;
            self.selection_range = Some((block_start_char, new_end));
            self.pending_cursor = Some((block_start_char, new_end));
        }
    }

    pub fn insert_text_at_cursor(&mut self, text: &mut String, snippet: &str) -> bool {
        let (start_char, end_char) = self.active_char_range(text);
        if snippet.is_empty() && start_char == end_char {
            return false;
        }
        let start_byte = char_to_byte(text, start_char);
        let end_byte = char_to_byte(text, end_char);
        text.replace_range(start_byte..end_byte, snippet);
        let new_cursor = start_char + snippet.chars().count();
        self.cursor_char = new_cursor;
        self.selection_range = None;
        self.pending_cursor = Some((new_cursor, new_cursor));
        self.pending_focus = true;
        true
    }

    pub fn jump_to_byte(&mut self, text: &str, byte_offset: usize) {
        let char_idx = byte_to_char(text, byte_offset);
        self.cursor_char = char_idx;
        self.selection_range = None;
        self.pending_cursor = Some((char_idx, char_idx));
        self.pending_focus = true;
        self.pending_scroll_to_cursor = true;
    }

    pub fn cursor_char(&self) -> usize {
        self.cursor_char
    }

    pub fn set_scroll_y(&mut self, y: f32) {
        self.pending_scroll_y = Some(y.max(0.0));
    }
}

fn draw_line_number_gutter(
    ui: &egui::Ui,
    gutter_rect: Rect,
    te_output: &egui::text_edit::TextEditOutput,
    active_line: usize,
    _cursor_char: usize,
    palette: &ThemePalette,
    base_font_size: f32,
) {
    let painter = ui.painter();
    painter.rect_filled(gutter_rect, CornerRadius::ZERO, palette.editor.gutter_bg.to_color32());

    let border_x = gutter_rect.right();
    painter.line_segment(
        [pos2(border_x, gutter_rect.top()), pos2(border_x, gutter_rect.bottom())],
        egui::Stroke::new(1.0, palette.ui.border.to_color32()),
    );

    let clip = ui.clip_rect();
    let gutter_font = FontId::monospace((base_font_size * 0.85).round().max(9.0));
    let normal_color = palette.editor.gutter_text.to_color32();
    let active_color = palette.editor.text.to_color32();

    let rows = &te_output.galley.rows;
    if rows.is_empty() {
        let y = te_output.galley_pos.y;
        painter.text(
            pos2(gutter_rect.right() - 8.0, y),
            egui::Align2::RIGHT_TOP,
            "1",
            gutter_font,
            active_color,
        );
        return;
    }

    let mut line_num = 1usize;
    let mut is_line_start = true;

    for row in rows {
        if is_line_start {
            let row_top = te_output.galley_pos.y + row.pos.y;
            if row_top > clip.bottom() {
                break;
            }
            let row_bottom = row_top + row.size.y;
            if row_bottom >= clip.top() {
                if line_num == active_line {
                    let active_rect = Rect::from_min_max(
                        pos2(gutter_rect.left(), row_top),
                        pos2(gutter_rect.right(), row_bottom),
                    );
                    painter.rect_filled(
                        active_rect,
                        CornerRadius::ZERO,
                        palette.editor.active_line_bg.to_color32(),
                    );
                }
                let color = if line_num == active_line {
                    active_color
                } else {
                    normal_color
                };
                painter.text(
                    pos2(gutter_rect.right() - 8.0, row_top + (row.size.y - gutter_font.size) * 0.5),
                    egui::Align2::RIGHT_TOP,
                    line_num.to_string(),
                    gutter_font.clone(),
                    color,
                );
            }
        }

        if row.ends_with_newline {
            line_num += 1;
            is_line_start = true;
        } else {
            is_line_start = false;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn format_bold_italic_and_link_without_selection() {
        let mut ed = EditorState::new();
        let mut text = String::from("Hello 🚀");
        ed.jump_to_byte(&text, text.len());

        assert!(ed.apply_format_action(&mut text, FormatAction::Bold));
        assert_eq!(text, "Hello 🚀**bold text**");
        assert_eq!(ed.selection_range, Some((9, 18)));
        assert_eq!(ed.cursor_char(), 18);

        let mut text2 = String::from("Hi ");
        ed.jump_to_byte(&text2, text2.len());
        assert!(ed.apply_format_action(&mut text2, FormatAction::Italic));
        assert_eq!(text2, "Hi *italic text*");
        assert_eq!(ed.selection_range, Some((4, 15)));

        let mut text3 = String::new();
        ed.jump_to_byte(&text3, 0);
        assert!(ed.apply_format_action(&mut text3, FormatAction::Link));
        assert_eq!(text3, "[link text](url)");
        assert_eq!(ed.selection_range, Some((1, 10)));
    }

    #[test]
    fn format_with_utf8_selection_wraps_properly() {
        let mut ed = EditorState::new();
        let mut text = String::from("你好 🚀 世界");
        // Select "🚀 世界" (chars 3..7)
        ed.selection_range = Some((3, 7));
        ed.cursor_char = 7;

        assert!(ed.apply_format_action(&mut text, FormatAction::Bold));
        assert_eq!(text, "你好 **🚀 世界**");
        // Inner range is chars 5..9 ("🚀 世界")
        assert_eq!(ed.selection_range, Some((5, 9)));
        assert_eq!(ed.cursor_char(), 9);

        // Link wraps selection and selects "url"
        let mut text2 = String::from("点击 这里");
        ed.selection_range = Some((3, 5));
        ed.cursor_char = 5;
        assert!(ed.apply_format_action(&mut text2, FormatAction::Link));
        assert_eq!(text2, "点击 [这里](url)");
        assert_eq!(ed.selection_range, Some((8, 11)));
    }

    #[test]
    fn format_heading_task_list_table_and_code_block() {
        let mut ed = EditorState::new();
        let mut text = String::from("Title 🚀");
        ed.jump_to_byte(&text, 3);
        assert!(ed.apply_format_action(&mut text, FormatAction::Heading(2)));
        assert_eq!(text, "## Title 🚀");
        assert_eq!(ed.cursor_char(), 6);

        // Switching heading level replaces existing `#` prefix cleanly
        assert!(ed.apply_format_action(&mut text, FormatAction::Heading(1)));
        assert_eq!(text, "# Title 🚀");
        assert_eq!(ed.cursor_char(), 5);

        let mut list_text = String::from("first\nsecond");
        ed.selection_range = Some((0, list_text.chars().count()));
        assert!(ed.apply_format_action(&mut list_text, FormatAction::TaskList));
        assert_eq!(list_text, "- [ ] first\n- [ ] second");

        let mut table_text = String::from("intro");
        ed.jump_to_byte(&table_text, table_text.len());
        assert!(ed.apply_format_action(&mut table_text, FormatAction::Table));
        assert!(table_text.starts_with("intro\n| Column 1 | Column 2 |"));

        let mut code_text = String::from("let x = 1;");
        ed.selection_range = Some((0, code_text.chars().count()));
        assert!(ed.apply_format_action(&mut code_text, FormatAction::CodeBlock));
        assert_eq!(code_text, "```\nlet x = 1;\n```\n");
    }

    #[test]
    fn insert_text_at_cursor_handles_utf8_and_selection_replacement() {
        let mut ed = EditorState::new();
        let mut text = String::from("A 🚀 B");
        // Cursor right after 🚀 (char index 3)
        ed.jump_to_byte(&text, "A 🚀".len());
        assert_eq!(ed.cursor_char(), 3);

        assert!(ed.insert_text_at_cursor(&mut text, "中文"));
        assert_eq!(text, "A 🚀中文 B");
        assert_eq!(ed.cursor_char(), 5);

        // Replace "中文" (chars 3..5) with "✨"
        ed.selection_range = Some((3, 5));
        assert!(ed.insert_text_at_cursor(&mut text, "✨"));
        assert_eq!(text, "A 🚀✨ B");
        assert_eq!(ed.cursor_char(), 4);
    }

    #[test]
    fn jump_to_byte_and_set_scroll_y_update_state() {
        let mut ed = EditorState::new();
        let text = "abc🚀def";
        // Mid-emoji byte offset clamps cleanly to char boundary
        ed.jump_to_byte(text, 5);
        assert_eq!(ed.cursor_char(), 3);

        ed.set_scroll_y(-10.0);
        assert_eq!(ed.pending_scroll_y, Some(0.0));
        ed.set_scroll_y(123.5);
        assert_eq!(ed.pending_scroll_y, Some(123.5));
    }

    #[test]
    fn text_meta_and_cursor_caches_reuse_and_invalidate() {
        let mut ed = EditorState::new();
        let mut text = String::from("line1\nline2 🚀");
        let h1 = hash_str(&text);

        assert_eq!(ed.resolve_text_meta(&text, h1), (2, 13));
        assert_eq!(ed.resolve_line_col(&text, h1, 8), (2, 3));
        // Repeated query hits cached values cleanly
        assert_eq!(ed.resolve_text_meta(&text, h1), (2, 13));
        assert_eq!(ed.resolve_line_col(&text, h1, 8), (2, 3));

        // Cursor change updates line/col without invalidating text meta
        assert_eq!(ed.resolve_line_col(&text, h1, 13), (2, 8));

        // Text change invalidates both caches cleanly
        text.push_str("\nline3");
        let h2 = hash_str(&text);
        assert_eq!(ed.resolve_text_meta(&text, h2), (3, 19));
        assert_eq!(ed.resolve_line_col(&text, h2, 16), (3, 3));
    }

    #[test]
    fn galley_cache_invalidates_on_file_type_csv_delimiter_and_header_changes() {
        let palette = highlighter::test_helpers::dummy_palette();
        let text = "a,b\n1,2";
        let job = highlighter::build_layout_job(
            text,
            FileType::Csv,
            CsvDelimiter::Auto,
            true,
            500.0,
            &palette,
            ZoomState::default(),
        );

        let cached = CachedEditorLayoutJob {
            text_len: text.len(),
            text_hash: hash_str(text),
            wrap_width_px: 500,
            zoom_percent: 100,
            theme_id: palette.id.clone(),
            file_type: FileType::Csv,
            csv_delimiter: CsvDelimiter::Auto,
            csv_has_header: true,
            job: Arc::new(job),
        };

        assert!(cached.matches(
            text,
            hash_str(text),
            500,
            100,
            &palette.id,
            FileType::Csv,
            CsvDelimiter::Auto,
            true,
        ));

        // Changing file_type, csv_delimiter, or csv_has_header invalidates cache
        assert!(!cached.matches(
            text,
            hash_str(text),
            500,
            100,
            &palette.id,
            FileType::PlainText,
            CsvDelimiter::Auto,
            true,
        ));
        assert!(!cached.matches(
            text,
            hash_str(text),
            500,
            100,
            &palette.id,
            FileType::Csv,
            CsvDelimiter::Semicolon,
            true,
        ));
        assert!(!cached.matches(
            text,
            hash_str(text),
            500,
            100,
            &palette.id,
            FileType::Csv,
            CsvDelimiter::Auto,
            false,
        ));
        assert!(!cached.matches(
            text,
            hash_str(text),
            500,
            100,
            "other-theme",
            FileType::Csv,
            CsvDelimiter::Auto,
            true,
        ));
    }

    #[test]
    fn show_for_file_type_gates_intellisense_and_updates_galley_cache() {
        let palette = highlighter::test_helpers::dummy_palette();
        let mut ed = EditorState::new();
        ed.popup_open = true;
        ed.cached_completions = Some(CompletionResult {
            items: Vec::new(),
            trigger: "#".to_owned(),
        });
        let mut text = String::from("{\"k\": \"v\"}");
        let ctx = egui::Context::default();

        let mut out1 = ctx.run_ui(egui::RawInput::default(), |ui| {
            ed.show_for_file_type(
                ui,
                &mut text,
                FileType::Json,
                CsvDelimiter::Auto,
                true,
                None,
                &[],
                &palette,
                ZoomState::default(),
                true,
            );
        });
        out1.textures_delta.clear();

        assert!(!ed.popup_open);
        assert!(ed.cached_completions.is_none());
        let first_job = Arc::clone(&ed.cached_layout_job.as_ref().unwrap().job);
        assert_eq!(ed.cached_layout_job.as_ref().unwrap().file_type, FileType::Json);

        // Same inputs reuse the exact cached LayoutJob Arc
        let mut out2 = ctx.run_ui(egui::RawInput::default(), |ui| {
            ed.show_for_file_type(
                ui,
                &mut text,
                FileType::Json,
                CsvDelimiter::Auto,
                true,
                None,
                &[],
                &palette,
                ZoomState::default(),
                true,
            );
        });
        out2.textures_delta.clear();
        let second_job = Arc::clone(&ed.cached_layout_job.as_ref().unwrap().job);
        assert!(Arc::ptr_eq(&first_job, &second_job));

        // Changing file_type invalidates and replaces the cached LayoutJob
        let mut out3 = ctx.run_ui(egui::RawInput::default(), |ui| {
            ed.show_for_file_type(
                ui,
                &mut text,
                FileType::PlainText,
                CsvDelimiter::Auto,
                true,
                None,
                &[],
                &palette,
                ZoomState::default(),
                true,
            );
        });
        out3.textures_delta.clear();
        let third_job = Arc::clone(&ed.cached_layout_job.as_ref().unwrap().job);
        assert!(!Arc::ptr_eq(&second_job, &third_job));
        assert_eq!(ed.cached_layout_job.as_ref().unwrap().file_type, FileType::PlainText);
    }

    #[test]
    fn theme_mode_switch_rebuilds_galley_against_new_font_atlas() {
        let registry = crate::theme::ThemeRegistry::new_with_builtins();
        let dark = registry.get("one-dark").clone();
        let light = registry.get("github-light").clone();

        let mut ed = EditorState::new();
        let mut text = String::from("{\n  \"hello\": \"world\",\n  \"count\": 42\n}");
        let ctx = egui::Context::default();

        // Frame 1: Dark mode initializes Dark GlyphAtlas.
        crate::theme::apply_egui_visuals(&ctx, &dark);
        let mut out1 = ctx.run_ui(egui::RawInput::default(), |ui| {
            ed.show_for_file_type(
                ui,
                &mut text,
                FileType::Json,
                CsvDelimiter::Auto,
                true,
                None,
                &[],
                &dark,
                ZoomState::default(),
                true,
            );
        });
        out1.textures_delta.clear();

        // Frame 2: Mid-frame switch to Light mode (just like clicking toolbar ToggleThemeMode),
        // laying out with the Light palette while this frame still uses Dark's atlas.
        let mut galley_frame2 = None;
        let mut out2 = ctx.run_ui(egui::RawInput::default(), |ui| {
            crate::theme::apply_egui_visuals(ui.ctx(), &light);
            ed.show_for_file_type(
                ui,
                &mut text,
                FileType::Json,
                CsvDelimiter::Auto,
                true,
                None,
                &[],
                &light,
                ZoomState::default(),
                true,
            );
            let job = (*ed.cached_layout_job.as_ref().unwrap().job).clone();
            galley_frame2 = Some(ui.fonts_mut(|f| f.layout_job(job)));
        });
        out2.textures_delta.clear();
        let job_frame2 = Arc::clone(&ed.cached_layout_job.as_ref().unwrap().job);
        let galley_frame2 = galley_frame2.expect("frame 2 galley");

        // Frame 3: Next frame begins with rebuilt Light GlyphAtlas (`Fonts::begin_pass` cleared epaint cache).
        // `cached_layout_job` should reuse the exact Light LayoutJob without re-tokenizing,
        // while `epaint` lays out a fresh `Arc<Galley>` against the new Light atlas.
        let mut galley_frame3 = None;
        let mut out3 = ctx.run_ui(egui::RawInput::default(), |ui| {
            ed.show_for_file_type(
                ui,
                &mut text,
                FileType::Json,
                CsvDelimiter::Auto,
                true,
                None,
                &[],
                &light,
                ZoomState::default(),
                true,
            );
            let job = (*ed.cached_layout_job.as_ref().unwrap().job).clone();
            galley_frame3 = Some(ui.fonts_mut(|f| f.layout_job(job)));
        });
        out3.textures_delta.clear();
        let job_frame3 = Arc::clone(&ed.cached_layout_job.as_ref().unwrap().job);
        let galley_frame3 = galley_frame3.expect("frame 3 galley");

        assert!(Arc::ptr_eq(&job_frame2, &job_frame3));
        assert!(!Arc::ptr_eq(&galley_frame2, &galley_frame3));

        // Frame 4: Stable Light pass hits epaint's GalleyCache in O(1) as well.
        let mut galley_frame4 = None;
        let mut out4 = ctx.run_ui(egui::RawInput::default(), |ui| {
            ed.show_for_file_type(
                ui,
                &mut text,
                FileType::Json,
                CsvDelimiter::Auto,
                true,
                None,
                &[],
                &light,
                ZoomState::default(),
                true,
            );
            let job = (*ed.cached_layout_job.as_ref().unwrap().job).clone();
            galley_frame4 = Some(ui.fonts_mut(|f| f.layout_job(job)));
        });
        out4.textures_delta.clear();
        let galley_frame4 = galley_frame4.expect("frame 4 galley");
        assert!(Arc::ptr_eq(&galley_frame3, &galley_frame4));
    }
}
