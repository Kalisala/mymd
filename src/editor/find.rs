//! Find / Replace: match scanning, the find bar, hit-row painting, and in-place replace buttons.

use egui::text::{CCursor, CCursorRange};
use egui::{
    Area, Button, Color32, CornerRadius, CursorIcon, EventFilter, FontId, Frame, Id, Key, LayerId,
    Margin, Modifiers, Order, Pos2, Rect, Sense, Stroke, StrokeKind, TextEdit, TextFormat, pos2,
    vec2,
};

use super::find_icons::{
    FindIcon, icon_button, labeled_button_with_dir, paint_icon_with_flip, should_mirror_in_rtl,
};
use super::multi_select::row_x_for_col;
use super::undo::{EditKind, TextPatch};
use super::{EditorState, hash_str};
use crate::bidi;
use crate::i18n::I18n;
use crate::model::ThemePalette;
use crate::ui_icons::{self, UiIcon};

/// Leaves room on the start edge for [`field_icon`].
const FIELD_MARGIN: Margin = Margin {
    left: 28,
    right: 6,
    top: 4,
    bottom: 4,
};

fn field_margin(rtl: bool) -> Margin {
    if rtl {
        Margin {
            left: 6,
            right: 28,
            top: 4,
            bottom: 4,
        }
    } else {
        FIELD_MARGIN
    }
}

const MAX_PREFILL_CHARS: usize = 200;

/// Byte and char range of one hit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FindMatch {
    pub b0: usize,
    pub b1: usize,
    pub c0: usize,
    pub c1: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FindField {
    Query,
    Replacement,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FindCommand {
    Next,
    Prev,
    Replace,
    ReplaceAll,
    Close,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ScanKey {
    text_hash: u64,
    text_len: usize,
    query: String,
    match_case: bool,
    whole_word: bool,
}

#[derive(Debug, Default)]
pub struct FindState {
    pub(super) open: bool,
    replace_expanded: bool,
    query: String,
    replacement: String,
    match_case: bool,
    whole_word: bool,
    matches: Vec<FindMatch>,
    current: Option<usize>,
    scan_key: Option<ScanKey>,
    /// `current` must be re-derived from the caret after a rescan.
    resync: bool,
    last_sel: (usize, usize),
    pending_focus: Option<FindField>,
    pub(super) pending_scroll: bool,
    bar_height: f32,
    hovered: Option<usize>,
    /// `(count, text hash)` of the last Replace All, shown until the text changes.
    replaced: Option<(usize, u64)>,
}

impl FindState {
    /// Rescan only when the text, query, or options changed.
    pub(super) fn refresh(&mut self, text: &str, text_hash: u64) {
        if !self.open {
            return;
        }
        let fresh = self.scan_key.as_ref().is_some_and(|k| {
            k.text_hash == text_hash
                && k.text_len == text.len()
                && k.query == self.query
                && k.match_case == self.match_case
                && k.whole_word == self.whole_word
        });
        if fresh {
            return;
        }
        self.matches = scan_matches(text, &self.query, self.match_case, self.whole_word);
        self.hovered = None;
        self.resync = true;
        self.scan_key = Some(ScanKey {
            text_hash,
            text_len: text.len(),
            query: self.query.clone(),
            match_case: self.match_case,
            whole_word: self.whole_word,
        });
    }

    fn first_at_or_after(&self, char_idx: usize) -> Option<usize> {
        if self.matches.is_empty() {
            return None;
        }
        Some(self.matches.partition_point(|m| m.c0 < char_idx) % self.matches.len())
    }

    /// Match fully containing the caret / selection `(a, b)`.
    fn match_containing(&self, (a, b): (usize, usize)) -> Option<usize> {
        let idx = self.matches.partition_point(|m| m.c1 < b);
        self.matches.get(idx).filter(|m| m.c0 <= a).map(|_| idx)
    }

    fn sync_current(&mut self, sel: (usize, usize)) {
        if self.resync {
            self.resync = false;
            self.current = self
                .match_containing(sel)
                .or_else(|| self.first_at_or_after(sel.0));
        } else if sel != self.last_sel
            && let Some(idx) = self.match_containing(sel)
        {
            self.current = Some(idx);
        }
        self.last_sel = sel;
    }

    pub(super) fn current_match(&self) -> Option<FindMatch> {
        self.current.and_then(|i| self.matches.get(i)).copied()
    }
}

fn is_word_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// Byte length of a case-insensitive match of `needle` (already lowercased) at the start of `hay`.
fn folded_match_len(hay: &str, needle: &[char]) -> Option<usize> {
    let mut n = 0;
    for (i, ch) in hay.char_indices() {
        for low in ch.to_lowercase() {
            if needle.get(n) != Some(&low) {
                return None;
            }
            n += 1;
        }
        if n == needle.len() {
            return Some(i + ch.len_utf8());
        }
    }
    None
}

/// All non-overlapping literal matches of `query` in document order.
fn scan_matches(text: &str, query: &str, match_case: bool, whole_word: bool) -> Vec<FindMatch> {
    let mut out = Vec::new();
    if query.is_empty() {
        return out;
    }
    let first_is_word = query.chars().next().is_some_and(is_word_char);
    let last_is_word = query.chars().next_back().is_some_and(is_word_char);
    let word_ok = |b0: usize, b1: usize| {
        !whole_word
            || (!(first_is_word && text[..b0].chars().next_back().is_some_and(is_word_char))
                && !(last_is_word && text[b1..].chars().next().is_some_and(is_word_char)))
    };
    let folded: Vec<char> = query.chars().flat_map(char::to_lowercase).collect();
    let ascii = query.is_ascii();
    let q = query.as_bytes();
    let bytes = text.as_bytes();

    let mut skip_until = 0;
    for (c0, (b0, _)) in text.char_indices().enumerate() {
        if b0 < skip_until {
            continue;
        }
        let end = if match_case {
            bytes[b0..].starts_with(q).then_some(b0 + q.len())
        } else if ascii {
            bytes
                .get(b0..b0 + q.len())
                .filter(|s| s.eq_ignore_ascii_case(q))
                .map(|_| b0 + q.len())
        } else {
            folded_match_len(&text[b0..], &folded).map(|len| b0 + len)
        };
        if let Some(b1) = end
            && word_ok(b0, b1)
        {
            let c1 = c0 + text[b0..b1].chars().count();
            out.push(FindMatch { b0, b1, c0, c1 });
            skip_until = b1;
        }
    }
    out
}

impl EditorState {
    fn query_field_id() -> Id {
        Id::unique("mymd_find_query")
    }

    fn replacement_field_id() -> Id {
        Id::unique("mymd_find_replacement")
    }

    fn ordered_selection(&self, text: &str) -> (usize, usize) {
        let (a, b) = self.current_cursor_pair(text);
        (a.min(b), a.max(b))
    }

    pub fn is_find_open(&self) -> bool {
        self.find.open
    }

    /// Carry query and options (not hits) over to the editor of a newly opened document.
    pub fn take_find_for_new_document(&mut self) -> FindState {
        let old = std::mem::take(&mut self.find);
        FindState {
            open: old.open,
            replace_expanded: old.replace_expanded,
            query: old.query,
            replacement: old.replacement,
            match_case: old.match_case,
            whole_word: old.whole_word,
            bar_height: old.bar_height,
            ..FindState::default()
        }
    }

    pub fn restore_find(&mut self, find: FindState) {
        self.find = find;
    }

    /// Open the bar focused on `field`, searching for a single-line selection if there is one.
    pub fn open_find(&mut self, text: &str, field: FindField) {
        let (a, b) = self.ordered_selection(text);
        if a < b && b - a <= MAX_PREFILL_CHARS {
            let selected: String = text.chars().skip(a).take(b - a).collect();
            // A selected hit is already being searched for; keep the query as typed.
            let is_hit = self.find.open
                && self
                    .find
                    .current_match()
                    .is_some_and(|m| (m.c0, m.c1) == (a, b));
            if !is_hit && !selected.contains('\n') {
                self.find.query = selected;
            }
        }
        let was_open = self.find.open;
        self.find.open = true;
        match field {
            FindField::Replacement => self.find.replace_expanded = true,
            FindField::Query if !was_open => self.find.replace_expanded = false,
            FindField::Query => {}
        }
        self.find.resync = true;
        self.find.pending_focus = Some(field);
        self.pending_focus = false;
        self.context_menu_open = false;
        self.popup_open = false;
    }

    pub fn close_find(&mut self) {
        self.find.open = false;
        self.find.matches = Vec::new();
        self.find.scan_key = None;
        self.find.current = None;
        self.find.hovered = None;
        self.find.pending_focus = None;
        self.find.pending_scroll = false;
        self.pending_focus = true;
    }

    /// Whether Escape belongs to the find bar rather than a popup, menu, or multi/rect selection.
    pub fn find_wants_escape(&self, ctx: &egui::Context) -> bool {
        let editor_uses_escape = ctx.memory(|m| m.has_focus(self.widget_id()))
            && (self.popup_open || self.rect_selection.is_some() || self.multi_selection.is_some());
        self.find.open && !editor_uses_escape && !egui::Popup::is_any_open(ctx)
    }

    pub(super) fn refresh_find(&mut self, text: &str, text_hash: u64) {
        if self.find.open {
            self.find.refresh(text, text_hash);
            let sel = self.ordered_selection(text);
            self.find.sync_current(sel);
        }
    }

    fn go_to_match(&mut self, idx: usize) {
        let Some(m) = self.find.matches.get(idx).copied() else {
            return;
        };
        self.rect_selection = None;
        self.rect_drag_active = false;
        self.clear_multi_selection();
        self.cursor_char = m.c1;
        self.selection_range = Some((m.c0, m.c1));
        self.pending_cursor = Some((m.c0, m.c1));
        self.popup_open = false;
        self.find.current = Some(idx);
        self.find.last_sel = (m.c0, m.c1);
        self.find.pending_scroll = true;
    }

    /// Move to the next / previous hit relative to the caret, wrapping around the document.
    pub fn find_step(&mut self, text: &str, forward: bool) {
        self.refresh_find(text, hash_str(text));
        let n = self.find.matches.len();
        if n == 0 {
            return;
        }
        let sel = self.ordered_selection(text);
        // Only step past a hit that is selected; a bare caret goes to the nearest hit.
        let selected = self
            .find
            .current_match()
            .is_some_and(|m| (m.c0, m.c1) == sel);
        let idx = match (forward, self.find.current) {
            (true, Some(i)) if selected => (i + 1) % n,
            (false, Some(i)) if selected => (i + n - 1) % n,
            (true, _) => self.find.first_at_or_after(sel.0).unwrap_or(0),
            (false, _) => {
                let before = self.find.matches.partition_point(|m| m.c0 < sel.0);
                (before + n - 1) % n
            }
        };
        self.go_to_match(idx);
    }

    fn set_caret_after_replace(&mut self, text: &str, caret: usize) {
        self.rect_selection = None;
        self.rect_drag_active = false;
        self.clear_multi_selection();
        self.cursor_char = caret;
        self.selection_range = None;
        self.pending_cursor = Some((caret, caret));
        self.popup_open = false;
        // Not typing: do not let the length change trigger completions.
        self.last_text_len = text.len();
    }

    /// Replace hit `idx`, then move on to the hit after it.
    fn replace_match(&mut self, text: &mut String, idx: usize, now: f64) -> bool {
        let Some(m) = self.find.matches.get(idx).copied() else {
            return false;
        };
        let before = self.current_cursor_pair(text);
        let replacement = self.find.replacement.clone();
        let patch = TextPatch::new(m.b0, text[m.b0..m.b1].to_owned(), replacement);
        let changed = !patch.is_noop();
        let caret = m.c0 + patch.inserted.chars().count();
        text.replace_range(m.b0..m.b1, &patch.inserted);
        self.undo_stack.push_patches(
            vec![patch],
            before,
            (caret, caret),
            EditKind::Discrete,
            now,
        );
        self.set_caret_after_replace(text, caret);
        self.find.refresh(text, hash_str(text));
        self.find.resync = false;
        match self.find.first_at_or_after(caret) {
            Some(next) => self.go_to_match(next),
            None => self.find.current = None,
        }
        changed
    }

    /// Replace every hit as a single undo step.
    fn replace_all_matches(&mut self, text: &mut String, now: f64) -> bool {
        let count = self.find.matches.len();
        let before = self.current_cursor_pair(text);
        let old_caret = before.0.min(before.1);
        let inserted_chars = self.find.replacement.chars().count();
        let mut caret = old_caret;
        let mut new_text = String::with_capacity(text.len());
        let mut last = 0;
        for m in &self.find.matches {
            new_text.push_str(&text[last..m.b0]);
            new_text.push_str(&self.find.replacement);
            last = m.b1;
            if m.c1 <= old_caret {
                caret = caret + inserted_chars - (m.c1 - m.c0);
            } else if m.c0 < old_caret {
                caret -= old_caret - m.c0;
            }
        }
        new_text.push_str(&text[last..]);

        let patch = TextPatch::from_diff(text, &new_text);
        let changed = patch.is_some();
        if let Some(patch) = patch {
            *text = new_text;
            self.undo_stack.push_patches(
                vec![patch],
                before,
                (caret, caret),
                EditKind::Discrete,
                now,
            );
            self.set_caret_after_replace(text, caret);
        }
        let text_hash = hash_str(text);
        self.refresh_find(text, text_hash);
        self.find.replaced = (count > 0).then_some((count, text_hash));
        changed
    }

    /// Draw the bar at the top of the editor pane. Returns whether `text` was modified.
    pub(super) fn show_find_bar(
        &mut self,
        ui: &mut egui::Ui,
        text: &mut String,
        palette: &ThemePalette,
        i18n: &I18n,
    ) -> bool {
        if !self.find.open {
            return false;
        }
        let text_hash = hash_str(text);
        self.refresh_find(text, text_hash);

        let query_id = Self::query_field_id();
        let replacement_id = Self::replacement_field_id();
        let mut cmd: Option<FindCommand> = None;
        // Commands issued by key keep focus in the field; clicked ones move it explicitly.
        let mut clicked = false;

        let in_query = ui.memory(|m| m.has_focus(query_id));
        let in_replacement = ui.memory(|m| m.has_focus(replacement_id));
        if in_query || in_replacement {
            ui.ctx().input_mut(|i| {
                if i.consume_key(Modifiers::SHIFT, Key::Tab)
                    || i.consume_key(Modifiers::NONE, Key::Tab)
                {
                    if in_query {
                        self.find.replace_expanded = true;
                        self.find.pending_focus = Some(FindField::Replacement);
                    } else {
                        self.find.pending_focus = Some(FindField::Query);
                    }
                }
                if i.consume_key(Modifiers::SHIFT, Key::Enter) {
                    cmd = Some(FindCommand::Prev);
                } else if i.consume_key(Modifiers::NONE, Key::Enter) {
                    cmd = Some(if in_query {
                        FindCommand::Next
                    } else {
                        FindCommand::Replace
                    });
                }
            });
        }

        let bar_width = ui.available_width();
        let bar_min = ui.available_rect_before_wrap().min;
        let height = if self.find.bar_height > 0.0 {
            self.find.bar_height
        } else if self.find.replace_expanded {
            72.0
        } else {
            38.0
        };
        ui.allocate_exact_size(vec2(bar_width, height), egui::Sense::hover());

        let ui_dir = i18n.direction();
        let rtl = ui_dir.is_rtl();
        let has_hits = !self.find.matches.is_empty();
        let status = if self.find.query.is_empty() {
            String::new()
        } else if let Some((n, _)) = self.find.replaced.filter(|(_, h)| *h == text_hash) {
            i18n.tf("find.replaced", &[("count", &n.to_string())])
        } else if has_hits {
            let current = self.find.current.map_or(0, |i| i + 1).to_string();
            let total = self.find.matches.len().to_string();
            let raw = i18n.tf("find.count", &[("current", &current), ("total", &total)]);
            if rtl && !bidi::contains_rtl_char(&raw) {
                bidi::ltr_isolate(&raw)
            } else {
                raw
            }
        } else {
            i18n.t("find.no_results").to_owned()
        };
        let no_results = !has_hits && !self.find.query.is_empty();
        let mut query_edited = false;

        // A separate layer keeps clicks here away from the editor's own pointer handling.
        let area = Area::new(Id::unique("mymd_find_bar"))
            .order(Order::Middle)
            .fixed_pos(bar_min)
            .default_width(bar_width)
            .constrain(false)
            .fade_in(false)
            .show(ui.ctx(), |ui| {
                Frame::new()
                    .fill(palette.ui.bg_toolbar.to_color32())
                    .inner_margin(Margin::symmetric(8, 6))
                    .show(ui, |ui| {
                        let inner_w = (bar_width - 16.0).max(60.0);
                        ui.set_min_width(inner_w);
                        ui.set_max_width(inner_w);
                        let field_w = (inner_w * 0.45).clamp(50.0, 320.0);
                        let filter = EventFilter {
                            horizontal_arrows: true,
                            vertical_arrows: true,
                            tab: true,
                            escape: false,
                        };
                        let hint_fmt = TextFormat::simple(
                            egui::TextStyle::Body.resolve(ui.style()),
                            ui.visuals().weak_text_color(),
                        );
                        let row_size = vec2(inner_w, ui.spacing().interact_size.y);

                        ui.allocate_ui_with_layout(
                            row_size,
                            bidi::row_layout(rtl).with_main_wrap(true),
                            |ui| {
                            let toggle_resp = find_toggle_button(
                                ui,
                                self.find.replace_expanded,
                                palette,
                                rtl,
                            )
                            .on_hover_text(i18n.t("find.replace"));
                            if toggle_resp.clicked() {
                                self.find.replace_expanded = !self.find.replace_expanded;
                                if self.find.replace_expanded {
                                    self.find.pending_focus = Some(FindField::Replacement);
                                }
                            }

                            let mut query_edit = TextEdit::singleline(&mut self.find.query)
                                .id(query_id)
                                .hint_text(bidi::layout_ui_text(
                                    i18n.t("find.find_hint"),
                                    hint_fmt.clone(),
                                    ui_dir,
                                ))
                                .margin(field_margin(rtl))
                                .event_filter(filter)
                                .desired_width(field_w);
                            if no_results {
                                query_edit = query_edit.text_color(ui.visuals().error_fg_color);
                            }
                            let resp = ui.add(query_edit);
                            field_icon(ui, FindIcon::Search, resp.rect, rtl);
                            query_edited |= resp.changed();

                            if !status.is_empty() {
                                let status_color = if no_results {
                                    palette.ui.danger.to_color32()
                                } else {
                                    palette.ui.text_muted.to_color32()
                                };
                                let status_fmt = TextFormat::simple(
                                    FontId::proportional(11.5),
                                    status_color,
                                );
                                ui.label(bidi::layout_ui_text(&status, status_fmt, ui_dir));
                            }

                            for (icon, tip, step) in [
                                (FindIcon::Prev, "find.previous", FindCommand::Prev),
                                (FindIcon::Next, "find.next", FindCommand::Next),
                            ] {
                                if icon_button(ui, icon, i18n.t(tip), has_hits, false, palette)
                                    .clicked()
                                {
                                    cmd = Some(step);
                                    clicked = true;
                                }
                            }
                            for (flag, icon, tip) in [
                                (
                                    &mut self.find.match_case,
                                    FindIcon::MatchCase,
                                    "find.match_case",
                                ),
                                (
                                    &mut self.find.whole_word,
                                    FindIcon::WholeWord,
                                    "find.whole_word",
                                ),
                            ] {
                                if icon_button(ui, icon, i18n.t(tip), true, *flag, palette)
                                    .clicked()
                                {
                                    *flag = !*flag;
                                    query_edited = true;
                                }
                            }
                            let close_tip = i18n.t("find.close");
                            if icon_button(ui, FindIcon::Close, close_tip, true, false, palette)
                                .clicked()
                            {
                                cmd = Some(FindCommand::Close);
                            }
                        });

                        if self.find.replace_expanded {
                            ui.allocate_ui_with_layout(
                                row_size,
                                bidi::row_layout(rtl).with_main_wrap(true),
                                |ui| {
                                ui.add_space(26.0);
                                let resp = ui.add(
                                    TextEdit::singleline(&mut self.find.replacement)
                                        .id(replacement_id)
                                        .hint_text(bidi::layout_ui_text(
                                            i18n.t("find.replace_hint"),
                                            hint_fmt,
                                            ui_dir,
                                        ))
                                        .margin(field_margin(rtl))
                                        .event_filter(filter)
                                        .desired_width(field_w),
                                );
                                field_icon(ui, FindIcon::Replace, resp.rect, rtl);
                                for (icon, label, act) in [
                                    (FindIcon::Replace, "find.replace", FindCommand::Replace),
                                    (
                                        FindIcon::ReplaceAll,
                                        "find.replace_all",
                                        FindCommand::ReplaceAll,
                                    ),
                                ] {
                                    if labeled_button_with_dir(
                                        ui,
                                        icon,
                                        i18n.t(label),
                                        has_hits,
                                        ui_dir,
                                    )
                                    .clicked()
                                    {
                                        cmd = Some(act);
                                        clicked = true;
                                    }
                                }
                            });
                        }

                        // Widgets in an Area's first (sizing) pass cannot hold focus yet.
                        if !ui.is_sizing_pass()
                            && let Some(field) = self.find.pending_focus.take()
                        {
                            let (id, value) = match field {
                                FindField::Query => (query_id, &self.find.query),
                                FindField::Replacement => {
                                    (replacement_id, &self.find.replacement)
                                }
                            };
                            ui.memory_mut(|m| m.request_focus(id));
                            let mut state = TextEdit::load_state(ui.ctx(), id).unwrap_or_default();
                            state.cursor.set_char_range(Some(CCursorRange::two(
                                CCursor::new(0),
                                CCursor::new(value.chars().count()),
                            )));
                            state.store(ui.ctx(), id);
                            ui.ctx().request_repaint();
                        }
                    });
            });
        // Crisp 1px hairline separating the find bar from the editor text below.
        let bar_rect = area.response.rect;
        ui.ctx()
            .layer_painter(LayerId::new(Order::Middle, Id::unique("mymd_find_bar_border")))
            .hline(
                bar_rect.x_range(),
                bar_rect.bottom() - 0.5,
                Stroke::new(1.0, palette.ui.border.to_color32()),
            );
        let measured = area.response.rect.height();
        if (measured - self.find.bar_height).abs() > 0.5 || self.find.pending_focus.is_some() {
            self.find.bar_height = measured;
            ui.ctx().request_repaint();
        }

        if query_edited {
            // Incremental search: jump to the first hit from where the search started.
            let sel = self.ordered_selection(text);
            self.find.refresh(text, text_hash);
            self.find.resync = false;
            self.find.last_sel = sel;
            self.find.current = None;
            self.find.replaced = None;
            if let Some(idx) = self.find.first_at_or_after(sel.0) {
                self.go_to_match(idx);
            }
            ui.ctx().request_repaint();
        }

        let Some(cmd) = cmd else {
            return false;
        };
        ui.ctx().request_repaint();
        let now = ui.input(|i| i.time);
        match cmd {
            FindCommand::Next | FindCommand::Prev => {
                self.find_step(text, cmd == FindCommand::Next);
                if clicked {
                    ui.memory_mut(|m| m.request_focus(query_id));
                }
                false
            }
            FindCommand::Replace => {
                // Give the editor focus after a click so Ctrl+Z undoes the replacement.
                self.pending_focus |= clicked;
                self.find
                    .current
                    .is_some_and(|idx| self.replace_match(text, idx, now))
            }
            FindCommand::ReplaceAll => {
                self.pending_focus = true;
                self.replace_all_matches(text, now)
            }
            FindCommand::Close => {
                self.close_find();
                false
            }
        }
    }

    /// Show a Replace button beside the current hit and beside the hit under the pointer.
    /// Returns whether `text` was modified.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn show_inline_replace(
        &mut self,
        ui: &egui::Ui,
        text: &mut String,
        galley: &egui::Galley,
        galley_pos: Pos2,
        viewport: Rect,
        allow_hover: bool,
        palette: &ThemePalette,
        i18n: &I18n,
    ) -> bool {
        // Hits can be newer than the galley for one frame (e.g. after accepting a completion).
        if !self.find.open || self.find.matches.is_empty() || galley.text() != text.as_str() {
            self.find.hovered = None;
            return false;
        }
        let ctx = ui.ctx().clone();
        let current_area = Id::unique("mymd_find_replace_current");
        let hover_area = Id::unique("mymd_find_replace_hover");
        let pointer = ctx.pointer_hover_pos();
        let layer = pointer.and_then(|p| ctx.layer_id_at(p));

        if !allow_hover {
            self.find.hovered = None;
        } else if layer != Some(LayerId::new(Order::Middle, hover_area)) {
            self.find.hovered = pointer
                .filter(|p| layer == Some(ui.layer_id()) && viewport.contains(*p))
                .and_then(|p| {
                    let c = galley.cursor_from_pos(p - galley_pos).index.0;
                    let start = self.find.matches.partition_point(|m| m.c1 < c);
                    (start..self.find.matches.len()).take(2).find(|&i| {
                        match_rects(galley, galley_pos, self.find.matches[i])
                            .iter()
                            .any(|r| r.contains(p))
                    })
                });
        }

        let ui_dir = i18n.direction();
        let rtl = ui_dir.is_rtl();
        let hovered = self.find.hovered.filter(|h| Some(*h) != self.find.current);
        let mut clicked: Option<usize> = None;
        for (area_id, idx) in [(current_area, self.find.current), (hover_area, hovered)] {
            let Some((idx, m)) = idx.and_then(|i| Some((i, *self.find.matches.get(i)?))) else {
                continue;
            };
            let Some(anchor) = match_rects(galley, galley_pos, m)
                .into_iter()
                .find(|r| viewport.intersects(*r))
            else {
                continue;
            };
            let (pivot, pos) = if anchor.bottom() + 24.0 <= viewport.bottom() {
                if rtl {
                    (egui::Align2::RIGHT_TOP, anchor.right_bottom())
                } else {
                    (egui::Align2::LEFT_TOP, anchor.left_bottom())
                }
            } else if rtl {
                (egui::Align2::RIGHT_BOTTOM, anchor.right_top())
            } else {
                (egui::Align2::LEFT_BOTTOM, anchor.left_top())
            };
            Area::new(area_id)
                .order(Order::Middle)
                .pivot(pivot)
                .fixed_pos(pos)
                .constrain_to(viewport)
                .fade_in(false)
                .show(&ctx, |ui| {
                    ui.spacing_mut().button_padding = vec2(6.0, 1.0);
                    let bg = palette.ui.warning.to_color32();
                    let fg = palette.ui.accent_text.to_color32();
                    let small_font = egui::TextStyle::Small.resolve(ui.style());
                    let label = bidi::layout_ui_text(
                        i18n.t("find.replace"),
                        TextFormat::simple(small_font, fg),
                        ui_dir,
                    );
                    let button = Button::new(label)
                        .fill(bg)
                        .stroke(Stroke::new(1.0, palette.ui.border.to_color32()))
                        .corner_radius(CornerRadius::same(4))
                        .wrap_mode(egui::TextWrapMode::Extend);
                    let tip = i18n.tf("find.replace_with", &[("text", &self.find.replacement)]);
                    if ui
                        .add(button)
                        .on_hover_cursor(CursorIcon::PointingHand)
                        .on_hover_text(tip)
                        .clicked()
                    {
                        clicked = Some(idx);
                    }
                });
        }

        let Some(idx) = clicked else {
            return false;
        };
        let now = ctx.input(|i| i.time);
        self.pending_focus = true;
        ctx.request_repaint();
        self.replace_match(text, idx, now)
    }
}

/// Compact ghost button for expanding/collapsing the replace row, mirroring the collapsed
/// chevron horizontally in RTL UI.
fn find_toggle_button(
    ui: &mut egui::Ui,
    expanded: bool,
    palette: &ThemePalette,
    rtl: bool,
) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(vec2(22.0, 22.0), Sense::click());
    if ui.is_rect_visible(rect) {
        let hovered = response.hovered();
        let pressed = response.is_pointer_button_down_on();
        let (fill, stroke, tint) = if pressed {
            (
                palette.ui.selection_bg.to_color32(),
                Stroke::new(1.0, palette.ui.border.to_color32()),
                palette.ui.text_primary.to_color32(),
            )
        } else if hovered {
            (
                palette.ui.hover_bg.to_color32(),
                Stroke::new(1.0, palette.ui.border.to_color32().gamma_multiply(0.6)),
                palette.ui.text_primary.to_color32(),
            )
        } else {
            (
                Color32::TRANSPARENT,
                Stroke::NONE,
                palette.ui.text_muted.to_color32(),
            )
        };
        if fill != Color32::TRANSPARENT || stroke != Stroke::NONE {
            ui.painter()
                .rect(rect, CornerRadius::same(4), fill, stroke, StrokeKind::Inside);
        }
        let (icon, mirror) = if expanded {
            (UiIcon::ChevronDown, false)
        } else {
            (UiIcon::ChevronRight, rtl)
        };
        ui_icons::paint_with_flip(ui, icon, rect.center(), 12.0, tint, mirror);
    }
    response
}

/// Icon inside the start margin of a text field (right margin in RTL, left margin in LTR).
fn field_icon(ui: &egui::Ui, icon: FindIcon, field: Rect, rtl: bool) {
    let color = ui.visuals().weak_text_color();
    let center = pos2(bidi::inline_start_x(field, 15.0, rtl), field.center().y);
    paint_icon_with_flip(ui, icon, center, 14.0, color, rtl && should_mirror_in_rtl(icon));
}

/// Screen rectangles of a hit, one per visual row it spans.
fn match_rects(galley: &egui::Galley, galley_pos: Pos2, m: FindMatch) -> Vec<Rect> {
    let start = galley.layout_from_cursor(CCursor::new(m.c0));
    let end = galley.layout_from_cursor(CCursor::new(m.c1));
    (start.row..=end.row)
        .filter_map(|ri| {
            let row = galley.rows.get(ri)?;
            let n = row.glyphs.len();
            let col0 = if ri == start.row {
                start.column.0.min(n)
            } else {
                0
            };
            let col1 = if ri == end.row {
                end.column.0.min(n)
            } else {
                n
            };
            let base = galley_pos + row.pos.to_vec2();
            let rect = Rect::from_min_max(
                pos2(base.x + row_x_for_col(row, col0), base.y),
                pos2(base.x + row_x_for_col(row, col1), base.y + row.size.y),
            );
            (rect.width() > 0.0).then_some(rect)
        })
        .collect()
}

fn match_fill_color(palette: &ThemePalette, is_current: bool) -> Color32 {
    if is_current {
        palette.ui.warning.to_color32().gamma_multiply(0.38)
    } else {
        palette.ui.accent.to_color32().gamma_multiply(0.24)
    }
}

fn match_stroke_color(palette: &ThemePalette, is_current: bool) -> Color32 {
    if is_current {
        palette.ui.warning.to_color32()
    } else {
        palette.ui.accent.to_color32().gamma_multiply(0.55)
    }
}

/// Paint theme-aware translucent match highlights BEHIND the `TextEdit` galley (preserving native
/// syntax highlighting) plus crisp outline borders over visible matches.
pub(super) fn paint_find_hits(
    ui: &egui::Ui,
    bg_shape_idx: egui::layers::ShapeIdx,
    te_output: &egui::text_edit::TextEditOutput,
    find: &FindState,
    palette: &ThemePalette,
) {
    if !find.open || find.matches.is_empty() {
        return;
    }
    let galley = &te_output.galley;
    let origin = te_output.galley_pos;
    let clip = ui.clip_rect();
    let painter = ui.painter();

    let mut bg_shapes = Vec::new();
    let mut next_char = 0usize;

    for row in &galley.rows {
        let start = next_char;
        let n = row.glyphs.len();
        let end = start + n;
        next_char = end + usize::from(row.ends_with_newline);

        let base = origin + row.pos.to_vec2();
        let bottom = base.y + row.size.y;
        if base.y > clip.bottom() {
            break;
        }
        if bottom < clip.top() {
            continue;
        }
        let first = find.matches.partition_point(|m| m.c1 <= start);
        if find.matches.get(first).is_none_or(|m| m.c0 >= end) {
            continue;
        }

        for (i, m) in find.matches.iter().enumerate().skip(first) {
            if m.c0 >= end {
                break;
            }
            let col0 = m.c0.clamp(start, end) - start;
            let col1 = m.c1.clamp(start, end) - start;
            if col0 >= col1 {
                continue;
            }
            let rect = Rect::from_min_max(
                pos2(base.x + row_x_for_col(row, col0), base.y),
                pos2(base.x + row_x_for_col(row, col1), bottom),
            );
            let is_current = find.current == Some(i);
            let fill = match_fill_color(palette, is_current);
            let stroke_color = match_stroke_color(palette, is_current);
            let radius = CornerRadius::same(3);

            bg_shapes.push(egui::Shape::rect_filled(rect, radius, fill));
            painter.rect_stroke(
                rect,
                radius,
                Stroke::new(if is_current { 1.25 } else { 1.0 }, stroke_color),
                StrokeKind::Inside,
            );
        }
    }

    if !bg_shapes.is_empty() {
        painter.set(bg_shape_idx, egui::Shape::Vec(bg_shapes));
    }
}

#[cfg(test)]
mod tests {
    use super::super::highlighter::test_helpers::dummy_palette;
    use super::*;
    use crate::model::{CsvDelimiter, FileType, ZoomState};
    use egui::{Event, PointerButton, Shape};

    fn ranges(text: &str, q: &str, case: bool, word: bool) -> Vec<(usize, usize)> {
        scan_matches(text, q, case, word)
            .iter()
            .map(|m| {
                assert_eq!(text[..m.b0].chars().count(), m.c0);
                assert_eq!(text[..m.b1].chars().count(), m.c1);
                (m.c0, m.c1)
            })
            .collect()
    }

    #[test]
    fn scan_handles_case_words_overlap_and_utf8() {
        assert_eq!(ranges("Foo foo", "foo", false, false), [(0, 3), (4, 7)]);
        assert_eq!(ranges("Foo foo", "foo", true, false), [(4, 7)]);
        assert_eq!(ranges("food foo_ foo", "foo", false, true), [(10, 13)]);
        assert_eq!(ranges("aaaa", "aa", false, false), [(0, 2), (2, 4)]);
        assert_eq!(ranges("日本 ÉTÉ 🎉é", "é", false, false), [
            (3, 4),
            (5, 6),
            (8, 9)
        ]);
        assert_eq!(ranges("x.*x", ".*", false, false), [(1, 3)]);
        assert!(ranges("ab", "", false, false).is_empty());
        assert!(ranges("日", "longer than text", false, false).is_empty());
        // 'İ' lowercases to two chars; a hit must not end in the middle of it.
        assert!(ranges("İ", "i", false, false).is_empty());
    }

    struct Harness {
        ctx: egui::Context,
        ed: EditorState,
        text: String,
        line_numbers: bool,
    }

    impl Harness {
        fn new(text: &str, query: &str, replacement: &str) -> Self {
            let mut h = Self {
                ctx: egui::Context::default(),
                ed: EditorState::new(),
                text: text.to_owned(),
                line_numbers: true,
            };
            h.frame(vec![]);
            h.ed.find.query = query.to_owned();
            h.ed.find.replacement = replacement.to_owned();
            h.ed.open_find(&h.text, FindField::Query);
            for _ in 0..4 {
                h.frame(vec![]);
            }
            h
        }

        fn frame(&mut self, events: Vec<Event>) -> (bool, Vec<Shape>) {
            let palette = dummy_palette();
            let i18n = I18n::default();
            let mut changed = false;
            let mut out = self.ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(700.0, 400.0))),
                    events,
                    ..Default::default()
                },
                |ui| {
                    changed |= self
                        .ed
                        .show_for_file_type(
                            ui,
                            &mut self.text,
                            FileType::Markdown,
                            CsvDelimiter::Auto,
                            true,
                            None,
                            &[],
                            &palette,
                            ZoomState::default(),
                            self.line_numbers,
                            &i18n,
                        )
                        .changed;
                },
            );
            out.textures_delta.clear();
            let shapes = out.shapes.into_iter().map(|s| s.shape).collect();
            (changed, shapes)
        }

        fn key(&mut self, key: Key, modifiers: Modifiers) -> bool {
            let press = |pressed| Event::Key {
                key,
                physical_key: None,
                pressed,
                repeat: false,
                modifiers,
            };
            let changed = self.frame(vec![press(true), press(false)]).0;
            self.frame(vec![]);
            changed
        }

        fn click(&mut self, pos: Pos2) -> bool {
            let press = |pressed| Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed,
                modifiers: Modifiers::NONE,
            };
            self.frame(vec![Event::PointerMoved(pos)]);
            self.frame(vec![]);
            self.frame(vec![press(true)]);
            let changed = self.frame(vec![press(false)]).0;
            self.frame(vec![]);
            changed
        }

        fn hit_rect(&self, idx: usize) -> Rect {
            let galley = self.ed.cached_galley_for(&self.text).unwrap();
            let pos = self.ed.last_galley_pos.unwrap();
            match_rects(&galley, pos, self.ed.find.matches[idx])[0]
        }

        fn area_center(&self, id: &str) -> Pos2 {
            egui::AreaState::load(&self.ctx, Id::unique(id))
                .unwrap()
                .rect()
                .center()
        }
    }

    fn count_hit_rects(shapes: &[Shape], palette: &ThemePalette) -> (usize, usize) {
        let cur_fill = match_fill_color(palette, true);
        let other_fill = match_fill_color(palette, false);
        let mut cur = 0;
        let mut other = 0;
        fn walk(
            shape: &Shape,
            cur_fill: Color32,
            other_fill: Color32,
            cur: &mut usize,
            other: &mut usize,
        ) {
            match shape {
                Shape::Rect(r) => {
                    if r.fill == cur_fill {
                        *cur += 1;
                    } else if r.fill == other_fill {
                        *other += 1;
                    }
                }
                Shape::Vec(v) => {
                    for s in v {
                        walk(s, cur_fill, other_fill, cur, other);
                    }
                }
                _ => {}
            }
        }
        for s in shapes {
            walk(s, cur_fill, other_fill, &mut cur, &mut other);
        }
        (cur, other)
    }

    #[test]
    fn every_hit_is_theme_highlighted_and_closing_clears_it() {
        let palette = dummy_palette();
        let mut h = Harness::new("foo foo\nbar\n`foo` baz\nnone", "foo", "");
        let (_, shapes) = h.frame(vec![]);
        let (cur, other) = count_hit_rects(&shapes, &palette);
        assert_eq!(cur, 1, "one current match highlight");
        assert_eq!(other, 2, "two other match highlights");
        assert!(h.ed.find_wants_escape(&h.ctx));
        h.ed.close_find();
        let (cur2, other2) = count_hit_rects(&h.frame(vec![]).1, &palette);
        assert_eq!((cur2, other2), (0, 0));
    }

    #[test]
    fn find_starts_collapsed_and_expands_for_replace() {
        let mut h = Harness::new("foo bar foo", "foo", "baz");
        assert!(!h.ed.find.replace_expanded, "Ctrl+F starts compact");
        h.ed.open_find(&h.text.clone(), FindField::Replacement);
        h.frame(vec![]);
        assert!(h.ed.find.replace_expanded, "Ctrl+H expands replace row");
    }

    #[test]
    fn typing_in_the_box_searches_and_enter_navigates_with_wrap() {
        let mut h = Harness::new("foo a\nfoo b\nfoo c", "", "");
        assert!(h.ctx.memory(|m| m.has_focus(EditorState::query_field_id())));
        let changed = h.frame(vec![Event::Text("foo".into())]).0;
        h.frame(vec![]);
        assert!(!changed);
        assert_eq!(h.ed.find.matches.len(), 3);
        assert_eq!(h.ed.selection_range, Some((0, 3)));
        for want in [6, 12, 0] {
            h.key(Key::Enter, Modifiers::NONE);
            assert_eq!(h.ed.selection_range.unwrap().0, want);
        }
        h.key(Key::Enter, Modifiers::SHIFT);
        assert_eq!(h.ed.selection_range, Some((12, 15)));
        assert!(h.ctx.memory(|m| m.has_focus(EditorState::query_field_id())));
        h.key(Key::Tab, Modifiers::NONE);
        assert!(
            h.ctx
                .memory(|m| m.has_focus(EditorState::replacement_field_id()))
        );
        assert_eq!(h.text, "foo a\nfoo b\nfoo c");
    }

    #[test]
    fn stepping_to_an_offscreen_hit_scrolls_to_it() {
        let mut h = Harness::new(&format!("foo\n{}foo\n", "line\n".repeat(200)), "foo", "");
        h.key(Key::Enter, Modifiers::NONE);
        h.key(Key::Enter, Modifiers::NONE);
        h.frame(vec![]);
        assert_eq!(h.ed.find.current, Some(1));
        assert!(h.ed.last_scroll_y > 1000.0);
        let rect = h.hit_rect(1);
        assert!(rect.top() > 60.0 && rect.bottom() < 400.0, "{rect:?}");
    }

    #[test]
    fn clicking_inline_replace_replaces_that_hit_and_undoes() {
        let mut h = Harness::new("foo a\n\n\nfoo b\n\n\nFOO c", "foo", "日本");
        let changed = h.click(h.area_center("mymd_find_replace_current"));
        assert!(changed);
        assert_eq!(h.text, "日本 a\n\n\nfoo b\n\n\nFOO c");
        assert_eq!(h.ed.find.current, Some(0));

        // Hovering another hit offers its own button, which stays while moving onto it.
        let hit = h.hit_rect(1).center();
        h.frame(vec![Event::PointerMoved(hit)]);
        h.frame(vec![]);
        h.frame(vec![]);
        assert_eq!(h.ed.find.hovered, Some(1));
        let button = h.area_center("mymd_find_replace_hover");
        assert!(h.click(button));
        assert_eq!(h.text, "日本 a\n\n\nfoo b\n\n\n日本 c");

        let ctrl = Modifiers {
            ctrl: true,
            command: true,
            ..Default::default()
        };
        assert!(h.key(Key::Z, ctrl), "editor has focus after the click");
        assert_eq!(h.text, "日本 a\n\n\nfoo b\n\n\nFOO c");
        assert!(h.key(Key::Z, ctrl));
        assert_eq!(h.text, "foo a\n\n\nfoo b\n\n\nFOO c");
    }

    #[test]
    fn replace_all_is_one_undo_step_and_never_rescans_its_output() {
        let mut h = Harness::new("a é a\nA", "a", "aa");
        let old = h.text.clone();
        assert!(h.ed.replace_all_matches(&mut h.text, 0.0));
        assert_eq!(h.text, "aa é aa\naa");
        assert_eq!(h.ed.find.replaced.unwrap().0, 3);
        let ctx = h.ctx.clone();
        assert!(h.ed.undo(&ctx, &mut h.text));
        assert_eq!(h.text, old);
        assert!(!h.ed.can_undo(&ctx, &h.text));
        assert!(h.ed.redo(&ctx, &mut h.text));
        assert_eq!(h.text, "aa é aa\naa");
    }

    #[test]
    fn replace_all_keeps_caret_at_the_same_text() {
        let mut h = Harness::new("foo foo X foo", "foo", "");
        h.ed.cursor_char = 8;
        h.ed.selection_range = None;
        assert!(h.ed.replace_all_matches(&mut h.text, 0.0));
        assert_eq!(h.text, "  X ");
        assert_eq!(h.ed.cursor_char, 2);
    }

    #[test]
    fn enter_in_replacement_field_replaces_and_keeps_focus() {
        let mut h = Harness::new("foo foo", "foo", "bar");
        h.ed.open_find(&h.text.clone(), FindField::Replacement);
        h.frame(vec![]);
        h.frame(vec![]);
        assert!(h.key(Key::Enter, Modifiers::NONE));
        assert_eq!(h.text, "bar foo");
        assert!(h.key(Key::Enter, Modifiers::NONE));
        assert_eq!(h.text, "bar bar");
        assert!(!h.key(Key::Enter, Modifiers::NONE));
        assert!(
            h.ctx
                .memory(|m| m.has_focus(EditorState::replacement_field_id()))
        );
    }

    #[test]
    fn find_survives_a_document_switch_and_rescans() {
        let mut h = Harness::new("foo", "foo", "bar");
        let find = h.ed.take_find_for_new_document();
        h.ed = EditorState::new();
        h.ed.restore_find(find);
        h.text = "x foo foo".to_owned();
        h.frame(vec![]);
        assert_eq!(h.ed.find.matches.len(), 2);
        assert_eq!(h.ed.find.replacement, "bar");
    }

    #[test]
    fn find_bar_mirrors_chrome_in_rtl_locale_without_reordering_editor_text() {
        use crate::i18n::LocaleRegistry;

        let locales = LocaleRegistry::new_with_builtins();
        let ar = locales.build_i18n("ar");
        let palette = dummy_palette();
        let ctx = egui::Context::default();
        let mut ed = EditorState::new();
        let mut text = "alpha beta alpha".to_owned();

        assert_eq!(field_margin(false).left, 28);
        assert_eq!(field_margin(false).right, 6);
        assert_eq!(field_margin(true).left, 6);
        assert_eq!(field_margin(true).right, 28);

        ed.find.query = "alpha".to_owned();
        ed.find.replacement = "gamma".to_owned();
        ed.open_find(&text, FindField::Replacement);

        let mut last_shapes = Vec::new();
        for _ in 0..3 {
            let mut out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(700.0, 400.0))),
                    ..Default::default()
                },
                |ui| {
                    ed.show_for_file_type(
                        ui,
                        &mut text,
                        FileType::Markdown,
                        CsvDelimiter::Auto,
                        true,
                        None,
                        &[],
                        &palette,
                        ZoomState::default(),
                        true,
                        &ar,
                    );
                },
            );
            out.textures_delta.clear();
            last_shapes = out.shapes;
        }

        // Editor text remains untouched and Arabic match counter renders in natural RTL order
        // (visual L->R: "2 من 1" so it reads R->L as "1 من 2").
        assert_eq!(text, "alpha beta alpha");
        assert_eq!(ed.find.matches.len(), 2);
        let texts: Vec<String> = last_shapes
            .iter()
            .filter_map(|cs| match &cs.shape {
                Shape::Text(ts) => Some(ts.galley.text().to_owned()),
                _ => None,
            })
            .collect();
        assert!(
            texts.iter().any(|t| t == "2 من 1"),
            "RTL find match counter must shape in natural RTL order '2 من 1', got: {texts:?}"
        );
    }
}
