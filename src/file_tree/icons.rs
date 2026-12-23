//! SVG icons for the file tree, drawn in white, rasterized once per size and DPI, and tinted when
//! painted (same approach as the find bar icons).

use egui::{
    Color32, ColorImage, CornerRadius, CursorIcon, Frame, Margin, Pos2, Rect, Response, Sense,
    Stroke, StrokeKind, TextureHandle, TextureOptions, Ui, WidgetInfo, accesskit::Role, pos2, vec2,
};
use resvg::{tiny_skia, usvg};

use crate::bidi::{self, TextDir};
use crate::model::{SidePanelTab, ThemePalette};
use crate::toolbar::with_tooltip;
use crate::ui_icons;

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
    SidebarOutline,
    SidebarBacklinks,
    SidebarRelated,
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
            Self::SidebarOutline => include_str!("../../assets/icons/sidebar-outline.svg"),
            Self::SidebarBacklinks => include_str!("../../assets/icons/sidebar-backlinks.svg"),
            Self::SidebarRelated => include_str!("../../assets/icons/sidebar-related.svg"),
        }
    }

    fn for_sidebar_tab(tab: SidePanelTab) -> Self {
        match tab {
            SidePanelTab::Files => Self::Folder,
            SidePanelTab::Outline => Self::SidebarOutline,
            SidePanelTab::Backlinks => Self::SidebarBacklinks,
            SidePanelTab::Related => Self::SidebarRelated,
        }
    }

    /// Whether this icon has directional semantics that should mirror horizontally in RTL UI.
    /// `TreeIcon::Up` (`assets/icons/tree-up.svg`) is a symmetric vertical arrow and stays unmirrored.
    pub(super) fn should_mirror_in_rtl(self) -> bool {
        matches!(
            self,
            Self::ChevronRight | Self::SidebarOutline | Self::SidebarBacklinks
        )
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

pub(super) fn paint_with_flip(
    ui: &Ui,
    icon: TreeIcon,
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
        let uv = ui_icons::icon_uv(mirror_x);
        ui.painter().image(
            tex.id(),
            Rect::from_min_size(min, vec2(px_size, px_size)),
            uv,
            color,
        );
    }
}

pub(super) fn paint_icon(ui: &Ui, icon: TreeIcon, center: Pos2, size: f32, color: Color32) {
    paint_with_flip(ui, icon, center, size, color, false);
}

/// Small square icon-only button for the sidebar header.
pub(super) fn icon_button(
    ui: &mut Ui,
    icon: TreeIcon,
    tooltip: &str,
    enabled: bool,
    palette: &ThemePalette,
    ui_dir: TextDir,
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
    let mirror_x = ui_dir.is_rtl() && icon.should_mirror_in_rtl();
    paint_with_flip(ui, icon, rect.center(), 15.0, tint, mirror_x);
    if enabled && resp.hovered() {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    with_tooltip(resp, tooltip, ui_dir)
}

/// Full-width segmented icon tab strip at the top of the sidebar.
pub fn render_sidebar_tab_bar(
    ui: &mut Ui,
    current: &mut SidePanelTab,
    tabs: &[(SidePanelTab, &str)],
    palette: &ThemePalette,
    ui_dir: TextDir,
) {
    if tabs.is_empty() {
        return;
    }
    let is_rtl = ui_dir.is_rtl();
    Frame::new()
        .fill(palette.ui.bg_toolbar.to_color32())
        .stroke(Stroke::new(
            1.0,
            palette.ui.border.to_color32().gamma_multiply(0.55),
        ))
        .corner_radius(CornerRadius::same(7))
        .inner_margin(Margin::same(2))
        .show(ui, |ui| {
            let total_w = ui.available_width();
            let count = tabs.len();
            let gap = 2.0_f32;
            let total_gaps = gap * count.saturating_sub(1) as f32;
            let base_w = ((total_w - total_gaps) / count as f32).max(20.0);

            ui.with_layout(bidi::row_layout(is_rtl), |ui| {
                ui.spacing_mut().item_spacing.x = gap;
                let mut used = 0.0_f32;
                for (idx, &(tab, label)) in tabs.iter().enumerate() {
                    let w = if idx + 1 == count {
                        (total_w - used).max(20.0)
                    } else {
                        let slot = base_w.floor();
                        used += slot + gap;
                        slot
                    };
                    let (rect, resp) = ui.allocate_exact_size(vec2(w, 24.0), Sense::click());
                    let active = *current == tab;
                    let hovered = resp.hovered() || resp.has_focus();
                    resp.widget_info(|| WidgetInfo::selected(Role::Tab, true, active, label));

                    let tint = if active {
                        ui.painter().rect(
                            rect,
                            CornerRadius::same(5),
                            palette.ui.bg_elevated.to_color32(),
                            Stroke::new(1.0, palette.ui.border.to_color32().gamma_multiply(0.75)),
                            StrokeKind::Inside,
                        );
                        palette.ui.accent.to_color32()
                    } else if hovered {
                        ui.painter().rect(
                            rect,
                            CornerRadius::same(5),
                            palette.ui.hover_bg.to_color32(),
                            Stroke::NONE,
                            StrokeKind::Inside,
                        );
                        palette.ui.text_primary.to_color32()
                    } else {
                        palette.ui.text_muted.to_color32()
                    };

                    let icon = TreeIcon::for_sidebar_tab(tab);
                    paint_with_flip(
                        ui,
                        icon,
                        rect.center(),
                        15.0,
                        tint,
                        is_rtl && icon.should_mirror_in_rtl(),
                    );
                    if resp.hovered() {
                        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                    }
                    if with_tooltip(resp, label, ui_dir).clicked() {
                        *current = tab;
                    }
                }
            });
        });
}
