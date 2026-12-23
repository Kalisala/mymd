use std::collections::hash_map::DefaultHasher;
use std::collections::{HashMap, HashSet, VecDeque};
use std::hash::{Hash, Hasher};

use egui::emath::TSTransform;
use egui::epaint::{CubicBezierShape, TextShape};
use egui::{
    Align, Color32, CornerRadius, FontFamily, FontId, Layout, Margin, Pos2, Rect, RichText, Sense,
    Stroke, TextFormat, Vec2,
};

use crate::bidi;
use crate::editor::diff::{
    LineDiffKind, SourceDiffIndex, blend_diff_bg, diff_bar_color, diff_bg_pattern_shape,
    diff_delete_color, paint_diff_bar, paint_diff_deletion_ribbon,
};
use crate::i18n::I18n;
use crate::model::{StructuredPreviewAction, ThemePalette, ZoomState};
use crate::structured::model::{DiagramBadgeKind, DiagramGraph, DiagramNode, StructuredMenuContext};
use crate::structured::{
    blend_color, preview_data_family, preview_prose_family, render_structured_common_menu_items,
    scaled_font, value_kind_color,
};
use crate::toolbar::{ui_galley, ui_menu_text, ui_widget_text, with_tooltip};

const COL_GAP: f32 = 64.0;
const ROW_GAP: f32 = 16.0;
const MAX_CARD_PROPS: usize = 14;
pub(crate) const DIAGRAM_WINDOW_MAX_NODES: usize = 600;
const FOCUS_SIBLING_RESERVE: usize = 16;
const MIN_CANVAS_ZOOM: f32 = 0.25;
const MAX_CANVAS_ZOOM: f32 = 3.0;
const TEXT_RASTER_SCALE: f32 = 2.0;
const BASE_TITLE_FONT: f32 = 12.0;
const BASE_BADGE_FONT: f32 = 10.0;
const BASE_PROP_FONT: f32 = 11.0;
const BASE_FOOTER_FONT: f32 = 10.5;
const BASE_BTN_FONT: f32 = 10.0;

#[derive(Debug, Clone)]
pub(crate) struct CardLayout {
    pub node_idx: usize,
    pub rect: Rect,
    pub header_h: f32,
    pub prop_row_h: f32,
    pub visible_props: usize,
    pub overflow_props: usize,
    pub pad_x: f32,
    pub window_hidden_children: usize,
}

impl CardLayout {
    pub fn header_center_y(&self) -> f32 {
        self.rect.top() + self.header_h * 0.5
    }

    pub fn prop_center_y(&self, prop_idx: usize) -> f32 {
        if prop_idx < self.visible_props {
            self.rect.top()
                + self.header_h
                + (prop_idx as f32 + 0.5) * self.prop_row_h
        } else if self.overflow_props > 0 {
            self.rect.bottom() - self.prop_row_h * 0.5
        } else {
            self.rect.center().y
        }
    }
}

#[derive(Debug)]
pub(crate) struct DiagramLayout {
    pub cards: HashMap<usize, CardLayout>,
    pub ordered_ids: Vec<usize>,
    pub visible_edge_indices: Vec<usize>,
    pub bounds: Rect,
}

impl Default for DiagramLayout {
    fn default() -> Self {
        Self {
            cards: HashMap::new(),
            ordered_ids: Vec::new(),
            visible_edge_indices: Vec::new(),
            bounds: Rect::NOTHING,
        }
    }
}

#[derive(Debug)]
pub struct DiagramViewState {
    pan: Vec2,
    canvas_zoom: f32,
    collapsed_nodes: HashSet<usize>,
    selected_node: Option<usize>,
    selected_prop_idx: Option<usize>,
    context_prop_idx: Option<usize>,
    focus_node: Option<usize>,
    active_window: Option<HashSet<usize>>,
    cached_parent_of: HashMap<usize, usize>,
    cached_id_to_idx: HashMap<usize, usize>,
    pending_fit: bool,
    pending_center_node: Option<usize>,
    cached_doc_version: Option<u64>,
    cached_layout_key: Option<(u64, u64, Option<usize>)>,
    layout: DiagramLayout,
}

impl Default for DiagramViewState {
    fn default() -> Self {
        Self {
            pan: Vec2::ZERO,
            canvas_zoom: 1.0,
            collapsed_nodes: HashSet::new(),
            selected_node: None,
            selected_prop_idx: None,
            context_prop_idx: None,
            focus_node: None,
            active_window: None,
            cached_parent_of: HashMap::new(),
            cached_id_to_idx: HashMap::new(),
            pending_fit: true,
            pending_center_node: None,
            cached_doc_version: None,
            cached_layout_key: None,
            layout: DiagramLayout::default(),
        }
    }
}

impl DiagramViewState {
    fn ensure_index_cache(&mut self, graph: &DiagramGraph) {
        if self.cached_id_to_idx.len() == graph.nodes.len()
            && self.cached_parent_of.len() == graph.edges.len()
        {
            return;
        }
        self.cached_id_to_idx = graph
            .nodes
            .iter()
            .enumerate()
            .map(|(idx, n)| (n.id, idx))
            .collect();
        self.cached_parent_of = graph
            .edges
            .iter()
            .map(|e| (e.to_node, e.from_node))
            .collect();
    }

    fn focus_on_node(&mut self, graph: &DiagramGraph, node_id: usize) {
        self.ensure_index_cache(graph);
        self.focus_node = Some(node_id);
        self.selected_node = Some(node_id);
        self.selected_prop_idx = None;
        // Uncollapse the focused node and its ancestors so its neighborhood is immediately visible.
        self.collapsed_nodes.remove(&node_id);
        let mut cur = node_id;
        let mut hops = 0usize;
        while let Some(&parent_id) = self.cached_parent_of.get(&cur) {
            self.collapsed_nodes.remove(&parent_id);
            cur = parent_id;
            hops += 1;
            if hops > 256 {
                break;
            }
        }
        self.cached_layout_key = None;
        self.pending_center_node = Some(node_id);
        self.pending_fit = false;
    }

    pub fn reveal_byte_offset(&mut self, graph: &DiagramGraph, byte_offset: usize) -> bool {
        if graph.nodes.is_empty() {
            return false;
        }
        self.ensure_index_cache(graph);
        let parent_of = &self.cached_parent_of;

        // Compute depth of each node from root for tie-breaking deepest match.
        let depth_of = |mut id: usize| -> usize {
            let mut d = 0usize;
            while let Some(&p) = parent_of.get(&id) {
                d += 1;
                id = p;
                if d > 256 {
                    break;
                }
            }
            d
        };

        let mut best_contain: Option<(usize, usize, usize)> = None; // (depth, span, node_id)
        let mut best_prec: Option<(usize, usize, usize)> = None; // (byte_offset, depth, node_id)

        for node in &graph.nodes {
            let end = node.byte_end.max(node.byte_offset);
            let d = depth_of(node.id);
            if byte_offset >= node.byte_offset && byte_offset <= end && end > node.byte_offset {
                let span = end - node.byte_offset;
                let better = match best_contain {
                    None => true,
                    Some((bd, bs, _)) => d > bd || (d == bd && span < bs),
                };
                if better {
                    best_contain = Some((d, span, node.id));
                }
            }
            if node.byte_offset <= byte_offset {
                let better = match best_prec {
                    None => true,
                    Some((bo, bd, _)) => node.byte_offset > bo || (node.byte_offset == bo && d > bd),
                };
                if better {
                    best_prec = Some((node.byte_offset, d, node.id));
                }
            }
        }

        let Some(target_id) = best_contain.map(|t| t.2).or_else(|| best_prec.map(|t| t.2)) else {
            return false;
        };

        // If the graph is dynamically windowed and the target lies outside the current window,
        // refocus the 600-node window around target_id so it is loaded and centered.
        if graph.nodes.len() > DIAGRAM_WINDOW_MAX_NODES
            && !self
                .active_window
                .as_ref()
                .is_some_and(|w| w.contains(&target_id))
        {
            self.focus_node = Some(target_id);
            self.cached_layout_key = None;
        }

        // Expand any collapsed ancestors so target card is rendered.
        let mut cur = target_id;
        let mut uncollapsed = false;
        while let Some(&parent_id) = self.cached_parent_of.get(&cur) {
            if self.collapsed_nodes.remove(&parent_id) {
                uncollapsed = true;
            }
            cur = parent_id;
        }
        if uncollapsed {
            self.cached_layout_key = None;
        }

        // Check if cursor also lands on a specific property row inside the matched card.
        let matched_prop = self
            .cached_id_to_idx
            .get(&target_id)
            .and_then(|&idx| graph.nodes.get(idx))
            .and_then(|node| {
                node.props
                    .iter()
                    .enumerate()
                    .filter(|(_, p)| {
                        p.byte_end > p.byte_offset
                            && byte_offset >= p.byte_offset
                            && byte_offset <= p.byte_end
                    })
                    .min_by_key(|(_, p)| p.byte_end - p.byte_offset)
                    .map(|(idx, _)| idx)
            });

        self.selected_node = Some(target_id);
        self.selected_prop_idx = matched_prop;
        self.pending_center_node = Some(target_id);
        self.pending_fit = false;
        true
    }

    #[allow(clippy::too_many_arguments)]
    pub fn show(
        &mut self,
        ui: &mut egui::Ui,
        graph: &DiagramGraph,
        doc_version: u64,
        menu_ctx: StructuredMenuContext,
        diff: Option<&SourceDiffIndex>,
        palette: &ThemePalette,
        zoom: ZoomState,
        i18n: &I18n,
    ) -> Vec<StructuredPreviewAction> {
        let mut actions = Vec::new();

        if self.cached_doc_version != Some(doc_version) {
            self.cached_doc_version = Some(doc_version);
            self.collapsed_nodes.clear();
            self.selected_node = None;
            self.selected_prop_idx = None;
            self.context_prop_idx = None;
            self.focus_node = None;
            self.active_window = None;
            self.cached_parent_of.clear();
            self.cached_id_to_idx.clear();
            self.pending_fit = true;
            self.pending_center_node = None;
            self.cached_layout_key = None;
        }

        let ui_dir = i18n.direction();
        if graph.root.is_none() || graph.nodes.is_empty() {
            if graph.truncated {
                render_window_banner(
                    ui,
                    graph,
                    graph.nodes.len(),
                    &[],
                    false,
                    palette,
                    zoom,
                    i18n,
                );
                ui.add_space(zoom.scaled(4.0).round());
            }
            let resp = ui
                .centered_and_justified(|ui| {
                    ui.label(ui_widget_text(
                        i18n.t("diagram.empty"),
                        FontId::proportional(scaled_font(zoom, 13.0)),
                        palette.ui.text_muted.to_color32(),
                        ui_dir,
                    ));
                })
                .response;
            resp.container_context_menu(|ui| {
                ui.set_min_width(195.0);
                render_structured_common_menu_items(ui, menu_ctx, false, i18n, &mut actions);
            });
            return actions;
        }

        self.ensure_index_cache(graph);
        let is_windowed = graph.nodes.len() > DIAGRAM_WINDOW_MAX_NODES;
        if let Some(f) = self.focus_node
            && !self.cached_id_to_idx.contains_key(&f)
        {
            self.focus_node = None;
        }
        let effective_focus = self.focus_node.or(graph.root);

        let collapsed_hash = hash_set_u64(&self.collapsed_nodes);
        let layout_key = (doc_version, collapsed_hash, effective_focus);
        if self.cached_layout_key != Some(layout_key) {
            self.cached_layout_key = Some(layout_key);
            self.active_window = if is_windowed {
                effective_focus.map(|focus_id| {
                    compute_focus_window(
                        graph,
                        focus_id,
                        DIAGRAM_WINDOW_MAX_NODES,
                        &self.cached_id_to_idx,
                        &self.cached_parent_of,
                    )
                })
            } else {
                None
            };
            let prose_family = preview_prose_family(ui);
            let data_family = preview_data_family(ui);
            self.layout = compute_diagram_layout_windowed(
                graph,
                &self.collapsed_nodes,
                self.active_window.as_ref(),
                ZoomState::default(),
                |text, sz, bold| {
                    let font = FontId::new(
                        sz * TEXT_RASTER_SCALE,
                        if bold {
                            prose_family.clone()
                        } else {
                            data_family.clone()
                        },
                    );
                    ui.fonts_mut(|f| f.layout_no_wrap(text.to_owned(), font, Color32::WHITE))
                        .size()
                        .x
                        / TEXT_RASTER_SCALE
                },
            );
        }

        let mut focus_req: Option<usize> = None;
        let mut reset_focus_req = false;

        if is_windowed || graph.truncated {
            let breadcrumbs = if is_windowed {
                effective_focus
                    .map(|f| build_focus_breadcrumbs(graph, f, &self.cached_id_to_idx, &self.cached_parent_of))
                    .unwrap_or_default()
            } else {
                Vec::new()
            };
            let shown_count = if is_windowed {
                self.active_window
                    .as_ref()
                    .map_or(self.layout.cards.len(), HashSet::len)
            } else {
                graph.nodes.len()
            };
            let has_non_root_focus = is_windowed
                && effective_focus.is_some()
                && effective_focus != graph.root;
            if let Some(action) = render_window_banner(
                ui,
                graph,
                shown_count,
                &breadcrumbs,
                has_non_root_focus,
                palette,
                zoom,
                i18n,
            ) {
                match action {
                    BannerAction::FocusNode(id) => focus_req = Some(id),
                    BannerAction::ResetFocus => reset_focus_req = true,
                }
            }
            ui.add_space(zoom.scaled(4.0).round());
        }

        let avail = ui.available_size().max(Vec2::new(80.0, 80.0));
        let (canvas_rect, canvas_resp) = ui.allocate_exact_size(avail, Sense::click_and_drag());

        if self.pending_fit {
            self.fit_to_rect(canvas_rect, zoom.factor);
            self.pending_fit = false;
        }
        if let Some(center_id) = self.pending_center_node.take() {
            self.center_card_in_rect(center_id, canvas_rect, zoom.factor);
        }

        let hud_rect = compute_hud_rect(ui, canvas_rect, zoom, i18n);
        let pointer_pos = ui.input(|i| i.pointer.hover_pos());
        let pointer_over_hud = pointer_pos.is_some_and(|p| hud_rect.contains(p));

        // Wheel zoom around cursor ONLY when Ctrl/Cmd is NOT held (Ctrl+Wheel stays global ZoomState).
        if !pointer_over_hud && ui.rect_contains_pointer(canvas_rect) {
            let (ctrl_or_cmd, scroll_y) = ui.input(|i| {
                (
                    i.modifiers.ctrl || i.modifiers.command,
                    i.smooth_scroll_delta.y,
                )
            });
            if !ctrl_or_cmd && scroll_y.abs() > 0.0 {
                let factor = (scroll_y * 0.0022).exp().clamp(0.75, 1.35);
                let cursor = pointer_pos.unwrap_or(canvas_rect.center());
                self.zoom_around_point(
                    canvas_rect.left_top(),
                    cursor,
                    self.canvas_zoom * factor,
                    zoom.factor,
                );
            }
        }

        let eff_scale = self.canvas_zoom * zoom.factor;
        let glyph_scale = eff_scale / TEXT_RASTER_SCALE;

        // Paint clipped canvas background + dot grid.
        {
            let painter = ui.painter_at(canvas_rect);
            painter.rect_filled(canvas_rect, CornerRadius::ZERO, palette.preview.bg.to_color32());
            paint_dot_grid(
                &painter,
                canvas_rect,
                self.pan,
                eff_scale,
                palette.ui.border.to_color32(),
            );

            // Edges
            let cull_rect = canvas_rect.expand(40.0);
            let edge_color = blend_color(
                palette.ui.border.to_color32(),
                palette.ui.text_muted.to_color32(),
                0.45,
            );
            let active_edge_color = palette.ui.accent.to_color32();
            let edge_stroke_w = (1.6 * eff_scale).clamp(1.0, 3.0);

            for &edge_idx in &self.layout.visible_edge_indices {
                let edge = &graph.edges[edge_idx];
                let (Some(from_card), Some(to_card)) = (
                    self.layout.cards.get(&edge.from_node),
                    self.layout.cards.get(&edge.to_node),
                ) else {
                    continue;
                };
                let start_world = Pos2::new(
                    from_card.rect.right(),
                    match edge.from_prop_idx {
                        Some(idx) => from_card.prop_center_y(idx),
                        None => from_card.header_center_y(),
                    },
                );
                let end_world = Pos2::new(to_card.rect.left(), to_card.rect.center().y);

                let start_s = world_to_screen(canvas_rect.left_top(), self.pan, eff_scale, start_world);
                let end_s = world_to_screen(canvas_rect.left_top(), self.pan, eff_scale, end_world);

                let dx = (end_s.x - start_s.x).abs().max(26.0 * eff_scale) * 0.5;
                let cp1 = Pos2::new(start_s.x + dx, start_s.y);
                let cp2 = Pos2::new(end_s.x - dx, end_s.y);

                let edge_bounds = Rect::from_two_pos(start_s, end_s)
                    .union(Rect::from_two_pos(cp1, cp2))
                    .expand(6.0);
                if !edge_bounds.intersects(cull_rect) {
                    continue;
                }

                let is_selected_edge = self.selected_node == Some(edge.from_node)
                    || self.selected_node == Some(edge.to_node);
                let color = if is_selected_edge {
                    active_edge_color
                } else {
                    edge_color
                };
                painter.add(CubicBezierShape::from_points_stroke(
                    [start_s, cp1, cp2, end_s],
                    false,
                    Color32::TRANSPARENT,
                    Stroke::new(edge_stroke_w, color),
                ));
                let port_r = (2.6 * eff_scale).clamp(1.5, 4.0);
                painter.circle_filled(start_s, port_r, color);
                painter.circle_filled(end_s, port_r, color);
            }
        }

        // Interactive cards (rendered in canvas clip)
        let cull_rect = canvas_rect.expand(40.0);
        let mut toggle_collapse: Option<usize> = None;
        let mut center_card_req: Option<usize> = None;
        let mut pointer_over_collapse_btn = false;
        let mut pointer_over_copy_btn = false;

        let card_clip = ui.clip_rect().intersect(canvas_rect);
        let mut cards_ui = ui.new_child(
            egui::UiBuilder::new()
                .id_salt("mymd_diagram_cards")
                .max_rect(canvas_rect),
        );
        cards_ui.set_clip_rect(card_clip);

        for &node_id in &self.layout.ordered_ids {
            let Some(card) = self.layout.cards.get(&node_id) else {
                continue;
            };
            let screen_rect = Rect::from_min_max(
                world_to_screen(canvas_rect.left_top(), self.pan, eff_scale, card.rect.min),
                world_to_screen(canvas_rect.left_top(), self.pan, eff_scale, card.rect.max),
            );
            if !screen_rect.intersects(cull_rect) {
                continue;
            }

            let node = &graph.nodes[card.node_idx];
            let is_selected = self.selected_node == Some(node.id);
            let is_collapsed = self.collapsed_nodes.contains(&node.id);

            let card_resp = cards_ui.interact(
                screen_rect,
                cards_ui.scope_id().with(("diagram_card", node.id)),
                Sense::click(),
            );
            let card_hovered = pointer_pos.is_some_and(|p| screen_rect.contains(p)) && !pointer_over_hud;

            let has_window_hidden = !is_collapsed && card.window_hidden_children > 0;
            let card_has_direct_deletion = diff.is_some_and(|d| {
                let (ns, ne) = d.line_span_for_bytes(node.byte_offset, node.byte_end);
                if !d.has_deletion_in_line_range(ns + 1, ne) {
                    return false;
                }
                if is_collapsed || has_window_hidden || node.children.is_empty() {
                    return true;
                }
                // Check if any deletion boundary inside this card lies outside its visible child cards.
                d.line_diff
                    .deleted_boundaries
                    .iter()
                    .copied()
                    .filter(|&b| b > ns && b <= ne)
                    .any(|b| {
                        !node.children.iter().any(|child_id| {
                            self.layout.cards.get(child_id).is_some_and(|cc| {
                                let child = &graph.nodes[cc.node_idx];
                                let (cs, ce) = d.line_span_for_bytes(child.byte_offset, child.byte_end);
                                b > cs && b <= ce
                            })
                        })
                    })
            });
            let card_prose_family = preview_prose_family(&cards_ui);
            let card_data_family = preview_data_family(&cards_ui);
            paint_diagram_card(
                cards_ui.painter(),
                node,
                card,
                screen_rect,
                eff_scale,
                is_selected,
                if is_selected {
                    self.selected_prop_idx
                } else {
                    None
                },
                card_hovered,
                is_collapsed || has_window_hidden,
                card_has_direct_deletion,
                diff,
                palette,
                i18n,
                &card_prose_family,
                &card_data_family,
            );

            let card_border_w = if is_selected { 2.0 } else { 1.0 };

            // Interactive collapse / focus-to-load toggle button on cards with children.
            let mut collapse_clicked = false;
            if !node.children.is_empty() {
                let has_window_hidden = !is_collapsed && card.window_hidden_children > 0;
                let label = if is_collapsed {
                    format!("+{}", node.children.len())
                } else if has_window_hidden {
                    format!("+{}", card.window_hidden_children)
                } else {
                    "−".to_owned()
                };
                let label_galley = layout_diagram_text(
                    cards_ui.painter(),
                    &label,
                    BASE_BTN_FONT,
                    FontFamily::Monospace,
                    Color32::WHITE,
                );
                let label_size = label_galley.size() * glyph_scale;
                let btn_w = (label_size.x + 8.0 * eff_scale).max(18.0 * eff_scale);
                let btn_h = (label_size.y + 4.0 * eff_scale).max(14.0 * eff_scale);
                let btn_rect = Rect::from_center_size(
                    Pos2::new(
                        screen_rect.right() - card_border_w - btn_w * 0.5 - 5.0 * eff_scale,
                        screen_rect.top() + (card.header_h * eff_scale) * 0.5,
                    ),
                    Vec2::new(btn_w, btn_h),
                );
                if pointer_pos.is_some_and(|p| btn_rect.contains(p)) {
                    pointer_over_collapse_btn = true;
                }
                let btn_resp = cards_ui.interact(
                    btn_rect,
                    cards_ui.scope_id().with(("diagram_collapse", node.id)),
                    Sense::click(),
                );
                let btn_resp = if has_window_hidden {
                    let count_str = card.window_hidden_children.to_string();
                    let tip = i18n.tf("diagram.load_more_tooltip", &[("count", &count_str)]);
                    with_tooltip(btn_resp, &tip, ui_dir)
                } else {
                    btn_resp
                };
                let btn_bg = if btn_resp.hovered() {
                    palette.ui.accent.to_color32()
                } else if has_window_hidden {
                    blend_color(
                        palette.ui.bg_toolbar.to_color32(),
                        palette.ui.warning.to_color32(),
                        0.28,
                    )
                } else {
                    palette.ui.bg_toolbar.to_color32()
                };
                let btn_fg = if btn_resp.hovered() {
                    palette.ui.accent_text.to_color32()
                } else {
                    palette.ui.text_primary.to_color32()
                };
                let btn_border = if has_window_hidden {
                    blend_color(
                        palette.ui.border.to_color32(),
                        palette.ui.warning.to_color32(),
                        0.65,
                    )
                } else {
                    palette.ui.border.to_color32()
                };
                cards_ui.painter().rect(
                    btn_rect,
                    CornerRadius::same(4),
                    btn_bg,
                    Stroke::new(1.0, btn_border),
                    egui::StrokeKind::Inside,
                );
                paint_scaled_galley(
                    cards_ui.painter(),
                    Pos2::new(
                        btn_rect.center().x - label_size.x * 0.5,
                        btn_rect.center().y - label_size.y * 0.5,
                    ),
                    label_galley,
                    btn_fg,
                    glyph_scale,
                    true,
                );
                if btn_resp.clicked() {
                    if has_window_hidden {
                        focus_req = Some(node.id);
                    } else {
                        toggle_collapse = Some(node.id);
                    }
                    collapse_clicked = true;
                }
            }

            // Copy path mini-badge on selected or hovered card.
            let mut copy_clicked = false;
            if is_selected || card_hovered {
                let copy_label = i18n.t("diagram.btn_path");
                let copy_galley = if ui_dir.is_rtl() || bidi::contains_rtl_char(copy_label) {
                    let job = bidi::layout_ui_text(
                        copy_label,
                        TextFormat::simple(
                            FontId::new(BASE_BTN_FONT * TEXT_RASTER_SCALE, FontFamily::Proportional),
                            Color32::WHITE,
                        ),
                        ui_dir,
                    );
                    cards_ui.painter().layout_job(job)
                } else {
                    layout_diagram_text(
                        cards_ui.painter(),
                        copy_label,
                        BASE_BTN_FONT,
                        FontFamily::Proportional,
                        Color32::WHITE,
                    )
                };
                let copy_size = copy_galley.size() * glyph_scale;
                let copy_w = copy_size.x + 10.0 * eff_scale;
                let copy_h = copy_size.y + 4.0 * eff_scale;
                let inset = card_border_w + 4.0 * eff_scale;
                if copy_w + inset * 2.0 <= screen_rect.width()
                    && copy_h + inset * 2.0 <= screen_rect.height()
                {
                    let copy_rect = Rect::from_min_size(
                        Pos2::new(
                            screen_rect.right() - inset - copy_w,
                            screen_rect.bottom() - inset - copy_h,
                        ),
                        Vec2::new(copy_w, copy_h),
                    );
                    if pointer_pos.is_some_and(|p| copy_rect.contains(p)) {
                        pointer_over_copy_btn = true;
                    }
                    let copy_resp = cards_ui.interact(
                        copy_rect,
                        cards_ui.scope_id().with(("diagram_copy_path", node.id)),
                        Sense::click(),
                    );
                    let bg = if copy_resp.hovered() {
                        palette.ui.accent.to_color32()
                    } else {
                        palette.ui.bg_toolbar.to_color32()
                    };
                    let fg = if copy_resp.hovered() {
                        palette.ui.accent_text.to_color32()
                    } else {
                        palette.ui.text_muted.to_color32()
                    };
                    cards_ui.painter().rect(
                        copy_rect,
                        CornerRadius::same(3),
                        bg,
                        Stroke::new(1.0, palette.ui.border.to_color32()),
                        egui::StrokeKind::Inside,
                    );
                    paint_scaled_galley(
                        cards_ui.painter(),
                        Pos2::new(
                            copy_rect.center().x - copy_size.x * 0.5,
                            copy_rect.center().y - copy_size.y * 0.5,
                        ),
                        copy_galley,
                        fg,
                        glyph_scale,
                        true,
                    );
                    if copy_resp.clicked() {
                        actions.push(StructuredPreviewAction::CopyText {
                            label: i18n.t("diagram.label_path").to_owned(),
                            text: node.path.clone(),
                        });
                        copy_clicked = true;
                    }
                }
            }

            if !pointer_over_hud && !collapse_clicked && !copy_clicked {
                if card_resp.double_clicked() {
                    self.selected_node = Some(node.id);
                    self.selected_prop_idx = None;
                    actions.push(StructuredPreviewAction::CopyText {
                        label: i18n.t("diagram.label_path").to_owned(),
                        text: node.path.clone(),
                    });
                } else if card_resp.clicked() {
                    self.selected_node = Some(node.id);
                    let clicked_prop = pointer_pos.and_then(|p| {
                        prop_index_at_screen_y(card, screen_rect, eff_scale, p.y)
                    });
                    self.selected_prop_idx = clicked_prop;
                    let jump_off = clicked_prop
                        .and_then(|idx| node.props.get(idx))
                        .filter(|p| p.byte_end > p.byte_offset)
                        .map(|p| p.byte_offset)
                        .unwrap_or(node.byte_offset);
                    actions.push(StructuredPreviewAction::JumpToByte(jump_off));
                }
            }

            if !pointer_over_hud && card_resp.secondary_clicked() {
                self.selected_node = Some(node.id);
                let prop_idx = pointer_pos
                    .and_then(|p| prop_index_at_screen_y(card, screen_rect, eff_scale, p.y));
                self.selected_prop_idx = prop_idx;
                self.context_prop_idx = prop_idx;
            }

            let ctx_prop = self.context_prop_idx.and_then(|idx| node.props.get(idx));
            card_resp.context_menu(|ui| {
                ui.set_min_width(205.0);
                if ui
                    .button(ui_menu_text(ui, i18n.t("diagram.copy_path"), ui_dir))
                    .clicked()
                {
                    actions.push(StructuredPreviewAction::CopyText {
                        label: i18n.t("diagram.label_path").to_owned(),
                        text: node.path.clone(),
                    });
                    ui.close();
                }
                if let Some(prop) = ctx_prop {
                    let key_tok = if ui_dir.is_rtl() && !bidi::contains_rtl_char(&prop.key) {
                        bidi::ltr_isolate(&prop.key)
                    } else {
                        prop.key.clone()
                    };
                    let val_label = i18n.tf("diagram.copy_value_key", &[("key", &key_tok)]);
                    if ui.button(ui_menu_text(ui, &val_label, ui_dir)).clicked() {
                        actions.push(StructuredPreviewAction::CopyText {
                            label: i18n.tf("diagram.label_prop_value", &[("key", &prop.key)]),
                            text: prop.value.clone(),
                        });
                        ui.close();
                    }
                    let prop_label = i18n.tf("diagram.copy_prop_key", &[("key", &key_tok)]);
                    if ui.button(ui_menu_text(ui, &prop_label, ui_dir)).clicked() {
                        actions.push(StructuredPreviewAction::CopyText {
                            label: i18n.t("diagram.label_property").to_owned(),
                            text: format!("{}: {}", prop.key, prop.value),
                        });
                        ui.close();
                    }
                }
                let jump_off = ctx_prop
                    .filter(|p| p.byte_end > p.byte_offset)
                    .map(|p| p.byte_offset)
                    .unwrap_or(node.byte_offset);
                if ui
                    .button(ui_menu_text(ui, i18n.t("diagram.jump_to_source"), ui_dir))
                    .clicked()
                {
                    actions.push(StructuredPreviewAction::JumpToByte(jump_off));
                    ui.close();
                }
                ui.separator();
                if is_windowed {
                    if ui
                        .button(ui_menu_text(ui, i18n.t("diagram.focus_here"), ui_dir))
                        .clicked()
                    {
                        focus_req = Some(node.id);
                        ui.close();
                    }
                    if let Some(prop) = ctx_prop
                        && let Some(child_id) = prop.child_node_id
                        && !self.layout.cards.contains_key(&child_id)
                    {
                        let key_tok = if ui_dir.is_rtl() && !bidi::contains_rtl_char(&prop.key) {
                            bidi::ltr_isolate(&prop.key)
                        } else {
                            prop.key.clone()
                        };
                        let focus_child_label =
                            i18n.tf("diagram.focus_child", &[("key", &key_tok)]);
                        if ui
                            .button(ui_menu_text(ui, &focus_child_label, ui_dir))
                            .clicked()
                        {
                            focus_req = Some(child_id);
                            ui.close();
                        }
                    }
                    if effective_focus != graph.root
                        && ui
                            .button(ui_menu_text(ui, i18n.t("diagram.reset_focus"), ui_dir))
                            .clicked()
                    {
                        reset_focus_req = true;
                        ui.close();
                    }
                }
                if !node.children.is_empty() {
                    let toggle_label = if is_collapsed {
                        i18n.t("diagram.expand_children")
                    } else {
                        i18n.t("diagram.collapse_children")
                    };
                    if ui.button(ui_menu_text(ui, toggle_label, ui_dir)).clicked() {
                        toggle_collapse = Some(node.id);
                        ui.close();
                    }
                }
                if ui
                    .button(ui_menu_text(ui, i18n.t("diagram.center_card"), ui_dir))
                    .clicked()
                {
                    center_card_req = Some(node.id);
                    ui.close();
                }
                render_structured_common_menu_items(ui, menu_ctx, true, i18n, &mut actions);
            });
        }

        if let Some(node_id) = focus_req {
            self.focus_on_node(graph, node_id);
            ui.ctx().request_repaint();
        } else if reset_focus_req {
            self.focus_node = None;
            self.cached_layout_key = None;
            self.pending_fit = true;
            self.pending_center_node = None;
            ui.ctx().request_repaint();
        }

        if let Some(node_id) = toggle_collapse {
            if !self.collapsed_nodes.remove(&node_id) {
                self.collapsed_nodes.insert(node_id);
            }
        }
        if let Some(node_id) = center_card_req {
            self.center_card_in_rect(node_id, canvas_rect, zoom.factor);
        }

        // Canvas background context menu (fires when right-click is not on a card).
        let mut do_fit = false;
        let mut do_reset_zoom = false;
        let mut do_expand_all = false;
        let mut do_collapse_all = false;
        let mut do_reset_focus_bg = false;
        let has_collapsible = self.layout.ordered_ids.iter().any(|id| {
            self.layout
                .cards
                .get(id)
                .is_some_and(|c| !graph.nodes[c.node_idx].children.is_empty())
        });
        canvas_resp.context_menu(|ui| {
            ui.set_min_width(195.0);
            if ui
                .button(ui_menu_text(ui, i18n.t("diagram.fit_to_view"), ui_dir))
                .clicked()
            {
                do_fit = true;
                ui.close();
            }
            if ui
                .button(ui_menu_text(
                    ui,
                    i18n.t("diagram.reset_canvas_zoom"),
                    ui_dir,
                ))
                .clicked()
            {
                do_reset_zoom = true;
                ui.close();
            }
            if is_windowed
                && effective_focus != graph.root
                && ui
                    .button(ui_menu_text(ui, i18n.t("diagram.reset_focus"), ui_dir))
                    .clicked()
            {
                do_reset_focus_bg = true;
                ui.close();
            }
            if has_collapsible {
                ui.separator();
                if ui
                    .button(ui_menu_text(
                        ui,
                        i18n.t("diagram.expand_all_cards"),
                        ui_dir,
                    ))
                    .clicked()
                {
                    do_expand_all = true;
                    ui.close();
                }
                if ui
                    .button(ui_menu_text(
                        ui,
                        i18n.t("diagram.collapse_all_cards"),
                        ui_dir,
                    ))
                    .clicked()
                {
                    do_collapse_all = true;
                    ui.close();
                }
            }
            render_structured_common_menu_items(ui, menu_ctx, true, i18n, &mut actions);
        });
        if do_reset_focus_bg {
            self.focus_node = None;
            self.cached_layout_key = None;
            self.pending_fit = true;
            self.pending_center_node = None;
        }
        if do_fit {
            self.fit_to_rect(canvas_rect, zoom.factor);
        }
        if do_reset_zoom {
            self.zoom_around_point(canvas_rect.left_top(), canvas_rect.center(), 1.0, zoom.factor);
        }
        if do_expand_all {
            self.collapsed_nodes.clear();
            self.cached_layout_key = None;
        }
        if do_collapse_all {
            for &id in &self.layout.ordered_ids {
                if let Some(card) = self.layout.cards.get(&id)
                    && !graph.nodes[card.node_idx].children.is_empty()
                    && Some(id) != graph.root
                    && Some(id) != effective_focus
                {
                    self.collapsed_nodes.insert(id);
                }
            }
            self.cached_layout_key = None;
        }

        // Pan on canvas drag when not over interactive buttons / HUD.
        if canvas_resp.dragged()
            && !pointer_over_collapse_btn
            && !pointer_over_copy_btn
            && !pointer_over_hud
        {
            self.pan += canvas_resp.drag_delta();
        }

        // Floating bottom-right HUD pill (- | 100% | + | Fit)
        self.render_hud(ui, canvas_rect, hud_rect, palette, zoom, i18n);

        actions
    }

    fn zoom_around_point(
        &mut self,
        origin: Pos2,
        cursor: Pos2,
        target_canvas_zoom: f32,
        zoom_factor: f32,
    ) {
        let old_scale = self.canvas_zoom * zoom_factor;
        let new_canvas_zoom = target_canvas_zoom.clamp(MIN_CANVAS_ZOOM, MAX_CANVAS_ZOOM);
        let new_scale = new_canvas_zoom * zoom_factor;
        let mouse_world = (cursor - origin - self.pan) / old_scale;
        self.canvas_zoom = new_canvas_zoom;
        self.pan = cursor - origin - mouse_world * new_scale;
    }

    fn center_card_in_rect(&mut self, node_id: usize, canvas_rect: Rect, zoom_factor: f32) {
        let Some(card) = self.layout.cards.get(&node_id) else {
            return;
        };
        if self.canvas_zoom < 0.8 {
            self.canvas_zoom = 0.9;
        }
        let eff_scale = self.canvas_zoom * zoom_factor.max(0.1);
        self.pan = (canvas_rect.center() - canvas_rect.left_top())
            - card.rect.center().to_vec2() * eff_scale;
    }

    fn fit_to_rect(&mut self, canvas_rect: Rect, zoom_factor: f32) {
        if !self.layout.bounds.is_positive() {
            self.pan = Vec2::ZERO;
            self.canvas_zoom = 1.0;
            return;
        }
        let pad = 32.0;
        let avail = (canvas_rect.size() - Vec2::splat(pad * 2.0)).max(Vec2::splat(40.0));
        let zx = avail.x / self.layout.bounds.width().max(1.0);
        let zy = avail.y / self.layout.bounds.height().max(1.0);
        let zf = zoom_factor.max(0.1);
        let target_eff = zx.min(zy).min(zf);
        self.canvas_zoom = (target_eff / zf).clamp(MIN_CANVAS_ZOOM, MAX_CANVAS_ZOOM);
        let eff_scale = self.canvas_zoom * zf;
        self.pan = (canvas_rect.center() - canvas_rect.left_top())
            - self.layout.bounds.center().to_vec2() * eff_scale;
    }

    fn render_hud(
        &mut self,
        ui: &mut egui::Ui,
        canvas_rect: Rect,
        hud_rect: Rect,
        palette: &ThemePalette,
        zoom: ZoomState,
        i18n: &I18n,
    ) {
        let ui_dir = i18n.direction();
        let mut hud_ui = ui.new_child(
            egui::UiBuilder::new()
                .id_salt("mymd_diagram_hud")
                .max_rect(hud_rect),
        );
        hud_ui.set_clip_rect(ui.clip_rect().intersect(canvas_rect));

        let frame = egui::Frame::NONE
            .fill(palette.ui.bg_elevated.to_color32())
            .stroke(Stroke::new(1.0, palette.ui.border.to_color32()))
            .corner_radius(CornerRadius::same(8))
            .inner_margin(Margin::symmetric(6, 4));

        frame.show(&mut hud_ui, |ui| {
            // Keep internal `[ − | % | + | Fit ]` controls strictly LTR even when HUD is bottom-left in RTL.
            ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                let font_sz = scaled_font(zoom, 11.5);
                let fg = palette.ui.text_primary.to_color32();
                let btn_bg = palette.ui.bg_toolbar.to_color32();
                let border = Stroke::new(1.0, palette.ui.border.to_color32());

                if ui
                    .add(
                        egui::Button::new(crate::ui_icons::atom(
                            crate::ui_icons::UiIcon::Minus,
                            font_sz.clamp(11.0, 14.0),
                            fg,
                        ))
                        .fill(btn_bg)
                        .stroke(border)
                        .corner_radius(CornerRadius::same(4)),
                    )
                    .clicked()
                {
                    self.zoom_around_point(
                        canvas_rect.left_top(),
                        canvas_rect.center(),
                        self.canvas_zoom / 1.2,
                        zoom.factor,
                    );
                }

                ui.label(
                    RichText::new(format!("{}%", (self.canvas_zoom * 100.0).round() as u32))
                        .size(font_sz)
                        .color(fg),
                );

                if ui
                    .add(
                        egui::Button::new(crate::ui_icons::atom(
                            crate::ui_icons::UiIcon::Plus,
                            font_sz.clamp(11.0, 14.0),
                            fg,
                        ))
                        .fill(btn_bg)
                        .stroke(border)
                        .corner_radius(CornerRadius::same(4)),
                    )
                    .clicked()
                {
                    self.zoom_around_point(
                        canvas_rect.left_top(),
                        canvas_rect.center(),
                        self.canvas_zoom * 1.2,
                        zoom.factor,
                    );
                }

                if ui
                    .add(
                        egui::Button::new(ui_widget_text(
                            i18n.t("diagram.btn_fit"),
                            FontId::proportional(font_sz),
                            fg,
                            ui_dir,
                        ))
                        .fill(btn_bg)
                        .stroke(border)
                        .corner_radius(CornerRadius::same(4)),
                    )
                    .clicked()
                {
                    self.fit_to_rect(canvas_rect, zoom.factor);
                }
            });
        });
    }
}

fn layout_diagram_text(
    painter: &egui::Painter,
    text: impl Into<String>,
    base_size: f32,
    family: FontFamily,
    color: Color32,
) -> std::sync::Arc<egui::Galley> {
    painter.layout_no_wrap(
        text.into(),
        FontId::new(base_size * TEXT_RASTER_SCALE, family),
        color,
    )
}

fn paint_scaled_galley(
    painter: &egui::Painter,
    pos: Pos2,
    galley: std::sync::Arc<egui::Galley>,
    color: Color32,
    glyph_scale: f32,
    override_color: bool,
) {
    let mut shape = TextShape::new(Pos2::ZERO, galley, color);
    if override_color {
        shape = shape.with_override_text_color(color);
    }
    shape.transform(TSTransform::new(pos.to_vec2(), glyph_scale));
    painter.add(egui::Shape::Text(shape));
}

fn compute_hud_rect(ui: &mut egui::Ui, canvas_rect: Rect, zoom: ZoomState, i18n: &I18n) -> Rect {
    let ui_dir = i18n.direction();
    let font_sz = scaled_font(zoom, 11.5);
    let fit_w = ui_galley(
        ui,
        i18n.t("diagram.btn_fit"),
        FontId::new(font_sz, FontFamily::Proportional),
        Color32::WHITE,
        ui_dir,
    )
    .size()
    .x;
    let base_w = zoom.scaled(144.0) + fit_w + zoom.scaled(16.0);
    let w = base_w.round().min(canvas_rect.width() - 16.0).max(120.0);
    let h = zoom.scaled(30.0).round().max(26.0);
    let margin = 12.0;
    let min_x = if ui_dir.is_rtl() {
        canvas_rect.left() + margin
    } else {
        canvas_rect.right() - w - margin
    };
    Rect::from_min_size(
        Pos2::new(min_x, canvas_rect.bottom() - h - margin),
        Vec2::new(w, h),
    )
}

enum BannerAction {
    FocusNode(usize),
    ResetFocus,
}

fn build_focus_breadcrumbs(
    graph: &DiagramGraph,
    focus_id: usize,
    id_to_idx: &HashMap<usize, usize>,
    parent_of: &HashMap<usize, usize>,
) -> Vec<(usize, String)> {
    let mut chain = Vec::new();
    let mut cur = focus_id;
    let mut seen = HashSet::new();
    while seen.insert(cur) {
        if let Some(&idx) = id_to_idx.get(&cur) {
            chain.push((cur, graph.nodes[idx].title.clone()));
        }
        if let Some(&parent) = parent_of.get(&cur) {
            cur = parent;
        } else {
            break;
        }
        if chain.len() > 256 {
            break;
        }
    }
    chain.reverse();
    chain
}

#[allow(clippy::too_many_arguments)]
fn render_window_banner(
    ui: &mut egui::Ui,
    graph: &DiagramGraph,
    shown_count: usize,
    breadcrumbs: &[(usize, String)],
    has_non_root_focus: bool,
    palette: &ThemePalette,
    zoom: ZoomState,
    i18n: &I18n,
) -> Option<BannerAction> {
    let ui_dir = i18n.direction();
    let is_rtl = ui_dir.is_rtl();
    let warn = palette.ui.warning.to_color32();
    let bg = blend_color(palette.ui.bg_toolbar.to_color32(), warn, 0.14);
    let frame = egui::Frame::NONE
        .fill(bg)
        .stroke(Stroke::new(1.0, blend_color(palette.ui.border.to_color32(), warn, 0.5)))
        .corner_radius(CornerRadius::same(5))
        .inner_margin(Margin::symmetric(8, 4));
    let shown = shown_count.to_string();
    let total = graph.total_source_nodes.max(graph.nodes.len()).to_string();
    let mut action = None;

    frame.show(ui, |ui| {
        ui.set_min_width(ui.available_width());
        ui.with_layout(bidi::row_layout(is_rtl).with_main_wrap(true), |ui| {
            ui.spacing_mut().item_spacing = Vec2::new(6.0, 3.0);
            let font_sz = scaled_font(zoom, 11.5);
            let notice = i18n.tf(
                "diagram.truncated_notice",
                &[("shown", &shown), ("total", &total)],
            );
            ui.label(ui_widget_text(
                &notice,
                FontId::proportional(font_sz),
                palette.ui.text_primary.to_color32(),
                ui_dir,
            ));

            if !breadcrumbs.is_empty() {
                ui.label(
                    RichText::new("·")
                        .size(font_sz)
                        .color(palette.ui.text_muted.to_color32()),
                );
                ui.label(ui_widget_text(
                    i18n.t("diagram.focus_label"),
                    FontId::proportional(font_sz),
                    palette.ui.text_muted.to_color32(),
                    ui_dir,
                ));

                // Show at most the last 6 breadcrumb segments with an ellipsis + root if deeper.
                let max_crumbs = 6usize;
                let mut display_indices: Vec<Option<usize>> = if breadcrumbs.len() <= max_crumbs {
                    (0..breadcrumbs.len()).map(Some).collect()
                } else {
                    let mut v = vec![Some(0), None];
                    let tail_start = breadcrumbs.len() - (max_crumbs - 1);
                    for i in tail_start..breadcrumbs.len() {
                        v.push(Some(i));
                    }
                    v
                };
                // In RTL (`right_to_left` layout), emit JSON path breadcrumbs in reversed order so
                // the path visually stays strictly LTR (`root › a › b`) between `Focus:` (right)
                // and `[Reset Focus]` (left).
                if is_rtl {
                    display_indices.reverse();
                }

                for (pos, slot) in display_indices.iter().enumerate() {
                    if pos > 0 {
                        ui.label(
                            RichText::new("›")
                                .size(font_sz)
                                .color(palette.ui.text_muted.to_color32()),
                        );
                    }
                    let Some(idx) = *slot else {
                        ui.label(
                            RichText::new("…")
                                .size(font_sz)
                                .color(palette.ui.text_muted.to_color32()),
                        );
                        continue;
                    };
                    let (node_id, title) = &breadcrumbs[idx];
                    let is_last = idx + 1 == breadcrumbs.len();
                    let crumb_display = if is_rtl && !bidi::contains_rtl_char(title) {
                        bidi::ltr_isolate(title)
                    } else {
                        title.clone()
                    };
                    let color = if is_last {
                        palette.ui.accent.to_color32()
                    } else {
                        palette.ui.text_primary.to_color32()
                    };
                    let text = if is_rtl || bidi::contains_rtl_char(title) {
                        ui_widget_text(&crumb_display, FontId::proportional(font_sz), color, ui_dir)
                    } else if is_last {
                        RichText::new(title).size(font_sz).strong().color(color).into()
                    } else {
                        RichText::new(title).size(font_sz).color(color).into()
                    };
                    let btn = egui::Button::new(text)
                        .fill(if is_last {
                            Color32::TRANSPARENT
                        } else {
                            palette.ui.bg_elevated.to_color32()
                        })
                        .stroke(if is_last {
                            Stroke::NONE
                        } else {
                            Stroke::new(1.0, palette.ui.border.to_color32())
                        })
                        .corner_radius(CornerRadius::same(3));
                    if ui.add(btn).clicked() && !is_last {
                        action = Some(BannerAction::FocusNode(*node_id));
                    }
                }

                if has_non_root_focus {
                    let reset_btn = egui::Button::new(ui_widget_text(
                        i18n.t("diagram.reset_focus"),
                        FontId::proportional(scaled_font(zoom, 10.5)),
                        palette.ui.text_primary.to_color32(),
                        ui_dir,
                    ))
                    .fill(palette.ui.bg_elevated.to_color32())
                    .stroke(Stroke::new(1.0, palette.ui.border.to_color32()))
                    .corner_radius(CornerRadius::same(4));
                    if ui.add(reset_btn).clicked() {
                        action = Some(BannerAction::ResetFocus);
                    }
                }
            }
        });
    });

    action
}

fn world_to_screen(origin: Pos2, pan: Vec2, scale: f32, world: Pos2) -> Pos2 {
    origin + pan + world.to_vec2() * scale
}

fn paint_dot_grid(
    painter: &egui::Painter,
    canvas_rect: Rect,
    pan: Vec2,
    scale: f32,
    border_color: Color32,
) {
    let step = 24.0 * scale;
    if step < 8.0 {
        return;
    }
    let dot_color = Color32::from_rgba_unmultiplied(
        border_color.r(),
        border_color.g(),
        border_color.b(),
        75,
    );
    let start_x = canvas_rect.left() + pan.x.rem_euclid(step);
    let start_y = canvas_rect.top() + pan.y.rem_euclid(step);
    let r = (1.1 * scale).clamp(0.8, 1.8);

    let mut y = start_y;
    while y <= canvas_rect.bottom() {
        let mut x = start_x;
        while x <= canvas_rect.right() {
            painter.circle_filled(Pos2::new(x, y), r, dot_color);
            x += step;
        }
        y += step;
    }
}

fn prop_index_at_screen_y(
    card: &CardLayout,
    screen_rect: Rect,
    scale: f32,
    screen_y: f32,
) -> Option<usize> {
    let props_top = screen_rect.top() + card.header_h * scale;
    if screen_y < props_top || card.visible_props == 0 {
        return None;
    }
    let row_h = (card.prop_row_h * scale).max(1.0);
    let idx = ((screen_y - props_top) / row_h).floor() as usize;
    (idx < card.visible_props).then_some(idx)
}

#[allow(clippy::too_many_arguments)]
#[allow(clippy::too_many_arguments)]
fn paint_diagram_card(
    painter: &egui::Painter,
    node: &DiagramNode,
    card: &CardLayout,
    screen_rect: Rect,
    scale: f32,
    is_selected: bool,
    selected_prop_idx: Option<usize>,
    is_hovered: bool,
    has_hidden_descendants: bool,
    card_has_direct_deletion: bool,
    diff: Option<&SourceDiffIndex>,
    palette: &ThemePalette,
    i18n: &I18n,
    prose_family: &FontFamily,
    data_family: &FontFamily,
) {
    let glyph_scale = scale / TEXT_RASTER_SCALE;
    let rounding = CornerRadius::same((6.0 * scale).round().clamp(3.0, 12.0) as u8);

    // Compute per-card and per-property diff status against last-saved source baseline.
    let (card_diff_kind, card_has_deleted) = if let Some(d) = diff {
        let full = d.status_for_byte_range(node.byte_offset, node.byte_end);
        let head = d.status_for_line(d.line_of_byte(node.byte_offset));
        let any_prop_changed = node.props.iter().any(|p| {
            p.byte_end > p.byte_offset
                && d.status_for_byte_range(p.byte_offset, p.byte_end).kind
                    != LineDiffKind::Unchanged
        });
        let kind = if full.kind == LineDiffKind::Added {
            LineDiffKind::Added
        } else if head != LineDiffKind::Unchanged
            || any_prop_changed
            || (has_hidden_descendants && full.kind != LineDiffKind::Unchanged)
        {
            LineDiffKind::Modified
        } else {
            LineDiffKind::Unchanged
        };
        (kind, card_has_direct_deletion)
    } else {
        (LineDiffKind::Unchanged, false)
    };

    let border_color = if is_selected {
        palette.ui.accent.to_color32()
    } else if let Some(diff_c) = diff_bar_color(card_diff_kind, palette) {
        diff_c
    } else if card_has_deleted {
        diff_delete_color(palette)
    } else if is_hovered {
        blend_color(palette.ui.border.to_color32(), palette.ui.accent.to_color32(), 0.55)
    } else {
        palette.ui.border.to_color32()
    };
    let border_w = if is_selected || card_diff_kind != LineDiffKind::Unchanged || card_has_deleted {
        2.0
    } else {
        1.0
    };

    // 1. Fill card background first; paint outer border stroke LAST so header/zebra fills never split it.
    let card_bg = if card_diff_kind == LineDiffKind::Added {
        blend_diff_bg(palette.ui.bg_elevated.to_color32(), card_diff_kind, palette, 0.14)
    } else {
        palette.ui.bg_elevated.to_color32()
    };
    painter.rect_filled(screen_rect, rounding, card_bg);

    // 2. Fill header background.
    let header_h = card.header_h * scale;
    let header_rect = Rect::from_min_size(screen_rect.min, Vec2::new(screen_rect.width(), header_h));
    let badge_tint = badge_kind_color(node.badge_kind, palette);
    let base_header_bg = blend_color(palette.ui.bg_toolbar.to_color32(), badge_tint, 0.20);
    let header_bg = if card_diff_kind != LineDiffKind::Unchanged {
        blend_diff_bg(base_header_bg, card_diff_kind, palette, 0.28)
    } else {
        base_header_bg
    };
    let header_rounding = CornerRadius {
        nw: rounding.nw,
        ne: rounding.ne,
        sw: if card.visible_props == 0 && card.overflow_props == 0 {
            rounding.sw
        } else {
            0
        },
        se: if card.visible_props == 0 && card.overflow_props == 0 {
            rounding.se
        } else {
            0
        },
    };
    painter.rect_filled(header_rect, header_rounding, header_bg);
    if card_diff_kind != LineDiffKind::Unchanged {
        let inset_hdr = header_rect.shrink2(Vec2::new(border_w, 0.0));
        if let Some(shape) = diff_bg_pattern_shape(
            painter.ctx(),
            inset_hdr,
            screen_rect.min,
            card_diff_kind,
            palette,
        ) {
            painter.add(shape);
        }
        let strip_w = (4.5 * scale).clamp(3.0, 6.0);
        let strip = Rect::from_min_size(
            Pos2::new(header_rect.left() + border_w, header_rect.top() + border_w),
            Vec2::new(strip_w, (header_h - border_w).max(1.0)),
        );
        paint_diff_bar(painter, strip, screen_rect.min, card_diff_kind, palette);
    }

    // 3. Property rows (matching bottom corner radius when last row is striped).
    let pad_x = card.pad_x * scale;
    let prop_h = card.prop_row_h * scale;
    let mut y = header_rect.bottom();
    let node_start_line = diff.map(|d| d.line_of_byte(node.byte_offset)).unwrap_or(0);
    let mut prev_prop_end_line: Option<usize> = None;

    for (idx, prop) in node.props.iter().take(card.visible_props).enumerate() {
        let row_rect = Rect::from_min_size(
            Pos2::new(screen_rect.left(), y),
            Vec2::new(screen_rect.width(), prop_h),
        );
        let prop_diff_kind = if let Some(d) = diff
            && prop.byte_end > prop.byte_offset
        {
            let (p_start, p_end) = d.line_span_for_bytes(prop.byte_offset, prop.byte_end);
            let del_check_start = prev_prop_end_line.map_or(node_start_line + 1, |pe| pe + 1);
            if d.has_deletion_in_line_range(del_check_start, p_start) {
                paint_diff_deletion_ribbon(
                    painter,
                    row_rect.left() + border_w,
                    row_rect.right() - border_w,
                    row_rect.top(),
                    None,
                    palette,
                );
            }
            prev_prop_end_line = Some(p_end);
            d.status_for_byte_range(prop.byte_offset, prop.byte_end).kind
        } else {
            LineDiffKind::Unchanged
        };
        let is_prop_selected = selected_prop_idx == Some(idx);
        if is_prop_selected || idx % 2 == 1 {
            let is_bottom_row = idx + 1 == card.visible_props && card.overflow_props == 0;
            let row_rounding = CornerRadius {
                nw: 0,
                ne: 0,
                sw: if is_bottom_row { rounding.sw } else { 0 },
                se: if is_bottom_row { rounding.se } else { 0 },
            };
            let fill = if is_prop_selected {
                blend_color(
                    palette.ui.bg_elevated.to_color32(),
                    palette.ui.accent.to_color32(),
                    0.28,
                )
            } else {
                palette.preview.table_stripe_bg.to_color32()
            };
            painter.rect_filled(row_rect, row_rounding, fill);
        }
        if prop_diff_kind != LineDiffKind::Unchanged {
            let inset_row = row_rect.shrink2(Vec2::new(border_w, 0.0));
            if let Some(shape) = diff_bg_pattern_shape(
                painter.ctx(),
                inset_row,
                screen_rect.min,
                prop_diff_kind,
                palette,
            ) {
                painter.add(shape);
            }
            let strip_w = (4.0 * scale).clamp(2.5, 5.5);
            let strip = Rect::from_min_size(
                Pos2::new(row_rect.left() + border_w, row_rect.top()),
                Vec2::new(strip_w, prop_h),
            );
            paint_diff_bar(painter, strip, screen_rect.min, prop_diff_kind, palette);
        }

        let key_color = palette.editor.heading.to_color32();
        let key_galley = layout_diagram_text(
            painter,
            format!("{}:", prop.key),
            BASE_PROP_FONT,
            data_family.clone(),
            key_color,
        );
        let val_color = value_kind_color(prop.kind, palette);
        let val_galley = layout_diagram_text(
            painter,
            &prop.value,
            BASE_PROP_FONT,
            data_family.clone(),
            val_color,
        );

        let key_size = key_galley.size() * glyph_scale;
        let val_size = val_galley.size() * glyph_scale;

        let key_x = row_rect.left() + border_w + pad_x;
        let max_key_w = (row_rect.width() * 0.48).max(20.0);
        let key_w = key_size.x.min(max_key_w);
        let row_clip = painter
            .clip_rect()
            .intersect(row_rect.shrink2(Vec2::new(border_w + pad_x * 0.5, 0.0)));

        paint_scaled_galley(
            &painter.with_clip_rect(row_clip.intersect(Rect::from_min_max(
                Pos2::new(key_x, row_rect.top()),
                Pos2::new(key_x + key_w, row_rect.bottom()),
            ))),
            Pos2::new(key_x, row_rect.center().y - key_size.y * 0.5),
            key_galley,
            key_color,
            glyph_scale,
            false,
        );

        let val_x = key_x + key_w + 6.0 * scale;
        if val_x < row_rect.right() - border_w - pad_x {
            paint_scaled_galley(
                &painter.with_clip_rect(row_clip),
                Pos2::new(val_x, row_rect.center().y - val_size.y * 0.5),
                val_galley,
                val_color,
                glyph_scale,
                false,
            );
        }

        y += prop_h;
    }

    // 4. Overflow footer
    if card.overflow_props > 0 {
        let footer_rect = Rect::from_min_size(
            Pos2::new(screen_rect.left(), y),
            Vec2::new(screen_rect.width(), prop_h),
        );
        let footer_color = palette.ui.text_muted.to_color32();
        let overflow_str = card.overflow_props.to_string();
        let footer_galley = layout_diagram_text(
            painter,
            i18n.tf("diagram.more_props", &[("count", &overflow_str)]),
            BASE_FOOTER_FONT,
            prose_family.clone(),
            footer_color,
        );
        let footer_size = footer_galley.size() * glyph_scale;
        let footer_clip = painter
            .clip_rect()
            .intersect(footer_rect.shrink2(Vec2::new(border_w + pad_x * 0.5, 0.0)));
        paint_scaled_galley(
            &painter.with_clip_rect(footer_clip),
            Pos2::new(
                footer_rect.left() + border_w + pad_x,
                footer_rect.center().y - footer_size.y * 0.5,
            ),
            footer_galley,
            footer_color,
            glyph_scale,
            false,
        );
    }

    // 5. Header divider inset inside outer border
    if card.visible_props > 0 || card.overflow_props > 0 {
        painter.hline(
            (screen_rect.left() + border_w)..=(screen_rect.right() - border_w),
            header_rect.bottom(),
            Stroke::new(1.0, palette.ui.border.to_color32()),
        );
    }

    // 6. Header title & badge pill
    let collapse_reserve = if node.children.is_empty() {
        0.0
    } else {
        26.0 * scale
    };

    let title_max_x =
        (header_rect.right() - border_w - pad_x - collapse_reserve).max(header_rect.left() + pad_x);
    let title_clip = Rect::from_min_max(
        Pos2::new(header_rect.left() + border_w + pad_x, header_rect.top()),
        Pos2::new(title_max_x, header_rect.bottom()),
    );

    let title_color = palette.ui.text_primary.to_color32();
    let title_galley = layout_diagram_text(
        painter,
        &node.title,
        BASE_TITLE_FONT,
        prose_family.clone(),
        title_color,
    );
    let badge_galley = layout_diagram_text(
        painter,
        &node.badge,
        BASE_BADGE_FONT,
        data_family.clone(),
        badge_tint,
    );
    let title_size = title_galley.size() * glyph_scale;
    let badge_size = badge_galley.size() * glyph_scale;
    let badge_pill_w = badge_size.x + 10.0 * scale;
    let title_avail = (title_clip.width() - badge_pill_w - 6.0 * scale).max(10.0);
    let title_w = title_size.x.min(title_avail);

    paint_scaled_galley(
        &painter.with_clip_rect(painter.clip_rect().intersect(Rect::from_min_max(
            title_clip.min,
            Pos2::new(title_clip.left() + title_w, title_clip.bottom()),
        ))),
        Pos2::new(
            title_clip.left(),
            header_rect.center().y - title_size.y * 0.5,
        ),
        title_galley,
        title_color,
        glyph_scale,
        false,
    );

    let badge_x = title_clip.left() + title_w + 6.0 * scale;
    if badge_x + badge_pill_w <= title_max_x + 2.0 {
        let pill_h = (badge_size.y + 4.0 * scale).min(header_h - 4.0);
        let pill_rect = Rect::from_min_size(
            Pos2::new(badge_x, header_rect.center().y - pill_h * 0.5),
            Vec2::new(badge_pill_w, pill_h),
        );
        painter.rect(
            pill_rect,
            CornerRadius::same(4),
            blend_color(palette.ui.bg_elevated.to_color32(), badge_tint, 0.16),
            Stroke::new(1.0, blend_color(palette.ui.border.to_color32(), badge_tint, 0.4)),
            egui::StrokeKind::Inside,
        );
        paint_scaled_galley(
            painter,
            Pos2::new(
                pill_rect.left() + 5.0 * scale,
                pill_rect.center().y - badge_size.y * 0.5,
            ),
            badge_galley,
            badge_tint,
            glyph_scale,
            false,
        );
    }

    // 7. Paint continuous outer card border LAST so nothing overlaps or splits it.
    if card_has_deleted {
        paint_diff_deletion_ribbon(
            painter,
            screen_rect.left() + border_w,
            screen_rect.right() - border_w,
            screen_rect.bottom() - border_w - 1.5,
            None,
            palette,
        );
    }
    painter.rect_stroke(
        screen_rect,
        rounding,
        Stroke::new(border_w, border_color),
        egui::StrokeKind::Inside,
    );
}

fn badge_kind_color(kind: DiagramBadgeKind, palette: &ThemePalette) -> Color32 {
    match kind {
        DiagramBadgeKind::Object => palette.editor.heading.to_color32(),
        DiagramBadgeKind::Array => palette.ui.accent.to_color32(),
        DiagramBadgeKind::XmlElement => palette.editor.list_marker.to_color32(),
        DiagramBadgeKind::CsvDataset => palette.ui.success.to_color32(),
        DiagramBadgeKind::CsvColumn => palette.editor.inline_code_fg.to_color32(),
        DiagramBadgeKind::Primitive => palette.editor.italic.to_color32(),
    }
}

fn hash_set_u64(set: &HashSet<usize>) -> u64 {
    let mut sorted: Vec<usize> = set.iter().copied().collect();
    sorted.sort_unstable();
    let mut h = DefaultHasher::new();
    sorted.hash(&mut h);
    h.finish()
}

/// Select a connected tree window of at most `max_nodes` nodes centered around `focus_id`.
///
/// Priority order:
/// 1. Ancestor spine from `root` down to `focus_id` (preserves tree connectivity & breadcrumbs).
/// 2. Small sibling neighborhood around `focus_id` (up to `FOCUS_SIBLING_RESERVE`).
/// 3. BFS descendants of `focus_id`.
/// 4. Outward sibling + subtree expansion along the ancestor spine (handles wide flat arrays).
pub(crate) fn compute_focus_window(
    graph: &DiagramGraph,
    focus_id: usize,
    max_nodes: usize,
    id_to_idx: &HashMap<usize, usize>,
    parent_of: &HashMap<usize, usize>,
) -> HashSet<usize> {
    let mut included = HashSet::with_capacity(max_nodes.min(graph.nodes.len()));
    let Some(root_id) = graph.root else {
        return included;
    };
    if max_nodes == 0 || !id_to_idx.contains_key(&root_id) {
        return included;
    }

    let focus = if id_to_idx.contains_key(&focus_id) {
        focus_id
    } else {
        root_id
    };

    // 1. Ancestor spine: root -> ... -> focus
    let mut spine = Vec::new();
    let mut cur = focus;
    let mut spine_seen = HashSet::new();
    while spine_seen.insert(cur) {
        spine.push(cur);
        if cur == root_id {
            break;
        }
        if let Some(&parent) = parent_of.get(&cur) {
            cur = parent;
        } else {
            break;
        }
        if spine.len() > 256 {
            break;
        }
    }
    spine.reverse();
    for &id in &spine {
        if included.len() >= max_nodes {
            return included;
        }
        included.insert(id);
    }

    // Helper: add up to `count` not-yet-included siblings around `child_id` in `parent_id`'s children list,
    // alternating -1, +1, -2, +2... and return the newly inserted IDs.
    let add_nearby_siblings =
        |parent_id: usize, child_id: usize, count: usize, included: &mut HashSet<usize>| -> Vec<usize> {
            let Some(&p_idx) = id_to_idx.get(&parent_id) else {
                return Vec::new();
            };
            let children = &graph.nodes[p_idx].children;
            let Some(pos) = children.iter().position(|&c| c == child_id) else {
                return Vec::new();
            };
            let mut added = Vec::new();
            let mut step = 1usize;
            while added.len() < count && included.len() < max_nodes {
                let mut progressed = false;
                if let Some(left) = pos.checked_sub(step) {
                    progressed = true;
                    let sib = children[left];
                    if id_to_idx.contains_key(&sib) && included.insert(sib) {
                        added.push(sib);
                        if added.len() >= count || included.len() >= max_nodes {
                            break;
                        }
                    }
                }
                if pos + step < children.len() {
                    progressed = true;
                    let sib = children[pos + step];
                    if id_to_idx.contains_key(&sib) && included.insert(sib) {
                        added.push(sib);
                    }
                }
                if !progressed {
                    break;
                }
                step += 1;
            }
            added
        };

    // 2. Reserve immediate sibling context around `focus` so context isn't lost even if `focus` has >600 children.
    let mut reserved_siblings = Vec::new();
    if let Some(&focus_parent) = parent_of.get(&focus) {
        let reserve = FOCUS_SIBLING_RESERVE.min(max_nodes.saturating_sub(included.len()));
        reserved_siblings = add_nearby_siblings(focus_parent, focus, reserve, &mut included);
    }

    // 3. BFS downward from `focus`
    let mut queue = VecDeque::new();
    queue.push_back(focus);
    while let Some(node_id) = queue.pop_front() {
        if included.len() >= max_nodes {
            return included;
        }
        let Some(&idx) = id_to_idx.get(&node_id) else {
            continue;
        };
        for &child_id in &graph.nodes[idx].children {
            if included.len() >= max_nodes {
                return included;
            }
            if id_to_idx.contains_key(&child_id) && included.insert(child_id) {
                queue.push_back(child_id);
            }
        }
    }

    // 4. Fill remaining budget outward: first expand reserved siblings' subtrees, then remaining
    //    siblings walking up the spine toward root (centered around each spine child).
    let mut outer_queue = VecDeque::new();
    for sib in reserved_siblings {
        outer_queue.push_back(sib);
    }

    // Walk up the spine (from focus's parent up to root) adding nearby siblings first.
    for pair in spine.windows(2).rev() {
        let (parent_id, spine_child) = (pair[0], pair[1]);
        let remaining = max_nodes.saturating_sub(included.len());
        if remaining == 0 {
            return included;
        }
        for sib in add_nearby_siblings(parent_id, spine_child, remaining, &mut included) {
            outer_queue.push_back(sib);
        }
    }

    while let Some(node_id) = outer_queue.pop_front() {
        if included.len() >= max_nodes {
            return included;
        }
        let Some(&idx) = id_to_idx.get(&node_id) else {
            continue;
        };
        for &child_id in &graph.nodes[idx].children {
            if included.len() >= max_nodes {
                return included;
            }
            if id_to_idx.contains_key(&child_id) && included.insert(child_id) {
                outer_queue.push_back(child_id);
            }
        }
    }

    included
}

fn estimate_mono_width(s: &str, mono_char_w: f32) -> f32 {
    let mut units = 0.0_f32;
    for ch in s.chars() {
        if ch.is_ascii() {
            units += 1.0;
        } else {
            units += 1.85;
        }
    }
    units * mono_char_w
}

#[cfg(test)]
pub(crate) fn compute_diagram_layout<F>(
    graph: &DiagramGraph,
    collapsed_nodes: &HashSet<usize>,
    zoom: ZoomState,
    measure_text_w: F,
) -> DiagramLayout
where
    F: FnMut(&str, f32, bool) -> f32,
{
    compute_diagram_layout_windowed(graph, collapsed_nodes, None, zoom, measure_text_w)
}

pub(crate) fn compute_diagram_layout_windowed<F>(
    graph: &DiagramGraph,
    collapsed_nodes: &HashSet<usize>,
    allowed_nodes: Option<&HashSet<usize>>,
    zoom: ZoomState,
    mut measure_text_w: F,
) -> DiagramLayout
where
    F: FnMut(&str, f32, bool) -> f32,
{
    let mut layout = DiagramLayout::default();
    let Some(root_id) = graph.root else {
        return layout;
    };
    if let Some(allowed) = allowed_nodes
        && !allowed.contains(&root_id)
    {
        return layout;
    }

    let id_to_idx: HashMap<usize, usize> = graph
        .nodes
        .iter()
        .enumerate()
        .map(|(i, n)| (n.id, i))
        .collect();
    if !id_to_idx.contains_key(&root_id) {
        return layout;
    }

    let col_gap = zoom.scaled(COL_GAP);
    let row_gap = zoom.scaled(ROW_GAP);
    let pad_x = zoom.scaled(10.0).round();
    let header_h = zoom.scaled(28.0).round().max(22.0);
    let prop_row_h = zoom.scaled(20.0).round().max(16.0);
    let min_card_w = zoom.scaled(180.0).round();
    let max_card_w = zoom.scaled(340.0).round();
    let title_sz = BASE_TITLE_FONT * zoom.factor;
    let badge_sz = BASE_BADGE_FONT * zoom.factor;
    let prop_sz = BASE_PROP_FONT * zoom.factor;
    let badge_mono_w = measure_text_w("M", badge_sz, false).max(badge_sz * 0.55);
    let prop_mono_w = measure_text_w("M", prop_sz, false).max(prop_sz * 0.55);

    struct SubtreeInfo {
        node_id: usize,
        node_idx: usize,
        depth: usize,
        card_w: f32,
        card_h: f32,
        visible_props: usize,
        overflow_props: usize,
        window_hidden_children: usize,
        subtree_h: f32,
        children_total_h: f32,
        children: Vec<SubtreeInfo>,
    }

    #[allow(clippy::too_many_arguments)]
    fn build_subtree<F: FnMut(&str, f32, bool) -> f32>(
        node_id: usize,
        depth: usize,
        graph: &DiagramGraph,
        id_to_idx: &HashMap<usize, usize>,
        collapsed: &HashSet<usize>,
        allowed: Option<&HashSet<usize>>,
        visited: &mut HashSet<usize>,
        col_widths: &mut Vec<f32>,
        measure_text_w: &mut F,
        pad_x: f32,
        header_h: f32,
        prop_row_h: f32,
        min_card_w: f32,
        max_card_w: f32,
        row_gap: f32,
        title_sz: f32,
        badge_mono_w: f32,
        prop_mono_w: f32,
        zoom: ZoomState,
    ) -> Option<SubtreeInfo> {
        if let Some(allowed_set) = allowed
            && !allowed_set.contains(&node_id)
        {
            return None;
        }
        if !visited.insert(node_id) {
            return None;
        }
        let node_idx = *id_to_idx.get(&node_id)?;
        let node = &graph.nodes[node_idx];

        let visible_props = node.props.len().min(MAX_CARD_PROPS);
        let overflow_props = node.props.len().saturating_sub(MAX_CARD_PROPS);
        let footer_rows = usize::from(overflow_props > 0);
        let card_h = header_h + (visible_props + footer_rows) as f32 * prop_row_h;

        let collapse_w = if node.children.is_empty() {
            0.0
        } else {
            zoom.scaled(28.0)
        };
        let header_w = pad_x * 2.0
            + measure_text_w(&node.title, title_sz, true)
            + zoom.scaled(8.0)
            + estimate_mono_width(&node.badge, badge_mono_w)
            + zoom.scaled(14.0)
            + collapse_w;

        let mut max_prop_w = 0.0_f32;
        for prop in node.props.iter().take(visible_props) {
            let kw = estimate_mono_width(&prop.key, prop_mono_w) + prop_mono_w;
            let vw = estimate_mono_width(&prop.value, prop_mono_w);
            let w = (pad_x + 2.0) * 2.0 + kw + zoom.scaled(12.0) + vw;
            max_prop_w = max_prop_w.max(w);
        }

        let card_w = header_w.max(max_prop_w).clamp(min_card_w, max_card_w).round();

        while col_widths.len() <= depth {
            col_widths.push(0.0);
        }
        col_widths[depth] = col_widths[depth].max(card_w);

        let mut children = Vec::new();
        let mut window_hidden_children = 0usize;
        if !collapsed.contains(&node_id) {
            for &child_id in &node.children {
                if let Some(allowed_set) = allowed
                    && !allowed_set.contains(&child_id)
                {
                    window_hidden_children += 1;
                    continue;
                }
                if let Some(child_info) = build_subtree(
                    child_id,
                    depth + 1,
                    graph,
                    id_to_idx,
                    collapsed,
                    allowed,
                    visited,
                    col_widths,
                    measure_text_w,
                    pad_x,
                    header_h,
                    prop_row_h,
                    min_card_w,
                    max_card_w,
                    row_gap,
                    title_sz,
                    badge_mono_w,
                    prop_mono_w,
                    zoom,
                ) {
                    children.push(child_info);
                }
            }
        }

        let children_total_h = if children.is_empty() {
            0.0
        } else {
            let sum: f32 = children.iter().map(|c| c.subtree_h).sum();
            sum + row_gap * (children.len().saturating_sub(1)) as f32
        };
        let subtree_h = card_h.max(children_total_h);

        Some(SubtreeInfo {
            node_id,
            node_idx,
            depth,
            card_w,
            card_h,
            visible_props,
            overflow_props,
            window_hidden_children,
            subtree_h,
            children_total_h,
            children,
        })
    }

    let mut visited = HashSet::new();
    let mut col_widths = Vec::new();
    let Some(root_tree) = build_subtree(
        root_id,
        0,
        graph,
        &id_to_idx,
        collapsed_nodes,
        allowed_nodes,
        &mut visited,
        &mut col_widths,
        &mut measure_text_w,
        pad_x,
        header_h,
        prop_row_h,
        min_card_w,
        max_card_w,
        row_gap,
        title_sz,
        badge_mono_w,
        prop_mono_w,
        zoom,
    ) else {
        return layout;
    };

    let mut col_x = Vec::with_capacity(col_widths.len());
    let mut acc_x = 0.0_f32;
    for w in &col_widths {
        col_x.push(acc_x);
        acc_x += *w + col_gap;
    }

    #[allow(clippy::too_many_arguments)]
    fn assign_positions(
        info: &SubtreeInfo,
        top_y: f32,
        col_x: &[f32],
        row_gap: f32,
        header_h: f32,
        prop_row_h: f32,
        pad_x: f32,
        layout: &mut DiagramLayout,
    ) {
        let x = col_x[info.depth];
        let card_y = if info.children_total_h > info.card_h {
            top_y + (info.subtree_h - info.card_h) * 0.5
        } else {
            top_y
        };
        let rect = Rect::from_min_size(Pos2::new(x, card_y), Vec2::new(info.card_w, info.card_h));
        layout.bounds = if layout.bounds.is_positive() {
            layout.bounds.union(rect)
        } else {
            rect
        };
        layout.ordered_ids.push(info.node_id);
        layout.cards.insert(
            info.node_id,
            CardLayout {
                node_idx: info.node_idx,
                rect,
                header_h,
                prop_row_h,
                visible_props: info.visible_props,
                overflow_props: info.overflow_props,
                pad_x,
                window_hidden_children: info.window_hidden_children,
            },
        );

        if !info.children.is_empty() {
            let mut child_y = if info.card_h > info.children_total_h {
                top_y + (info.card_h - info.children_total_h) * 0.5
            } else {
                top_y
            };
            for child in &info.children {
                assign_positions(
                    child,
                    child_y,
                    col_x,
                    row_gap,
                    header_h,
                    prop_row_h,
                    pad_x,
                    layout,
                );
                child_y += child.subtree_h + row_gap;
            }
        }
    }

    layout.bounds = Rect::NOTHING;
    assign_positions(
        &root_tree,
        0.0,
        &col_x,
        row_gap,
        header_h,
        prop_row_h,
        pad_x,
        &mut layout,
    );

    layout.visible_edge_indices = graph
        .edges
        .iter()
        .enumerate()
        .filter_map(|(idx, e)| {
            (layout.cards.contains_key(&e.from_node) && layout.cards.contains_key(&e.to_node))
                .then_some(idx)
        })
        .collect();

    layout
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::structured::model::{DiagramEdge, DiagramProp, ValueKind};
    use crate::theme::ThemeRegistry;

    fn sample_diagram() -> DiagramGraph {
        DiagramGraph {
            root: Some(1),
            nodes: vec![
                DiagramNode {
                    id: 1,
                    title: "root".to_owned(),
                    badge: "{3}".to_owned(),
                    badge_kind: DiagramBadgeKind::Object,
                    path: "$".to_owned(),
                    byte_offset: 0,
                    byte_end: 80,
                    props: vec![
                        DiagramProp {
                            key: "name".to_owned(),
                            value: "\"mymd\"".to_owned(),
                            kind: ValueKind::String,
                            child_node_id: None,
                            byte_offset: 2,
                            byte_end: 18,
                        },
                        DiagramProp {
                            key: "server".to_owned(),
                            value: "{1}".to_owned(),
                            kind: ValueKind::Object,
                            child_node_id: Some(2),
                            byte_offset: 20,
                            byte_end: 42,
                        },
                        DiagramProp {
                            key: "items".to_owned(),
                            value: "[2]".to_owned(),
                            kind: ValueKind::Array,
                            child_node_id: Some(3),
                            byte_offset: 45,
                            byte_end: 78,
                        },
                    ],
                    children: vec![2, 3],
                },
                DiagramNode {
                    id: 2,
                    title: "server".to_owned(),
                    badge: "{1}".to_owned(),
                    badge_kind: DiagramBadgeKind::Object,
                    path: "$.server".to_owned(),
                    byte_offset: 20,
                    byte_end: 42,
                    props: vec![DiagramProp {
                        key: "port".to_owned(),
                        value: "8080".to_owned(),
                        kind: ValueKind::Number,
                        child_node_id: None,
                        byte_offset: 24,
                        byte_end: 38,
                    }],
                    children: Vec::new(),
                },
                DiagramNode {
                    id: 3,
                    title: "items".to_owned(),
                    badge: "[2]".to_owned(),
                    badge_kind: DiagramBadgeKind::Array,
                    path: "$.items".to_owned(),
                    byte_offset: 45,
                    byte_end: 78,
                    props: vec![
                        DiagramProp {
                            key: "[0]".to_owned(),
                            value: "alpha".to_owned(),
                            kind: ValueKind::String,
                            child_node_id: None,
                            byte_offset: 50,
                            byte_end: 57,
                        },
                        DiagramProp {
                            key: "[1]".to_owned(),
                            value: "beta".to_owned(),
                            kind: ValueKind::String,
                            child_node_id: None,
                            byte_offset: 60,
                            byte_end: 66,
                        },
                    ],
                    children: Vec::new(),
                },
            ],
            edges: vec![
                DiagramEdge {
                    from_node: 1,
                    from_prop_idx: Some(1),
                    to_node: 2,
                    label: None,
                },
                DiagramEdge {
                    from_node: 1,
                    from_prop_idx: Some(2),
                    to_node: 3,
                    label: None,
                },
            ],
            truncated: false,
            total_source_nodes: 3,
        }
    }

    #[test]
    fn diagram_layout_produces_non_overlapping_cards_and_valid_edge_ports() {
        let graph = sample_diagram();
        let collapsed = HashSet::new();
        let layout = compute_diagram_layout(&graph, &collapsed, ZoomState::default(), |s, sz, _| {
            s.chars().count() as f32 * sz * 0.6
        });

        assert_eq!(layout.cards.len(), 3);
        let rects: Vec<Rect> = layout.ordered_ids.iter().map(|id| layout.cards[id].rect).collect();
        for i in 0..rects.len() {
            for j in (i + 1)..rects.len() {
                assert!(
                    !rects[i].intersects(rects[j]),
                    "cards {i} and {j} overlapped: {:?} vs {:?}",
                    rects[i],
                    rects[j]
                );
            }
        }

        let root_card = &layout.cards[&1];
        let server_card = &layout.cards[&2];
        let items_card = &layout.cards[&3];
        assert!(server_card.rect.left() >= root_card.rect.right() + COL_GAP - 1e-3);
        assert!(items_card.rect.top() >= server_card.rect.bottom() + ROW_GAP - 1e-3);

        // Edge attachment vertical alignment with prop rows
        let p0 = root_card.prop_center_y(0);
        let p1 = root_card.prop_center_y(1);
        let p2 = root_card.prop_center_y(2);
        assert!(p0 < p1 && p1 < p2);
        assert!(p2 < root_card.rect.bottom());
    }

    #[test]
    fn diagram_layout_respects_collapsed_nodes_and_caps_props() {
        let mut graph = sample_diagram();
        // Add 20 props to node 1 -> capped at MAX_CARD_PROPS (14) with +6 overflow.
        graph.nodes[0].props = (0..20)
            .map(|i| DiagramProp {
                key: format!("k{i}"),
                value: format!("{i}"),
                kind: ValueKind::Number,
                child_node_id: None,
                byte_offset: 0,
                byte_end: 0,
            })
            .collect();

        let mut collapsed = HashSet::new();
        collapsed.insert(1);

        let layout = compute_diagram_layout(&graph, &collapsed, ZoomState::default(), |s, sz, _| {
            s.chars().count() as f32 * sz * 0.6
        });
        assert_eq!(layout.cards.len(), 1);
        assert_eq!(layout.cards[&1].visible_props, MAX_CARD_PROPS);
        assert_eq!(layout.cards[&1].overflow_props, 6);
    }

    #[test]
    fn headless_diagram_view_renders_json_and_csv_schema_cleanly() {
        let registry = ThemeRegistry::new_with_builtins();
        let palette = registry.get("one-dark").clone();
        let ctx = egui::Context::default();

        let menu_ctx = StructuredMenuContext {
            file_type: crate::model::FileType::Json,
            structured_mode: crate::model::StructuredViewMode::Diagram,
            view_mode: crate::model::ViewMode::Split,
            csv_delimiter: crate::model::CsvDelimiter::Auto,
            csv_has_header: true,
        };
        let i18n = I18n::default();
        // Standard JSON-like tree
        let json_graph = sample_diagram();
        let mut state = DiagramViewState::default();
        let mut out1 = ctx.run_ui(egui::RawInput::default(), |ui| {
            let actions =
                state.show(ui, &json_graph, 1, menu_ctx, None, &palette, ZoomState::default(), &i18n);
            assert!(actions.is_empty());
        });
        assert!(!out1.shapes.is_empty());
        out1.textures_delta.clear();

        // Editor -> Diagram reveal uncollapses ancestor, selects card & matched property row.
        state.collapsed_nodes.insert(1);
        assert!(state.reveal_byte_offset(&json_graph, 30));
        assert_eq!(state.selected_node, Some(2));
        assert_eq!(state.selected_prop_idx, Some(0));
        assert!(!state.collapsed_nodes.contains(&1));

        // CSV Schema diagram
        let csv_graph = DiagramGraph {
            root: Some(10),
            nodes: vec![
                DiagramNode {
                    id: 10,
                    title: "CSV Dataset".to_owned(),
                    badge: "2 cols, 5 rows".to_owned(),
                    badge_kind: DiagramBadgeKind::CsvDataset,
                    path: "$".to_owned(),
                    byte_offset: 0,
                    byte_end: 20,
                    props: vec![DiagramProp {
                        key: "id".to_owned(),
                        value: "number".to_owned(),
                        kind: ValueKind::Number,
                        child_node_id: Some(11),
                        byte_offset: 0,
                        byte_end: 2,
                    }],
                    children: vec![11],
                },
                DiagramNode {
                    id: 11,
                    title: "id".to_owned(),
                    badge: "number".to_owned(),
                    badge_kind: DiagramBadgeKind::CsvColumn,
                    path: "$[*].id".to_owned(),
                    byte_offset: 0,
                    byte_end: 2,
                    props: vec![DiagramProp {
                        key: "sample".to_owned(),
                        value: "42".to_owned(),
                        kind: ValueKind::Number,
                        child_node_id: None,
                        byte_offset: 0,
                        byte_end: 2,
                    }],
                    children: Vec::new(),
                },
            ],
            edges: vec![DiagramEdge {
                from_node: 10,
                from_prop_idx: Some(0),
                to_node: 11,
                label: None,
            }],
            truncated: true,
            total_source_nodes: 50,
        };
        let mut out2 = ctx.run_ui(egui::RawInput::default(), |ui| {
            let actions =
                state.show(ui, &csv_graph, 2, menu_ctx, None, &palette, ZoomState::default(), &i18n);
            assert!(actions.is_empty());
        });
        assert!(!out2.shapes.is_empty());
        out2.textures_delta.clear();
    }

    #[test]
    fn diagram_zoom_scales_text_smoothly_and_draws_card_border_last() {
        let registry = ThemeRegistry::new_with_builtins();
        let palette = registry.get("github-light").clone();
        let i18n = I18n::default();
        let ctx = egui::Context::default();
        let graph = sample_diagram();
        let menu_ctx = StructuredMenuContext {
            file_type: crate::model::FileType::Json,
            structured_mode: crate::model::StructuredViewMode::Diagram,
            view_mode: crate::model::ViewMode::Split,
            csv_delimiter: crate::model::CsvDelimiter::Auto,
            csv_has_header: true,
        };

        // Render across two close canvas zoom levels and ensure text meshes scale smoothly
        // using fixed supersampled rasterization without breaking card borders.
        let mut state = DiagramViewState::default();
        state.pending_fit = false;

        state.canvas_zoom = 1.0;
        let mut out_100 = ctx.run_ui(egui::RawInput::default(), |ui| {
            state.show(ui, &graph, 1, menu_ctx, None, &palette, ZoomState::default(), &i18n);
        });
        let text_scales_100: Vec<f32> = out_100
            .shapes
            .iter()
            .filter_map(|cs| match &cs.shape {
                egui::Shape::Text(ts) => Some(ts.galley.job.sections.first()?.format.font_id.size),
                _ => None,
            })
            .collect();
        out_100.textures_delta.clear();

        state.canvas_zoom = 1.07;
        let mut out_107 = ctx.run_ui(egui::RawInput::default(), |ui| {
            state.show(ui, &graph, 1, menu_ctx, None, &palette, ZoomState::default(), &i18n);
        });
        let text_scales_107: Vec<f32> = out_107
            .shapes
            .iter()
            .filter_map(|cs| match &cs.shape {
                egui::Shape::Text(ts) => Some(ts.galley.job.sections.first()?.format.font_id.size),
                _ => None,
            })
            .collect();
        out_107.textures_delta.clear();

        assert!(!text_scales_100.is_empty());
        assert_eq!(text_scales_100, text_scales_107);

        // Verify paint_diagram_card emits the continuous outer border rect_stroke LAST.
        let mut out_card = ctx.run_ui(egui::RawInput::default(), |ui| {
            let layout = compute_diagram_layout(&graph, &HashSet::new(), ZoomState::default(), |s, sz, _| {
                s.chars().count() as f32 * sz * 0.6
            });
            let card = &layout.cards[&1];
            let node = &graph.nodes[card.node_idx];
            paint_diagram_card(
                ui.painter(),
                node,
                card,
                card.rect,
                1.07,
                false,
                None,
                false,
                false,
                false,
                None,
                &palette,
                &i18n,
                &FontFamily::Proportional,
                &FontFamily::Monospace,
            );
        });
        let last_rect = out_card
            .shapes
            .iter()
            .rev()
            .find_map(|cs| match &cs.shape {
                egui::Shape::Rect(r) => Some(r),
                _ => None,
            })
            .expect("card should emit rect shapes");
        assert_eq!(last_rect.fill, Color32::TRANSPARENT);
        assert!(last_rect.stroke.width > 0.0);
        assert_eq!(last_rect.rect.size(), {
            let layout = compute_diagram_layout(&graph, &HashSet::new(), ZoomState::default(), |s, sz, _| {
                s.chars().count() as f32 * sz * 0.6
            });
            layout.cards[&1].rect.size()
        });
        out_card.textures_delta.clear();
    }

    fn build_wide_array_graph(item_count: usize) -> DiagramGraph {
        let mut nodes = Vec::with_capacity(item_count + 1);
        let mut edges = Vec::with_capacity(item_count);
        let mut root_children = Vec::with_capacity(item_count);
        let mut root_props = Vec::with_capacity(item_count);

        for i in 0..item_count {
            let id = i + 1;
            let off = 10 + i * 20;
            root_children.push(id);
            root_props.push(DiagramProp {
                key: format!("[{i}]"),
                value: "{1}".to_owned(),
                kind: ValueKind::Object,
                child_node_id: Some(id),
                byte_offset: off,
                byte_end: off + 15,
            });
            edges.push(DiagramEdge {
                from_node: 0,
                from_prop_idx: Some(i),
                to_node: id,
                label: None,
            });
        }

        nodes.push(DiagramNode {
            id: 0,
            title: "$".to_owned(),
            badge: format!("[{item_count}]"),
            badge_kind: DiagramBadgeKind::Array,
            path: "$".to_owned(),
            byte_offset: 0,
            byte_end: 10 + item_count * 20,
            props: root_props,
            children: root_children,
        });

        for i in 0..item_count {
            let id = i + 1;
            let off = 10 + i * 20;
            nodes.push(DiagramNode {
                id,
                title: format!("[{i}]"),
                badge: "{1}".to_owned(),
                badge_kind: DiagramBadgeKind::Object,
                path: format!("$[{i}]"),
                byte_offset: off,
                byte_end: off + 15,
                props: vec![DiagramProp {
                    key: "id".to_owned(),
                    value: i.to_string(),
                    kind: ValueKind::Number,
                    child_node_id: None,
                    byte_offset: off + 2,
                    byte_end: off + 12,
                }],
                children: Vec::new(),
            });
        }

        DiagramGraph {
            root: Some(0),
            nodes,
            edges,
            truncated: false,
            total_source_nodes: item_count + 1,
        }
    }

    #[test]
    fn focus_window_centers_around_deep_and_wide_nodes_within_budget() {
        let graph = build_wide_array_graph(1_200);
        let id_to_idx: HashMap<usize, usize> = graph
            .nodes
            .iter()
            .enumerate()
            .map(|(i, n)| (n.id, i))
            .collect();
        let parent_of: HashMap<usize, usize> = graph
            .edges
            .iter()
            .map(|e| (e.to_node, e.from_node))
            .collect();

        // Focusing on item #1050 (node_id = 1051) keeps root + item #1050 + nearby siblings within 600.
        let window = compute_focus_window(&graph, 1051, DIAGRAM_WINDOW_MAX_NODES, &id_to_idx, &parent_of);
        assert_eq!(window.len(), DIAGRAM_WINDOW_MAX_NODES);
        assert!(window.contains(&0), "root must always be included");
        assert!(window.contains(&1051), "focused node must be included");
        assert!(window.contains(&1050) && window.contains(&1052), "immediate siblings included");
        assert!(!window.contains(&1), "distant node outside window should be omitted");

        let layout = compute_diagram_layout_windowed(
            &graph,
            &HashSet::new(),
            Some(&window),
            ZoomState::default(),
            |s, sz, _| s.chars().count() as f32 * sz * 0.6,
        );
        assert_eq!(layout.cards.len(), DIAGRAM_WINDOW_MAX_NODES);
        assert_eq!(layout.visible_edge_indices.len(), DIAGRAM_WINDOW_MAX_NODES - 1);
        assert_eq!(layout.cards[&0].window_hidden_children, 1_200 - (DIAGRAM_WINDOW_MAX_NODES - 1));
    }

    #[test]
    fn reveal_byte_offset_refocuses_window_for_nodes_beyond_initial_600() {
        let graph = build_wide_array_graph(1_200);
        let registry = ThemeRegistry::new_with_builtins();
        let palette = registry.get("one-dark").clone();
        let i18n = I18n::default();
        let ctx = egui::Context::default();
        let menu_ctx = StructuredMenuContext {
            file_type: crate::model::FileType::Json,
            structured_mode: crate::model::StructuredViewMode::Diagram,
            view_mode: crate::model::ViewMode::Split,
            csv_delimiter: crate::model::CsvDelimiter::Auto,
            csv_has_header: true,
        };

        let mut state = DiagramViewState::default();
        let mut out1 = ctx.run_ui(egui::RawInput::default(), |ui| {
            state.show(ui, &graph, 1, menu_ctx, None, &palette, ZoomState::default(), &i18n);
        });
        out1.textures_delta.clear();
        assert_eq!(state.layout.cards.len(), DIAGRAM_WINDOW_MAX_NODES);
        assert!(!state.layout.cards.contains_key(&1101));

        // Reveal byte offset belonging to item #1100 (node_id = 1101)
        let target_off = 10 + 1100 * 20 + 4;
        assert!(state.reveal_byte_offset(&graph, target_off));
        assert_eq!(state.selected_node, Some(1101));
        assert_eq!(state.focus_node, Some(1101));

        let mut out2 = ctx.run_ui(egui::RawInput::default(), |ui| {
            state.show(ui, &graph, 1, menu_ctx, None, &palette, ZoomState::default(), &i18n);
        });
        out2.textures_delta.clear();
        assert_eq!(state.layout.cards.len(), DIAGRAM_WINDOW_MAX_NODES);
        assert!(state.layout.cards.contains_key(&1101));
        assert!(state.layout.cards.contains_key(&0));
    }

    #[test]
    fn compute_hud_rect_anchors_bottom_right_in_ltr_and_bottom_left_in_rtl() {
        let locales = crate::i18n::LocaleRegistry::new_with_builtins();
        let i18n_ltr = locales.build_i18n("en");
        let i18n_rtl = locales.build_i18n("ar");
        assert!(!i18n_ltr.is_rtl());
        assert!(i18n_rtl.is_rtl());

        let canvas = Rect::from_min_max(Pos2::new(40.0, 20.0), Pos2::new(640.0, 420.0));
        let zoom = ZoomState::default();
        let ctx = egui::Context::default();
        let mut ltr_rect = Rect::NOTHING;
        let mut rtl_rect = Rect::NOTHING;

        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            ltr_rect = compute_hud_rect(ui, canvas, zoom, &i18n_ltr);
            rtl_rect = compute_hud_rect(ui, canvas, zoom, &i18n_rtl);
        });
        out.textures_delta.clear();

        assert!((ltr_rect.right() - (canvas.right() - 12.0)).abs() < 0.01);
        assert!((ltr_rect.bottom() - (canvas.bottom() - 12.0)).abs() < 0.01);

        assert!((rtl_rect.left() - (canvas.left() + 12.0)).abs() < 0.01);
        assert!((rtl_rect.bottom() - (canvas.bottom() - 12.0)).abs() < 0.01);
        assert!(rtl_rect.right() < canvas.center().x);
    }
}
