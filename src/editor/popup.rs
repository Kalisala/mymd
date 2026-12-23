use egui::{
    Align2, Color32, CornerRadius, Event, FontId, Frame, Id, Key, LayerId, Margin, Modifiers,
    Order, Rect, ScrollArea, Sense, Stroke, TextFormat, Ui, pos2, vec2,
};

use crate::bidi::{self, DirHint, TextDir};
use crate::i18n::I18n;
use crate::model::{CompletionKind, CompletionResult, ThemePalette};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PopupKeyEvents {
    pub move_up: bool,
    pub move_down: bool,
    pub accept: bool,
    pub dismiss: bool,
    pub explicit_trigger: bool,
}

/// Intercept completion navigation/trigger keys BEFORE `TextEdit::show` consumes or inserts them.
pub fn intercept_popup_keys(ctx: &egui::Context, popup_open: bool) -> PopupKeyEvents {
    let mut keys = PopupKeyEvents::default();

    ctx.input_mut(|input| {
        keys.explicit_trigger = input.consume_key(Modifiers::CTRL, Key::Space)
            || input.consume_key(Modifiers::COMMAND, Key::Space);

        if popup_open {
            keys.move_up = consume_unmodified_key(input, Key::ArrowUp);
            keys.move_down = consume_unmodified_key(input, Key::ArrowDown);
            keys.accept = consume_unmodified_key(input, Key::Tab)
                || consume_unmodified_key(input, Key::Enter);
            keys.dismiss = consume_unmodified_key(input, Key::Escape);
        }
    });

    keys
}

fn consume_unmodified_key(input: &mut egui::InputState, key: Key) -> bool {
    let mut matched = false;
    input.events.retain(|event| {
        let is_match = matches!(
            event,
            Event::Key {
                key: event_key,
                modifiers,
                pressed: true,
                ..
            } if *event_key == key && modifiers.is_none()
        );
        if is_match {
            matched = true;
            false
        } else {
            true
        }
    });
    matched
}

pub fn popup_layer_id(id: Id) -> LayerId {
    LayerId::new(Order::Foreground, id)
}

/// Render the caret-anchored IntelliSense completion popup.
///
/// Returns `Some(accepted_idx)` if the user clicked on a completion row.
#[allow(clippy::too_many_arguments)]
pub fn show_completion_popup(
    ctx: &egui::Context,
    popup_id: Id,
    caret_rect: Rect,
    result: &CompletionResult,
    selected_idx: &mut usize,
    scroll_to_selected: bool,
    palette: &ThemePalette,
    i18n: &I18n,
) -> Option<usize> {
    if result.items.is_empty() {
        return None;
    }

    if *selected_idx >= result.items.len() {
        *selected_idx = 0;
    }

    let viewport = ctx.content_rect();
    let popup_width = 360.0_f32.min((viewport.width() - 16.0).max(180.0));
    let visible_rows = result.items.len().min(8) as f32;
    let estimated_height = visible_rows * 28.0 + 14.0;

    let margin = 8.0;
    let max_x = (viewport.right() - popup_width - margin).max(viewport.left() + margin);
    let pos_x = caret_rect.left().clamp(viewport.left() + margin, max_x);

    let space_below = viewport.bottom() - (caret_rect.bottom() + 4.0) - margin;
    let space_above = (caret_rect.top() - 4.0) - viewport.top() - margin;
    let flip_above = space_below < estimated_height && space_above > space_below;

    let (pivot, anchor_pos) = if flip_above {
        (Align2::LEFT_BOTTOM, pos2(pos_x, caret_rect.top() - 4.0))
    } else {
        (Align2::LEFT_TOP, pos2(pos_x, caret_rect.bottom() + 4.0))
    };

    let mut accepted_idx: Option<usize> = None;
    let pointer_moved = ctx.input(|i| i.pointer.is_moving());

    egui::Area::new(popup_id)
        .order(Order::Foreground)
        .pivot(pivot)
        .fixed_pos(anchor_pos)
        .constrain_to(viewport)
        .show(ctx, |ui| {
            let frame = Frame::new()
                .fill(palette.popup.bg.to_color32())
                .stroke(Stroke::new(1.0, palette.popup.border.to_color32()))
                .corner_radius(CornerRadius::same(8))
                .shadow(ui.visuals().popup_shadow)
                .inner_margin(Margin::symmetric(4, 4));

            frame.show(ui, |ui| {
                ui.set_min_width(popup_width);
                ui.set_max_width(popup_width);

                ScrollArea::vertical()
                    .id_salt(popup_id.with("scroll"))
                    .max_height(240.0)
                    .auto_shrink([false, true])
                    .show(ui, |ui| {
                        ui.spacing_mut().item_spacing.y = 2.0;

                        for (idx, item) in result.items.iter().enumerate() {
                            let is_selected = idx == *selected_idx;
                            let row_resp = draw_completion_row(
                                ui,
                                item,
                                is_selected,
                                palette,
                                i18n,
                            );

                            if is_selected && scroll_to_selected {
                                row_resp.scroll_to_me(None);
                            }
                            if row_resp.hovered() && pointer_moved {
                                *selected_idx = idx;
                            }
                            if row_resp.clicked() {
                                accepted_idx = Some(idx);
                            }
                        }
                    });
            });
        });

    accepted_idx
}

fn kind_badge<'a>(kind: CompletionKind, palette: &ThemePalette, i18n: &'a I18n) -> (&'a str, Color32) {
    match kind {
        CompletionKind::Snippet => (i18n.t("popup.badge_snippet"), palette.popup.badge_snippet.to_color32()),
        CompletionKind::Heading => (i18n.t("popup.badge_heading"), palette.popup.badge_heading.to_color32()),
        CompletionKind::Language => (i18n.t("popup.badge_language"), palette.popup.badge_lang.to_color32()),
        CompletionKind::Path => (i18n.t("popup.badge_path"), palette.popup.badge_path.to_color32()),
        CompletionKind::Emoji => (i18n.t("popup.badge_emoji"), palette.popup.badge_emoji.to_color32()),
        CompletionKind::Syntax => (i18n.t("popup.badge_syntax"), palette.popup.badge_syntax.to_color32()),
        CompletionKind::Footnote => (i18n.t("popup.badge_footnote"), palette.popup.badge_syntax.to_color32()),
        CompletionKind::Note => (i18n.t("popup.badge_note"), palette.popup.badge_path.to_color32()),
    }
}

fn draw_completion_row(
    ui: &mut Ui,
    item: &crate::model::CompletionItem,
    is_selected: bool,
    palette: &ThemePalette,
    i18n: &I18n,
) -> egui::Response {
    let row_height = 26.0;
    let desired_size = vec2(ui.available_width(), row_height);
    let (rect, response) = ui.allocate_exact_size(desired_size, Sense::click());

    if ui.is_rect_visible(rect) {
        if is_selected {
            ui.painter().rect_filled(
                rect,
                CornerRadius::same(4),
                palette.popup.selected_bg.to_color32(),
            );
        } else if response.hovered() {
            ui.painter().rect_filled(
                rect,
                CornerRadius::same(4),
                palette.ui.hover_bg.to_color32(),
            );
        }

        let (badge_text, badge_color) = kind_badge(item.kind, palette, i18n);
        let content_rect = rect.shrink2(vec2(6.0, 2.0));
        let ui_dir = i18n.direction();
        let rtl = ui_dir.is_rtl();

        ui.scope_builder(
            egui::UiBuilder::new()
                .max_rect(content_rect)
                .layout(bidi::row_layout(rtl)),
            |ui| {
                ui.spacing_mut().item_spacing.x = 6.0;

                let badge_bg = Color32::from_rgba_unmultiplied(
                    badge_color.r(),
                    badge_color.g(),
                    badge_color.b(),
                    38,
                );
                Frame::new()
                    .fill(badge_bg)
                    .stroke(Stroke::new(1.0, badge_color))
                    .corner_radius(CornerRadius::same(4))
                    .inner_margin(Margin::symmetric(5, 1))
                    .show(ui, |ui| {
                        let badge_fmt = TextFormat::simple(FontId::monospace(10.5), badge_color);
                        ui.label(bidi::layout_ui_text(badge_text, badge_fmt, ui_dir));
                    });

                let label_fmt = TextFormat::simple(
                    FontId::proportional(13.0),
                    palette.popup.text.to_color32(),
                );
                let label_job = match item.kind {
                    CompletionKind::Note | CompletionKind::Heading => {
                        let label_dir =
                            bidi::detect_paragraph_dir(&item.label, DirHint::Auto, TextDir::Ltr);
                        bidi::layout_ui_text(&item.label, label_fmt, label_dir)
                    }
                    _ => bidi::layout_ui_text(
                        &bidi::ltr_isolate(&item.label),
                        label_fmt,
                        TextDir::Ltr,
                    ),
                };
                ui.label(label_job);

                if !item.detail.is_empty() {
                    ui.with_layout(bidi::opposite_row_layout(rtl), |ui| {
                        let detail_fmt = TextFormat::simple(
                            FontId::proportional(11.5),
                            palette.popup.detail_text.to_color32(),
                        );
                        ui.add(
                            egui::Label::new(bidi::layout_ui_text(
                                &item.detail,
                                detail_fmt,
                                ui_dir,
                            ))
                            .truncate(),
                        );
                    });
                }
            },
        );
    }

    response
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::i18n::LocaleRegistry;
    use crate::model::{CompletionItem, CompletionKind, CompletionResult};
    use crate::theme::ThemeRegistry;

    #[test]
    fn completion_popup_mirrors_row_in_rtl_and_isolates_code_labels() {
        let ctx = egui::Context::default();
        let locales = LocaleRegistry::new_with_builtins();
        let ar = locales.build_i18n("ar");
        let registry = ThemeRegistry::new_with_builtins();
        let palette = registry.get("github_light");
        let screen = Rect::from_min_size(pos2(0.0, 0.0), vec2(720.0, 480.0));

        let result = CompletionResult {
            trigger: String::new(),
            items: vec![
                CompletionItem {
                    label: "rust".to_owned(),
                    insert_text: "rust".to_owned(),
                    detail: "لغة برمجة".to_owned(),
                    kind: CompletionKind::Language,
                    replace_start_char: 0,
                    replace_end_char: 0,
                    cursor_offset_chars: 4,
                    score: 100,
                },
                CompletionItem {
                    label: "ملاحظة عربية".to_owned(),
                    insert_text: "ملاحظة عربية".to_owned(),
                    detail: "notes/ar.md".to_owned(),
                    kind: CompletionKind::Note,
                    replace_start_char: 0,
                    replace_end_char: 0,
                    cursor_offset_chars: 12,
                    score: 90,
                },
            ],
        };
        let mut selected = 0usize;
        let mut last_shapes = Vec::new();
        for _ in 0..3 {
            let mut out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(screen),
                    ..Default::default()
                },
                |ui| {
                    let _ = show_completion_popup(
                        ui.ctx(),
                        Id::unique("test_rtl_popup"),
                        Rect::from_min_size(pos2(120.0, 80.0), vec2(2.0, 18.0)),
                        &result,
                        &mut selected,
                        false,
                        palette,
                        &ar,
                    );
                },
            );
            out.textures_delta.clear();
            last_shapes = out.shapes;
        }

        let mut rust_x: Option<f32> = None;
        let mut detail_x: Option<f32> = None;
        for cs in &last_shapes {
            if let egui::Shape::Text(ts) = &cs.shape {
                let t = ts.galley.text();
                if t == "rust" {
                    rust_x = Some(ts.pos.x);
                } else if t.contains("برمجة") {
                    detail_x = Some(ts.pos.x);
                }
            }
        }
        let rx = rust_x.expect("expected 'rust' label");
        let dx = detail_x.expect("expected Arabic detail");
        assert!(
            rx > dx,
            "In RTL popup row, label ({rx}) must sit to the right of detail ({dx})"
        );
    }
}
