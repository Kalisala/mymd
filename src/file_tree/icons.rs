//! SVG icons for the file tree, drawn in white, rasterized once per size and DPI, and tinted when
//! painted (same approach as the find bar icons).

use egui::{
    Color32, ColorImage, CornerRadius, Pos2, Rect, Response, Sense, Stroke, StrokeKind,
    TextureHandle, TextureOptions, Ui, WidgetInfo, accesskit::Role, pos2, vec2,
};
use resvg::{tiny_skia, usvg};

use crate::model::ThemePalette;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(super) enum TreeIcon {
    Folder,
    FolderOpen,
    File,
    NewFile,
    NewFolder,
    Refresh,
    Up,
    Collapse,
    ChevronRight,
    ChevronDown,
    Search,
    Clear,
}

impl TreeIcon {
    fn svg(self) -> &'static str {
        match self {
            Self::Folder => include_str!("../../assets/icons/tree-folder.svg"),
            Self::FolderOpen => include_str!("../../assets/icons/tree-folder-open.svg"),
            Self::File => include_str!("../../assets/icons/tree-file.svg"),
            Self::NewFile => include_str!("../../assets/icons/tree-new-file.svg"),
            Self::NewFolder => include_str!("../../assets/icons/tree-new-folder.svg"),
            Self::Refresh => include_str!("../../assets/icons/tree-refresh.svg"),
            Self::Up => include_str!("../../assets/icons/tree-up.svg"),
            Self::Collapse => include_str!("../../assets/icons/tree-collapse.svg"),
            Self::ChevronRight => include_str!("../../assets/icons/tree-chevron-right.svg"),
            Self::ChevronDown => include_str!("../../assets/icons/tree-chevron-down.svg"),
            Self::Search => include_str!("../../assets/icons/find-search.svg"),
            Self::Clear => include_str!("../../assets/icons/find-close.svg"),
        }
    }
}

fn rasterize(icon: TreeIcon, px: u32) -> Option<ColorImage> {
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

fn texture(ui: &Ui, icon: TreeIcon, size: f32) -> Option<TextureHandle> {
    let px = (size * ui.ctx().pixels_per_point()).round().max(1.0) as u32;
    let id = egui::Id::unique(("mymd_tree_icon", icon, px));
    if let Some(handle) = ui.ctx().data(|d| d.get_temp::<TextureHandle>(id)) {
        return Some(handle);
    }
    let image = rasterize(icon, px)?;
    let handle = ui
        .ctx()
        .load_texture("mymd_tree_icon", image, TextureOptions::LINEAR);
    ui.ctx().data_mut(|d| d.insert_temp(id, handle.clone()));
    Some(handle)
}

pub(super) fn paint_icon(ui: &Ui, icon: TreeIcon, center: Pos2, size: f32, color: Color32) {
    if let Some(tex) = texture(ui, icon, size) {
        let ppp = ui.ctx().pixels_per_point();
        let min = center - vec2(size, size) * 0.5;
        let min = pos2((min.x * ppp).round() / ppp, (min.y * ppp).round() / ppp);
        let px_size = (size * ppp).round().max(1.0) / ppp;
        let uv = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
        ui.painter().image(
            tex.id(),
            Rect::from_min_size(min, vec2(px_size, px_size)),
            uv,
            color,
        );
    }
}

/// Small square icon-only button for the sidebar header.
pub(super) fn icon_button(
    ui: &mut Ui,
    icon: TreeIcon,
    tooltip: &str,
    enabled: bool,
    palette: &ThemePalette,
) -> Response {
    let sense = if enabled { Sense::click() } else { Sense::hover() };
    let (rect, resp) = ui.allocate_exact_size(vec2(22.0, 22.0), sense);
    resp.widget_info(|| WidgetInfo::labeled(Role::Button, enabled, tooltip));
    let text = palette.ui.text_primary.to_color32();
    let hot = enabled && (resp.hovered() || resp.has_focus());
    if hot {
        ui.painter().rect(
            rect,
            CornerRadius::same(4),
            palette.ui.hover_bg.to_color32(),
            Stroke::NONE,
            StrokeKind::Inside,
        );
    }
    let tint = if !enabled {
        text.gamma_multiply(0.35)
    } else if hot {
        text
    } else {
        palette.ui.text_muted.to_color32()
    };
    paint_icon(ui, icon, rect.center(), 15.0, tint);
    resp.on_hover_text(tooltip)
}
