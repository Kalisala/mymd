//! Shared crisp SVG icons for UI chrome (tab bar, status bar, zoom pills, filter clear buttons,
//! compare navigation, etc.).
//!
//! Each SVG is authored in white (`stroke="#fff"`), rasterized once per `(UiIcon, physical_px)`
//! with `resvg`, cached on the `egui::Context`, snapped to physical pixels, and tinted with the
//! active theme color so it stays sharp at any DPI and matches the find bar and sidebar icons.

use egui::{
    Atom, AtomKind, AtomPaintArgs, Color32, ColorImage, CornerRadius, IntoSizedResult, Pos2, Rect,
    Response, Sense, SizedAtomKind, Stroke, StrokeKind, TextureHandle, TextureOptions, Ui, Vec2,
    pos2, vec2,
};
use resvg::{tiny_skia, usvg};

use crate::model::ThemePalette;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum UiIcon {
    Plus,
    Minus,
    Close,
    ChevronDown,
    ChevronRight,
    ChevronUp,
    ArrowUp,
    ArrowDown,
    ArrowLeft,
    ArrowRight,
    ZenEnter,
    ZenExit,
    MermaidDiagram,
}

impl UiIcon {
    pub const ALL: &'static [Self] = &[
        Self::Plus,
        Self::Minus,
        Self::Close,
        Self::ChevronDown,
        Self::ChevronRight,
        Self::ChevronUp,
        Self::ArrowUp,
        Self::ArrowDown,
        Self::ArrowLeft,
        Self::ArrowRight,
        Self::ZenEnter,
        Self::ZenExit,
        Self::MermaidDiagram,
    ];

    fn svg(self) -> &'static str {
        match self {
            Self::Plus => include_str!("../assets/icons/ui-plus.svg"),
            Self::Minus => include_str!("../assets/icons/ui-minus.svg"),
            Self::Close => include_str!("../assets/icons/find-close.svg"),
            Self::ChevronDown => include_str!("../assets/icons/tree-chevron-down.svg"),
            Self::ChevronRight => include_str!("../assets/icons/tree-chevron-right.svg"),
            Self::ChevronUp => include_str!("../assets/icons/ui-chevron-up.svg"),
            Self::ArrowUp => include_str!("../assets/icons/find-prev.svg"),
            Self::ArrowDown => include_str!("../assets/icons/find-next.svg"),
            Self::ArrowLeft => include_str!("../assets/icons/ui-arrow-left.svg"),
            Self::ArrowRight => include_str!("../assets/icons/ui-arrow-right.svg"),
            Self::ZenEnter => include_str!("../assets/icons/ui-zen-enter.svg"),
            Self::ZenExit => include_str!("../assets/icons/ui-zen-exit.svg"),
            Self::MermaidDiagram => include_str!("../assets/icons/ui-mermaid-diagram.svg"),
        }
    }
}

fn rasterize(icon: UiIcon, px: u32) -> Option<ColorImage> {
    let tree = usvg::Tree::from_str(icon.svg(), &usvg::Options::default()).ok()?;
    let mut pixmap = tiny_skia::Pixmap::new(px, px)?;
    let scale = px as f32 / tree.size().width();
    resvg::render(
        &tree,
        tiny_skia::Transform::from_scale(scale, scale),
        &mut pixmap.as_mut(),
    );
    Some(ColorImage::from_rgba_premultiplied(
        [px as usize, px as usize],
        pixmap.data(),
    ))
}

fn texture(ui: &Ui, icon: UiIcon, size: f32) -> Option<TextureHandle> {
    let px = (size * ui.ctx().pixels_per_point()).round().max(1.0) as u32;
    let id = egui::Id::unique(("mymd_ui_icon", icon, px));
    if let Some(handle) = ui.ctx().data(|d| d.get_temp::<TextureHandle>(id)) {
        return Some(handle);
    }
    let image = rasterize(icon, px)?;
    let handle = ui
        .ctx()
        .load_texture("mymd_ui_icon", image, TextureOptions::LINEAR);
    ui.ctx().data_mut(|d| d.insert_temp(id, handle.clone()));
    Some(handle)
}

/// Compute UV coordinates for an icon texture, swapping horizontal UVs when `mirror_x` is true.
pub fn icon_uv(mirror_x: bool) -> Rect {
    if mirror_x {
        Rect::from_min_max(pos2(1.0, 0.0), pos2(0.0, 1.0))
    } else {
        Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0))
    }
}

/// Paint a crisp, physical-pixel-snapped SVG icon centered at `center`, optionally mirrored horizontally.
pub fn paint_with_flip(
    ui: &Ui,
    icon: UiIcon,
    center: Pos2,
    size: f32,
    color: Color32,
    mirror_x: bool,
) {
    if let Some(tex) = texture(ui, icon, size) {
        let ppp = ui.ctx().pixels_per_point();
        let min = center - vec2(size, size) * 0.5;
        let min = pos2((min.x * ppp).round() / ppp, (min.y * ppp).round() / ppp);
        let px_size = (size * ppp).round().max(1.0) / ppp;
        let uv = icon_uv(mirror_x);
        ui.painter().image(
            tex.id(),
            Rect::from_min_size(min, vec2(px_size, px_size)),
            uv,
            color,
        );
    }
}

/// Paint a crisp, physical-pixel-snapped SVG icon centered at `center`.
pub fn paint(ui: &Ui, icon: UiIcon, center: Pos2, size: f32, color: Color32) {
    paint_with_flip(ui, icon, center, size, color, false);
}

/// Paint a horizontally mirrored SVG icon centered at `center` (for RTL directional icons).
pub fn paint_mirrored(ui: &Ui, icon: UiIcon, center: Pos2, size: f32, color: Color32) {
    paint_with_flip(ui, icon, center, size, color, true);
}

/// Wrap a `UiIcon` as an `egui::Atom` with optional horizontal mirroring.
pub fn atom_with_flip(icon: UiIcon, size: f32, color: Color32, mirror_x: bool) -> Atom<'static> {
    AtomKind::closure(move |_ui, _args| {
        let sz = Vec2::splat(size);
        IntoSizedResult {
            intrinsic_size: sz,
            sized: SizedAtomKind::Paint {
                paint: std::sync::Arc::new(move |ui: &Ui, args: AtomPaintArgs| {
                    paint_with_flip(ui, icon, args.rect.center(), size, color, mirror_x);
                }),
                size: sz,
            },
        }
    })
    .into()
}

/// Wrap a `UiIcon` as an `egui::Atom` so it composes cleanly inside `Button::new(...)` tuples
/// with exact vertical centering alongside text labels.
pub fn atom(icon: UiIcon, size: f32, color: Color32) -> Atom<'static> {
    atom_with_flip(icon, size, color, false)
}

/// Wrap a horizontally mirrored `UiIcon` as an `egui::Atom`.
pub fn atom_mirrored(icon: UiIcon, size: f32, color: Color32) -> Atom<'static> {
    atom_with_flip(icon, size, color, true)
}

/// Compact ghost icon button with tactile hover/press states and crisp SVG rendering.
pub fn ghost_button(
    ui: &mut Ui,
    icon: UiIcon,
    icon_size: f32,
    btn_size: Vec2,
    palette: &ThemePalette,
) -> Response {
    let (rect, response) = ui.allocate_exact_size(btn_size, Sense::click());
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
        paint(ui, icon, rect.center(), icon_size, tint);
    }
    response
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::ThemeRegistry;

    #[test]
    fn all_ui_icons_rasterize_and_paint_cleanly() {
        for &icon in UiIcon::ALL {
            let img = rasterize(icon, 24)
                .unwrap_or_else(|| panic!("SVG failed to rasterize for {icon:?}"));
            assert!(
                img.pixels.iter().any(|p| p.a() > 0),
                "SVG for {icon:?} produced a blank image"
            );
        }

        let ctx = egui::Context::default();
        let palette = ThemeRegistry::new_with_builtins().get("one-dark").clone();
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            for &icon in UiIcon::ALL {
                let _ = ghost_button(ui, icon, 14.0, vec2(24.0, 24.0), &palette);
            }
            paint_mirrored(ui, UiIcon::ChevronRight, pos2(12.0, 12.0), 14.0, Color32::WHITE);
        });
        assert!(!out.shapes.is_empty());
        out.textures_delta.clear();
    }

    #[test]
    fn icon_uv_swaps_horizontal_coordinates_when_mirrored() {
        let normal = icon_uv(false);
        assert_eq!(normal.min, pos2(0.0, 0.0));
        assert_eq!(normal.max, pos2(1.0, 1.0));

        let mirrored = icon_uv(true);
        assert_eq!(mirrored.min, pos2(1.0, 0.0));
        assert_eq!(mirrored.max, pos2(0.0, 1.0));
    }
}
