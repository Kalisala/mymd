//! Multi-file tab bar strip rendered below the top toolbar.

use std::path::PathBuf;

use egui::{
    Align, Button, Color32, CornerRadius, CursorIcon, FontId, Id, Layout, Order, PointerButton,
    Rect, RichText, ScrollArea, Sense, Stroke, Ui, pos2, vec2,
};

use crate::i18n::I18n;
use crate::model::ThemePalette;
use crate::tab::{Tab, disambiguated_titles};
use crate::ui_icons::{self, UiIcon};

const TAB_BAR_HEIGHT: f32 = 32.0;
const TAB_MIN_WIDTH: f32 = 92.0;
const TAB_MAX_WIDTH: f32 = 220.0;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TabBarAction {
    Select(usize),
    Close(usize),
    CloseOthers(usize),
    CloseToRight(usize),
    CloseSaved,
    NewTab,
    Reorder { from: usize, to: usize },
    CopyPath(PathBuf),
    RevealInFileTree(PathBuf),
    ReopenClosed,
}

#[derive(Default)]
pub struct TabBarState {
    dragging_idx: Option<usize>,
    drag_start_x: f32,
    drag_active: bool,
    last_active_idx: Option<usize>,
    pending_scroll_x: Option<f32>,
}

pub fn render_tab_bar(
    ui: &mut Ui,
    tabs: &[Tab],
    active_idx: usize,
    has_recently_closed: bool,
    state: &mut TabBarState,
    palette: &ThemePalette,
    i18n: &I18n,
) -> Vec<TabBarAction> {
    let mut actions = Vec::new();
    let titles = disambiguated_titles(tabs);

    let bg_bar = palette.ui.bg_app.to_color32();
    let bg_active = palette.editor.bg.to_color32();
    let bg_hover = palette.ui.hover_bg.to_color32();
    let border = palette.ui.border.to_color32();
    let accent = palette.ui.accent.to_color32();
    let text_primary = palette.ui.text_primary.to_color32();
    let text_muted = palette.ui.text_muted.to_color32();
    let warning = palette.ui.warning.to_color32();
    let danger = palette.ui.danger.to_color32();

    let bar_rect = ui.available_rect_before_wrap();
    let bar_rect = Rect::from_min_size(bar_rect.min, vec2(bar_rect.width(), TAB_BAR_HEIGHT));
    ui.painter().rect_filled(bar_rect, CornerRadius::ZERO, bg_bar);
    ui.painter().line_segment(
        [
            pos2(bar_rect.min.x, bar_rect.max.y - 0.5),
            pos2(bar_rect.max.x, bar_rect.max.y - 0.5),
        ],
        Stroke::new(1.0, border),
    );

    // Reserve right-side action buttons (`+` new tab, `▾` all-tabs dropdown).
    let right_controls_w = if tabs.len() > 1 { 60.0 } else { 32.0 };
    let tabs_area_w = (bar_rect.width() - right_controls_w - 6.0).max(60.0);

    let mut tab_rects: Vec<Rect> = Vec::with_capacity(tabs.len());

    let active_changed = state.last_active_idx != Some(active_idx);
    state.last_active_idx = Some(active_idx);

    ui.allocate_ui_with_layout(
        vec2(bar_rect.width(), TAB_BAR_HEIGHT),
        Layout::left_to_right(Align::Center),
        |ui| {
            ui.spacing_mut().item_spacing = vec2(0.0, 0.0);

            // Horizontally scrollable tab strip.
            let tabs_strip_rect = Rect::from_min_size(ui.cursor().min, vec2(tabs_area_w, TAB_BAR_HEIGHT));
            ui.allocate_ui_with_layout(
                vec2(tabs_area_w, TAB_BAR_HEIGHT),
                Layout::left_to_right(Align::Center),
                |ui| {
                    let mut scroll = ScrollArea::horizontal()
                        .id_salt("mymd_tab_bar_scroll")
                        .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden)
                        .auto_shrink([false, true]);
                    if let Some(target_x) = state.pending_scroll_x.take() {
                        scroll = scroll.horizontal_scroll_offset(target_x.max(0.0));
                    }
                    let scroll_out = scroll.show(ui, |ui| {
                            ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
                            for (idx, tab) in tabs.iter().enumerate() {
                                let is_active = idx == active_idx;
                                let is_dirty = tab.is_dirty();
                                let has_conflict = tab.disk_conflict_warning;
                                let title = &titles[idx];

                                let font_id = FontId::proportional(12.5);
                                let text_w = ui.fonts_mut(|f| {
                                    f.layout_no_wrap(title.clone(), font_id.clone(), text_primary)
                                        .size()
                                        .x
                                });
                                let extra_w = 40.0 + if has_conflict { 16.0 } else { 0.0 };
                                let tab_w = (text_w + extra_w).clamp(TAB_MIN_WIDTH, TAB_MAX_WIDTH);

                                let (rect, resp) = ui.allocate_exact_size(
                                    vec2(tab_w, TAB_BAR_HEIGHT),
                                    Sense::click_and_drag(),
                                );
                                if is_active && active_changed {
                                    resp.scroll_to_me(None);
                                }
                                tab_rects.push(rect);

                                let hovered = resp.hovered();
                                let pointer_pos = ui.input(|i| i.pointer.hover_pos());
                                let close_rect = Rect::from_center_size(
                                    pos2(rect.max.x - 14.0, rect.center().y),
                                    vec2(18.0, 18.0),
                                );
                                let close_hovered =
                                    pointer_pos.is_some_and(|p| close_rect.contains(p));

                                // Tab background
                                let fill = if is_active {
                                    bg_active
                                } else if hovered {
                                    bg_hover
                                } else {
                                    Color32::TRANSPARENT
                                };
                                if fill != Color32::TRANSPARENT {
                                    ui.painter().rect_filled(rect, CornerRadius::ZERO, fill);
                                }

                                // Right separator
                                ui.painter().line_segment(
                                    [
                                        pos2(rect.max.x - 0.5, rect.min.y + 5.0),
                                        pos2(rect.max.x - 0.5, rect.max.y - 5.0),
                                    ],
                                    Stroke::new(1.0, border.linear_multiply(0.7)),
                                );

                                // Active top accent bar + bottom mask to blend into editor
                                if is_active {
                                    ui.painter().rect_filled(
                                        Rect::from_min_size(rect.min, vec2(rect.width(), 2.0)),
                                        CornerRadius::ZERO,
                                        accent,
                                    );
                                    ui.painter().line_segment(
                                        [
                                            pos2(rect.min.x, rect.max.y - 0.5),
                                            pos2(rect.max.x, rect.max.y - 0.5),
                                        ],
                                        Stroke::new(1.5, bg_active),
                                    );
                                }

                                // Optional conflict indicator
                                let mut text_left = rect.min.x + 10.0;
                                if has_conflict {
                                    ui.painter().text(
                                        pos2(text_left, rect.center().y),
                                        egui::Align2::LEFT_CENTER,
                                        "!",
                                        FontId::proportional(12.0),
                                        warning,
                                    );
                                    text_left += 12.0;
                                }

                                // Title text clipped before close button
                                let text_right = close_rect.min.x - 4.0;
                                let text_clip = Rect::from_min_max(
                                    pos2(text_left, rect.min.y),
                                    pos2(text_right.max(text_left), rect.max.y),
                                );
                                let title_color = if is_active {
                                    text_primary
                                } else if hovered {
                                    text_primary
                                } else {
                                    text_muted
                                };
                                let galley = ui.fonts_mut(|f| {
                                    let mut job = egui::text::LayoutJob::single_section(
                                        title.clone(),
                                        egui::TextFormat {
                                            font_id: font_id.clone(),
                                            color: title_color,
                                            italics: !tab.is_loaded(),
                                            ..Default::default()
                                        },
                                    );
                                    job.wrap = egui::text::TextWrapping {
                                        max_width: text_clip.width().max(8.0),
                                        max_rows: 1,
                                        break_anywhere: true,
                                        overflow_character: Some('…'),
                                    };
                                    f.layout_job(job)
                                });
                                let text_y = rect.center().y - galley.size().y * 0.5;
                                ui.painter()
                                    .with_clip_rect(text_clip)
                                    .galley(pos2(text_left, text_y), galley, title_color);

                                // Dirty dot or close `×` button
                                let show_close_x = is_active || hovered || close_hovered;
                                if close_hovered {
                                    ui.painter().rect_filled(
                                        close_rect,
                                        CornerRadius::same(4),
                                        bg_hover.linear_multiply(1.25),
                                    );
                                }
                                if is_dirty && !close_hovered {
                                    ui.painter().circle_filled(
                                        close_rect.center(),
                                        3.5,
                                        if has_conflict { warning } else { accent },
                                    );
                                } else if show_close_x {
                                    let c = if close_hovered {
                                        if is_dirty { danger } else { text_primary }
                                    } else {
                                        text_muted
                                    };
                                    ui_icons::paint(ui, UiIcon::Close, close_rect.center(), 10.5, c);
                                }

                                // Cursor & Tooltip
                                if hovered {
                                    ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                                }
                                let tooltip = tab
                                    .path()
                                    .map(|p| p.display().to_string())
                                    .unwrap_or_else(|| title.clone());
                                let resp = resp.on_hover_text(tooltip);

                                // Click handling
                                if resp.clicked_by(PointerButton::Middle) {
                                    actions.push(TabBarAction::Close(idx));
                                } else if resp.clicked_by(PointerButton::Primary) {
                                    if close_hovered {
                                        actions.push(TabBarAction::Close(idx));
                                    } else if !is_active {
                                        actions.push(TabBarAction::Select(idx));
                                    }
                                }

                                // Drag-to-reorder initiation
                                if resp.drag_started_by(PointerButton::Primary) && !close_hovered {
                                    state.dragging_idx = Some(idx);
                                    state.drag_start_x =
                                        resp.interact_pointer_pos().map_or(rect.center().x, |p| p.x);
                                    state.drag_active = false;
                                }

                                // Context menu
                                let tab_path = tab.path().map(PathBuf::from);
                                let total_tabs = tabs.len();
                                let any_saved = tabs.iter().any(|t| !t.is_dirty());
                                resp.context_menu(|ui| {
                                    ui.set_min_width(180.0);
                                    if ui
                                        .add(
                                            Button::new(i18n.t("tabs.close"))
                                                .shortcut_text("Ctrl+W"),
                                        )
                                        .clicked()
                                    {
                                        actions.push(TabBarAction::Close(idx));
                                        ui.close();
                                    }
                                    if ui
                                        .add_enabled(
                                            total_tabs > 1,
                                            Button::new(i18n.t("tabs.close_others")),
                                        )
                                        .clicked()
                                    {
                                        actions.push(TabBarAction::CloseOthers(idx));
                                        ui.close();
                                    }
                                    if ui
                                        .add_enabled(
                                            idx + 1 < total_tabs,
                                            Button::new(i18n.t("tabs.close_right")),
                                        )
                                        .clicked()
                                    {
                                        actions.push(TabBarAction::CloseToRight(idx));
                                        ui.close();
                                    }
                                    if ui
                                        .add_enabled(
                                            any_saved && total_tabs > 1,
                                            Button::new(i18n.t("tabs.close_saved")),
                                        )
                                        .clicked()
                                    {
                                        actions.push(TabBarAction::CloseSaved);
                                        ui.close();
                                    }
                                    if has_recently_closed {
                                        ui.separator();
                                        if ui
                                            .add(
                                                Button::new(i18n.t("tabs.reopen_closed"))
                                                    .shortcut_text("Ctrl+Shift+T"),
                                            )
                                            .clicked()
                                        {
                                            actions.push(TabBarAction::ReopenClosed);
                                            ui.close();
                                        }
                                    }
                                    if let Some(ref p) = tab_path {
                                        ui.separator();
                                        if ui.button(i18n.t("tabs.copy_path")).clicked() {
                                            actions.push(TabBarAction::CopyPath(p.clone()));
                                            ui.close();
                                        }
                                        if ui.button(i18n.t("tabs.reveal_in_tree")).clicked() {
                                            actions.push(TabBarAction::RevealInFileTree(p.clone()));
                                            ui.close();
                                        }
                                    }
                                });
                            }
                        });

                    // Map vertical wheel over the tab strip to horizontal scroll when overflowing.
                    let content_w = scroll_out.content_size.x;
                    let viewport_w = scroll_out.inner_rect.width();
                    let max_scroll = (content_w - viewport_w).max(0.0);
                    let cur_offset = scroll_out.state.clamped_offset().x;
                    if max_scroll > 1.0 {
                        let pointer_over_strip = ui
                            .input(|i| i.pointer.hover_pos())
                            .is_some_and(|p| tabs_strip_rect.contains(p));
                        if pointer_over_strip {
                            let wheel_y = ui.input(|i| i.smooth_scroll_delta.y);
                            if wheel_y.abs() > 0.1 {
                                let next_x = (cur_offset - wheel_y).clamp(0.0, max_scroll);
                                if (next_x - cur_offset).abs() > 0.1 {
                                    state.pending_scroll_x = Some(next_x);
                                    ui.ctx().request_repaint();
                                }
                            }
                        }

                        // Subtle edge-fade gradients indicating off-screen tabs.
                        let fade_w = 24.0_f32.min(viewport_w * 0.25);
                        if cur_offset > 1.0 {
                            let left_fade = Rect::from_min_max(
                                pos2(tabs_strip_rect.min.x, tabs_strip_rect.min.y),
                                pos2(tabs_strip_rect.min.x + fade_w, tabs_strip_rect.max.y - 1.0),
                            );
                            paint_horizontal_fade(ui.painter(), left_fade, bg_bar, Color32::TRANSPARENT);
                        }
                        if cur_offset < max_scroll - 1.0 {
                            let right_fade = Rect::from_min_max(
                                pos2(tabs_strip_rect.max.x - fade_w, tabs_strip_rect.min.y),
                                pos2(tabs_strip_rect.max.x, tabs_strip_rect.max.y - 1.0),
                            );
                            paint_horizontal_fade(ui.painter(), right_fade, Color32::TRANSPARENT, bg_bar);
                        }
                    }
                },
            );

            ui.add_space(4.0);

            // `+` New Tab button
            let add_btn = ui_icons::ghost_button(ui, UiIcon::Plus, 14.0, vec2(24.0, 24.0), palette);
            if add_btn
                .on_hover_text(i18n.t("tabs.new_tab_tooltip"))
                .clicked()
            {
                actions.push(TabBarAction::NewTab);
            }

            // `▾` Tab list overflow dropdown when multiple tabs are open
            if tabs.len() > 1 {
                let menu_id = Id::unique("mymd_tab_overflow_menu");
                let drop_btn =
                    ui_icons::ghost_button(ui, UiIcon::ChevronDown, 13.0, vec2(24.0, 24.0), palette)
                        .on_hover_text(i18n.t("tabs.list_tooltip"));
                egui::Popup::menu(&drop_btn)
                    .id(menu_id)
                    .align(egui::RectAlign::BOTTOM_END)
                    .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
                    .show(|ui| {
                        ui.set_min_width(220.0);
                        ui.set_max_height(320.0);
                        ScrollArea::vertical().show(ui, |ui| {
                            for (idx, tab) in tabs.iter().enumerate() {
                                let prefix = if tab.is_dirty() { "● " } else { "   " };
                                let label = format!("{prefix}{}", titles[idx]);
                                let mut rt = RichText::new(label).size(12.5);
                                if idx == active_idx {
                                    rt = rt.strong().color(accent);
                                } else {
                                    rt = rt.color(text_primary);
                                }
                                if ui
                                    .selectable_label(idx == active_idx, rt)
                                    .clicked()
                                {
                                    actions.push(TabBarAction::Select(idx));
                                    ui.close();
                                }
                            }
                        });
                    });
            }
        },
    );

    // Handle active drag-to-reorder overlay & drop.
    if let Some(from) = state.dragging_idx {
        let pointer = ui.input(|i| i.pointer.interact_pos());
        let primary_down = ui.input(|i| i.pointer.primary_down());

        if let Some(pos) = pointer {
            if (pos.x - state.drag_start_x).abs() > 6.0 {
                state.drag_active = true;
            }
            if state.drag_active && !tab_rects.is_empty() {
                let target_idx = compute_drop_index(&tab_rects, pos.x);
                let indicator_x = if target_idx < tab_rects.len() {
                    tab_rects[target_idx].min.x
                } else {
                    tab_rects.last().map_or(bar_rect.max.x, |r| r.max.x)
                };
                ui.ctx().layer_painter(egui::LayerId::new(
                    Order::Foreground,
                    Id::unique("mymd_tab_drag_indicator"),
                ))
                .rect_filled(
                    Rect::from_min_size(pos2(indicator_x - 1.0, bar_rect.min.y + 2.0), vec2(2.5, TAB_BAR_HEIGHT - 4.0)),
                    CornerRadius::same(1),
                    accent,
                );

                if !primary_down {
                    let final_to = if target_idx > from {
                        target_idx.saturating_sub(1)
                    } else {
                        target_idx
                    };
                    if final_to != from && final_to < tabs.len() {
                        actions.push(TabBarAction::Reorder {
                            from,
                            to: final_to,
                        });
                    }
                    state.dragging_idx = None;
                    state.drag_active = false;
                }
            } else if !primary_down {
                state.dragging_idx = None;
                state.drag_active = false;
            }
        } else if !primary_down {
            state.dragging_idx = None;
            state.drag_active = false;
        }
    }

    actions
}

fn compute_drop_index(rects: &[Rect], x: f32) -> usize {
    for (i, r) in rects.iter().enumerate() {
        if x < r.center().x {
            return i;
        }
    }
    rects.len()
}

fn paint_horizontal_fade(painter: &egui::Painter, rect: Rect, left: Color32, right: Color32) {
    let mut mesh = egui::Mesh::default();
    mesh.colored_vertex(rect.left_top(), left);
    mesh.colored_vertex(rect.right_top(), right);
    mesh.colored_vertex(rect.right_bottom(), right);
    mesh.colored_vertex(rect.left_bottom(), left);
    mesh.add_triangle(0, 1, 2);
    mesh.add_triangle(0, 2, 3);
    painter.add(egui::Shape::mesh(mesh));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::document::Document;
    use crate::fonts::AppliedFonts;
    use crate::theme::ThemeRegistry;
    use egui::{Frame, Margin};

    #[test]
    fn clicking_tab_overflow_dropdown_opens_popup() {
        let registry = ThemeRegistry::new_with_builtins();
        let palette = registry.get("one-dark").clone();
        let i18n = I18n::default();
        let fonts = AppliedFonts::default();
        let tabs = vec![
            Tab::from_document(Document::new_empty(), false, &fonts),
            Tab::from_document(Document::new_empty(), false, &fonts),
        ];
        let mut state = TabBarState::default();
        let ctx = egui::Context::default();
        let menu_id = Id::unique("mymd_tab_overflow_menu");

        let screen = Rect::from_min_size(pos2(0.0, 0.0), vec2(800.0, 600.0));
        // Frame 1: render to lay out the tab bar.
        let mut out1 = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            },
            |ui| {
                egui::Panel::top("test_tab_bar")
                    .frame(Frame::new().inner_margin(Margin::ZERO))
                    .show(ui, |ui| {
                        render_tab_bar(ui, &tabs, 0, false, &mut state, &palette, &i18n);
                    });
            },
        );
        out1.textures_delta.clear();
        assert!(!egui::Popup::is_id_open(&ctx, menu_id));

        // The `▾` button sits at the far right of the 800px bar (x ≈ 776, y ≈ 16).
        let click_pos = pos2(776.0, 16.0);
        for pressed in [true, false] {
            let mut out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(screen),
                    events: vec![
                        egui::Event::PointerMoved(click_pos),
                        egui::Event::PointerButton {
                            pos: click_pos,
                            button: PointerButton::Primary,
                            pressed,
                            modifiers: egui::Modifiers::NONE,
                        },
                    ],
                    ..Default::default()
                },
                |ui| {
                    egui::Panel::top("test_tab_bar")
                        .frame(Frame::new().inner_margin(Margin::ZERO))
                        .show(ui, |ui| {
                            render_tab_bar(ui, &tabs, 0, false, &mut state, &palette, &i18n);
                        });
                },
            );
            out.textures_delta.clear();
        }

        assert!(
            egui::Popup::is_id_open(&ctx, menu_id),
            "clicking the tab overflow button should open the All Open Tabs popup"
        );
    }
}
