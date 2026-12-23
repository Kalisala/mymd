//! Multi-file tab bar strip rendered below the top toolbar.

use std::path::PathBuf;

use egui::{
    Align, Button, Color32, CornerRadius, CursorIcon, FontId, Id, Layout, Order, PointerButton,
    Rect, RichText, ScrollArea, Sense, Stroke, Ui, pos2, vec2,
};

use crate::bidi;
use crate::i18n::I18n;
use crate::model::ThemePalette;
use crate::tab::{Tab, disambiguated_titles};
use crate::toolbar::{ui_galley, ui_menu_text, ui_widget_text, with_tooltip};
use crate::ui_icons::{self, UiIcon};

const TAB_BAR_HEIGHT_LTR: f32 = 32.0;
const TAB_BAR_HEIGHT_RTL: f32 = 34.0;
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
    last_is_rtl: Option<bool>,
    pending_scroll_x: Option<f32>,
}

fn format_tab_title(title: &str, is_rtl: bool) -> String {
    if is_rtl && !bidi::contains_rtl_char(title) {
        bidi::ltr_isolate(title)
    } else {
        title.to_owned()
    }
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
    let ui_dir = i18n.direction();
    let is_rtl = ui_dir.is_rtl();
    let bar_h = if is_rtl {
        TAB_BAR_HEIGHT_RTL
    } else {
        TAB_BAR_HEIGHT_LTR
    };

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
    let bar_rect = Rect::from_min_size(bar_rect.min, vec2(bar_rect.width(), bar_h));
    ui.painter().rect_filled(bar_rect, CornerRadius::ZERO, bg_bar);
    ui.painter().line_segment(
        [
            pos2(bar_rect.min.x, bar_rect.max.y - 0.5),
            pos2(bar_rect.max.x, bar_rect.max.y - 0.5),
        ],
        Stroke::new(1.0, border),
    );

    // Reserve end-side action buttons (`+` new tab, `▾` all-tabs dropdown):
    // right edge in LTR, left edge in RTL.
    let end_controls_w = if tabs.len() > 1 { 60.0 } else { 32.0 };
    let tabs_area_w = (bar_rect.width() - end_controls_w - 6.0).max(60.0);

    let font_id = FontId::proportional(12.5);
    let mut display_titles: Vec<String> = Vec::with_capacity(tabs.len());
    let mut tab_widths: Vec<f32> = Vec::with_capacity(tabs.len());
    for (idx, tab) in tabs.iter().enumerate() {
        let title = &titles[idx];
        let display_title = format_tab_title(title, is_rtl);
        let text_w = if is_rtl || bidi::contains_rtl_char(title) {
            ui_galley(ui, &display_title, font_id.clone(), text_primary, ui_dir)
                .size()
                .x
        } else {
            ui.fonts_mut(|f| {
                f.layout_no_wrap(title.clone(), font_id.clone(), text_primary)
                    .size()
                    .x
            })
        };
        let extra_w = 40.0 + if tab.disk_conflict_warning { 16.0 } else { 0.0 };
        let tab_w = (text_w + extra_w).clamp(TAB_MIN_WIDTH, TAB_MAX_WIDTH);
        display_titles.push(display_title);
        tab_widths.push(tab_w);
    }
    let total_tabs_w: f32 = tab_widths.iter().sum();

    let mut tab_rects: Vec<Rect> = vec![Rect::NOTHING; tabs.len()];

    let dir_changed = state.last_is_rtl != Some(is_rtl);
    let active_changed = state.last_active_idx != Some(active_idx) || dir_changed;
    state.last_active_idx = Some(active_idx);
    state.last_is_rtl = Some(is_rtl);
    if dir_changed && is_rtl && active_idx == 0 && total_tabs_w > tabs_area_w && state.pending_scroll_x.is_none() {
        state.pending_scroll_x = Some((total_tabs_w - tabs_area_w).max(0.0));
    }

    ui.allocate_ui_with_layout(
        vec2(bar_rect.width(), bar_h),
        bidi::row_layout(is_rtl),
        |ui| {
            ui.spacing_mut().item_spacing = vec2(0.0, 0.0);

            // Horizontally scrollable tab strip.
            ui.allocate_ui_with_layout(
                vec2(tabs_area_w, bar_h),
                Layout::left_to_right(Align::Center),
                |ui| {
                    let tabs_strip_rect = ui.max_rect();
                    let mut scroll = ScrollArea::horizontal()
                        .id_salt("mymd_tab_bar_scroll")
                        .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden)
                        .auto_shrink([false, true]);
                    if let Some(target_x) = state.pending_scroll_x.take() {
                        scroll = scroll.horizontal_scroll_offset(target_x.max(0.0));
                    }
                    let scroll_out = scroll.show(ui, |ui| {
                        ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
                        // In RTL, tabs are painted in visual L->R order (last tab leftmost, tab 0
                        // rightmost) so ScrollArea's positive scroll offsets work naturally. When
                        // tabs don't overflow, leading space pins tab 0 flush to the right edge.
                        if is_rtl && total_tabs_w < tabs_area_w {
                            ui.add_space(tabs_area_w - total_tabs_w);
                        }

                        let order: Vec<usize> = if is_rtl {
                            (0..tabs.len()).rev().collect()
                        } else {
                            (0..tabs.len()).collect()
                        };

                        for idx in order {
                            let tab = &tabs[idx];
                            let is_active = idx == active_idx;
                            let is_dirty = tab.is_dirty();
                            let has_conflict = tab.disk_conflict_warning;
                            let title = &titles[idx];
                            let display_title = &display_titles[idx];
                            let tab_w = tab_widths[idx];

                            let (rect, resp) = ui.allocate_exact_size(
                                vec2(tab_w, bar_h),
                                Sense::click_and_drag(),
                            );
                            if is_active && active_changed {
                                resp.scroll_to_me(None);
                            }
                            tab_rects[idx] = rect;

                            let hovered = resp.hovered();
                            let pointer_pos = ui.input(|i| i.pointer.hover_pos());
                            let close_center_x = if is_rtl {
                                rect.min.x + 14.0
                            } else {
                                rect.max.x - 14.0
                            };
                            let close_rect = Rect::from_center_size(
                                pos2(close_center_x, rect.center().y),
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

                            // End-side tab divider
                            let sep_x = if is_rtl {
                                rect.min.x + 0.5
                            } else {
                                rect.max.x - 0.5
                            };
                            ui.painter().line_segment(
                                [
                                    pos2(sep_x, rect.min.y + 5.0),
                                    pos2(sep_x, rect.max.y - 5.0),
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

                            let title_color = if is_active || hovered {
                                text_primary
                            } else {
                                text_muted
                            };

                            if is_rtl {
                                // Optional conflict indicator on inline-start (right) edge
                                let mut text_right = rect.max.x - 10.0;
                                if has_conflict {
                                    ui.painter().text(
                                        pos2(text_right, rect.center().y),
                                        egui::Align2::RIGHT_CENTER,
                                        "!",
                                        FontId::proportional(12.0),
                                        warning,
                                    );
                                    text_right -= 12.0;
                                }

                                // Title text clipped to [close_rect.max.x + 4.0, text_right], right-aligned
                                let text_left = close_rect.max.x + 4.0;
                                let text_clip = Rect::from_min_max(
                                    pos2(text_left, rect.min.y),
                                    pos2(text_right.max(text_left), rect.max.y),
                                );
                                let galley = if tab.is_loaded() {
                                    ui_galley(ui, display_title, font_id.clone(), title_color, ui_dir)
                                } else {
                                    let job = bidi::layout_ui_text(
                                        display_title,
                                        egui::TextFormat {
                                            font_id: font_id.clone(),
                                            color: title_color,
                                            italics: true,
                                            ..Default::default()
                                        },
                                        ui_dir,
                                    );
                                    ui.fonts_mut(|f| f.layout_job(job))
                                };
                                let text_x = text_right - galley.size().x;
                                let text_y = rect.center().y - galley.size().y * 0.5;
                                ui.painter()
                                    .with_clip_rect(text_clip)
                                    .galley(pos2(text_x, text_y), galley, title_color);
                            } else {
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
                                let galley = if bidi::needs_rtl_shaping(title) {
                                    if tab.is_loaded() {
                                        ui_galley(ui, title, font_id.clone(), title_color, ui_dir)
                                    } else {
                                        let job = bidi::layout_ui_text(
                                            title,
                                            egui::TextFormat {
                                                font_id: font_id.clone(),
                                                color: title_color,
                                                italics: true,
                                                ..Default::default()
                                            },
                                            ui_dir,
                                        );
                                        ui.fonts_mut(|f| f.layout_job(job))
                                    }
                                } else {
                                    ui.fonts_mut(|f| {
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
                                    })
                                };
                                let text_y = rect.center().y - galley.size().y * 0.5;
                                ui.painter()
                                    .with_clip_rect(text_clip)
                                    .galley(pos2(text_left, text_y), galley, title_color);
                            }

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
                                .map(|p| {
                                    let s = p.display().to_string();
                                    if is_rtl {
                                        bidi::ltr_isolate(&s)
                                    } else {
                                        s
                                    }
                                })
                                .unwrap_or_else(|| display_title.clone());
                            let resp = with_tooltip(resp, &tooltip, ui_dir);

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
                                        Button::new(ui_menu_text(ui, i18n.t("tabs.close"), ui_dir))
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
                                        Button::new(ui_menu_text(
                                            ui,
                                            i18n.t("tabs.close_others"),
                                            ui_dir,
                                        )),
                                    )
                                    .clicked()
                                {
                                    actions.push(TabBarAction::CloseOthers(idx));
                                    ui.close();
                                }
                                if ui
                                    .add_enabled(
                                        idx + 1 < total_tabs,
                                        Button::new(ui_menu_text(
                                            ui,
                                            i18n.t("tabs.close_right"),
                                            ui_dir,
                                        )),
                                    )
                                    .clicked()
                                {
                                    actions.push(TabBarAction::CloseToRight(idx));
                                    ui.close();
                                }
                                if ui
                                    .add_enabled(
                                        any_saved && total_tabs > 1,
                                        Button::new(ui_menu_text(
                                            ui,
                                            i18n.t("tabs.close_saved"),
                                            ui_dir,
                                        )),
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
                                            Button::new(ui_menu_text(
                                                ui,
                                                i18n.t("tabs.reopen_closed"),
                                                ui_dir,
                                            ))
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
                                    if ui
                                        .button(ui_menu_text(ui, i18n.t("tabs.copy_path"), ui_dir))
                                        .clicked()
                                    {
                                        actions.push(TabBarAction::CopyPath(p.clone()));
                                        ui.close();
                                    }
                                    if ui
                                        .button(ui_menu_text(
                                            ui,
                                            i18n.t("tabs.reveal_in_tree"),
                                            ui_dir,
                                        ))
                                        .clicked()
                                    {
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
                                let next_x = if is_rtl {
                                    (cur_offset + wheel_y).clamp(0.0, max_scroll)
                                } else {
                                    (cur_offset - wheel_y).clamp(0.0, max_scroll)
                                };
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
            if with_tooltip(add_btn, i18n.t("tabs.new_tab_tooltip"), ui_dir).clicked() {
                actions.push(TabBarAction::NewTab);
            }

            // `▾` Tab list overflow dropdown when multiple tabs are open
            if tabs.len() > 1 {
                let menu_id = Id::unique("mymd_tab_overflow_menu");
                let drop_btn = with_tooltip(
                    ui_icons::ghost_button(ui, UiIcon::ChevronDown, 13.0, vec2(24.0, 24.0), palette),
                    i18n.t("tabs.list_tooltip"),
                    ui_dir,
                );
                let popup_align = if is_rtl {
                    egui::RectAlign::BOTTOM_START
                } else {
                    egui::RectAlign::BOTTOM_END
                };
                egui::Popup::menu(&drop_btn)
                    .id(menu_id)
                    .align(popup_align)
                    .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
                    .show(|ui| {
                        ui.set_min_width(220.0);
                        ui.set_max_height(320.0);
                        ScrollArea::vertical().show(ui, |ui| {
                            ui.with_layout(
                                Layout::top_down_justified(bidi::start_align(is_rtl)),
                                |ui| {
                                    for (idx, tab) in tabs.iter().enumerate() {
                                        let prefix = if tab.is_dirty() { "● " } else { "   " };
                                        let label = format!("{prefix}{}", display_titles[idx]);
                                        let color = if idx == active_idx {
                                            accent
                                        } else {
                                            text_primary
                                        };
                                        let widget_text = if is_rtl
                                            || bidi::contains_rtl_char(&titles[idx])
                                        {
                                            ui_widget_text(
                                                &label,
                                                FontId::proportional(12.5),
                                                color,
                                                ui_dir,
                                            )
                                        } else {
                                            let mut rt = RichText::new(label).size(12.5);
                                            if idx == active_idx {
                                                rt = rt.strong().color(accent);
                                            } else {
                                                rt = rt.color(text_primary);
                                            }
                                            rt.into()
                                        };
                                        if ui
                                            .selectable_label(idx == active_idx, widget_text)
                                            .clicked()
                                        {
                                            actions.push(TabBarAction::Select(idx));
                                            ui.close();
                                        }
                                    }
                                },
                            );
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
                let target_idx = compute_drop_index(&tab_rects, pos.x, is_rtl);
                let indicator_x = if is_rtl {
                    if target_idx < tab_rects.len() {
                        tab_rects[target_idx].max.x
                    } else {
                        tab_rects.last().map_or(bar_rect.min.x, |r| r.min.x)
                    }
                } else if target_idx < tab_rects.len() {
                    tab_rects[target_idx].min.x
                } else {
                    tab_rects.last().map_or(bar_rect.max.x, |r| r.max.x)
                };
                ui.ctx().layer_painter(egui::LayerId::new(
                    Order::Foreground,
                    Id::unique("mymd_tab_drag_indicator"),
                ))
                .rect_filled(
                    Rect::from_min_size(pos2(indicator_x - 1.0, bar_rect.min.y + 2.0), vec2(2.5, bar_h - 4.0)),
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

fn compute_drop_index(rects: &[Rect], x: f32, is_rtl: bool) -> usize {
    for (i, r) in rects.iter().enumerate() {
        if is_rtl {
            if x > r.center().x {
                return i;
            }
        } else if x < r.center().x {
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

    #[test]
    fn compute_drop_index_ltr_and_rtl() {
        let ltr_rects = vec![
            Rect::from_min_max(pos2(0.0, 0.0), pos2(100.0, 32.0)),
            Rect::from_min_max(pos2(100.0, 0.0), pos2(200.0, 32.0)),
            Rect::from_min_max(pos2(200.0, 0.0), pos2(300.0, 32.0)),
        ];
        assert_eq!(compute_drop_index(&ltr_rects, 10.0, false), 0);
        assert_eq!(compute_drop_index(&ltr_rects, 75.0, false), 1);
        assert_eq!(compute_drop_index(&ltr_rects, 175.0, false), 2);
        assert_eq!(compute_drop_index(&ltr_rects, 275.0, false), 3);

        // In RTL, tab 0 sits rightmost and subsequent tabs flow leftward (descending x).
        let rtl_rects = vec![
            Rect::from_min_max(pos2(200.0, 0.0), pos2(300.0, 34.0)),
            Rect::from_min_max(pos2(100.0, 0.0), pos2(200.0, 34.0)),
            Rect::from_min_max(pos2(0.0, 0.0), pos2(100.0, 34.0)),
        ];
        assert_eq!(compute_drop_index(&rtl_rects, 290.0, true), 0);
        assert_eq!(compute_drop_index(&rtl_rects, 225.0, true), 1);
        assert_eq!(compute_drop_index(&rtl_rects, 125.0, true), 2);
        assert_eq!(compute_drop_index(&rtl_rects, 25.0, true), 3);
    }

    #[test]
    fn rtl_tab_bar_places_overflow_button_on_left_edge() {
        let registry = ThemeRegistry::new_with_builtins();
        let palette = registry.get("one-dark").clone();
        let locales = crate::i18n::LocaleRegistry::new_with_builtins();
        let i18n = locales.build_i18n("ar");
        assert!(i18n.is_rtl());
        let fonts = AppliedFonts::default();
        let tabs = vec![
            Tab::from_document(Document::new_empty(), false, &fonts),
            Tab::from_document(Document::new_empty(), false, &fonts),
        ];
        let mut state = TabBarState::default();
        let ctx = egui::Context::default();
        let menu_id = Id::unique("mymd_tab_overflow_menu");

        let screen = Rect::from_min_size(pos2(0.0, 0.0), vec2(800.0, 600.0));
        let mut out1 = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            },
            |ui| {
                egui::Panel::top("test_tab_bar_rtl")
                    .frame(Frame::new().inner_margin(Margin::ZERO))
                    .show(ui, |ui| {
                        render_tab_bar(ui, &tabs, 0, false, &mut state, &palette, &i18n);
                    });
            },
        );
        out1.textures_delta.clear();
        assert!(!egui::Popup::is_id_open(&ctx, menu_id));

        // In RTL, `▾` sits on the far left of the 800px bar (x ≈ 24, y ≈ 17).
        let click_pos = pos2(24.0, 17.0);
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
                    egui::Panel::top("test_tab_bar_rtl")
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
            "clicking the RTL left-edge tab overflow button should open the popup"
        );
    }
}
