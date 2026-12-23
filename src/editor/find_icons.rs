//! SVG icons for the find bar. Each is drawn in white, rasterized at the exact physical pixel size,
//! and tinted when painted so it follows the theme and stays sharp at any DPI.

use egui::{
    Button, Color32, ColorImage, CornerRadius, Pos2, Rect, Response, Sense, Stroke, StrokeKind,
    TextFormat, TextureHandle, TextureOptions, Ui, WidgetInfo, accesskit::Role, pos2, vec2,
};
use resvg::{tiny_skia, usvg};

use crate::bidi::{self, TextDir};
use crate::model::ThemePalette;
use crate::ui_icons;

const BUTTON_SIZE: f32 = 26.0;
const ICON_SIZE: f32 = 16.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(super) enum FindIcon {
    Search,
    Prev,
    Next,
    MatchCase,
    WholeWord,
    Close,
    Replace,
    ReplaceAll,
}

impl FindIcon {
    fn svg(self) -> &'static str {
        match self {
            Self::Search => include_str!("../../assets/icons/find-search.svg"),
            Self::Prev => include_str!("../../assets/icons/find-prev.svg"),
            Self::Next => include_str!("../../assets/icons/find-next.svg"),
            Self::MatchCase => include_str!("../../assets/icons/find-match-case.svg"),
            Self::WholeWord => include_str!("../../assets/icons/find-whole-word.svg"),
            Self::Close => include_str!("../../assets/icons/find-close.svg"),
            Self::Replace => include_str!("../../assets/icons/find-replace.svg"),
            Self::ReplaceAll => include_str!("../../assets/icons/find-replace-all.svg"),
        }
    }
}

fn rasterize(icon: FindIcon, px: u32) -> Option<ColorImage> {
    let tree = usvg::Tree::from_str(icon.svg(), &usvg::Options::default()).ok()?;
    let mut pixmap = tiny_skia::Pixmap::new(px, px)?;
    let scale = px as f32 / tree.size().width();
    resvg::render(
        &tree,
        tiny_skia::Transform::from_scale(scale, scale),
        &mut pixmap.as_mut(),
    );
    let size = [px as usize, px as usize];
    Some(ColorImage::from_rgba_premultiplied(size, pixmap.data()))
}

fn texture(ui: &Ui, icon: FindIcon, size: f32) -> Option<TextureHandle> {
    let px = (size * ui.ctx().pixels_per_point()).round().max(1.0) as u32;
    let id = egui::Id::unique(("mymd_find_icon", icon, px));
    if let Some(handle) = ui.ctx().data(|d| d.get_temp::<TextureHandle>(id)) {
        return Some(handle);
    }
    let image = rasterize(icon, px)?;
    let handle = ui
        .ctx()
        .load_texture("mymd_find_icon", image, TextureOptions::LINEAR);
    ui.ctx().data_mut(|d| d.insert_temp(id, handle.clone()));
    Some(handle)
}

/// Directional find icons that should mirror horizontally in RTL UI.
/// (`Search`, `Prev`, `Next`, `MatchCase`, `WholeWord`, and `Close` stay unmirrored.)
pub(super) fn should_mirror_in_rtl(icon: FindIcon) -> bool {
    matches!(icon, FindIcon::Replace | FindIcon::ReplaceAll)
}

pub(super) fn paint_icon_with_flip(
    ui: &Ui,
    icon: FindIcon,
    center: Pos2,
    size: f32,
    color: Color32,
    mirror_x: bool,
) {
    if let Some(tex) = texture(ui, icon, size) {
        // Snap to physical pixels; a fractional offset would blur the strokes.
        let ppp = ui.ctx().pixels_per_point();
        let min = center - vec2(size, size) * 0.5;
        let min = pos2((min.x * ppp).round() / ppp, (min.y * ppp).round() / ppp);
        let px_size = (size * ppp).round().max(1.0) / ppp;
        let uv = ui_icons::icon_uv(mirror_x);
        let rect = Rect::from_min_size(min, vec2(px_size, px_size));
        ui.painter().image(tex.id(), rect, uv, color);
    }
}

#[allow(dead_code)]
pub(super) fn paint_icon(ui: &Ui, icon: FindIcon, center: Pos2, size: f32, color: Color32) {
    paint_icon_with_flip(ui, icon, center, size, color, false);
}

/// Square icon-only button; `active` marks a toggle that is switched on.
pub(super) fn icon_button(
    ui: &mut Ui,
    icon: FindIcon,
    tooltip: &str,
    enabled: bool,
    active: bool,
    palette: &ThemePalette,
) -> Response {
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let (rect, resp) = ui.allocate_exact_size(vec2(BUTTON_SIZE, BUTTON_SIZE), sense);
    resp.widget_info(|| WidgetInfo::selected(Role::Button, enabled, active, tooltip));

    let text = palette.ui.text_primary.to_color32();
    let accent = palette.ui.accent.to_color32();
    let hot = enabled && (resp.hovered() || resp.has_focus());
    let (mut fill, border, tint) = if active {
        (accent.gamma_multiply(0.22), accent, accent)
    } else if hot {
        (text.gamma_multiply(0.10), text.gamma_multiply(0.25), text)
    } else {
        let alpha = if enabled { 0.85 } else { 0.35 };
        (
            Color32::TRANSPARENT,
            Color32::TRANSPARENT,
            text.gamma_multiply(alpha),
        )
    };
    if enabled && resp.is_pointer_button_down_on() {
        fill = palette.ui.selection_bg.to_color32();
    }
    ui.painter().rect(
        rect,
        CornerRadius::same(5),
        fill,
        Stroke::new(1.0, border),
        StrokeKind::Inside,
    );
    paint_icon(ui, icon, rect.center(), ICON_SIZE, tint);
    resp.on_hover_text(tooltip)
}

/// Standard text button with a leading icon (mirrored to the right edge in RTL UI).
pub(super) fn labeled_button_with_dir(
    ui: &mut Ui,
    icon: FindIcon,
    label: &str,
    enabled: bool,
    ui_dir: TextDir,
) -> Response {
    let rtl = ui_dir.is_rtl();
    let pad = ui.spacing().button_padding;
    let font = egui::TextStyle::Button.resolve(ui.style());
    let measure_job = bidi::layout_ui_text(label, TextFormat::simple(font.clone(), Color32::WHITE), ui_dir);
    let label_w = ui.fonts_mut(|f| f.layout_job(measure_job)).size().x;
    let resp = ui
        .scope(|ui| {
            ui.spacing_mut().button_padding = vec2(pad.x + (ICON_SIZE + 6.0) * 0.5, pad.y);
            ui.add_enabled(
                enabled,
                Button::new("").min_size(vec2(
                    pad.x * 2.0 + ICON_SIZE + 6.0 + label_w,
                    BUTTON_SIZE,
                )),
            )
        })
        .inner;
    resp.widget_info(|| WidgetInfo::labeled(Role::Button, enabled, label));
    let mut color = ui.style().interact(&resp).text_color();
    if !enabled {
        color = color.gamma_multiply(0.4);
    }
    let rect = resp.rect;
    let icon_center = pos2(
        bidi::inline_start_x(rect, pad.x + ICON_SIZE * 0.5, rtl),
        rect.center().y,
    );
    paint_icon_with_flip(
        ui,
        icon,
        icon_center,
        ICON_SIZE,
        color,
        rtl && should_mirror_in_rtl(icon),
    );
    let paint_job = bidi::layout_ui_text(label, TextFormat::simple(font, color), ui_dir);
    let galley = ui.fonts_mut(|f| f.layout_job(paint_job));
    let galley_size = galley.size();
    let text_x = if rtl {
        icon_center.x - ICON_SIZE * 0.5 - 6.0 - galley_size.x
    } else {
        icon_center.x + ICON_SIZE * 0.5 + 6.0
    };
    let text_pos = pos2(text_x, rect.center().y - galley_size.y * 0.5);
    ui.painter().galley(text_pos, galley, color);
    resp
}

/// Standard text button with a leading icon (LTR default, preserves existing signature).
#[allow(dead_code)]
pub(super) fn labeled_button(ui: &mut Ui, icon: FindIcon, label: &str, enabled: bool) -> Response {
    labeled_button_with_dir(ui, icon, label, enabled, TextDir::Ltr)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_find_icon_parses_and_draws_inside_its_box() {
        for icon in [
            FindIcon::Search,
            FindIcon::Prev,
            FindIcon::Next,
            FindIcon::MatchCase,
            FindIcon::WholeWord,
            FindIcon::Close,
            FindIcon::Replace,
            FindIcon::ReplaceAll,
        ] {
            assert_eq!(
                should_mirror_in_rtl(icon),
                matches!(icon, FindIcon::Replace | FindIcon::ReplaceAll)
            );
            for px in [16u32, 20, 24, 32] {
                let image = rasterize(icon, px).expect("valid svg");
                let inked = image.pixels.iter().filter(|p| p.a() > 128).count();
                assert!(inked > px as usize, "{icon:?} at {px}px is blank");
                // Ink on the edge means the glyph is clipped.
                let last = px as usize - 1;
                for i in 0..=last {
                    for (x, y) in [(i, 0), (i, last), (0, i), (last, i)] {
                        let a = image[(x, y)].a();
                        assert!(a < 200, "{icon:?} at {px}px is clipped at {x},{y}: {a}");
                    }
                }
            }
        }
    }
}
