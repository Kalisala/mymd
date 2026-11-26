use std::borrow::Cow;
use std::collections::hash_map::DefaultHasher;
use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::sync::{Arc, OnceLock};

use egui::{
    Align, Align2, Button, Color32, ColorImage, CornerRadius, CursorIcon, FontFamily, FontId,
    Frame, Id, Margin, Modal, Pos2, Rect, RichText, Sense, Stroke, TextureHandle, TextureOptions,
    Ui, Vec2, pos2, vec2,
};
use mermaid_svg::{Diagram, ParseError, Theme};
use resvg::{tiny_skia, usvg};

use crate::i18n::I18n;
use crate::model::{
    DataToolAction, PreviewAction, RgbColor, ThemeMode, ThemePalette, ViewMode, ZoomState,
};
use crate::preview::PreviewContextTarget;
use crate::preview::renderer::RenderContext;
use crate::structured::model::ParseDiagnostic;

const MAX_CACHE_ENTRIES: usize = 64;
const MAX_RASTER_DIM: u32 = 4096;
const MIN_CANVAS_ZOOM: f32 = 0.25;
const MAX_CANVAS_ZOOM: f32 = 4.0;
const INLINE_MAX_VIEWPORT_H: f32 = 540.0;
const INLINE_MIN_VIEWPORT_H: f32 = 120.0;

/// Returns `true` when a Markdown fenced code block info token denotes Mermaid.
pub fn is_mermaid_lang(lang: Option<&str>) -> bool {
    lang.is_some_and(|l| {
        let trimmed = l.trim();
        trimmed.eq_ignore_ascii_case("mermaid") || trimmed.eq_ignore_ascii_case("mmd")
    })
}

fn shared_fontdb() -> &'static Arc<usvg::fontdb::Database> {
    static DB: OnceLock<Arc<usvg::fontdb::Database>> = OnceLock::new();
    DB.get_or_init(|| {
        let mut db = usvg::fontdb::Database::new();
        db.load_system_fonts();
        #[cfg(target_os = "windows")]
        {
            db.set_sans_serif_family("Segoe UI");
            db.set_serif_family("Times New Roman");
            db.set_monospace_family("Consolas");
        }
        #[cfg(target_os = "macos")]
        {
            db.set_sans_serif_family("Helvetica Neue");
            db.set_serif_family("Times New Roman");
            db.set_monospace_family("Menlo");
        }
        #[cfg(all(not(target_os = "windows"), not(target_os = "macos")))]
        {
            db.set_sans_serif_family("DejaVu Sans");
            db.set_serif_family("DejaVu Serif");
            db.set_monospace_family("DejaVu Sans Mono");
        }
        Arc::new(db)
    })
}

fn rgb_hex(c: RgbColor) -> String {
    format!("#{:02x}{:02x}{:02x}", c.r, c.g, c.b)
}

fn blend_rgb(a: RgbColor, b: RgbColor, t: f32) -> RgbColor {
    let t = t.clamp(0.0, 1.0);
    let inv = 1.0 - t;
    RgbColor::rgb(
        (a.r as f32 * inv + b.r as f32 * t).round() as u8,
        (a.g as f32 * inv + b.g as f32 * t).round() as u8,
        (a.b as f32 * inv + b.b as f32 * t).round() as u8,
    )
}

fn blend_color32(a: Color32, b: Color32, t: f32) -> Color32 {
    let t = t.clamp(0.0, 1.0);
    let inv = 1.0 - t;
    Color32::from_rgba_unmultiplied(
        (a.r() as f32 * inv + b.r() as f32 * t).round() as u8,
        (a.g() as f32 * inv + b.g() as f32 * t).round() as u8,
        (a.b() as f32 * inv + b.b() as f32 * t).round() as u8,
        a.a(),
    )
}

fn hash_str(s: &str) -> u64 {
    let mut hasher = DefaultHasher::new();
    s.hash(&mut hasher);
    hasher.finish()
}

fn scaled_font(zoom: ZoomState, base: f32) -> f32 {
    zoom.scaled(base).round().max(8.0)
}

/// Map MyMD's active `ThemePalette` to a matching `mermaid_svg::Theme`.
pub fn mermaid_theme_for_palette(palette: &ThemePalette) -> Theme {
    let mut theme = match palette.mode {
        ThemeMode::Dark => Theme::dark(),
        ThemeMode::Light => Theme::default_theme(),
    };
    let bg = palette.preview.bg;
    let card_bg = palette.preview.code_block_bg;
    let accent = palette.ui.accent;
    let text = palette.preview.text;
    let muted = palette.ui.text_muted;
    let border = palette.ui.border;

    let node_fill = match palette.mode {
        ThemeMode::Dark => blend_rgb(card_bg, accent, 0.16),
        ThemeMode::Light => blend_rgb(bg, accent, 0.10),
    };
    let node_stroke = match palette.mode {
        ThemeMode::Dark => blend_rgb(border, accent, 0.58),
        ThemeMode::Light => blend_rgb(border, accent, 0.65),
    };
    let cluster_fill = match palette.mode {
        ThemeMode::Dark => blend_rgb(bg, card_bg, 0.65),
        ThemeMode::Light => blend_rgb(bg, card_bg, 0.85),
    };
    let edge_stroke = match palette.mode {
        ThemeMode::Dark => blend_rgb(muted, text, 0.45),
        ThemeMode::Light => blend_rgb(muted, text, 0.55),
    };
    let label_bg = match palette.mode {
        ThemeMode::Dark => blend_rgb(bg, card_bg, 0.8),
        ThemeMode::Light => blend_rgb(bg, card_bg, 0.9),
    };

    theme.bg = Cow::Owned(rgb_hex(bg));
    theme.fg = Cow::Owned(rgb_hex(text));
    theme.fg_muted = Cow::Owned(rgb_hex(muted));
    theme.flow_node_fill = Cow::Owned(rgb_hex(node_fill));
    theme.flow_node_stroke = Cow::Owned(rgb_hex(node_stroke));
    theme.flow_edge_stroke = Cow::Owned(rgb_hex(edge_stroke));
    theme.flow_label_bg = Cow::Owned(rgb_hex(label_bg));
    theme.flow_cluster_fill = Cow::Owned(rgb_hex(cluster_fill));
    theme.flow_cluster_stroke = Cow::Owned(rgb_hex(border));
    theme.actor_fill = Cow::Owned(rgb_hex(node_fill));
    theme.actor_stroke = Cow::Owned(rgb_hex(node_stroke));
    theme.lifeline = Cow::Owned(rgb_hex(border));
    theme.arrow_stroke = Cow::Owned(rgb_hex(edge_stroke));
    theme.activation_fill = Cow::Owned(rgb_hex(blend_rgb(node_fill, accent, 0.25)));
    theme.activation_stroke = Cow::Owned(rgb_hex(node_stroke));
    theme.frame_label_fill = Cow::Owned(rgb_hex(node_fill));
    theme.responsive = false;

    #[cfg(target_os = "windows")]
    {
        theme.font_family = Cow::Borrowed("Segoe UI, sans-serif");
    }
    #[cfg(target_os = "macos")]
    {
        theme.font_family = Cow::Borrowed("Helvetica Neue, sans-serif");
    }
    #[cfg(all(not(target_os = "windows"), not(target_os = "macos")))]
    {
        theme.font_family = Cow::Borrowed("DejaVu Sans, sans-serif");
    }

    theme
}

pub fn diagram_kind_label(diagram: &Diagram) -> &'static str {
    match diagram {
        Diagram::Pie(_) => "Pie",
        Diagram::Sequence(_) => "Sequence",
        Diagram::Flowchart(_) => "Flowchart",
        Diagram::State(_) => "State",
        Diagram::Class(_) => "Class",
        Diagram::Er(_) => "ER",
        Diagram::Gantt(_) => "Gantt",
        Diagram::Journey(_) => "Journey",
        Diagram::Timeline(_) => "Timeline",
        Diagram::Sankey(_) => "Sankey",
        Diagram::Quadrant(_) => "Quadrant",
        Diagram::XyChart(_) => "XY Chart",
        Diagram::Radar(_) => "Radar",
        Diagram::Packet(_) => "Packet",
        Diagram::Mindmap(_) => "Mindmap",
        Diagram::GitGraph(_) => "GitGraph",
        Diagram::Requirement(_) => "Requirement",
        Diagram::C4(_) => "C4",
        Diagram::Block(_) => "Block",
        Diagram::Architecture(_) => "Architecture",
        Diagram::Kanban(_) => "Kanban",
        Diagram::Treemap(_) => "Treemap",
        _ => "Mermaid",
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MermaidError {
    pub message: String,
    pub line: Option<usize>,
}

impl MermaidError {
    pub fn to_diagnostic(&self, source: &str) -> ParseDiagnostic {
        let line = self.line.unwrap_or(1).max(1);
        let byte_offset = line_to_byte_offset(source, line);
        ParseDiagnostic {
            line,
            col: 1,
            byte_offset,
            message: self.message.clone(),
        }
    }
}

fn line_to_byte_offset(text: &str, line_1_based: usize) -> usize {
    if line_1_based <= 1 {
        return 0;
    }
    let mut cur_line = 1usize;
    for (idx, b) in text.bytes().enumerate() {
        if b == b'\n' {
            cur_line += 1;
            if cur_line == line_1_based {
                return (idx + 1).min(text.len());
            }
        }
    }
    text.len()
}

#[derive(Debug, Clone)]
pub struct CompiledMermaid {
    pub svg: String,
    pub diagram_kind: &'static str,
    pub natural_size: Vec2,
}

/// Compile Mermaid source to SVG and extract its diagram kind and natural dimensions.
pub fn compile_mermaid(source: &str, palette: &ThemePalette) -> Result<CompiledMermaid, MermaidError> {
    let trimmed = source.trim();
    if trimmed.is_empty() {
        return Err(MermaidError {
            message: "Empty Mermaid diagram".to_owned(),
            line: Some(1),
        });
    }

    let (diagram, _meta) = mermaid_svg::parse_with_meta(source).map_err(map_parse_error)?;
    let diagram_kind = diagram_kind_label(&diagram);
    let theme = mermaid_theme_for_palette(palette);
    let svg = mermaid_svg::render_with(source, &theme).map_err(|err| match err {
        mermaid_svg::RenderError::Parse(pe) => map_parse_error(pe),
        other => MermaidError {
            message: other.to_string(),
            line: None,
        },
    })?;

    let natural_size = probe_svg_size(&svg).unwrap_or(Vec2::new(400.0, 240.0));
    Ok(CompiledMermaid {
        svg,
        diagram_kind,
        natural_size,
    })
}

fn map_parse_error(err: ParseError) -> MermaidError {
    match err {
        ParseError::Syntax { message, line, .. } => MermaidError {
            message,
            line: Some(line.max(1)),
        },
        ParseError::UnknownDiagramType(kind) => MermaidError {
            message: format!("Unknown diagram type: {kind}"),
            line: Some(1),
        },
        ParseError::Empty => MermaidError {
            message: "Empty Mermaid diagram".to_owned(),
            line: Some(1),
        },
        other => MermaidError {
            message: other.to_string(),
            line: None,
        },
    }
}

/// Validate Mermaid syntax for toolbar / Edit -> Validate actions.
pub fn validate_mermaid(source: &str) -> Result<String, ParseDiagnostic> {
    let trimmed = source.trim();
    if trimmed.is_empty() {
        return Err(ParseDiagnostic {
            line: 1,
            col: 1,
            byte_offset: 0,
            message: "Empty Mermaid diagram".to_owned(),
        });
    }
    match mermaid_svg::parse_with_meta(source) {
        Ok((diagram, _)) => Ok(format!(
            "Valid Mermaid {} diagram",
            diagram_kind_label(&diagram)
        )),
        Err(err) => Err(map_parse_error(err).to_diagnostic(source)),
    }
}

fn make_usvg_options() -> usvg::Options<'static> {
    let mut opts = usvg::Options::default();
    opts.fontdb = Arc::clone(shared_fontdb());
    #[cfg(target_os = "windows")]
    {
        opts.font_family = "Segoe UI".to_owned();
    }
    #[cfg(target_os = "macos")]
    {
        opts.font_family = "Helvetica Neue".to_owned();
    }
    #[cfg(all(not(target_os = "windows"), not(target_os = "macos")))]
    {
        opts.font_family = "DejaVu Sans".to_owned();
    }
    opts
}

fn probe_svg_size(svg: &str) -> Option<Vec2> {
    let opts = make_usvg_options();
    let tree = usvg::Tree::from_str(svg, &opts).ok()?;
    let sz = tree.size();
    let w = sz.width().max(1.0);
    let h = sz.height().max(1.0);
    Some(Vec2::new(w, h))
}

#[derive(Debug, Clone)]
pub struct RasterizedSvg {
    pub image: ColorImage,
    pub natural_size: Vec2,
}

/// Rasterize an SVG string into a premultiplied RGBA `egui::ColorImage` at `scale`.
pub fn rasterize_svg(svg: &str, scale: f32) -> Result<RasterizedSvg, String> {
    let opts = make_usvg_options();
    let tree = usvg::Tree::from_str(svg, &opts).map_err(|e| format!("SVG parse error: {e}"))?;
    let sz = tree.size();
    let nat_w = sz.width().max(1.0);
    let nat_h = sz.height().max(1.0);

    let clamped_scale = scale.clamp(0.5, 4.0);
    let max_dim = nat_w.max(nat_h);
    let eff_scale = if max_dim * clamped_scale > MAX_RASTER_DIM as f32 {
        (MAX_RASTER_DIM as f32 / max_dim).max(0.25)
    } else {
        clamped_scale
    };

    let px_w = (nat_w * eff_scale).ceil().clamp(1.0, MAX_RASTER_DIM as f32) as u32;
    let px_h = (nat_h * eff_scale).ceil().clamp(1.0, MAX_RASTER_DIM as f32) as u32;

    let mut pixmap = tiny_skia::Pixmap::new(px_w, px_h)
        .ok_or_else(|| format!("Failed to allocate {px_w}x{px_h} pixmap"))?;

    let sx = px_w as f32 / nat_w;
    let sy = px_h as f32 / nat_h;
    let transform = tiny_skia::Transform::from_scale(sx, sy);
    resvg::render(&tree, transform, &mut pixmap.as_mut());

    let image = ColorImage::from_rgba_premultiplied([px_w as usize, px_h as usize], pixmap.data());
    Ok(RasterizedSvg {
        image,
        natural_size: Vec2::new(nat_w, nat_h),
    })
}

fn quantize_scale(scale: f32) -> u16 {
    let clamped = scale.clamp(1.0, 3.5);
    ((clamped * 4.0).round() as u16).max(4)
}

#[derive(Clone)]
struct CachedMermaidAsset {
    svg: String,
    diagram_kind: &'static str,
    natural_size: Vec2,
    texture: Option<TextureHandle>,
    texture_scale_q: u16,
    raster_error: Option<String>,
}

impl std::fmt::Debug for CachedMermaidAsset {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CachedMermaidAsset")
            .field("diagram_kind", &self.diagram_kind)
            .field("natural_size", &self.natural_size)
            .field("has_texture", &self.texture.is_some())
            .field("texture_scale_q", &self.texture_scale_q)
            .finish()
    }
}

#[derive(Debug, Clone, Copy)]
struct InlinePanZoom {
    zoom: f32,
    pan: Vec2,
}

impl Default for InlinePanZoom {
    fn default() -> Self {
        Self {
            zoom: 1.0,
            pan: Vec2::ZERO,
        }
    }
}

/// Bounded cache and per-block UI state for embedded Mermaid blocks in Markdown preview.
#[derive(Debug, Default)]
pub struct MermaidRenderCache {
    assets: HashMap<(u64, String), Result<CachedMermaidAsset, MermaidError>>,
    last_valid_by_block: HashMap<usize, CachedMermaidAsset>,
    show_source_blocks: HashSet<usize>,
    inline_pan_zoom: HashMap<usize, InlinePanZoom>,
}

impl MermaidRenderCache {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn clear_block_states(&mut self) {
        self.last_valid_by_block.clear();
        self.show_source_blocks.clear();
        self.inline_pan_zoom.clear();
    }

    fn get_or_compile(
        &mut self,
        ctx: &egui::Context,
        code: &str,
        palette: &ThemePalette,
        desired_scale: f32,
    ) -> Result<&CachedMermaidAsset, MermaidError> {
        let code_hash = hash_str(code);
        let key = (code_hash, palette.id.clone());
        let scale_q = quantize_scale(desired_scale);

        if !self.assets.contains_key(&key) {
            if self.assets.len() >= MAX_CACHE_ENTRIES {
                self.assets.clear();
            }
            let compiled = compile_mermaid(code, palette).map(|c| CachedMermaidAsset {
                svg: c.svg,
                diagram_kind: c.diagram_kind,
                natural_size: c.natural_size,
                texture: None,
                texture_scale_q: 0,
                raster_error: None,
            });
            self.assets.insert(key.clone(), compiled);
        }

        let entry = self.assets.get_mut(&key).expect("entry inserted above");
        match entry {
            Ok(asset) => {
                if asset.texture.is_none() || asset.texture_scale_q < scale_q {
                    let render_scale = scale_q as f32 / 4.0;
                    match rasterize_svg(&asset.svg, render_scale) {
                        Ok(raster) => {
                            asset.natural_size = raster.natural_size;
                            let tex_name = format!("mermaid_{code_hash:x}_{}_{scale_q}", palette.id);
                            let handle =
                                ctx.load_texture(tex_name, raster.image, TextureOptions::LINEAR);
                            asset.texture = Some(handle);
                            asset.texture_scale_q = scale_q;
                            asset.raster_error = None;
                        }
                        Err(err) => {
                            asset.raster_error = Some(err);
                        }
                    }
                }
                Ok(asset)
            }
            Err(err) => Err(err.clone()),
        }
    }
}

/// Render an embedded ```` ```mermaid ```` block inside Markdown preview.
pub(crate) fn render_mermaid_block(
    ui: &mut Ui,
    block_idx: usize,
    code: &str,
    ctx: &mut RenderContext<'_>,
) {
    let bg = ctx.palette.preview.code_block_bg.to_color32();
    let border = ctx.palette.preview.code_block_border.to_color32();
    let radius = ctx.zoom.scaled(6.0).round() as u8;
    let pad = ctx.zoom.scaled(10.0).round() as i8;
    let btn_font = scaled_font(ctx.zoom, 11.5);

    let showing_source = ctx.mermaid.show_source_blocks.contains(&block_idx);
    let view_state = ctx
        .mermaid
        .inline_pan_zoom
        .get(&block_idx)
        .copied()
        .unwrap_or_default();

    let ppp = ui.ctx().pixels_per_point();
    let desired_raster_scale = (ppp * ctx.zoom.factor * view_state.zoom.max(1.0)).clamp(1.0, 3.5);

    // Compile/rasterize (or fetch from cache)
    let compile_res = ctx
        .mermaid
        .get_or_compile(ui.ctx(), code, ctx.palette, desired_raster_scale)
        .cloned();

    let (active_asset, active_error) = match compile_res {
        Ok(asset) => {
            ctx.mermaid.last_valid_by_block.insert(block_idx, asset.clone());
            (Some(asset), None)
        }
        Err(err) => {
            let fallback = ctx.mermaid.last_valid_by_block.get(&block_idx).cloned();
            (fallback, Some(err))
        }
    };

    let mut toggle_source = false;
    let mut new_view_state = view_state;
    let mut reset_inline_view = false;

    let frame_resp = Frame::NONE
        .fill(bg)
        .stroke(Stroke::new(1.0, border))
        .corner_radius(CornerRadius::same(radius))
        .inner_margin(Margin::same(pad))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());

            // Header bar
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new("mermaid")
                        .size(scaled_font(ctx.zoom, 12.0))
                        .color(ctx.palette.ui.text_muted.to_color32())
                        .monospace(),
                );
                if let Some(asset) = &active_asset {
                    Frame::NONE
                        .fill(blend_color32(
                            ctx.palette.ui.bg_elevated.to_color32(),
                            ctx.palette.ui.accent.to_color32(),
                            0.18,
                        ))
                        .corner_radius(CornerRadius::same(4))
                        .inner_margin(Margin::symmetric(6, 1))
                        .show(ui, |ui| {
                            ui.label(
                                RichText::new(asset.diagram_kind)
                                    .size(scaled_font(ctx.zoom, 10.5))
                                    .color(ctx.palette.ui.accent.to_color32())
                                    .strong(),
                            );
                        });
                }

                ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = 4.0;

                    let copy_btn = ui.add(
                        Button::new(
                            RichText::new(ctx.i18n.t("preview.copy_button"))
                                .size(btn_font)
                                .color(ctx.palette.ui.text_primary.to_color32()),
                        )
                        .fill(ctx.palette.ui.bg_elevated.to_color32())
                        .stroke(Stroke::new(1.0, border)),
                    );
                    if copy_btn.clicked() {
                        ctx.actions.push(PreviewAction::CopyCode(code.to_owned()));
                    }

                    if let Some(asset) = &active_asset {
                        let export_btn = ui.add(
                            Button::new(
                                RichText::new(ctx.i18n.t("mermaid.export_svg"))
                                    .size(btn_font)
                                    .color(ctx.palette.ui.text_primary.to_color32()),
                            )
                            .fill(ctx.palette.ui.bg_elevated.to_color32())
                            .stroke(Stroke::new(1.0, border)),
                        );
                        if export_btn.clicked() {
                            ctx.actions.push(PreviewAction::ExportMermaidSvg {
                                svg: asset.svg.clone(),
                                suggested_name: format!(
                                    "mermaid-{}.svg",
                                    asset.diagram_kind.to_ascii_lowercase().replace(' ', "-")
                                ),
                            });
                        }

                        let expand_btn = ui.add(
                            Button::new(
                                RichText::new(ctx.i18n.t("mermaid.expand"))
                                    .size(btn_font)
                                    .color(ctx.palette.ui.text_primary.to_color32()),
                            )
                            .fill(ctx.palette.ui.bg_elevated.to_color32())
                            .stroke(Stroke::new(1.0, border)),
                        );
                        if expand_btn.clicked() {
                            ctx.actions.push(PreviewAction::ExpandMermaid {
                                code: code.to_owned(),
                                title: format!("Mermaid — {}", asset.diagram_kind),
                            });
                        }
                    }

                    // Diagram / Source toggle
                    let toggle_label = if showing_source {
                        ctx.i18n.t("mermaid.show_diagram")
                    } else {
                        ctx.i18n.t("mermaid.show_source")
                    };
                    let toggle_btn = ui.add(
                        Button::new(
                            RichText::new(toggle_label)
                                .size(btn_font)
                                .color(ctx.palette.ui.text_primary.to_color32()),
                        )
                        .fill(ctx.palette.ui.bg_elevated.to_color32())
                        .stroke(Stroke::new(1.0, border)),
                    );
                    if toggle_btn.clicked() {
                        toggle_source = true;
                    }

                    // Inline zoom controls (when viewing diagram)
                    if !showing_source && active_asset.is_some() {
                        let fit_btn = ui.add(
                            Button::new(
                                RichText::new(ctx.i18n.t("diagram.btn_fit"))
                                    .size(btn_font)
                                    .color(ctx.palette.ui.text_primary.to_color32()),
                            )
                            .fill(ctx.palette.ui.bg_elevated.to_color32())
                            .stroke(Stroke::new(1.0, border)),
                        );
                        if fit_btn.clicked() {
                            reset_inline_view = true;
                        }

                        let plus_btn = ui.add(
                            Button::new(
                                RichText::new("+")
                                    .size(btn_font)
                                    .strong()
                                    .color(ctx.palette.ui.text_primary.to_color32()),
                            )
                            .fill(ctx.palette.ui.bg_elevated.to_color32())
                            .stroke(Stroke::new(1.0, border)),
                        );
                        if plus_btn.clicked() {
                            new_view_state.zoom = (new_view_state.zoom * 1.25).clamp(0.5, 3.0);
                        }

                        ui.label(
                            RichText::new(format!("{}%", (new_view_state.zoom * 100.0).round() as u32))
                                .size(scaled_font(ctx.zoom, 11.0))
                                .color(ctx.palette.ui.text_muted.to_color32())
                                .monospace(),
                        );

                        let minus_btn = ui.add(
                            Button::new(
                                RichText::new("−")
                                    .size(btn_font)
                                    .strong()
                                    .color(ctx.palette.ui.text_primary.to_color32()),
                            )
                            .fill(ctx.palette.ui.bg_elevated.to_color32())
                            .stroke(Stroke::new(1.0, border)),
                        );
                        if minus_btn.clicked() {
                            new_view_state.zoom = (new_view_state.zoom / 1.25).clamp(0.5, 3.0);
                            if new_view_state.zoom <= 1.01 {
                                new_view_state.pan = Vec2::ZERO;
                            }
                        }
                    }
                });
            });

            ui.add_space(ctx.zoom.scaled(4.0));
            let line_w = ui.available_width();
            let (hr_rect, _) = ui.allocate_exact_size(Vec2::new(line_w, 1.0), Sense::hover());
            ui.painter()
                .hline(hr_rect.left()..=hr_rect.right(), hr_rect.center().y, Stroke::new(1.0, border));
            ui.add_space(ctx.zoom.scaled(6.0));

            // Compact inline syntax error banner if current source has a parse error
            if let Some(err) = &active_error {
                render_mermaid_error_banner(ui, err, ctx.palette, ctx.zoom, ctx.i18n);
                ui.add_space(ctx.zoom.scaled(6.0));
            }

            if showing_source || active_asset.is_none() {
                render_mermaid_source_view(ui, block_idx, code, ctx);
            } else if let Some(asset) = &active_asset {
                if let Some(tex) = &asset.texture {
                    let avail_w = ui.available_width().max(120.0);
                    let scaled_nat = asset.natural_size * ctx.zoom.factor;
                    let fit_scale = (avail_w / scaled_nat.x.max(1.0)).min(1.0);
                    let base_size = scaled_nat * fit_scale;
                    let viewport_h = base_size
                        .y
                        .clamp(
                            ctx.zoom.scaled(INLINE_MIN_VIEWPORT_H),
                            ctx.zoom.scaled(INLINE_MAX_VIEWPORT_H),
                        );

                    let (canvas_rect, resp) =
                        ui.allocate_exact_size(Vec2::new(avail_w, viewport_h), Sense::click_and_drag());

                    if resp.double_clicked() {
                        reset_inline_view = true;
                    }
                    if resp.dragged() {
                        new_view_state.pan += resp.drag_delta();
                        ui.ctx().set_cursor_icon(CursorIcon::Grabbing);
                    } else if resp.hovered() && new_view_state.zoom > 1.01 {
                        ui.ctx().set_cursor_icon(CursorIcon::Grab);
                    }

                    let draw_size = base_size * new_view_state.zoom;
                    let center = canvas_rect.center() + new_view_state.pan;
                    let img_rect = Rect::from_center_size(center, draw_size);

                    let painter = ui.painter_at(canvas_rect);
                    painter.rect_filled(
                        canvas_rect,
                        CornerRadius::same(4),
                        ctx.palette.preview.bg.to_color32(),
                    );
                    painter.image(
                        tex.id(),
                        img_rect,
                        Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
                        Color32::WHITE,
                    );
                } else if let Some(rerr) = &asset.raster_error {
                    ui.label(
                        RichText::new(rerr)
                            .size(scaled_font(ctx.zoom, 12.5))
                            .color(ctx.palette.ui.danger.to_color32()),
                    );
                    render_mermaid_source_view(ui, block_idx, code, ctx);
                }
            }
        });

    if toggle_source {
        if showing_source {
            ctx.mermaid.show_source_blocks.remove(&block_idx);
        } else {
            ctx.mermaid.show_source_blocks.insert(block_idx);
        }
        if let Some(slot) = ctx.block_heights.get_mut(block_idx) {
            *slot = None;
        }
    }

    if reset_inline_view {
        ctx.mermaid.inline_pan_zoom.remove(&block_idx);
    } else if (new_view_state.zoom - view_state.zoom).abs() > 1e-4
        || (new_view_state.pan - view_state.pan).length_sq() > 1e-4
    {
        ctx.mermaid.inline_pan_zoom.insert(block_idx, new_view_state);
    }

    if ui.rect_contains_pointer(frame_resp.response.rect) {
        *ctx.hovered_target = PreviewContextTarget::CodeBlock {
            lang: Some("mermaid".to_owned()),
            code: code.to_owned(),
            block_byte_offset: ctx.active_block_byte_offset,
        };
    }
}

fn render_mermaid_error_banner(
    ui: &mut Ui,
    err: &MermaidError,
    palette: &ThemePalette,
    zoom: ZoomState,
    i18n: &I18n,
) {
    let danger = palette.ui.danger.to_color32();
    let bg = blend_color32(palette.preview.bg.to_color32(), danger, 0.14);
    let border = blend_color32(palette.ui.border.to_color32(), danger, 0.55);
    let pad_x = zoom.scaled(8.0).round() as i8;
    let pad_y = zoom.scaled(5.0).round() as i8;

    Frame::NONE
        .fill(bg)
        .stroke(Stroke::new(1.0, border))
        .corner_radius(CornerRadius::same(4))
        .inner_margin(Margin::symmetric(pad_x, pad_y))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            let text = if let Some(line) = err.line {
                let line_s = line.to_string();
                i18n.tf(
                    "mermaid.parse_error_line",
                    &[("line", &line_s), ("message", &err.message)],
                )
            } else {
                i18n.tf("mermaid.parse_error", &[("message", &err.message)])
            };
            ui.label(
                RichText::new(text)
                    .size(scaled_font(zoom, 12.0))
                    .color(danger),
            );
        });
}

fn render_mermaid_source_view(
    ui: &mut Ui,
    block_idx: usize,
    code: &str,
    ctx: &mut RenderContext<'_>,
) {
    let code_font = FontId::monospace(scaled_font(ctx.zoom, 14.0));
    let highlighted =
        ctx.syntax
            .highlight_lines_with_palette(code, Some("mermaid"), ctx.palette);
    let mut job = egui::text::LayoutJob::default();
    job.wrap.max_width = f32::INFINITY;
    for (line_idx, spans) in highlighted.iter().enumerate() {
        if line_idx > 0 {
            job.append(
                "\n",
                0.0,
                egui::text::TextFormat {
                    font_id: code_font.clone(),
                    color: ctx.palette.preview.text.to_color32(),
                    ..Default::default()
                },
            );
        }
        if spans.is_empty() {
            job.append(
                " ",
                0.0,
                egui::text::TextFormat {
                    font_id: code_font.clone(),
                    color: ctx.palette.preview.text.to_color32(),
                    ..Default::default()
                },
            );
        } else {
            for (color, text) in spans {
                job.append(
                    text,
                    0.0,
                    egui::text::TextFormat {
                        font_id: code_font.clone(),
                        color: *color,
                        ..Default::default()
                    },
                );
            }
        }
    }
    let galley = ui.fonts_mut(|f| f.layout_job(job));
    egui::ScrollArea::horizontal()
        .id_salt(("mymd_mermaid_src_scroll", block_idx))
        .show(ui, |ui| {
            ui.add(egui::Label::new(egui::WidgetText::Galley(galley)).selectable(true));
        });
}

/// Interactive pan/zoom canvas state shared by standalone `.mmd` preview and expanded modal.
#[derive(Debug)]
struct MermaidCanvasState {
    pan: Vec2,
    canvas_zoom: f32,
    pending_fit: bool,
}

impl Default for MermaidCanvasState {
    fn default() -> Self {
        Self {
            pan: Vec2::ZERO,
            canvas_zoom: 1.0,
            pending_fit: true,
        }
    }
}

impl MermaidCanvasState {
    fn fit_to_rect(&mut self, rect: Rect, natural_size: Vec2, global_zoom: f32) {
        let pad = 32.0;
        let avail_w = (rect.width() - pad * 2.0).max(40.0);
        let avail_h = (rect.height() - pad * 2.0).max(40.0);
        let scaled_nat = natural_size * global_zoom;
        let fit = (avail_w / scaled_nat.x.max(1.0))
            .min(avail_h / scaled_nat.y.max(1.0))
            .clamp(MIN_CANVAS_ZOOM, 1.5);
        self.canvas_zoom = fit;
        self.pan = Vec2::ZERO;
    }

    fn zoom_around_point(&mut self, rect_center: Pos2, cursor: Pos2, new_zoom: f32) {
        let clamped = new_zoom.clamp(MIN_CANVAS_ZOOM, MAX_CANVAS_ZOOM);
        let old = self.canvas_zoom.max(1e-4);
        let ratio = clamped / old;
        let offset = cursor - (rect_center + self.pan);
        self.pan -= offset * (ratio - 1.0);
        self.canvas_zoom = clamped;
    }
}

fn paint_dot_grid(
    painter: &egui::Painter,
    rect: Rect,
    pan: Vec2,
    scale: f32,
    border_color: Color32,
) {
    let spacing = (24.0 * scale).clamp(12.0, 48.0);
    let dot_color = Color32::from_rgba_unmultiplied(
        border_color.r(),
        border_color.g(),
        border_color.b(),
        70,
    );
    let origin = rect.center() + pan;
    let start_x = rect.left() + (origin.x - rect.left()).rem_euclid(spacing);
    let start_y = rect.top() + (origin.y - rect.top()).rem_euclid(spacing);
    let r = (1.1 * scale.sqrt()).clamp(0.8, 1.8);

    let mut y = start_y;
    while y <= rect.bottom() {
        let mut x = start_x;
        while x <= rect.right() {
            painter.circle_filled(pos2(x, y), r, dot_color);
            x += spacing;
        }
        y += spacing;
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StandaloneMermaidAction {
    JumpToByte(usize),
    CopyText { label: String, text: String },
    ExportSvg { svg: String, suggested_name: String },
    Validate,
    SetViewMode(ViewMode),
    ZoomIn,
    ZoomOut,
    ZoomReset,
}

/// Interactive preview cache & pan/zoom canvas for standalone `.mmd` / `.mermaid` files.
#[derive(Debug, Default)]
pub struct StandaloneMermaidPreview {
    cache_key: Option<(u64, String)>,
    last_valid: Option<CachedMermaidAsset>,
    last_error: Option<MermaidError>,
    canvas: MermaidCanvasState,
    status_text: Option<String>,
}

impl StandaloneMermaidPreview {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn reset(&mut self) {
        self.cache_key = None;
        self.last_valid = None;
        self.last_error = None;
        self.canvas = MermaidCanvasState::default();
        self.status_text = None;
    }

    pub fn current_svg(&self) -> Option<(&str, &'static str)> {
        self.last_valid
            .as_ref()
            .map(|a| (a.svg.as_str(), a.diagram_kind))
    }

    pub fn status_summary(&self) -> Option<&str> {
        self.status_text.as_deref()
    }

    pub fn has_error(&self) -> bool {
        self.last_error.is_some()
    }

    pub fn ensure_compiled(&mut self, source: &str, revision: u64, palette: &ThemePalette) {
        let key = (revision, palette.id.clone());
        if self.cache_key.as_ref() == Some(&key) {
            return;
        }
        self.cache_key = Some(key);
        let had_prev = self.last_valid.is_some();
        match compile_mermaid(source, palette) {
            Ok(compiled) => {
                self.status_text = Some(format!(
                    "{} · {}×{}",
                    compiled.diagram_kind,
                    compiled.natural_size.x.round() as u32,
                    compiled.natural_size.y.round() as u32
                ));
                self.last_valid = Some(CachedMermaidAsset {
                    svg: compiled.svg,
                    diagram_kind: compiled.diagram_kind,
                    natural_size: compiled.natural_size,
                    texture: None,
                    texture_scale_q: 0,
                    raster_error: None,
                });
                self.last_error = None;
                if !had_prev {
                    self.canvas.pending_fit = true;
                }
            }
            Err(err) => {
                self.last_error = Some(err);
                if !had_prev {
                    self.status_text = Some("Mermaid syntax error".to_owned());
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn render(
        &mut self,
        ui: &mut Ui,
        source: &str,
        revision: u64,
        view_mode: ViewMode,
        palette: &ThemePalette,
        zoom: ZoomState,
        i18n: &I18n,
    ) -> Vec<StandaloneMermaidAction> {
        let mut actions = Vec::new();
        self.ensure_compiled(source, revision, palette);

        // Diagnostic error banner with Jump-to-line button (keeps last valid diagram visible below).
        if let Some(err) = &self.last_error {
            let danger = palette.ui.danger.to_color32();
            let bg = blend_color32(palette.preview.bg.to_color32(), danger, 0.14);
            let border = blend_color32(palette.ui.border.to_color32(), danger, 0.55);
            Frame::NONE
                .fill(bg)
                .stroke(Stroke::new(1.0, border))
                .corner_radius(CornerRadius::same(zoom.scaled(6.0).round() as u8))
                .inner_margin(Margin::symmetric(
                    zoom.scaled(10.0).round() as i8,
                    zoom.scaled(6.0).round() as i8,
                ))
                .show(ui, |ui| {
                    ui.set_min_width(ui.available_width());
                    ui.horizontal_wrapped(|ui| {
                        let msg = if let Some(line) = err.line {
                            let line_s = line.to_string();
                            i18n.tf(
                                "mermaid.parse_error_line",
                                &[("line", &line_s), ("message", &err.message)],
                            )
                        } else {
                            i18n.tf("mermaid.parse_error", &[("message", &err.message)])
                        };
                        ui.label(
                            RichText::new(msg)
                                .size(scaled_font(zoom, 12.5))
                                .color(danger),
                        );
                        let diag = err.to_diagnostic(source);
                        let jump_btn = Button::new(
                            RichText::new(i18n.t("structured.jump"))
                                .size(scaled_font(zoom, 11.5))
                                .color(palette.ui.accent_text.to_color32())
                                .strong(),
                        )
                        .fill(danger)
                        .corner_radius(CornerRadius::same(4));
                        if ui.add(jump_btn).clicked() {
                            actions.push(StandaloneMermaidAction::JumpToByte(diag.byte_offset));
                        }
                    });
                });
            ui.add_space(zoom.scaled(6.0).round());
        }

        let Some(asset) = self.last_valid.as_mut() else {
            let avail = ui.available_size().max(Vec2::new(120.0, 80.0));
            let resp = ui
                .allocate_ui(avail, |ui| {
                    ui.centered_and_justified(|ui| {
                        let frame = Frame::NONE
                            .fill(palette.ui.bg_panel.to_color32())
                            .stroke(Stroke::new(1.0, palette.ui.border.to_color32()))
                            .corner_radius(CornerRadius::same(zoom.scaled(8.0).round() as u8))
                            .inner_margin(Margin::same(zoom.scaled(16.0).round() as i8));
                        frame.show(ui, |ui| {
                            ui.vertical_centered(|ui| {
                                let title = if self.last_error.is_some() {
                                    i18n.t("mermaid.empty_error_title")
                                } else {
                                    i18n.t("mermaid.empty_title")
                                };
                                let hint = if self.last_error.is_some() {
                                    i18n.t("mermaid.empty_error_hint")
                                } else {
                                    i18n.t("mermaid.empty_hint")
                                };
                                ui.label(
                                    RichText::new(title)
                                        .size(scaled_font(zoom, 14.0))
                                        .strong()
                                        .color(palette.ui.text_primary.to_color32()),
                                );
                                ui.add_space(zoom.scaled(4.0));
                                ui.label(
                                    RichText::new(hint)
                                        .size(scaled_font(zoom, 12.0))
                                        .color(palette.ui.text_muted.to_color32()),
                                );
                            });
                        });
                    });
                })
                .response;
            resp.container_context_menu(|ui| {
                render_standalone_context_menu(
                    ui,
                    None,
                    source,
                    view_mode,
                    &mut self.canvas,
                    Vec2::new(400.0, 240.0),
                    Rect::NOTHING,
                    zoom.factor,
                    i18n,
                    &mut actions,
                );
            });
            return actions;
        };

        let avail = ui.available_size().max(Vec2::new(100.0, 100.0));
        let (canvas_rect, canvas_resp) = ui.allocate_exact_size(avail, Sense::click_and_drag());

        if self.canvas.pending_fit {
            self.canvas
                .fit_to_rect(canvas_rect, asset.natural_size, zoom.factor);
            self.canvas.pending_fit = false;
        }

        // Rasterize texture at crisp resolution for current zoom * DPI.
        let ppp = ui.ctx().pixels_per_point();
        let eff_scale = self.canvas.canvas_zoom * zoom.factor;
        let target_scale_q = quantize_scale((ppp * eff_scale).clamp(1.0, 3.5));
        if asset.texture.is_none() || asset.texture_scale_q < target_scale_q {
            let r_scale = target_scale_q as f32 / 4.0;
            match rasterize_svg(&asset.svg, r_scale) {
                Ok(raster) => {
                    asset.natural_size = raster.natural_size;
                    let tex_name = format!(
                        "mermaid_standalone_{revision}_{}_{target_scale_q}",
                        palette.id
                    );
                    asset.texture = Some(ui.ctx().load_texture(
                        tex_name,
                        raster.image,
                        TextureOptions::LINEAR,
                    ));
                    asset.texture_scale_q = target_scale_q;
                    asset.raster_error = None;
                }
                Err(err) => {
                    asset.raster_error = Some(err);
                }
            }
        }

        let pointer_pos = ui.input(|i| i.pointer.hover_pos());
        // Reserve bottom-right HUD area hit check
        let hud_approx = Rect::from_min_max(
            pos2(canvas_rect.right() - 290.0, canvas_rect.bottom() - 44.0),
            canvas_rect.max,
        );
        let over_hud = pointer_pos.is_some_and(|p| hud_approx.contains(p));

        if !over_hud && ui.rect_contains_pointer(canvas_rect) {
            let (ctrl_or_cmd, scroll_y) = ui.input(|i| {
                (
                    i.modifiers.ctrl || i.modifiers.command,
                    i.smooth_scroll_delta.y,
                )
            });
            if !ctrl_or_cmd && scroll_y.abs() > 0.0 {
                let factor = (scroll_y * 0.0022).exp().clamp(0.75, 1.35);
                let cursor = pointer_pos.unwrap_or(canvas_rect.center());
                self.canvas.zoom_around_point(
                    canvas_rect.center(),
                    cursor,
                    self.canvas.canvas_zoom * factor,
                );
            }
        }

        if !over_hud {
            if canvas_resp.dragged() {
                self.canvas.pan += canvas_resp.drag_delta();
                ui.ctx().set_cursor_icon(CursorIcon::Grabbing);
            } else if canvas_resp.hovered() {
                ui.ctx().set_cursor_icon(CursorIcon::Grab);
            }
            if canvas_resp.double_clicked() {
                self.canvas
                    .fit_to_rect(canvas_rect, asset.natural_size, zoom.factor);
            }
        }

        // Paint canvas background, dot grid, and diagram texture
        {
            let painter = ui.painter_at(canvas_rect);
            painter.rect_filled(canvas_rect, CornerRadius::ZERO, palette.preview.bg.to_color32());
            paint_dot_grid(
                &painter,
                canvas_rect,
                self.canvas.pan,
                eff_scale,
                palette.ui.border.to_color32(),
            );

            if let Some(tex) = &asset.texture {
                let draw_size = asset.natural_size * eff_scale;
                let img_rect = Rect::from_center_size(canvas_rect.center() + self.canvas.pan, draw_size);
                painter.image(
                    tex.id(),
                    img_rect,
                    Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
                    Color32::WHITE,
                );
            }
        }

        // Floating HUD in bottom-right corner
        let hud_svg = asset.svg.clone();
        let hud_kind = asset.diagram_kind;
        let nat_size = asset.natural_size;
        let mut hud_ui = ui.new_child(
            egui::UiBuilder::new()
                .id_salt("mymd_mermaid_standalone_hud")
                .max_rect(canvas_rect.shrink(10.0))
                .layout(egui::Layout::right_to_left(Align::BOTTOM)),
        );
        Frame::NONE
            .fill(palette.ui.bg_elevated.to_color32())
            .stroke(Stroke::new(1.0, palette.ui.border.to_color32()))
            .corner_radius(CornerRadius::same(8))
            .inner_margin(Margin::symmetric(8, 5))
            .show(&mut hud_ui, |ui| {
                ui.spacing_mut().item_spacing.x = 5.0;
                let fs = 12.0;
                if ui
                    .add(
                        Button::new(
                            RichText::new(i18n.t("mermaid.export_svg"))
                                .size(fs)
                                .color(palette.ui.accent_text.to_color32())
                                .strong(),
                        )
                        .fill(palette.ui.accent.to_color32())
                        .corner_radius(CornerRadius::same(4)),
                    )
                    .clicked()
                {
                    actions.push(StandaloneMermaidAction::ExportSvg {
                        svg: hud_svg.clone(),
                        suggested_name: format!(
                            "mermaid-{}.svg",
                            hud_kind.to_ascii_lowercase().replace(' ', "-")
                        ),
                    });
                }

                if ui
                    .button(RichText::new(i18n.t("diagram.btn_fit")).size(fs))
                    .clicked()
                {
                    self.canvas.fit_to_rect(canvas_rect, nat_size, zoom.factor);
                }

                if ui.button(RichText::new("+").size(fs).strong()).clicked() {
                    self.canvas.canvas_zoom =
                        (self.canvas.canvas_zoom * 1.2).clamp(MIN_CANVAS_ZOOM, MAX_CANVAS_ZOOM);
                }

                let pct_text = format!("{}%", (self.canvas.canvas_zoom * 100.0).round() as u32);
                if ui
                    .button(
                        RichText::new(pct_text)
                            .size(11.5)
                            .font(FontId::new(11.5, FontFamily::Monospace)),
                    )
                    .clicked()
                {
                    self.canvas.canvas_zoom = 1.0;
                    self.canvas.pan = Vec2::ZERO;
                }

                if ui.button(RichText::new("−").size(fs).strong()).clicked() {
                    self.canvas.canvas_zoom =
                        (self.canvas.canvas_zoom / 1.2).clamp(MIN_CANVAS_ZOOM, MAX_CANVAS_ZOOM);
                }
            });

        let svg_for_menu = Some((hud_svg.as_str(), hud_kind));
        canvas_resp.context_menu(|ui| {
            render_standalone_context_menu(
                ui,
                svg_for_menu,
                source,
                view_mode,
                &mut self.canvas,
                nat_size,
                canvas_rect,
                zoom.factor,
                i18n,
                &mut actions,
            );
        });

        actions
    }
}

#[allow(clippy::too_many_arguments)]
fn render_standalone_context_menu(
    ui: &mut Ui,
    svg_info: Option<(&str, &'static str)>,
    source: &str,
    view_mode: ViewMode,
    canvas: &mut MermaidCanvasState,
    nat_size: Vec2,
    canvas_rect: Rect,
    global_zoom: f32,
    i18n: &I18n,
    actions: &mut Vec<StandaloneMermaidAction>,
) {
    ui.set_min_width(205.0);
    if svg_info.is_some() && canvas_rect != Rect::NOTHING {
        if ui.button(i18n.t("diagram.fit_to_view")).clicked() {
            canvas.fit_to_rect(canvas_rect, nat_size, global_zoom);
            ui.close();
        }
        if ui.button(i18n.t("diagram.reset_canvas_zoom")).clicked() {
            canvas.canvas_zoom = 1.0;
            canvas.pan = Vec2::ZERO;
            ui.close();
        }
        ui.separator();
    }

    if let Some((svg, kind)) = svg_info {
        if ui.button(i18n.t("mermaid.export_svg_menu")).clicked() {
            actions.push(StandaloneMermaidAction::ExportSvg {
                svg: svg.to_owned(),
                suggested_name: format!(
                    "mermaid-{}.svg",
                    kind.to_ascii_lowercase().replace(' ', "-")
                ),
            });
            ui.close();
        }
        if ui.button(i18n.t("mermaid.copy_svg")).clicked() {
            actions.push(StandaloneMermaidAction::CopyText {
                label: i18n.t("mermaid.label_svg").to_owned(),
                text: svg.to_owned(),
            });
            ui.close();
        }
    }

    if !source.is_empty() && ui.button(i18n.t("mermaid.copy_source")).clicked() {
        actions.push(StandaloneMermaidAction::CopyText {
            label: i18n.t("mermaid.label_source").to_owned(),
            text: source.to_owned(),
        });
        ui.close();
    }

    if ui.button(i18n.t("edit_menu.validate")).clicked() {
        actions.push(StandaloneMermaidAction::Validate);
        ui.close();
    }

    ui.separator();
    ui.menu_button(i18n.t("preview.layout"), |ui| {
        ui.set_min_width(150.0);
        for (mode, key) in [
            (ViewMode::Split, "view_mode.split_view"),
            (ViewMode::EditorOnly, "view_mode.editor_only"),
            (ViewMode::PreviewOnly, "view_mode.preview_only"),
        ] {
            let name = i18n.t(key);
            let label = if mode == view_mode {
                format!("✓ {name}")
            } else {
                format!("   {name}")
            };
            if ui.button(label).clicked() {
                actions.push(StandaloneMermaidAction::SetViewMode(mode));
                ui.close();
            }
        }
    });

    ui.menu_button(i18n.t("preview.zoom"), |ui| {
        ui.set_min_width(175.0);
        if ui
            .add(Button::new(i18n.t("preview.zoom_in")).shortcut_text("Ctrl++"))
            .clicked()
        {
            actions.push(StandaloneMermaidAction::ZoomIn);
            ui.close();
        }
        if ui
            .add(Button::new(i18n.t("preview.zoom_out")).shortcut_text("Ctrl+-"))
            .clicked()
        {
            actions.push(StandaloneMermaidAction::ZoomOut);
            ui.close();
        }
        if ui
            .add(Button::new(i18n.t("preview.zoom_reset")).shortcut_text("Ctrl+0"))
            .clicked()
        {
            actions.push(StandaloneMermaidAction::ZoomReset);
            ui.close();
        }
    });
}

/// Action emitted by the expanded Mermaid diagram modal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExpandedMermaidModalAction {
    Close,
    CopySource(String),
    CopySvg(String),
    ExportSvg { svg: String, suggested_name: String },
}

/// Full-viewport interactive pan/zoom modal opened from an embedded Markdown Mermaid block.
#[derive(Debug)]
pub struct ExpandedMermaidModal {
    pub title: String,
    pub code: String,
    theme_id: String,
    asset: Option<CachedMermaidAsset>,
    error: Option<MermaidError>,
    canvas: MermaidCanvasState,
}

impl ExpandedMermaidModal {
    pub fn new(title: String, code: String) -> Self {
        Self {
            title,
            code,
            theme_id: String::new(),
            asset: None,
            error: None,
            canvas: MermaidCanvasState::default(),
        }
    }

    pub fn show(
        &mut self,
        ctx: &egui::Context,
        palette: &ThemePalette,
        i18n: &I18n,
    ) -> Option<ExpandedMermaidModalAction> {
        if self.theme_id != palette.id {
            self.theme_id = palette.id.clone();
            match compile_mermaid(&self.code, palette) {
                Ok(c) => {
                    self.asset = Some(CachedMermaidAsset {
                        svg: c.svg,
                        diagram_kind: c.diagram_kind,
                        natural_size: c.natural_size,
                        texture: None,
                        texture_scale_q: 0,
                        raster_error: None,
                    });
                    self.error = None;
                }
                Err(e) => {
                    self.asset = None;
                    self.error = Some(e);
                }
            }
        }

        let mut action: Option<ExpandedMermaidModalAction> = None;
        let screen = ctx.content_rect();
        let modal_w = (screen.width() * 0.86).clamp(420.0, 1280.0);
        let modal_h = (screen.height() * 0.82).clamp(320.0, 900.0);

        let frame = Frame::new()
            .fill(palette.ui.bg_elevated.to_color32())
            .stroke(Stroke::new(1.0, palette.ui.border.to_color32()))
            .corner_radius(CornerRadius::same(10))
            .inner_margin(Margin::same(14));

        let resp = Modal::new(Id::unique("mymd_mermaid_expand_modal"))
            .frame(frame)
            .show(ctx, |ui| {
                ui.set_width(modal_w);
                ui.set_height(modal_h);

                // Top header bar
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(&self.title)
                            .size(15.5)
                            .strong()
                            .color(palette.ui.text_primary.to_color32()),
                    );
                    ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                        ui.spacing_mut().item_spacing.x = 6.0;
                        if ui.button(i18n.t("about.close")).clicked() {
                            action = Some(ExpandedMermaidModalAction::Close);
                        }
                        if ui.button(i18n.t("mermaid.copy_source")).clicked() {
                            action = Some(ExpandedMermaidModalAction::CopySource(self.code.clone()));
                        }
                        if let Some(asset) = &self.asset {
                            if ui.button(i18n.t("mermaid.copy_svg")).clicked() {
                                action = Some(ExpandedMermaidModalAction::CopySvg(asset.svg.clone()));
                            }
                            if ui
                                .add(
                                    Button::new(
                                        RichText::new(i18n.t("mermaid.export_svg"))
                                            .color(palette.ui.accent_text.to_color32())
                                            .strong(),
                                    )
                                    .fill(palette.ui.accent.to_color32()),
                                )
                                .clicked()
                            {
                                action = Some(ExpandedMermaidModalAction::ExportSvg {
                                    svg: asset.svg.clone(),
                                    suggested_name: format!(
                                        "mermaid-{}.svg",
                                        asset.diagram_kind.to_ascii_lowercase().replace(' ', "-")
                                    ),
                                });
                            }
                        }
                    });
                });

                ui.add_space(8.0);

                if let Some(err) = &self.error {
                    render_mermaid_error_banner(ui, err, palette, ZoomState::default(), i18n);
                    return;
                }

                let Some(asset) = self.asset.as_mut() else {
                    return;
                };

                let canvas_avail = ui.available_size().max(Vec2::new(200.0, 160.0));
                let (canvas_rect, canvas_resp) =
                    ui.allocate_exact_size(canvas_avail, Sense::click_and_drag());

                if self.canvas.pending_fit {
                    self.canvas.fit_to_rect(canvas_rect, asset.natural_size, 1.0);
                    self.canvas.pending_fit = false;
                }

                let ppp = ui.ctx().pixels_per_point();
                let target_q = quantize_scale((ppp * self.canvas.canvas_zoom).clamp(1.0, 3.5));
                if asset.texture.is_none() || asset.texture_scale_q < target_q {
                    if let Ok(raster) = rasterize_svg(&asset.svg, target_q as f32 / 4.0) {
                        asset.natural_size = raster.natural_size;
                        asset.texture = Some(ui.ctx().load_texture(
                            format!("mermaid_modal_{}_{target_q}", palette.id),
                            raster.image,
                            TextureOptions::LINEAR,
                        ));
                        asset.texture_scale_q = target_q;
                    }
                }

                let pointer_pos = ui.input(|i| i.pointer.hover_pos());
                if ui.rect_contains_pointer(canvas_rect) {
                    let scroll_y = ui.input(|i| i.smooth_scroll_delta.y);
                    if scroll_y.abs() > 0.0 {
                        let factor = (scroll_y * 0.0022).exp().clamp(0.75, 1.35);
                        let cursor = pointer_pos.unwrap_or(canvas_rect.center());
                        self.canvas.zoom_around_point(
                            canvas_rect.center(),
                            cursor,
                            self.canvas.canvas_zoom * factor,
                        );
                    }
                }
                if canvas_resp.dragged() {
                    self.canvas.pan += canvas_resp.drag_delta();
                    ui.ctx().set_cursor_icon(CursorIcon::Grabbing);
                } else if canvas_resp.hovered() {
                    ui.ctx().set_cursor_icon(CursorIcon::Grab);
                }
                if canvas_resp.double_clicked() {
                    self.canvas.fit_to_rect(canvas_rect, asset.natural_size, 1.0);
                }

                {
                    let painter = ui.painter_at(canvas_rect);
                    painter.rect_filled(
                        canvas_rect,
                        CornerRadius::same(6),
                        palette.preview.bg.to_color32(),
                    );
                    paint_dot_grid(
                        &painter,
                        canvas_rect,
                        self.canvas.pan,
                        self.canvas.canvas_zoom,
                        palette.ui.border.to_color32(),
                    );
                    if let Some(tex) = &asset.texture {
                        let draw_size = asset.natural_size * self.canvas.canvas_zoom;
                        let img_rect = Rect::from_center_size(
                            canvas_rect.center() + self.canvas.pan,
                            draw_size,
                        );
                        painter.image(
                            tex.id(),
                            img_rect,
                            Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
                            Color32::WHITE,
                        );
                    }
                }

                // Bottom-right zoom HUD inside modal
                let nat_size = asset.natural_size;
                let mut hud_ui = ui.new_child(
                    egui::UiBuilder::new()
                        .id_salt("mymd_mermaid_modal_hud")
                        .max_rect(canvas_rect.shrink(10.0))
                        .layout(egui::Layout::right_to_left(Align::BOTTOM)),
                );
                Frame::NONE
                    .fill(palette.ui.bg_elevated.to_color32())
                    .stroke(Stroke::new(1.0, palette.ui.border.to_color32()))
                    .corner_radius(CornerRadius::same(8))
                    .inner_margin(Margin::symmetric(8, 4))
                    .show(&mut hud_ui, |ui| {
                        ui.spacing_mut().item_spacing.x = 5.0;
                        if ui.button(i18n.t("diagram.btn_fit")).clicked() {
                            self.canvas.fit_to_rect(canvas_rect, nat_size, 1.0);
                        }
                        if ui.button("+").clicked() {
                            self.canvas.canvas_zoom = (self.canvas.canvas_zoom * 1.2)
                                .clamp(MIN_CANVAS_ZOOM, MAX_CANVAS_ZOOM);
                        }
                        if ui
                            .button(format!(
                                "{}%",
                                (self.canvas.canvas_zoom * 100.0).round() as u32
                            ))
                            .clicked()
                        {
                            self.canvas.canvas_zoom = 1.0;
                            self.canvas.pan = Vec2::ZERO;
                        }
                        if ui.button("−").clicked() {
                            self.canvas.canvas_zoom = (self.canvas.canvas_zoom / 1.2)
                                .clamp(MIN_CANVAS_ZOOM, MAX_CANVAS_ZOOM);
                        }
                    });

                // Subtle hint in bottom-left
                ui.painter().text(
                    pos2(canvas_rect.left() + 10.0, canvas_rect.bottom() - 10.0),
                    Align2::LEFT_BOTTOM,
                    i18n.t("mermaid.pan_zoom_hint"),
                    FontId::proportional(11.0),
                    palette.ui.text_muted.to_color32(),
                );
            });

        if action.is_none() && resp.should_close() {
            action = Some(ExpandedMermaidModalAction::Close);
        }
        action
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::ThemeRegistry;

    #[test]
    fn recognizes_mermaid_fence_tags() {
        assert!(is_mermaid_lang(Some("mermaid")));
        assert!(is_mermaid_lang(Some("MERMAID")));
        assert!(is_mermaid_lang(Some("mmd")));
        assert!(is_mermaid_lang(Some("  Mermaid ")));
        assert!(!is_mermaid_lang(Some("rust")));
        assert!(!is_mermaid_lang(None));
    }

    #[test]
    fn compiles_and_rasterizes_flowchart_and_sequence_in_dark_and_light_themes() {
        let reg = ThemeRegistry::new_with_builtins();
        for theme_id in ["one-dark", "github-light"] {
            let palette = reg.get(theme_id);
            for (src, expected_kind) in [
                ("flowchart TD\n  A[Start] --> B[End]", "Flowchart"),
                ("sequenceDiagram\n  Alice->>Bob: Hello 世界!", "Sequence"),
                ("pie title Pets\n  \"Dogs\" : 60\n  \"Cats\" : 40", "Pie"),
            ] {
                let compiled = compile_mermaid(src, palette).expect("compile mermaid");
                assert_eq!(compiled.diagram_kind, expected_kind);
                assert!(compiled.svg.contains("<svg"));
                assert!(compiled.natural_size.x > 10.0);
                assert!(compiled.natural_size.y > 10.0);

                let raster = rasterize_svg(&compiled.svg, 1.5).expect("rasterize svg");
                assert!(raster.image.width() > 10);
                assert!(raster.image.height() > 10);
                // Ensure non-empty pixels were drawn
                assert!(raster.image.pixels.iter().any(|p| p.a() > 0));
            }
        }
    }

    #[test]
    fn invalid_mermaid_returns_structured_error_and_diagnostic() {
        let reg = ThemeRegistry::new_with_builtins();
        let palette = reg.get("one-dark");
        let bad = "notADiagramType\n  A --> B";
        let err = compile_mermaid(bad, palette).expect_err("expected error");
        assert!(!err.message.is_empty());

        let diag = validate_mermaid(bad).expect_err("expected validation diagnostic");
        assert!(diag.line >= 1);
        assert!(!diag.message.is_empty());
    }

    #[test]
    fn standalone_preview_preserves_last_valid_diagram_across_syntax_errors() {
        let reg = ThemeRegistry::new_with_builtins();
        let palette = reg.get("one-dark");
        let mut preview = StandaloneMermaidPreview::new();

        preview.ensure_compiled("flowchart LR\n  A --> B", 1, palette);
        assert!(!preview.has_error());
        assert!(preview.current_svg().is_some());

        // Broken syntax during live editing preserves last valid SVG
        preview.ensure_compiled("unknownHeader\n  broken", 2, palette);
        assert!(preview.has_error());
        assert!(preview.current_svg().is_some());
    }
}
