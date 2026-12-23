use std::collections::HashSet;

use egui::text::{LayoutJob, TextFormat};
use egui::{Color32, CornerRadius, FontFamily, FontId, Margin, Pos2, Rect, Sense, Stroke, Vec2};

use crate::bidi::{self, TextDir};
use crate::editor::diff::{
    LineDiffKind, SourceDiffIndex, diff_bg_pattern_shape, paint_diff_bar,
    paint_diff_deletion_ribbon,
};
use crate::i18n::I18n;
use crate::model::{StructuredPreviewAction, ThemePalette, ZoomState};
use crate::structured::model::{StructuredMenuContext, TreeNode, ValueKind};
use crate::structured::{
    blend_color, preview_data_family, render_filter_text_edit_context_menu,
    render_structured_common_menu_items, scaled_font, value_kind_color,
};
use crate::toolbar::{ui_galley, ui_menu_text, ui_widget_text, with_tooltip};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TreeUiCmd {
    ToggleNode(usize),
    ExpandSubtree(usize),
    CollapseSubtree(usize),
    ExpandAll,
    CollapseAll,
    ClearFilter,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FlatTreeRow {
    pub id: usize,
    pub depth: usize,
    pub has_children: bool,
    pub is_expanded: bool,
    pub is_match: bool,
    pub display_label: String,
    pub value_preview: Option<String>,
    pub kind: ValueKind,
    pub path: String,
    pub copy_value: String,
    pub byte_offset: usize,
    pub byte_end: usize,
    pub badge: Option<String>,
}

#[derive(Debug, Default)]
pub struct TreeViewState {
    cached_doc_version: Option<u64>,
    expanded_ids: HashSet<usize>,
    all_container_ids: Vec<usize>,
    search_query: String,
    cached_search_query: String,
    layout_dirty: bool,
    flat_rows: Vec<FlatTreeRow>,
    match_count: usize,
    selected_node_id: Option<usize>,
    pending_scroll_to_node: Option<usize>,
}

impl TreeViewState {
    pub fn reveal_byte_offset(&mut self, root: Option<&TreeNode>, byte_offset: usize) -> bool {
        let Some(root_node) = root else {
            return false;
        };
        let mut best_path: Vec<usize> = Vec::new();
        if !find_containing_path(root_node, byte_offset, &mut Vec::new(), &mut best_path) {
            find_closest_preceding_path(root_node, byte_offset, &mut Vec::new(), &mut best_path, &mut None);
        }
        let Some(&target_id) = best_path.last() else {
            return false;
        };
        for &anc in &best_path[..best_path.len().saturating_sub(1)] {
            self.expanded_ids.insert(anc);
        }
        if !self.search_query.trim().is_empty() {
            let q = self.search_query.trim().to_lowercase();
            if !subtree_has_match(root_node, target_id, &q) {
                self.search_query.clear();
            }
        }
        self.selected_node_id = Some(target_id);
        self.pending_scroll_to_node = Some(target_id);
        self.layout_dirty = true;
        true
    }

    #[allow(clippy::too_many_arguments)]
    pub fn show(
        &mut self,
        ui: &mut egui::Ui,
        root: Option<&TreeNode>,
        doc_version: u64,
        menu_ctx: StructuredMenuContext,
        diff: Option<&SourceDiffIndex>,
        palette: &ThemePalette,
        zoom: ZoomState,
        i18n: &I18n,
    ) -> Vec<StructuredPreviewAction> {
        let mut actions = Vec::new();
        self.sync_document(root, doc_version);

        self.render_toolbar(ui, palette, zoom, i18n);

        ui.add_space(zoom.scaled(4.0).round());

        self.rebuild_flat_rows_if_needed(root);

        let ui_dir = i18n.direction();
        if root.is_none() || self.flat_rows.is_empty() {
            let msg = if root.is_none() {
                i18n.t("tree.empty_no_tree")
            } else {
                i18n.t("tree.empty_no_matches")
            };
            let has_filter = !self.search_query.is_empty();
            let mut clear_filter = false;
            let resp = ui
                .centered_and_justified(|ui| {
                    ui.label(ui_widget_text(
                        msg,
                        FontId::proportional(scaled_font(zoom, 13.0)),
                        palette.ui.text_muted.to_color32(),
                        ui_dir,
                    ));
                })
                .response;
            resp.container_context_menu(|ui| {
                ui.set_min_width(195.0);
                if has_filter
                    && ui
                        .button(ui_menu_text(ui, i18n.t("tree.clear_filter_menu"), ui_dir))
                        .clicked()
                {
                    clear_filter = true;
                    ui.close();
                }
                render_structured_common_menu_items(ui, menu_ctx, has_filter, i18n, &mut actions);
            });
            if clear_filter {
                self.search_query.clear();
            }
            return actions;
        }

        let row_h = zoom.scaled(24.0).round().max(18.0);
        let total_rows = self.flat_rows.len();
        let mut tree_cmd: Option<TreeUiCmd> = None;
        let has_filter = !self.search_query.is_empty();

        let mut scroll_area = egui::ScrollArea::vertical()
            .id_salt("mymd_structured_tree_scroll")
            .wheel_scroll_multiplier(Vec2::new(1.0, 1.6))
            .auto_shrink([false, false]);

        if let Some(target_id) = self.pending_scroll_to_node.take() {
            if let Some(row_idx) = self.flat_rows.iter().position(|r| r.id == target_id) {
                let target_y = (row_idx as f32) * row_h;
                let viewport_h = ui.available_height().max(row_h);
                scroll_area = scroll_area.vertical_scroll_offset((target_y - viewport_h * 0.4).max(0.0));
            }
        }

        let selected_id = self.selected_node_id;
        let mut new_selected: Option<usize> = None;

        scroll_area.show_rows(ui, row_h, total_rows, |ui, range| {
            ui.spacing_mut().item_spacing.y = 0.0;
            for row_idx in range {
                let row = &self.flat_rows[row_idx];
                let prev_row = row_idx.checked_sub(1).and_then(|i| self.flat_rows.get(i));
                let is_last_row = row_idx + 1 == total_rows;
                render_tree_row(
                    ui,
                    row_idx,
                    row,
                    prev_row,
                    is_last_row,
                    row_h,
                    selected_id == Some(row.id),
                    has_filter,
                    menu_ctx,
                    diff,
                    palette,
                    zoom,
                    i18n,
                    &mut tree_cmd,
                    &mut new_selected,
                    &mut actions,
                );
            }
            let rem_h = ui.available_height();
            if rem_h > 4.0 {
                let (_, bg_resp) =
                    ui.allocate_exact_size(Vec2::new(ui.available_width().max(1.0), rem_h), Sense::click());
                bg_resp.context_menu(|ui| {
                    ui.set_min_width(195.0);
                    if ui
                        .button(ui_menu_text(ui, i18n.t("tree.expand_all"), ui_dir))
                        .clicked()
                    {
                        tree_cmd = Some(TreeUiCmd::ExpandAll);
                        ui.close();
                    }
                    if ui
                        .button(ui_menu_text(ui, i18n.t("tree.collapse_all"), ui_dir))
                        .clicked()
                    {
                        tree_cmd = Some(TreeUiCmd::CollapseAll);
                        ui.close();
                    }
                    if has_filter
                        && ui
                            .button(ui_menu_text(ui, i18n.t("tree.clear_filter_menu"), ui_dir))
                            .clicked()
                    {
                        tree_cmd = Some(TreeUiCmd::ClearFilter);
                        ui.close();
                    }
                    render_structured_common_menu_items(ui, menu_ctx, true, i18n, &mut actions);
                });
            }
        });

        if let Some(id) = new_selected {
            self.selected_node_id = Some(id);
        }

        if let Some(cmd) = tree_cmd {
            match cmd {
                TreeUiCmd::ToggleNode(node_id) => {
                    if !self.expanded_ids.remove(&node_id) {
                        self.expanded_ids.insert(node_id);
                    }
                    self.layout_dirty = true;
                }
                TreeUiCmd::ExpandSubtree(node_id) => {
                    if let Some(root_node) = root
                        && let Some(sub) = find_node_by_id(root_node, node_id)
                    {
                        let mut ids = Vec::new();
                        collect_container_ids(sub, &mut ids);
                        self.expanded_ids.extend(ids);
                        self.layout_dirty = true;
                    }
                }
                TreeUiCmd::CollapseSubtree(node_id) => {
                    if let Some(root_node) = root
                        && let Some(sub) = find_node_by_id(root_node, node_id)
                    {
                        let mut ids = Vec::new();
                        collect_container_ids(sub, &mut ids);
                        for id in ids {
                            self.expanded_ids.remove(&id);
                        }
                        self.layout_dirty = true;
                    }
                }
                TreeUiCmd::ExpandAll => {
                    self.expanded_ids
                        .extend(self.all_container_ids.iter().copied());
                    self.layout_dirty = true;
                }
                TreeUiCmd::CollapseAll => {
                    self.expanded_ids.clear();
                    self.layout_dirty = true;
                }
                TreeUiCmd::ClearFilter => {
                    self.search_query.clear();
                }
            }
        }

        actions
    }

    fn sync_document(&mut self, root: Option<&TreeNode>, doc_version: u64) {
        if self.cached_doc_version != Some(doc_version) {
            self.cached_doc_version = Some(doc_version);
            self.expanded_ids.clear();
            self.all_container_ids.clear();
            self.selected_node_id = None;
            if let Some(root_node) = root {
                collect_container_ids(root_node, &mut self.all_container_ids);
                if !root_node.children.is_empty() {
                    self.expanded_ids.insert(root_node.id);
                }
                for child in &root_node.children {
                    if !child.children.is_empty() {
                        self.expanded_ids.insert(child.id);
                    }
                }
            }
            self.layout_dirty = true;
        }
    }

    fn rebuild_flat_rows_if_needed(&mut self, root: Option<&TreeNode>) {
        if !self.layout_dirty && self.search_query == self.cached_search_query {
            return;
        }
        self.cached_search_query = self.search_query.clone();
        self.layout_dirty = false;
        self.flat_rows.clear();
        self.match_count = 0;

        let Some(root_node) = root else {
            return;
        };

        let query = self.search_query.trim().to_lowercase();
        if query.is_empty() {
            flatten_expanded(root_node, 0, &self.expanded_ids, &mut self.flat_rows);
        } else {
            flatten_filtered(
                root_node,
                0,
                &query,
                &mut self.flat_rows,
                &mut self.match_count,
            );
        }
    }

    fn render_toolbar(
        &mut self,
        ui: &mut egui::Ui,
        palette: &ThemePalette,
        zoom: ZoomState,
        i18n: &I18n,
    ) {
        let ui_dir = i18n.direction();
        let is_rtl = ui_dir.is_rtl();
        let bar_bg = palette.ui.bg_toolbar.to_color32();
        let border = palette.ui.border.to_color32();
        let pad_x = zoom.scaled(8.0).round() as i8;
        let pad_y = zoom.scaled(5.0).round() as i8;

        let frame = egui::Frame::NONE
            .fill(bar_bg)
            .stroke(Stroke::new(1.0, border))
            .corner_radius(CornerRadius::same(zoom.scaled(5.0).round() as u8))
            .inner_margin(Margin::symmetric(pad_x, pad_y));

        frame.show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.with_layout(bidi::row_layout(is_rtl), |ui| {
                ui.spacing_mut().item_spacing.x = zoom.scaled(6.0).round();
                let font_sz = scaled_font(zoom, 12.0);
                let search_w = (ui.available_width() * 0.42).clamp(110.0, zoom.scaled(220.0));

                let hint = ui_widget_text(
                    i18n.t("tree.filter_hint"),
                    FontId::new(font_sz, FontFamily::Proportional),
                    palette.ui.text_muted.to_color32(),
                    ui_dir,
                );
                let search_edit = egui::TextEdit::singleline(&mut self.search_query)
                    .hint_text(hint)
                    .font(FontId::new(font_sz, FontFamily::Proportional))
                    .desired_width(search_w);
                let search_resp = ui.add(search_edit);
                render_filter_text_edit_context_menu(&search_resp, &mut self.search_query, i18n);

                if !self.search_query.is_empty() {
                    let clear_resp = ui.add(
                        egui::Button::new(crate::ui_icons::atom(
                            crate::ui_icons::UiIcon::Close,
                            font_sz.clamp(11.0, 14.0),
                            palette.ui.text_primary.to_color32(),
                        ))
                        .fill(palette.ui.bg_elevated.to_color32())
                        .stroke(Stroke::new(1.0, border))
                        .corner_radius(CornerRadius::same(4)),
                    );
                    if with_tooltip(clear_resp, i18n.t("tree.clear_filter"), ui_dir).clicked() {
                        self.search_query.clear();
                    }

                    // Show accurate count immediately even before scroll rendering.
                    let match_pill_bg = blend_color(
                        palette.ui.bg_elevated.to_color32(),
                        palette.ui.accent.to_color32(),
                        0.18,
                    );
                    let count_str = self.match_count.to_string();
                    let count_text = i18n.tf("tree.matches_count", &[("count", &count_str)]);
                    egui::Frame::NONE
                        .fill(match_pill_bg)
                        .stroke(Stroke::new(1.0, palette.ui.accent.to_color32()))
                        .corner_radius(CornerRadius::same(10))
                        .inner_margin(Margin::symmetric(6, 2))
                        .show(ui, |ui| {
                            ui.label(ui_widget_text(
                                &count_text,
                                FontId::proportional(scaled_font(zoom, 11.0)),
                                palette.ui.text_primary.to_color32(),
                                ui_dir,
                            ));
                        });
                }

                ui.with_layout(bidi::opposite_row_layout(is_rtl), |ui| {
                    let btn_font = scaled_font(zoom, 11.5);
                    let collapse_btn = egui::Button::new(ui_widget_text(
                        i18n.t("tree.collapse_all"),
                        FontId::proportional(btn_font),
                        palette.ui.text_primary.to_color32(),
                        ui_dir,
                    ))
                    .fill(palette.ui.bg_elevated.to_color32())
                    .stroke(Stroke::new(1.0, border))
                    .corner_radius(CornerRadius::same(4));
                    if ui.add(collapse_btn).clicked() {
                        self.expanded_ids.clear();
                        self.layout_dirty = true;
                    }

                    let expand_btn = egui::Button::new(ui_widget_text(
                        i18n.t("tree.expand_all"),
                        FontId::proportional(btn_font),
                        palette.ui.text_primary.to_color32(),
                        ui_dir,
                    ))
                    .fill(palette.ui.bg_elevated.to_color32())
                    .stroke(Stroke::new(1.0, border))
                    .corner_radius(CornerRadius::same(4));
                    if ui.add(expand_btn).clicked() {
                        self.expanded_ids
                            .extend(self.all_container_ids.iter().copied());
                        self.layout_dirty = true;
                    }
                });
            });
        });
    }
}

fn collect_container_ids(node: &TreeNode, out: &mut Vec<usize>) {
    if !node.children.is_empty() {
        out.push(node.id);
        for child in &node.children {
            collect_container_ids(child, out);
        }
    }
}

fn flatten_expanded(
    node: &TreeNode,
    depth: usize,
    expanded_ids: &HashSet<usize>,
    out: &mut Vec<FlatTreeRow>,
) {
    let has_children = !node.children.is_empty();
    let is_expanded = has_children && expanded_ids.contains(&node.id);
    out.push(FlatTreeRow {
        id: node.id,
        depth,
        has_children,
        is_expanded,
        is_match: false,
        display_label: node.display_label.clone(),
        value_preview: node.value_preview.clone(),
        kind: node.kind,
        path: node.path.clone(),
        copy_value: node.copy_value.clone(),
        byte_offset: node.byte_offset,
        byte_end: node.byte_end,
        badge: node.badge.clone(),
    });
    if is_expanded {
        for child in &node.children {
            flatten_expanded(child, depth + 1, expanded_ids, out);
        }
    }
}

fn node_matches_query(node: &TreeNode, query: &str) -> bool {
    node.display_label.to_lowercase().contains(query)
        || node
            .value_preview
            .as_deref()
            .is_some_and(|v| v.to_lowercase().contains(query))
        || node.path.to_lowercase().contains(query)
}

fn flatten_filtered(
    node: &TreeNode,
    depth: usize,
    query: &str,
    out: &mut Vec<FlatTreeRow>,
    match_count: &mut usize,
) -> bool {
    let self_matches = node_matches_query(node, query);
    let has_children = !node.children.is_empty();
    let insert_idx = out.len();
    out.push(FlatTreeRow {
        id: node.id,
        depth,
        has_children,
        is_expanded: false,
        is_match: self_matches,
        display_label: node.display_label.clone(),
        value_preview: node.value_preview.clone(),
        kind: node.kind,
        path: node.path.clone(),
        copy_value: node.copy_value.clone(),
        byte_offset: node.byte_offset,
        byte_end: node.byte_end,
        badge: node.badge.clone(),
    });

    let mut any_child_matched = false;
    for child in &node.children {
        if flatten_filtered(child, depth + 1, query, out, match_count) {
            any_child_matched = true;
        }
    }

    if !self_matches && !any_child_matched {
        out.truncate(insert_idx);
        return false;
    }

    if self_matches {
        *match_count += 1;
    }
    if any_child_matched {
        out[insert_idx].is_expanded = true;
    }
    true
}

fn find_node_by_id<'a>(node: &'a TreeNode, id: usize) -> Option<&'a TreeNode> {
    if node.id == id {
        return Some(node);
    }
    for child in &node.children {
        if let Some(found) = find_node_by_id(child, id) {
            return Some(found);
        }
    }
    None
}

fn find_containing_path(
    node: &TreeNode,
    byte_offset: usize,
    cur: &mut Vec<usize>,
    best: &mut Vec<usize>,
) -> bool {
    let end = node.byte_end.max(node.byte_offset);
    let contains = byte_offset >= node.byte_offset && byte_offset <= end;
    cur.push(node.id);
    let mut child_matched = false;
    for child in &node.children {
        if find_containing_path(child, byte_offset, cur, best) {
            child_matched = true;
        }
    }
    if !child_matched && contains && cur.len() >= best.len() {
        *best = cur.clone();
    }
    cur.pop();
    contains || child_matched
}

fn find_closest_preceding_path(
    node: &TreeNode,
    byte_offset: usize,
    cur: &mut Vec<usize>,
    best_path: &mut Vec<usize>,
    best_off: &mut Option<usize>,
) {
    cur.push(node.id);
    if node.byte_offset <= byte_offset {
        let is_better = best_off.is_none_or(|prev| {
            node.byte_offset > prev || (node.byte_offset == prev && cur.len() >= best_path.len())
        });
        if is_better {
            *best_off = Some(node.byte_offset);
            *best_path = cur.clone();
        }
    }
    for child in &node.children {
        find_closest_preceding_path(child, byte_offset, cur, best_path, best_off);
    }
    cur.pop();
}

fn subtree_has_match(node: &TreeNode, target_id: usize, query: &str) -> bool {
    let Some(target) = find_node_by_id(node, target_id) else {
        return false;
    };
    fn any_match(n: &TreeNode, q: &str) -> bool {
        node_matches_query(n, q) || n.children.iter().any(|c| any_match(c, q))
    }
    any_match(target, query)
}

#[allow(clippy::too_many_arguments)]
fn render_tree_row(
    ui: &mut egui::Ui,
    row_idx: usize,
    row: &FlatTreeRow,
    prev_row: Option<&FlatTreeRow>,
    is_last_row: bool,
    row_h: f32,
    is_selected: bool,
    has_filter: bool,
    menu_ctx: StructuredMenuContext,
    diff: Option<&SourceDiffIndex>,
    palette: &ThemePalette,
    zoom: ZoomState,
    i18n: &I18n,
    tree_cmd: &mut Option<TreeUiCmd>,
    new_selected: &mut Option<usize>,
    actions: &mut Vec<StructuredPreviewAction>,
) {
    let avail_w = ui.available_width().max(1.0);
    let (row_rect, _) = ui.allocate_exact_size(Vec2::new(avail_w, row_h), Sense::hover());
    if !ui.is_rect_visible(row_rect) {
        return;
    }
    let row_resp = ui.interact(
        row_rect,
        ui.scope_id().with(("mymd_tree_row", row.id)),
        Sense::click(),
    );

    // Compute per-row diff kind (Added / Modified) and deletion indicator.
    let (diff_kind, diff_full_tint, del_above, del_below) = if let Some(d) = diff {
        let full = d.status_for_byte_range(row.byte_offset, row.byte_end);
        let (start_line, end_line) = d.line_span_for_bytes(row.byte_offset, row.byte_end);
        let head = d.status_for_line(start_line);
        let (kind, full_tint, inside_del) = if !row.has_children {
            (full.kind, full.kind != LineDiffKind::Unchanged, full.has_deleted)
        } else if full.kind == LineDiffKind::Added {
            (LineDiffKind::Added, true, false)
        } else if head != LineDiffKind::Unchanged {
            (head, true, !row.is_expanded && full.has_deleted)
        } else if !row.is_expanded && full.kind != LineDiffKind::Unchanged {
            (LineDiffKind::Modified, true, full.has_deleted)
        } else if row.is_expanded && full.kind != LineDiffKind::Unchanged {
            (LineDiffKind::Modified, false, false)
        } else {
            (LineDiffKind::Unchanged, false, !row.is_expanded && full.has_deleted)
        };

        let above = if let Some(prev) = prev_row {
            let (prev_start, prev_end) = d.line_span_for_bytes(prev.byte_offset, prev.byte_end);
            if prev.depth < row.depth {
                // `prev` is the parent container; catch deletions before the first child.
                d.has_deletion_in_line_range(prev_start + 1, start_line)
            } else if prev.byte_end <= row.byte_offset {
                // Sibling or end-of-previous-subtree -> catch deletions in the gap.
                d.has_deletion_in_line_range(prev_end + 1, start_line)
            } else {
                false
            }
        } else {
            d.has_deletion_in_line_range(0, start_line)
        };
        let trailing_del = is_last_row && d.has_deletion_at_or_after(end_line + 1);
        (kind, full_tint, above, inside_del || trailing_del)
    } else {
        (LineDiffKind::Unchanged, false, false, false)
    };

    let hovered = ui.rect_contains_pointer(row_rect);
    let base_bg = if is_selected {
        Some(blend_color(
            palette.preview.bg.to_color32(),
            palette.ui.accent.to_color32(),
            0.22,
        ))
    } else if hovered {
        Some(palette.ui.hover_bg.to_color32())
    } else if row.is_match {
        Some(blend_color(
            palette.preview.bg.to_color32(),
            palette.ui.accent.to_color32(),
            0.14,
        ))
    } else if row_idx % 2 == 1 {
        Some(palette.preview.table_stripe_bg.to_color32())
    } else {
        None
    };

    if let Some(bg) = base_bg {
        ui.painter().rect_filled(row_rect, CornerRadius::ZERO, bg);
    }
    let pattern_anchor = Pos2::new(row_rect.left(), row_rect.top() - (row_idx as f32) * row_h);
    if diff_full_tint
        && let Some(shape) =
            diff_bg_pattern_shape(ui.ctx(), row_rect, pattern_anchor, diff_kind, palette)
    {
        ui.painter().add(shape);
    }
    if diff_kind != LineDiffKind::Unchanged {
        let bar_w = if diff_full_tint { 5.0 } else { 2.5 };
        let bar_x = if is_selected {
            row_rect.left() + 3.5
        } else {
            row_rect.left()
        };
        let bar = Rect::from_min_size(Pos2::new(bar_x, row_rect.top()), Vec2::new(bar_w, row_h));
        paint_diff_bar(ui.painter(), bar, pattern_anchor, diff_kind, palette);
    }
    if is_selected {
        let bar = Rect::from_min_size(row_rect.min, Vec2::new(3.0, row_h));
        ui.painter()
            .rect_filled(bar, CornerRadius::ZERO, palette.ui.accent.to_color32());
    }
    if del_above {
        paint_diff_deletion_ribbon(
            ui.painter(),
            row_rect.left(),
            row_rect.right(),
            row_rect.top(),
            Some(row_rect.left()),
            palette,
        );
    }
    if del_below {
        paint_diff_deletion_ribbon(
            ui.painter(),
            row_rect.left(),
            row_rect.right(),
            row_rect.bottom() - 1.5,
            Some(row_rect.left()),
            palette,
        );
    }

    let left_pad = zoom.scaled(8.0).round();
    let indent_step = zoom.scaled(16.0).round().max(12.0);
    let guide_color = palette.ui.border.to_color32();

    for d in 0..row.depth {
        let gx = row_rect.left() + left_pad + (d as f32 + 0.5) * indent_step;
        ui.painter()
            .vline(gx, row_rect.top()..=row_rect.bottom(), Stroke::new(1.0, guide_color));
    }

    let mut x = row_rect.left() + left_pad + row.depth as f32 * indent_step;
    let mut tri_clicked = false;
    let tri_rect = Rect::from_min_size(
        Pos2::new(x, row_rect.top()),
        Vec2::new(indent_step, row_h),
    );
    if row.has_children {
        let tri_resp = ui.interact(
            tri_rect,
            ui.scope_id().with(("mymd_tree_tri", row.id)),
            Sense::click(),
        );
        let tri_color = if tri_resp.hovered() {
            palette.ui.text_primary.to_color32()
        } else {
            palette.ui.text_muted.to_color32()
        };
        paint_disclosure_triangle(
            ui.painter(),
            tri_rect.center(),
            zoom.scaled(4.0).clamp(3.0, 7.0),
            row.is_expanded,
            tri_color,
        );
        if tri_resp.clicked() {
            *tree_cmd = Some(TreeUiCmd::ToggleNode(row.id));
            tri_clicked = true;
        }
    }
    x += indent_step + zoom.scaled(2.0).round();

    // Kind dot
    let dot_r = zoom.scaled(3.2).clamp(2.4, 5.0);
    let dot_color = value_kind_color(row.kind, palette);
    ui.painter().circle_filled(
        Pos2::new(x + dot_r, row_rect.center().y),
        dot_r,
        dot_color,
    );
    x += dot_r * 2.0 + zoom.scaled(6.0).round();

    // Reserve space for hover copy mini-buttons on the right.
    let ui_dir = i18n.direction();
    let mut text_right_limit = row_rect.right() - zoom.scaled(8.0).round();
    let mut copy_btn_clicked = false;
    if hovered {
        let btn_h = (row_h - zoom.scaled(6.0)).max(14.0);
        let btn_font = scaled_font(zoom, 10.5);
        let path_label = i18n.t("tree.btn_path");
        let val_label = i18n.t("tree.btn_val");
        let measure_btn_w = |ui: &egui::Ui, text: &str, min_base: f32| -> f32 {
            let tw = ui_galley(
                ui,
                text,
                FontId::new(btn_font, FontFamily::Proportional),
                Color32::WHITE,
                ui_dir,
            )
            .size()
            .x;
            (tw + zoom.scaled(12.0)).max(zoom.scaled(min_base)).ceil()
        };
        let val_w = measure_btn_w(ui, val_label, 32.0);
        let path_w = measure_btn_w(ui, path_label, 38.0);
        let gap = zoom.scaled(4.0).round();
        let pad_r = zoom.scaled(6.0).round();

        let val_rect = Rect::from_min_size(
            Pos2::new(row_rect.right() - pad_r - val_w, row_rect.center().y - btn_h * 0.5),
            Vec2::new(val_w, btn_h),
        );
        let path_rect = Rect::from_min_size(
            Pos2::new(val_rect.left() - gap - path_w, row_rect.center().y - btn_h * 0.5),
            Vec2::new(path_w, btn_h),
        );

        if paint_mini_button(
            ui,
            path_rect,
            path_label,
            btn_font,
            palette,
            ui_dir,
            ("tree_path", row.id),
        ) {
            actions.push(StructuredPreviewAction::CopyText {
                label: i18n.t("tree.label_path").to_owned(),
                text: row.path.clone(),
            });
            copy_btn_clicked = true;
        }
        if paint_mini_button(
            ui,
            val_rect,
            val_label,
            btn_font,
            palette,
            ui_dir,
            ("tree_val", row.id),
        ) {
            actions.push(StructuredPreviewAction::CopyText {
                label: i18n.t("tree.label_value").to_owned(),
                text: row.copy_value.clone(),
            });
            copy_btn_clicked = true;
        }

        text_right_limit = path_rect.left() - zoom.scaled(6.0).round();
    }

    if text_right_limit > x + 8.0 {
        let font_sz = scaled_font(zoom, 12.5);
        let data_family = preview_data_family(ui);
        let label_color = match row.kind {
            ValueKind::Object
            | ValueKind::Array
            | ValueKind::XmlElement
            | ValueKind::CsvRoot
            | ValueKind::CsvRow => palette.editor.heading.to_color32(),
            ValueKind::XmlComment | ValueKind::XmlProcessingInstruction => {
                palette.editor.blockquote.to_color32()
            }
            _ => palette.ui.text_primary.to_color32(),
        };

        let badge_w = if let Some(badge) = row.badge.as_deref() {
            let badge_galley = ui.fonts_mut(|f| {
                f.layout_no_wrap(
                    badge.to_owned(),
                    FontId::new(scaled_font(zoom, 10.5), FontFamily::Monospace),
                    palette.ui.text_muted.to_color32(),
                )
            });
            badge_galley.size().x + zoom.scaled(12.0).round()
        } else {
            0.0
        };

        let avail_text_w = (text_right_limit - x - badge_w).max(8.0);
        let text_clip = Rect::from_min_max(
            Pos2::new(x, row_rect.top()),
            Pos2::new(text_right_limit, row_rect.bottom()),
        );
        let has_rtl_data = bidi::contains_rtl_char(&row.display_label)
            || row
                .value_preview
                .as_deref()
                .is_some_and(bidi::contains_rtl_char);

        let text_w = if has_rtl_data {
            // Keep `key: value` strictly LTR while shaping Arabic/Hebrew keys or string values
            // individually via `ui_galley`.
            let data_font = FontId::new(font_sz, data_family);
            let label_dir = if bidi::contains_rtl_char(&row.display_label) {
                TextDir::Rtl
            } else {
                TextDir::Ltr
            };
            let label_galley = ui_galley(ui, &row.display_label, data_font.clone(), label_color, label_dir);
            let mut cur_x = x;
            let clip_painter = ui.painter().with_clip_rect(ui.clip_rect().intersect(text_clip));
            let label_w = label_galley.size().x;
            clip_painter.galley(
                Pos2::new(cur_x, row_rect.center().y - label_galley.size().y * 0.5),
                label_galley,
                label_color,
            );
            cur_x += label_w;
            if let Some(val_preview) = row.value_preview.as_deref() {
                let sep_color = palette.ui.text_muted.to_color32();
                let sep_galley = ui_galley(ui, ": ", data_font.clone(), sep_color, TextDir::Ltr);
                let sep_w = sep_galley.size().x;
                clip_painter.galley(
                    Pos2::new(cur_x, row_rect.center().y - sep_galley.size().y * 0.5),
                    sep_galley,
                    sep_color,
                );
                cur_x += sep_w;

                let val_dir = if bidi::contains_rtl_char(val_preview) {
                    TextDir::Rtl
                } else {
                    TextDir::Ltr
                };
                let val_galley = ui_galley(ui, val_preview, data_font, dot_color, val_dir);
                let val_w = val_galley.size().x;
                clip_painter.galley(
                    Pos2::new(cur_x, row_rect.center().y - val_galley.size().y * 0.5),
                    val_galley,
                    dot_color,
                );
                cur_x += val_w;
            }
            cur_x - x
        } else {
            let mut job = LayoutJob::default();
            job.append(
                &row.display_label,
                0.0,
                TextFormat {
                    font_id: FontId::new(font_sz, data_family.clone()),
                    color: label_color,
                    ..Default::default()
                },
            );
            if let Some(val_preview) = row.value_preview.as_deref() {
                job.append(
                    ": ",
                    0.0,
                    TextFormat {
                        font_id: FontId::new(font_sz, data_family.clone()),
                        color: palette.ui.text_muted.to_color32(),
                        ..Default::default()
                    },
                );
                job.append(
                    val_preview,
                    0.0,
                    TextFormat {
                        font_id: FontId::new(font_sz, data_family.clone()),
                        color: dot_color,
                        ..Default::default()
                    },
                );
            }
            job.wrap.max_width = avail_text_w;
            job.wrap.max_rows = 1;
            job.wrap.break_anywhere = true;

            let galley = ui.fonts_mut(|f| f.layout_job(job));
            let w = galley.size().x;
            let text_pos = Pos2::new(x, row_rect.center().y - galley.size().y * 0.5);
            ui.painter()
                .with_clip_rect(ui.clip_rect().intersect(text_clip))
                .galley(text_pos, galley, palette.ui.text_primary.to_color32());
            w
        };

        if let Some(badge) = row.badge.as_deref() {
            let bx = x + text_w.min(avail_text_w) + zoom.scaled(6.0).round();
            if bx + zoom.scaled(16.0) < text_right_limit {
                let badge_font = FontId::new(scaled_font(zoom, 10.5), FontFamily::Monospace);
                let bgalley = ui.fonts_mut(|f| {
                    f.layout_no_wrap(
                        badge.to_owned(),
                        badge_font,
                        palette.ui.text_muted.to_color32(),
                    )
                });
                let pad_x = zoom.scaled(5.0).round();
                let pill_w = (bgalley.size().x + pad_x * 2.0).min(text_right_limit - bx);
                let pill_h = (bgalley.size().y + zoom.scaled(3.0)).min(row_h - 4.0);
                let pill_rect = Rect::from_min_size(
                    Pos2::new(bx, row_rect.center().y - pill_h * 0.5),
                    Vec2::new(pill_w, pill_h),
                );
                let pill_bg = blend_color(
                    palette.ui.bg_elevated.to_color32(),
                    dot_color,
                    0.10,
                );
                ui.painter().rect(
                    pill_rect,
                    CornerRadius::same(4),
                    pill_bg,
                    Stroke::new(1.0, palette.ui.border.to_color32()),
                    egui::StrokeKind::Inside,
                );
                let text_p = Pos2::new(
                    pill_rect.left() + pad_x,
                    pill_rect.center().y - bgalley.size().y * 0.5,
                );
                ui.painter()
                    .with_clip_rect(ui.clip_rect().intersect(pill_rect))
                    .galley(text_p, bgalley, palette.ui.text_muted.to_color32());
            }
        }
    }

    if row_resp.clicked() && !tri_clicked && !copy_btn_clicked {
        *new_selected = Some(row.id);
        actions.push(StructuredPreviewAction::JumpToByte(row.byte_offset));
    }

    if row_resp.secondary_clicked() {
        *new_selected = Some(row.id);
    }

    row_resp.context_menu(|ui| {
        ui.set_min_width(195.0);
        if ui
            .button(ui_menu_text(ui, i18n.t("tree.copy_value"), ui_dir))
            .clicked()
        {
            actions.push(StructuredPreviewAction::CopyText {
                label: i18n.t("tree.label_value").to_owned(),
                text: row.copy_value.clone(),
            });
            ui.close();
        }
        if ui
            .button(ui_menu_text(ui, i18n.t("tree.copy_path"), ui_dir))
            .clicked()
        {
            actions.push(StructuredPreviewAction::CopyText {
                label: i18n.t("tree.label_path").to_owned(),
                text: row.path.clone(),
            });
            ui.close();
        }
        if ui
            .button(ui_menu_text(ui, i18n.t("tree.copy_key_label"), ui_dir))
            .clicked()
        {
            actions.push(StructuredPreviewAction::CopyText {
                label: i18n.t("tree.label_key").to_owned(),
                text: row.display_label.clone(),
            });
            ui.close();
        }
        if ui
            .button(ui_menu_text(ui, i18n.t("tree.jump_to_source"), ui_dir))
            .clicked()
        {
            actions.push(StructuredPreviewAction::JumpToByte(row.byte_offset));
            ui.close();
        }
        if row.has_children {
            ui.separator();
            let toggle_label = if row.is_expanded {
                i18n.t("tree.collapse_node")
            } else {
                i18n.t("tree.expand_node")
            };
            if ui.button(ui_menu_text(ui, toggle_label, ui_dir)).clicked() {
                *tree_cmd = Some(TreeUiCmd::ToggleNode(row.id));
                ui.close();
            }
            if ui
                .button(ui_menu_text(ui, i18n.t("tree.expand_subtree"), ui_dir))
                .clicked()
            {
                *tree_cmd = Some(TreeUiCmd::ExpandSubtree(row.id));
                ui.close();
            }
            if ui
                .button(ui_menu_text(ui, i18n.t("tree.collapse_subtree"), ui_dir))
                .clicked()
            {
                *tree_cmd = Some(TreeUiCmd::CollapseSubtree(row.id));
                ui.close();
            }
        }
        ui.separator();
        if ui
            .button(ui_menu_text(ui, i18n.t("tree.expand_all"), ui_dir))
            .clicked()
        {
            *tree_cmd = Some(TreeUiCmd::ExpandAll);
            ui.close();
        }
        if ui
            .button(ui_menu_text(ui, i18n.t("tree.collapse_all"), ui_dir))
            .clicked()
        {
            *tree_cmd = Some(TreeUiCmd::CollapseAll);
            ui.close();
        }
        if has_filter
            && ui
                .button(ui_menu_text(ui, i18n.t("tree.clear_filter_menu"), ui_dir))
                .clicked()
        {
            *tree_cmd = Some(TreeUiCmd::ClearFilter);
            ui.close();
        }
        render_structured_common_menu_items(ui, menu_ctx, true, i18n, actions);
    });
}

fn paint_disclosure_triangle(
    painter: &egui::Painter,
    center: Pos2,
    radius: f32,
    expanded: bool,
    color: Color32,
) {
    let pts = if expanded {
        vec![
            Pos2::new(center.x - radius, center.y - radius * 0.55),
            Pos2::new(center.x + radius, center.y - radius * 0.55),
            Pos2::new(center.x, center.y + radius * 0.75),
        ]
    } else {
        vec![
            Pos2::new(center.x - radius * 0.55, center.y - radius),
            Pos2::new(center.x + radius * 0.75, center.y),
            Pos2::new(center.x - radius * 0.55, center.y + radius),
        ]
    };
    painter.add(egui::Shape::convex_polygon(pts, color, Stroke::NONE));
}

fn paint_mini_button(
    ui: &mut egui::Ui,
    rect: Rect,
    label: &str,
    font_size: f32,
    palette: &ThemePalette,
    ui_dir: TextDir,
    id_salt: (&str, usize),
) -> bool {
    let resp = ui.interact(rect, ui.scope_id().with(id_salt), Sense::click());
    let bg = if resp.hovered() {
        palette.ui.accent.to_color32()
    } else {
        palette.ui.bg_elevated.to_color32()
    };
    let fg = if resp.hovered() {
        palette.ui.accent_text.to_color32()
    } else {
        palette.ui.text_primary.to_color32()
    };
    ui.painter().rect(
        rect,
        CornerRadius::same(3),
        bg,
        Stroke::new(1.0, palette.ui.border.to_color32()),
        egui::StrokeKind::Inside,
    );
    let galley = ui_galley(
        ui,
        label,
        FontId::new(font_size, FontFamily::Proportional),
        fg,
        ui_dir,
    );
    let pos = Pos2::new(
        rect.center().x - galley.size().x * 0.5,
        rect.center().y - galley.size().y * 0.5,
    );
    ui.painter().galley(pos, galley, fg);
    resp.clicked()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::ThemeRegistry;

    fn sample_tree() -> TreeNode {
        TreeNode {
            id: 1,
            key: None,
            display_label: "root".to_owned(),
            value_preview: None,
            kind: ValueKind::Object,
            path: "$".to_owned(),
            copy_value: "{}".to_owned(),
            byte_offset: 0,
            byte_end: 60,
            badge: Some("{2}".to_owned()),
            children: vec![
                TreeNode {
                    id: 2,
                    key: Some("server".to_owned()),
                    display_label: "server".to_owned(),
                    value_preview: None,
                    kind: ValueKind::Object,
                    path: "$.server".to_owned(),
                    copy_value: "{\"port\":8080}".to_owned(),
                    byte_offset: 10,
                    byte_end: 30,
                    badge: Some("{1}".to_owned()),
                    children: vec![TreeNode {
                        id: 3,
                        key: Some("port".to_owned()),
                        display_label: "port".to_owned(),
                        value_preview: Some("8080".to_owned()),
                        kind: ValueKind::Number,
                        path: "$.server.port".to_owned(),
                        copy_value: "8080".to_owned(),
                        byte_offset: 20,
                        byte_end: 24,
                        badge: None,
                        children: Vec::new(),
                    }],
                },
                TreeNode {
                    id: 4,
                    key: Some("tags".to_owned()),
                    display_label: "tags".to_owned(),
                    value_preview: None,
                    kind: ValueKind::Array,
                    path: "$.tags".to_owned(),
                    copy_value: "[\"rust\"]".to_owned(),
                    byte_offset: 35,
                    byte_end: 55,
                    badge: Some("[1]".to_owned()),
                    children: vec![TreeNode {
                        id: 5,
                        key: Some("[0]".to_owned()),
                        display_label: "[0]".to_owned(),
                        value_preview: Some("\"rust\"".to_owned()),
                        kind: ValueKind::String,
                        path: "$.tags[0]".to_owned(),
                        copy_value: "rust".to_owned(),
                        byte_offset: 45,
                        byte_end: 51,
                        badge: None,
                        children: Vec::new(),
                    }],
                },
            ],
        }
    }

    #[test]
    fn auto_expands_root_and_depth_one_and_filters_with_ancestors() {
        let root = sample_tree();
        let mut state = TreeViewState::default();
        state.sync_document(Some(&root), 1);
        state.rebuild_flat_rows_if_needed(Some(&root));

        // Root (1), server (2), port (3), tags (4), [0] (5) are all visible initially.
        assert_eq!(state.flat_rows.len(), 5);

        // Collapse all, then filter for "8080" -> must auto-include root + server + port!
        state.expanded_ids.clear();
        state.layout_dirty = true;
        state.rebuild_flat_rows_if_needed(Some(&root));
        assert_eq!(state.flat_rows.len(), 1);

        state.search_query = "8080".to_owned();
        state.rebuild_flat_rows_if_needed(Some(&root));
        let labels: Vec<&str> = state
            .flat_rows
            .iter()
            .map(|r| r.display_label.as_str())
            .collect();
        assert_eq!(labels, vec!["root", "server", "port"]);
        assert_eq!(state.match_count, 1);
        assert!(state.flat_rows[0].is_expanded);
        assert!(state.flat_rows[1].is_expanded);
        assert!(state.flat_rows[2].is_match);
    }

    #[test]
    fn headless_tree_view_renders_cleanly() {
        let root = sample_tree();
        let mut state = TreeViewState::default();
        let registry = ThemeRegistry::new_with_builtins();
        let palette = registry.get("one-dark").clone();
        let ctx = egui::Context::default();
        let menu_ctx = StructuredMenuContext {
            file_type: crate::model::FileType::Json,
            structured_mode: crate::model::StructuredViewMode::Tree,
            view_mode: crate::model::ViewMode::Split,
            csv_delimiter: crate::model::CsvDelimiter::Auto,
            csv_has_header: true,
        };
        let i18n = I18n::default();
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            let actions = state.show(ui, Some(&root), 1, menu_ctx, None, &palette, ZoomState::default(), &i18n);
            assert!(actions.is_empty());
        });
        assert!(!output.shapes.is_empty());
        output.textures_delta.clear();

        // Editor -> Tree reveal expands collapsed ancestors and selects deepest node.
        state.expanded_ids.clear();
        assert!(state.reveal_byte_offset(Some(&root), 22));
        assert_eq!(state.selected_node_id, Some(3));
        assert!(state.expanded_ids.contains(&1));
        assert!(state.expanded_ids.contains(&2));
    }
}
