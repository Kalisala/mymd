use std::borrow::Cow;
use std::collections::hash_map::DefaultHasher;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock, mpsc};
use std::time::{Duration, Instant};

use egui::{
    Align, Align2, Button, Color32, ColorImage, CornerRadius, CursorIcon, FontFamily, FontId,
    Frame, Id, Margin, Modal, Pos2, Rect, RichText, Sense, Stroke, TextureHandle, TextureOptions,
    Ui, Vec2, pos2, vec2,
};
use mermaid_svg::{Diagram, ParseError, Theme};
use resvg::{tiny_skia, usvg};

use crate::i18n::I18n;
use crate::model::{
    MermaidStyleConfig, MermaidThemePreset, PreviewAction, RgbColor, ThemeMode, ThemePalette,
    ViewMode, ZoomState,
};
use crate::preview::PreviewContextTarget;
use crate::preview::renderer::RenderContext;
use crate::structured::model::ParseDiagnostic;

const MAX_CACHE_ENTRIES: usize = 64;
const MAX_WORKER_TREE_CACHE: usize = 16;
const MAX_RASTER_DIM: u32 = 4096;
const MAX_TILE_DIM: u32 = 3072;
const MAX_DETAIL_SCALE: f32 = 8.0;
const DETAIL_TILE_OVERSCAN: f32 = 0.35;
const MIN_CANVAS_ZOOM: f32 = 0.25;
const MAX_CANVAS_ZOOM: f32 = 4.0;
const INLINE_MAX_VIEWPORT_H: f32 = 540.0;
const INLINE_MIN_VIEWPORT_H: f32 = 120.0;
const EDIT_DEBOUNCE: Duration = Duration::from_millis(140);
const ZOOM_DEBOUNCE: Duration = Duration::from_millis(100);
const DETAIL_TILE_DEBOUNCE: Duration = Duration::from_millis(75);

static NEXT_OWNER_ID: AtomicU64 = AtomicU64::new(1);

fn next_owner_id() -> u64 {
    NEXT_OWNER_ID.fetch_add(1, Ordering::Relaxed)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum WorkerSlot {
    Block(u64, usize),
    Standalone(u64),
    StandaloneDetail(u64),
    Modal(u64),
    ModalDetail(u64),
}

struct RenderedMermaidPayload {
    svg: Arc<String>,
    diagram_kind: &'static str,
    natural_size: Vec2,
    actual_scale: f32,
    crop_svg_rect: Option<Rect>,
    image: Result<ColorImage, String>,
}

struct RenderJob {
    code_hash: u64,
    theme_id: String,
    scale_q: u16,
    crop_svg_rect: Option<Rect>,
    source: String,
    palette: ThemePalette,
    style: Option<MermaidStyleConfig>,
    ctx: egui::Context,
    reply: mpsc::Sender<RenderJobResult>,
}

struct RenderJobResult {
    slot: WorkerSlot,
    code_hash: u64,
    theme_id: String,
    scale_q: u16,
    crop_svg_rect: Option<Rect>,
    outcome: Result<RenderedMermaidPayload, MermaidError>,
}

struct MermaidWorker {
    queue: Mutex<HashMap<WorkerSlot, RenderJob>>,
    cvar: Condvar,
}

impl MermaidWorker {
    fn global() -> &'static Arc<Self> {
        static WORKER: OnceLock<Arc<MermaidWorker>> = OnceLock::new();
        WORKER.get_or_init(|| {
            let worker = Arc::new(MermaidWorker {
                queue: Mutex::new(HashMap::new()),
                cvar: Condvar::new(),
            });
            let bg = Arc::clone(&worker);
            let _ = std::thread::Builder::new()
                .name("mymd-mermaid-worker".to_owned())
                .spawn(move || bg.run_loop());
            worker
        })
    }

    fn submit(&self, slot: WorkerSlot, job: RenderJob) {
        if let Ok(mut q) = self.queue.lock() {
            q.insert(slot, job);
            self.cvar.notify_one();
        }
    }

    fn run_loop(&self) {
        struct CachedWorkerTree {
            svg: Arc<String>,
            diagram_kind: &'static str,
            tree: usvg::Tree,
        }

        // Small worker-local LRU cache so zooming or opening the expanded modal
        // skips Mermaid compilation and `usvg` SVG parsing/text shaping.
        let mut tree_cache: Vec<((u64, String), CachedWorkerTree)> =
            Vec::with_capacity(MAX_WORKER_TREE_CACHE);

        loop {
            let (slot, job) = {
                let mut q = match self.queue.lock() {
                    Ok(g) => g,
                    Err(p) => p.into_inner(),
                };
                while q.is_empty() {
                    q = match self.cvar.wait(q) {
                        Ok(g) => g,
                        Err(p) => p.into_inner(),
                    };
                }
                let next_slot = *q.keys().next().expect("non-empty queue");
                let job = q.remove(&next_slot).expect("slot exists");
                (next_slot, job)
            };

            let render_scale = job.scale_q as f32 / 4.0;
            let cache_hit_pos = tree_cache
                .iter()
                .position(|((h, tid), _)| *h == job.code_hash && tid == &job.theme_id);

            let outcome = if let Some(pos) = cache_hit_pos {
                let entry = tree_cache.remove(pos);
                let payload = match rasterize_usvg_tree_region(
                    &entry.1.tree,
                    render_scale,
                    job.crop_svg_rect,
                ) {
                    Ok(raster) => RenderedMermaidPayload {
                        svg: Arc::clone(&entry.1.svg),
                        diagram_kind: entry.1.diagram_kind,
                        natural_size: raster.natural_size,
                        actual_scale: raster.actual_scale,
                        crop_svg_rect: raster.crop_svg_rect,
                        image: Ok(raster.image),
                    },
                    Err(err) => RenderedMermaidPayload {
                        svg: Arc::clone(&entry.1.svg),
                        diagram_kind: entry.1.diagram_kind,
                        natural_size: Vec2::new(
                            entry.1.tree.size().width().max(1.0),
                            entry.1.tree.size().height().max(1.0),
                        ),
                        actual_scale: 0.0,
                        crop_svg_rect: job.crop_svg_rect,
                        image: Err(err),
                    },
                };
                tree_cache.push(entry);
                Ok(payload)
            } else {
                compile_mermaid_with_style(&job.source, &job.palette, job.style.as_ref()).map(
                    |compiled| {
                        let svg = Arc::new(compiled.svg);
                        match parse_usvg_tree(&svg) {
                            Ok(tree) => {
                                let payload = match rasterize_usvg_tree_region(
                                    &tree,
                                    render_scale,
                                    job.crop_svg_rect,
                                ) {
                                    Ok(raster) => RenderedMermaidPayload {
                                        svg: Arc::clone(&svg),
                                        diagram_kind: compiled.diagram_kind,
                                        natural_size: raster.natural_size,
                                        actual_scale: raster.actual_scale,
                                        crop_svg_rect: raster.crop_svg_rect,
                                        image: Ok(raster.image),
                                    },
                                    Err(err) => RenderedMermaidPayload {
                                        svg: Arc::clone(&svg),
                                        diagram_kind: compiled.diagram_kind,
                                        natural_size: compiled.natural_size,
                                        actual_scale: 0.0,
                                        crop_svg_rect: job.crop_svg_rect,
                                        image: Err(err),
                                    },
                                };
                                if tree_cache.len() >= MAX_WORKER_TREE_CACHE {
                                    tree_cache.remove(0);
                                }
                                tree_cache.push((
                                    (job.code_hash, job.theme_id.clone()),
                                    CachedWorkerTree {
                                        svg,
                                        diagram_kind: compiled.diagram_kind,
                                        tree,
                                    },
                                ));
                                payload
                            }
                            Err(err) => RenderedMermaidPayload {
                                svg,
                                diagram_kind: compiled.diagram_kind,
                                natural_size: compiled.natural_size,
                                actual_scale: 0.0,
                                crop_svg_rect: job.crop_svg_rect,
                                image: Err(err),
                            },
                        }
                    },
                )
            };

            let ctx = job.ctx;
            let _ = job.reply.send(RenderJobResult {
                slot,
                code_hash: job.code_hash,
                theme_id: job.theme_id,
                scale_q: job.scale_q,
                crop_svg_rect: job.crop_svg_rect,
                outcome,
            });
            ctx.request_repaint();
        }
    }
}

/// Returns `true` when a Markdown fenced code block info token denotes Mermaid.
pub fn is_mermaid_lang(lang: Option<&str>) -> bool {
    lang.is_some_and(|l| {
        let trimmed = l.trim();
        trimmed.eq_ignore_ascii_case("mermaid") || trimmed.eq_ignore_ascii_case("mmd")
    })
}

fn configure_generic_families(db: &mut usvg::fontdb::Database) {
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
}

fn share_loaded_font_faces(db: &mut usvg::fontdb::Database) {
    let ids: Vec<_> = db.faces().map(|f| f.id).collect();
    // SAFETY: Only invoked on the small curated list of read-only OS system fonts
    // (never after a full `load_system_fonts()` scan). Retaining one shared memory
    // mapping per loaded file avoids re-mapping or re-reading multi-megabyte CJK
    // `.ttc` font collections hundreds of times per SVG during `usvg` text shaping
    // and glyph outlining.
    for id in ids {
        unsafe {
            let _ = db.make_shared_face_data(id);
        }
    }
}

fn load_core_system_fonts(db: &mut usvg::fontdb::Database) {
    #[cfg(target_os = "windows")]
    let candidates: &[&str] = &[
        r"C:\Windows\Fonts\segoeui.ttf",
        r"C:\Windows\Fonts\segoeuib.ttf",
        r"C:\Windows\Fonts\segoeuii.ttf",
        r"C:\Windows\Fonts\segoeuiz.ttf",
        r"C:\Windows\Fonts\consola.ttf",
        r"C:\Windows\Fonts\consolab.ttf",
        r"C:\Windows\Fonts\arial.ttf",
        r"C:\Windows\Fonts\times.ttf",
    ];
    #[cfg(target_os = "macos")]
    let candidates: &[&str] = &[
        "/System/Library/Fonts/HelveticaNeue.ttc",
        "/System/Library/Fonts/Menlo.ttc",
        "/System/Library/Fonts/Times.ttc",
    ];
    #[cfg(all(not(target_os = "windows"), not(target_os = "macos")))]
    let candidates: &[&str] = &[
        "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
        "/usr/share/fonts/truetype/dejavu/DejaVuSans-Bold.ttf",
        "/usr/share/fonts/truetype/dejavu/DejaVuSansMono.ttf",
        "/usr/share/fonts/truetype/dejavu/DejaVuSerif.ttf",
        "/usr/share/fonts/truetype/liberation/LiberationSans-Regular.ttf",
        "/usr/share/fonts/noto/NotoSans-Regular.ttf",
    ];

    for path in candidates {
        let _ = db.load_font_file(path);
    }
    if db.is_empty() {
        db.load_system_fonts();
    } else {
        share_loaded_font_faces(db);
    }
    configure_generic_families(db);
}

fn load_extended_unicode_fonts(db: &mut usvg::fontdb::Database) {
    #[cfg(target_os = "windows")]
    let candidates: &[&str] = &[
        r"C:\Windows\Fonts\segoeuib.ttf",
        r"C:\Windows\Fonts\tahoma.ttf",
        r"C:\Windows\Fonts\msjh.ttc",
        r"C:\Windows\Fonts\msyh.ttc",
        r"C:\Windows\Fonts\meiryo.ttc",
        r"C:\Windows\Fonts\YuGothM.ttc",
        r"C:\Windows\Fonts\malgun.ttf",
        r"C:\Windows\Fonts\seguisym.ttf",
        r"C:\Windows\Fonts\cambria.ttc",
    ];
    #[cfg(target_os = "macos")]
    let candidates: &[&str] = &[
        "/System/Library/Fonts/GeezaPro.ttc",
        "/System/Library/Fonts/Supplemental/ArialHB.ttc",
        "/System/Library/Fonts/ArialHB.ttc",
        "/System/Library/Fonts/SFHebrew.ttf",
        "/System/Library/Fonts/PingFang.ttc",
        "/System/Library/Fonts/Hiragino Sans GB.ttc",
        "/System/Library/Fonts/AppleSDGothicNeo.ttc",
    ];
    #[cfg(all(not(target_os = "windows"), not(target_os = "macos")))]
    let candidates: &[&str] = &[
        "/usr/share/fonts/truetype/noto/NotoSansArabic-Regular.ttf",
        "/usr/share/fonts/noto/NotoSansArabic-Regular.ttf",
        "/usr/share/fonts/truetype/noto/NotoNaskhArabic-Regular.ttf",
        "/usr/share/fonts/noto/NotoNaskhArabic-Regular.ttf",
        "/usr/share/fonts/truetype/noto/NotoSansHebrew-Regular.ttf",
        "/usr/share/fonts/noto/NotoSansHebrew-Regular.ttf",
        "/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc",
        "/usr/share/fonts/noto-cjk/NotoSansCJK-Regular.ttc",
    ];

    let before = db.len();
    for path in candidates {
        let _ = db.load_font_file(path);
    }
    if db.len() == before {
        db.load_system_fonts();
    } else {
        share_loaded_font_faces(db);
    }
    configure_generic_families(db);
}

/// Fast font database loaded lazily with only core UI/monospace fonts (~2–5 ms vs 300+ ms for full scan).
fn fast_fontdb() -> &'static Arc<usvg::fontdb::Database> {
    static DB: OnceLock<Arc<usvg::fontdb::Database>> = OnceLock::new();
    DB.get_or_init(|| {
        let mut db = usvg::fontdb::Database::new();
        load_core_system_fonts(&mut db);
        Arc::new(db)
    })
}

/// Extended font database adding CJK/Unicode system fonts, initialized only when an SVG contains non-ASCII text.
fn extended_fontdb() -> &'static Arc<usvg::fontdb::Database> {
    static DB: OnceLock<Arc<usvg::fontdb::Database>> = OnceLock::new();
    DB.get_or_init(|| {
        let mut db = usvg::fontdb::Database::new();
        load_core_system_fonts(&mut db);
        load_extended_unicode_fonts(&mut db);
        Arc::new(db)
    })
}

pub(crate) fn shared_fontdb_for_svg(svg: &str) -> &'static Arc<usvg::fontdb::Database> {
    if svg.is_ascii() {
        fast_fontdb()
    } else {
        extended_fontdb()
    }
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

fn apply_platform_font(theme: &mut Theme) {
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
    apply_platform_font(&mut theme);
    theme
}

/// Build a `mermaid_svg::Theme` honoring built-in Mermaid themes (`default`, `dark`,
/// `forest`, `neutral`, `base`) and optional custom `themeVariables` overrides.
pub fn mermaid_theme_for_style(palette: &ThemePalette, style: &MermaidStyleConfig) -> Theme {
    let mut theme = match style.theme {
        MermaidThemePreset::Auto => mermaid_theme_for_palette(palette),
        MermaidThemePreset::Default => Theme::default_theme(),
        MermaidThemePreset::Dark => Theme::dark(),
        MermaidThemePreset::Forest => Theme::forest(),
        MermaidThemePreset::Neutral => Theme::neutral(),
        MermaidThemePreset::Base => Theme::base(),
    };
    apply_platform_font(&mut theme);
    if style.custom_enabled {
        let mut vars = BTreeMap::new();
        vars.insert("primaryColor".to_owned(), rgb_hex(style.primary_color));
        vars.insert(
            "primaryBorderColor".to_owned(),
            rgb_hex(style.primary_border_color),
        );
        vars.insert(
            "primaryTextColor".to_owned(),
            rgb_hex(style.primary_text_color),
        );
        vars.insert("lineColor".to_owned(), rgb_hex(style.line_color));
        vars.insert("secondaryColor".to_owned(), rgb_hex(style.secondary_color));
        vars.insert(
            "edgeLabelBackground".to_owned(),
            rgb_hex(style.edge_label_bg),
        );
        vars.insert(
            "fontSize".to_owned(),
            format!("{}px", style.font_size.clamp(10.0, 24.0).round() as u32),
        );
        theme.apply_theme_variables(&vars);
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
        Diagram::Ishikawa(_) => "Ishikawa",
        Diagram::TreeView(_) => "TreeView",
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
    compile_mermaid_with_style(source, palette, None)
}

/// Compile Mermaid source to SVG using either the app theme or an explicit `MermaidStyleConfig`.
pub fn compile_mermaid_with_style(
    source: &str,
    palette: &ThemePalette,
    style: Option<&MermaidStyleConfig>,
) -> Result<CompiledMermaid, MermaidError> {
    let trimmed = source.trim();
    if trimmed.is_empty() {
        return Err(MermaidError {
            message: "Empty Mermaid diagram".to_owned(),
            line: Some(1),
        });
    }

    let (diagram, meta) = mermaid_svg::parse_with_meta(source).map_err(map_parse_error)?;
    let diagram_kind = diagram_kind_label(&diagram);
    let theme = match style {
        Some(cfg) => mermaid_theme_for_style(palette, cfg),
        None => mermaid_theme_for_palette(palette),
    };
    let has_preamble_overrides = meta.theme.is_some()
        || !meta.theme_variables.is_empty()
        || meta.font_family.is_some()
        || meta.font_size.is_some()
        || meta.use_max_width.is_some();
    let svg = if has_preamble_overrides {
        mermaid_svg::render_with(source, &theme)
    } else {
        mermaid_svg::render_diagram_with(&diagram, &theme)
    }
    .map_err(|err| match err {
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

fn make_usvg_options(svg: &str) -> usvg::Options<'static> {
    let mut opts = usvg::Options::default();
    opts.fontdb = Arc::clone(shared_fontdb_for_svg(svg));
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

fn extract_svg_attr<'a>(open_tag: &'a str, name: &str) -> Option<&'a str> {
    let bytes = open_tag.as_bytes();
    let name_bytes = name.as_bytes();
    let mut i = 0;
    while i + name_bytes.len() + 2 < bytes.len() {
        if &bytes[i..i + name_bytes.len()] == name_bytes
            && (i == 0 || bytes[i - 1].is_ascii_whitespace())
            && bytes[i + name_bytes.len()] == b'='
        {
            let quote = bytes[i + name_bytes.len() + 1];
            if quote == b'"' || quote == b'\'' {
                let start = i + name_bytes.len() + 2;
                if let Some(rel_end) = open_tag[start..].find(quote as char) {
                    return Some(&open_tag[start..start + rel_end]);
                }
            }
        }
        i += 1;
    }
    None
}

fn parse_svg_number(raw: &str) -> Option<f32> {
    let trimmed = raw.trim().trim_end_matches("px").trim();
    if trimmed.ends_with('%') {
        return None;
    }
    let val = trimmed.parse::<f32>().ok()?;
    (val.is_finite() && val > 0.0).then_some(val)
}

/// Fast O(1) probe of `<svg width="..." height="..." viewBox="...">` without invoking `usvg`.
fn probe_svg_size(svg: &str) -> Option<Vec2> {
    let start = svg.find("<svg")?;
    let end = svg[start..].find('>')? + start;
    let open_tag = &svg[start..end];

    if let (Some(w), Some(h)) = (
        extract_svg_attr(open_tag, "width").and_then(parse_svg_number),
        extract_svg_attr(open_tag, "height").and_then(parse_svg_number),
    ) {
        return Some(Vec2::new(w.max(1.0), h.max(1.0)));
    }

    if let Some(vb) = extract_svg_attr(open_tag, "viewBox") {
        let nums: Vec<f32> = vb
            .split(|c: char| c.is_ascii_whitespace() || c == ',')
            .filter(|s| !s.is_empty())
            .filter_map(|s| s.parse::<f32>().ok())
            .collect();
        if nums.len() == 4 && nums[2] > 0.0 && nums[3] > 0.0 {
            return Some(Vec2::new(nums[2].max(1.0), nums[3].max(1.0)));
        }
    }

    None
}

#[derive(Debug, Clone)]
pub struct RasterizedSvg {
    pub image: ColorImage,
    pub natural_size: Vec2,
    pub actual_scale: f32,
    pub crop_svg_rect: Option<Rect>,
}

fn parse_usvg_tree(svg: &str) -> Result<usvg::Tree, String> {
    let opts = make_usvg_options(svg);
    usvg::Tree::from_str(svg, &opts).map_err(|e| format!("SVG parse error: {e}"))
}

fn rasterize_usvg_tree_region(
    tree: &usvg::Tree,
    scale: f32,
    crop_svg_rect: Option<Rect>,
) -> Result<RasterizedSvg, String> {
    let sz = tree.size();
    let nat_w = sz.width().max(1.0);
    let nat_h = sz.height().max(1.0);
    let natural_size = Vec2::new(nat_w, nat_h);

    if let Some(req_crop) = crop_svg_rect {
        let min_x = req_crop.min.x.clamp(0.0, (nat_w - 1.0).max(0.0));
        let min_y = req_crop.min.y.clamp(0.0, (nat_h - 1.0).max(0.0));
        let max_x = req_crop.max.x.clamp(min_x + 1.0, nat_w).min(nat_w);
        let max_y = req_crop.max.y.clamp(min_y + 1.0, nat_h).min(nat_h);
        let crop = Rect::from_min_max(pos2(min_x, min_y), pos2(max_x, max_y));
        let crop_w = crop.width().max(1.0);
        let crop_h = crop.height().max(1.0);

        let clamped_scale = scale.clamp(0.5, MAX_DETAIL_SCALE);
        let max_dim = crop_w.max(crop_h);
        let eff_scale = if max_dim * clamped_scale > MAX_TILE_DIM as f32 {
            (MAX_TILE_DIM as f32 / max_dim).max(0.25)
        } else {
            clamped_scale
        };

        let px_w = (crop_w * eff_scale).ceil().clamp(1.0, MAX_TILE_DIM as f32) as u32;
        let px_h = (crop_h * eff_scale).ceil().clamp(1.0, MAX_TILE_DIM as f32) as u32;

        let mut pixmap = tiny_skia::Pixmap::new(px_w, px_h)
            .ok_or_else(|| format!("Failed to allocate {px_w}x{px_h} detail pixmap"))?;

        let sx = px_w as f32 / crop_w;
        let sy = px_h as f32 / crop_h;
        let transform =
            tiny_skia::Transform::from_scale(sx, sy).pre_translate(-crop.min.x, -crop.min.y);
        resvg::render(tree, transform, &mut pixmap.as_mut());

        let image =
            ColorImage::from_rgba_premultiplied([px_w as usize, px_h as usize], pixmap.data());
        return Ok(RasterizedSvg {
            image,
            natural_size,
            actual_scale: sx.min(sy),
            crop_svg_rect: Some(crop),
        });
    }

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
    resvg::render(tree, transform, &mut pixmap.as_mut());

    let image = ColorImage::from_rgba_premultiplied([px_w as usize, px_h as usize], pixmap.data());
    Ok(RasterizedSvg {
        image,
        natural_size,
        actual_scale: sx.min(sy),
        crop_svg_rect: None,
    })
}

/// Rasterize an SVG string into a premultiplied RGBA `egui::ColorImage` at `scale`.
pub fn rasterize_svg(svg: &str, scale: f32) -> Result<RasterizedSvg, String> {
    let tree = parse_usvg_tree(svg)?;
    rasterize_usvg_tree_region(&tree, scale, None)
}

fn quantize_scale(scale: f32) -> u16 {
    let clamped = scale.clamp(1.0, MAX_DETAIL_SCALE);
    ((clamped * 4.0).round() as u16).max(4)
}

fn base_scale_cap_for_size(natural_size: Vec2) -> f32 {
    let max_dim = natural_size.x.max(natural_size.y).max(1.0);
    (MAX_RASTER_DIM as f32 / max_dim).clamp(0.25, 3.5)
}

#[derive(Clone)]
struct CachedMermaidAsset {
    svg: Arc<String>,
    diagram_kind: &'static str,
    natural_size: Vec2,
    texture: Option<TextureHandle>,
    texture_scale_q: u16,
    actual_scale: f32,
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

#[derive(Debug, Clone)]
struct BlockDebounce {
    code_hash: u64,
    theme_id: String,
    scale_q: u16,
    ready_at: Instant,
}

/// Bounded cache and per-block UI state for embedded Mermaid blocks in Markdown preview.
///
/// Compilation (`mermaid-svg`) and CPU rasterization (`resvg`) run asynchronously on a
/// shared background worker with typing/zoom debouncing so the editor stays 60+ FPS.
pub struct MermaidRenderCache {
    owner_id: u64,
    tx: mpsc::Sender<RenderJobResult>,
    rx: mpsc::Receiver<RenderJobResult>,
    assets: HashMap<(u64, String), Result<CachedMermaidAsset, MermaidError>>,
    last_valid_by_block: HashMap<usize, CachedMermaidAsset>,
    last_error_by_block: HashMap<usize, MermaidError>,
    debounce_by_block: HashMap<usize, BlockDebounce>,
    in_flight_by_block: HashMap<usize, (u64, String, u16)>,
    show_source_blocks: HashSet<usize>,
    inline_pan_zoom: HashMap<usize, InlinePanZoom>,
}

impl std::fmt::Debug for MermaidRenderCache {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MermaidRenderCache")
            .field("owner_id", &self.owner_id)
            .field("assets_len", &self.assets.len())
            .field("last_valid_len", &self.last_valid_by_block.len())
            .finish()
    }
}

impl Default for MermaidRenderCache {
    fn default() -> Self {
        let (tx, rx) = mpsc::channel();
        Self {
            owner_id: next_owner_id(),
            tx,
            rx,
            assets: HashMap::new(),
            last_valid_by_block: HashMap::new(),
            last_error_by_block: HashMap::new(),
            debounce_by_block: HashMap::new(),
            in_flight_by_block: HashMap::new(),
            show_source_blocks: HashSet::new(),
            inline_pan_zoom: HashMap::new(),
        }
    }
}

impl MermaidRenderCache {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn clear_block_states(&mut self) {
        self.last_valid_by_block.clear();
        self.last_error_by_block.clear();
        self.debounce_by_block.clear();
        self.in_flight_by_block.clear();
        self.show_source_blocks.clear();
        self.inline_pan_zoom.clear();
    }

    fn poll_completed(&mut self, ctx: &egui::Context) -> Vec<usize> {
        let mut updated_blocks = Vec::new();
        while let Ok(res) = self.rx.try_recv() {
            let WorkerSlot::Block(owner, block_idx) = res.slot else {
                continue;
            };
            if owner != self.owner_id {
                continue;
            }
            if self
                .in_flight_by_block
                .get(&block_idx)
                .is_some_and(|(h, tid, sq)| {
                    *h == res.code_hash && tid == &res.theme_id && *sq == res.scale_q
                })
            {
                self.in_flight_by_block.remove(&block_idx);
            }

            if self.assets.len() >= MAX_CACHE_ENTRIES {
                self.assets.clear();
            }

            let key = (res.code_hash, res.theme_id.clone());
            match res.outcome {
                Ok(payload) => {
                    let (texture, raster_error) = match payload.image {
                        Ok(img) => {
                            let tex_name = format!(
                                "mermaid_{:x}_{}_{}",
                                res.code_hash, res.theme_id, res.scale_q
                            );
                            (
                                Some(ctx.load_texture(tex_name, img, TextureOptions::LINEAR)),
                                None,
                            )
                        }
                        Err(e) => (None, Some(e)),
                    };
                    let asset = CachedMermaidAsset {
                        svg: payload.svg,
                        diagram_kind: payload.diagram_kind,
                        natural_size: payload.natural_size,
                        texture,
                        texture_scale_q: res.scale_q,
                        actual_scale: payload.actual_scale,
                        raster_error,
                    };
                    self.assets.insert(key, Ok(asset.clone()));
                    self.last_valid_by_block.insert(block_idx, asset);
                    self.last_error_by_block.remove(&block_idx);
                }
                Err(err) => {
                    self.assets.insert(key, Err(err.clone()));
                    self.last_error_by_block.insert(block_idx, err);
                }
            }
            updated_blocks.push(block_idx);
        }
        updated_blocks
    }

    fn resolve_block(
        &mut self,
        ctx: &egui::Context,
        block_idx: usize,
        code: &str,
        palette: &ThemePalette,
        desired_scale: f32,
    ) -> (Option<CachedMermaidAsset>, Option<MermaidError>, bool) {
        let code_hash = hash_str(code);
        let scale_q = quantize_scale(desired_scale);
        let key = (code_hash, palette.id.clone());

        // Fast path: already cached for this exact (code_hash, theme_id).
        let mut need_reraster = false;
        if let Some(entry) = self.assets.get(&key) {
            match entry {
                Ok(asset) => {
                    let cloned = asset.clone();
                    self.last_valid_by_block.insert(block_idx, cloned.clone());
                    self.last_error_by_block.remove(&block_idx);
                    if asset.texture.is_some() && asset.texture_scale_q >= scale_q {
                        self.debounce_by_block.remove(&block_idx);
                        return (Some(cloned), None, false);
                    }
                    need_reraster = true;
                }
                Err(err) => {
                    let err_cloned = err.clone();
                    self.last_error_by_block.insert(block_idx, err_cloned.clone());
                    self.debounce_by_block.remove(&block_idx);
                    let fallback = self.last_valid_by_block.get(&block_idx).cloned();
                    return (fallback, Some(err_cloned), false);
                }
            }
        }

        // Schedule off-thread compile + rasterize with smart debounce.
        let desired_job = (code_hash, palette.id.clone(), scale_q);
        let already_in_flight = self
            .in_flight_by_block
            .get(&block_idx)
            .is_some_and(|cur| *cur == desired_job);

        if !already_in_flight {
            let now = Instant::now();
            let has_existing = self.last_valid_by_block.contains_key(&block_idx)
                || self.last_error_by_block.contains_key(&block_idx);
            let delay = if !has_existing {
                Duration::ZERO
            } else if need_reraster {
                ZOOM_DEBOUNCE
            } else {
                EDIT_DEBOUNCE
            };

            let should_submit = if delay.is_zero() {
                self.debounce_by_block.remove(&block_idx);
                true
            } else {
                let entry = self.debounce_by_block.entry(block_idx).or_insert_with(|| {
                    BlockDebounce {
                        code_hash,
                        theme_id: palette.id.clone(),
                        scale_q,
                        ready_at: now + delay,
                    }
                });
                if entry.code_hash != code_hash
                    || entry.theme_id != palette.id
                    || entry.scale_q != scale_q
                {
                    let theme_only = entry.code_hash == code_hash && entry.theme_id != palette.id;
                    entry.code_hash = code_hash;
                    entry.theme_id = palette.id.clone();
                    entry.scale_q = scale_q;
                    entry.ready_at = if theme_only { now } else { now + delay };
                }
                if now >= entry.ready_at {
                    self.debounce_by_block.remove(&block_idx);
                    true
                } else {
                    ctx.request_repaint_after(entry.ready_at.saturating_duration_since(now));
                    false
                }
            };

            if should_submit {
                self.in_flight_by_block.insert(block_idx, desired_job);
                MermaidWorker::global().submit(
                    WorkerSlot::Block(self.owner_id, block_idx),
                    RenderJob {
                        code_hash,
                        theme_id: palette.id.clone(),
                        scale_q,
                        crop_svg_rect: None,
                        source: code.to_owned(),
                        palette: palette.clone(),
                        style: None,
                        ctx: ctx.clone(),
                        reply: self.tx.clone(),
                    },
                );
            }
        }

        let fallback = self.last_valid_by_block.get(&block_idx).cloned();
        let err = self.last_error_by_block.get(&block_idx).cloned();
        (fallback, err, true)
    }
}

/// Render an embedded ```` ```mermaid ```` block inside Markdown preview.
pub(crate) fn render_mermaid_block(
    ui: &mut Ui,
    block_idx: usize,
    code: &str,
    ctx: &mut RenderContext<'_>,
) {
    for finished_idx in ctx.mermaid.poll_completed(ui.ctx()) {
        if let Some(slot) = ctx.block_heights.get_mut(finished_idx) {
            *slot = None;
        }
    }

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

    let (active_asset, active_error, is_pending) =
        ctx.mermaid
            .resolve_block(ui.ctx(), block_idx, code, ctx.palette, desired_raster_scale);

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

            // Header bar (mirrored with UI direction; diagram canvas below remains strictly LTR)
            let ui_dir = ctx.i18n.direction();
            let ui_rtl = ui_dir.is_rtl();
            let btn_text_fmt = egui::TextFormat::simple(
                egui::FontId::proportional(btn_font),
                ctx.palette.ui.text_primary.to_color32(),
            );
            ui.with_layout(crate::bidi::row_layout(ui_rtl), |ui| {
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

                ui.with_layout(crate::bidi::opposite_row_layout(ui_rtl), |ui| {
                    ui.spacing_mut().item_spacing.x = 4.0;

                    let copy_btn = ui.add(
                        Button::new(crate::bidi::layout_ui_text(
                            ctx.i18n.t("preview.copy_button"),
                            btn_text_fmt.clone(),
                            ui_dir,
                        ))
                        .fill(ctx.palette.ui.bg_elevated.to_color32())
                        .stroke(Stroke::new(1.0, border)),
                    );
                    if copy_btn.clicked() {
                        ctx.actions.push(PreviewAction::CopyCode(code.to_owned()));
                    }

                    if let Some(asset) = &active_asset {
                        let export_btn = ui.add(
                            Button::new(crate::bidi::layout_ui_text(
                                ctx.i18n.t("mermaid.export_svg"),
                                btn_text_fmt.clone(),
                                ui_dir,
                            ))
                            .fill(ctx.palette.ui.bg_elevated.to_color32())
                            .stroke(Stroke::new(1.0, border)),
                        );
                        if export_btn.clicked() {
                            ctx.actions.push(PreviewAction::ExportMermaidSvg {
                                svg: (*asset.svg).clone(),
                                suggested_name: format!(
                                    "mermaid-{}.svg",
                                    asset.diagram_kind.to_ascii_lowercase().replace(' ', "-")
                                ),
                            });
                        }

                        let expand_btn = ui.add(
                            Button::new(crate::bidi::layout_ui_text(
                                ctx.i18n.t("mermaid.expand"),
                                btn_text_fmt.clone(),
                                ui_dir,
                            ))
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
                        Button::new(crate::bidi::layout_ui_text(
                            toggle_label,
                            btn_text_fmt.clone(),
                            ui_dir,
                        ))
                        .fill(ctx.palette.ui.bg_elevated.to_color32())
                        .stroke(Stroke::new(1.0, border)),
                    );
                    if toggle_btn.clicked() {
                        toggle_source = true;
                    }

                    // Inline zoom controls (when viewing diagram)
                    if !showing_source && active_asset.is_some() {
                        let fit_btn = ui.add(
                            Button::new(crate::bidi::layout_ui_text(
                                ctx.i18n.t("diagram.btn_fit"),
                                btn_text_fmt.clone(),
                                ui_dir,
                            ))
                            .fill(ctx.palette.ui.bg_elevated.to_color32())
                            .stroke(Stroke::new(1.0, border)),
                        );
                        if fit_btn.clicked() {
                            reset_inline_view = true;
                        }

                        let plus_btn = ui.add(
                            Button::new(crate::ui_icons::atom(
                                crate::ui_icons::UiIcon::Plus,
                                btn_font.clamp(11.0, 15.0),
                                ctx.palette.ui.text_primary.to_color32(),
                            ))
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
                            Button::new(crate::ui_icons::atom(
                                crate::ui_icons::UiIcon::Minus,
                                btn_font.clamp(11.0, 15.0),
                                ctx.palette.ui.text_primary.to_color32(),
                            ))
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

            if showing_source || (active_asset.is_none() && !is_pending) {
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
            } else {
                // First render still running off-thread: show a lightweight placeholder
                let avail_w = ui.available_width().max(120.0);
                let (rect, _) = ui.allocate_exact_size(
                    Vec2::new(avail_w, ctx.zoom.scaled(INLINE_MIN_VIEWPORT_H)),
                    Sense::hover(),
                );
                let painter = ui.painter_at(rect);
                painter.rect_filled(rect, CornerRadius::same(4), ctx.palette.preview.bg.to_color32());
                painter.text(
                    rect.center(),
                    Align2::CENTER_CENTER,
                    "…",
                    FontId::proportional(scaled_font(ctx.zoom, 16.0)),
                    ctx.palette.ui.text_muted.to_color32(),
                );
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
    let mut hasher = DefaultHasher::new();
    (0x4D4D_u64, block_idx, code).hash(&mut hasher);
    let cache_key = hasher.finish();

    let galley = if let Some(cached_job) = ctx.block_jobs.get(&cache_key) {
        ui.fonts_mut(|f| f.layout_job(cached_job.clone()))
    } else {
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
        ctx.block_jobs.insert(cache_key, job.clone());
        ui.fonts_mut(|f| f.layout_job(job))
    };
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
    let spacing = (28.0 * scale).clamp(24.0, 56.0);
    let dot_color = Color32::from_rgba_unmultiplied(
        border_color.r(),
        border_color.g(),
        border_color.b(),
        65,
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
    ExportPdf,
    LoadStarterExample,
    Validate,
    SetViewMode(ViewMode),
    ZoomIn,
    ZoomOut,
    ZoomReset,
}

#[derive(Clone)]
struct DetailTile {
    code_hash: u64,
    theme_id: String,
    svg_rect: Rect,
    actual_scale: f32,
    texture: TextureHandle,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct DetailTileKey {
    code_hash: u64,
    theme_id: String,
    scale_q: u16,
    crop_i: [i32; 4],
}

/// Manages an on-demand, viewport-cropped high-DPI raster tile so large or deeply zoomed
/// Mermaid diagrams stay razor-sharp at native screen pixel density without huge full-canvas bitmaps.
#[derive(Default)]
struct DetailTileController {
    tile: Option<DetailTile>,
    in_flight: Option<DetailTileKey>,
    debounce: Option<(DetailTileKey, Instant)>,
}

impl DetailTileController {
    fn clear(&mut self) {
        self.tile = None;
        self.in_flight = None;
        self.debounce = None;
    }

    fn quantize_rect(r: Rect) -> [i32; 4] {
        [
            r.min.x.floor() as i32,
            r.min.y.floor() as i32,
            r.max.x.ceil() as i32,
            r.max.y.ceil() as i32,
        ]
    }

    fn handle_result(&mut self, ctx: &egui::Context, tex_prefix: &str, res: RenderJobResult) {
        let Some(crop_rect) = res.crop_svg_rect else {
            return;
        };
        let finished_key = DetailTileKey {
            code_hash: res.code_hash,
            theme_id: res.theme_id.clone(),
            scale_q: res.scale_q,
            crop_i: Self::quantize_rect(crop_rect),
        };
        if self.in_flight.as_ref() == Some(&finished_key) {
            self.in_flight = None;
        }
        if let Ok(payload) = res.outcome
            && let Ok(img) = payload.image
            && let Some(actual_crop) = payload.crop_svg_rect
        {
            let ci = Self::quantize_rect(actual_crop);
            let tex_name = format!(
                "{}_{:x}_{}_{}_{}_{}_{}_{}",
                tex_prefix, res.code_hash, res.theme_id, res.scale_q, ci[0], ci[1], ci[2], ci[3]
            );
            let texture = ctx.load_texture(tex_name, img, TextureOptions::LINEAR);
            self.tile = Some(DetailTile {
                code_hash: res.code_hash,
                theme_id: res.theme_id,
                svg_rect: actual_crop,
                actual_scale: payload.actual_scale,
                texture,
            });
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn update_and_schedule(
        &mut self,
        ctx: &egui::Context,
        slot: WorkerSlot,
        reply: &mpsc::Sender<RenderJobResult>,
        source: &str,
        code_hash: u64,
        theme_id: &str,
        palette: &ThemePalette,
        style: Option<&MermaidStyleConfig>,
        nat_size: Vec2,
        base_actual_scale: f32,
        canvas_rect: Rect,
        img_rect: Rect,
        eff_scale: f32,
    ) {
        if self
            .tile
            .as_ref()
            .is_some_and(|t| t.code_hash != code_hash || t.theme_id != theme_id)
        {
            self.tile = None;
        }

        let ppp = ctx.pixels_per_point();
        let desired_px_scale = (ppp * eff_scale).clamp(1.0, MAX_DETAIL_SCALE);
        // If the full-diagram base texture already meets native pixel density, no detail tile is needed.
        if base_actual_scale >= desired_px_scale * 0.92 {
            self.debounce = None;
            return;
        }

        let vis_screen = canvas_rect.intersect(img_rect);
        if !vis_screen.is_positive() || eff_scale <= 1e-4 {
            return;
        }

        let vis_svg = Rect::from_min_max(
            pos2(
                ((vis_screen.min.x - img_rect.min.x) / eff_scale).clamp(0.0, nat_size.x),
                ((vis_screen.min.y - img_rect.min.y) / eff_scale).clamp(0.0, nat_size.y),
            ),
            pos2(
                ((vis_screen.max.x - img_rect.min.x) / eff_scale).clamp(0.0, nat_size.x),
                ((vis_screen.max.y - img_rect.min.y) / eff_scale).clamp(0.0, nat_size.y),
            ),
        );
        if vis_svg.width() < 1.0 || vis_svg.height() < 1.0 {
            return;
        }

        // Fast path: existing detail tile already covers the visible region at crisp density.
        if let Some(tile) = &self.tile {
            let covers_vis = tile.svg_rect.min.x <= vis_svg.min.x + 0.75
                && tile.svg_rect.min.y <= vis_svg.min.y + 0.75
                && tile.svg_rect.max.x >= vis_svg.max.x - 0.75
                && tile.svg_rect.max.y >= vis_svg.max.y - 0.75;
            let sharp_enough = tile.actual_scale >= desired_px_scale * 0.92
                && tile.actual_scale <= desired_px_scale * 1.8;
            if covers_vis && sharp_enough {
                self.debounce = None;
                return;
            }
        }

        // Compute an overscanned crop around the visible SVG area without exceeding MAX_TILE_DIM
        // so overscan never degrades the visible region's pixel density.
        let max_svg_span = (MAX_TILE_DIM as f32 / desired_px_scale).max(1.0);
        let pad_x = (vis_svg.width() * DETAIL_TILE_OVERSCAN)
            .min(((max_svg_span - vis_svg.width()) * 0.5).max(0.0));
        let pad_y = (vis_svg.height() * DETAIL_TILE_OVERSCAN)
            .min(((max_svg_span - vis_svg.height()) * 0.5).max(0.0));

        let crop = Rect::from_min_max(
            pos2(
                (vis_svg.min.x - pad_x).floor().clamp(0.0, nat_size.x),
                (vis_svg.min.y - pad_y).floor().clamp(0.0, nat_size.y),
            ),
            pos2(
                (vis_svg.max.x + pad_x).ceil().clamp(0.0, nat_size.x),
                (vis_svg.max.y + pad_y).ceil().clamp(0.0, nat_size.y),
            ),
        );
        if crop.width() < 1.0 || crop.height() < 1.0 {
            return;
        }

        let scale_q = quantize_scale(desired_px_scale);
        let key = DetailTileKey {
            code_hash,
            theme_id: theme_id.to_owned(),
            scale_q,
            crop_i: Self::quantize_rect(crop),
        };
        if self.in_flight.as_ref() == Some(&key) {
            return;
        }

        let now = Instant::now();
        let immediate = self.tile.is_none();
        let should_submit = if immediate {
            self.debounce = None;
            true
        } else {
            let (entry_key, ready_at) = self
                .debounce
                .get_or_insert_with(|| (key.clone(), now + DETAIL_TILE_DEBOUNCE));
            if *entry_key != key {
                *entry_key = key.clone();
                *ready_at = now + DETAIL_TILE_DEBOUNCE;
            }
            if now >= *ready_at {
                self.debounce = None;
                true
            } else {
                ctx.request_repaint_after(ready_at.saturating_duration_since(now));
                false
            }
        };

        if should_submit {
            self.in_flight = Some(key);
            MermaidWorker::global().submit(
                slot,
                RenderJob {
                    code_hash,
                    theme_id: theme_id.to_owned(),
                    scale_q,
                    crop_svg_rect: Some(crop),
                    source: source.to_owned(),
                    palette: palette.clone(),
                    style: style.cloned(),
                    ctx: ctx.clone(),
                    reply: reply.clone(),
                },
            );
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn paint_diagram(
        &self,
        painter: &egui::Painter,
        canvas_rect: Rect,
        img_rect: Rect,
        base_tex: egui::TextureId,
        base_actual_scale: f32,
        code_hash: u64,
        theme_id: &str,
        eff_scale: f32,
        pan: Vec2,
        bg_color: Color32,
        border_color: Color32,
    ) {
        let uv_full = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
        if let Some(tile) = &self.tile
            && tile.code_hash == code_hash
            && tile.theme_id == theme_id
            && tile.actual_scale > base_actual_scale * 1.05
        {
            let tile_screen_rect = Rect::from_min_max(
                img_rect.min + tile.svg_rect.min.to_vec2() * eff_scale,
                img_rect.min + tile.svg_rect.max.to_vec2() * eff_scale,
            );
            let vis_screen = canvas_rect.intersect(img_rect);
            let covers_visible = tile_screen_rect.min.x <= vis_screen.min.x + 1.0
                && tile_screen_rect.min.y <= vis_screen.min.y + 1.0
                && tile_screen_rect.max.x >= vis_screen.max.x - 1.0
                && tile_screen_rect.max.y >= vis_screen.max.y - 1.0;

            if covers_visible {
                painter.image(tile.texture.id(), tile_screen_rect, uv_full, Color32::WHITE);
                return;
            }

            // Mid-pan transition: draw full base fallback, then cleanly paint sharp detail tile over its region.
            painter.image(base_tex, img_rect, uv_full, Color32::WHITE);
            let tile_clip = tile_screen_rect.intersect(canvas_rect);
            if tile_clip.is_positive() {
                let sub_painter = painter.with_clip_rect(tile_clip);
                sub_painter.rect_filled(tile_clip, CornerRadius::ZERO, bg_color);
                paint_dot_grid(&sub_painter, canvas_rect, pan, eff_scale, border_color);
                sub_painter.image(tile.texture.id(), tile_screen_rect, uv_full, Color32::WHITE);
            }
            return;
        }

        painter.image(base_tex, img_rect, uv_full, Color32::WHITE);
    }
}

/// Interactive preview cache & pan/zoom canvas for standalone `.mmd` / `.mermaid` files.
///
/// Live edits and zoom re-rasterization run asynchronously off the UI thread with
/// debouncing so editing stays smooth at 60+ FPS even on large diagrams.
pub struct StandaloneMermaidPreview {
    owner_id: u64,
    tx: mpsc::Sender<RenderJobResult>,
    rx: mpsc::Receiver<RenderJobResult>,
    cache_key: Option<(u64, String)>,
    rendered_key: Option<(u64, String, u16)>,
    in_flight_key: Option<(u64, String, u16)>,
    debounce: Option<BlockDebounce>,
    last_valid: Option<CachedMermaidAsset>,
    last_error: Option<MermaidError>,
    canvas: MermaidCanvasState,
    detail: DetailTileController,
    status_text: Option<String>,
}

impl std::fmt::Debug for StandaloneMermaidPreview {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StandaloneMermaidPreview")
            .field("owner_id", &self.owner_id)
            .field("has_valid", &self.last_valid.is_some())
            .field("has_error", &self.last_error.is_some())
            .finish()
    }
}

impl Default for StandaloneMermaidPreview {
    fn default() -> Self {
        let (tx, rx) = mpsc::channel();
        Self {
            owner_id: next_owner_id(),
            tx,
            rx,
            cache_key: None,
            rendered_key: None,
            in_flight_key: None,
            debounce: None,
            last_valid: None,
            last_error: None,
            canvas: MermaidCanvasState::default(),
            detail: DetailTileController::default(),
            status_text: None,
        }
    }
}

impl StandaloneMermaidPreview {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn reset(&mut self) {
        self.owner_id = next_owner_id();
        let (tx, rx) = mpsc::channel();
        self.tx = tx;
        self.rx = rx;
        self.cache_key = None;
        self.rendered_key = None;
        self.in_flight_key = None;
        self.debounce = None;
        self.last_valid = None;
        self.last_error = None;
        self.canvas = MermaidCanvasState::default();
        self.detail.clear();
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

    pub fn ensure_compiled(
        &mut self,
        source: &str,
        revision: u64,
        palette: &ThemePalette,
        style: &MermaidStyleConfig,
    ) {
        let style_key = style.cache_key(&palette.id);
        let key = (revision, style_key);
        if self.cache_key.as_ref() == Some(&key) {
            return;
        }
        self.cache_key = Some(key);
        let had_prev = self.last_valid.is_some();
        match compile_mermaid_with_style(source, palette, Some(style)) {
            Ok(compiled) => {
                self.status_text = Some(format!(
                    "{} · {}×{}",
                    compiled.diagram_kind,
                    compiled.natural_size.x.round() as u32,
                    compiled.natural_size.y.round() as u32
                ));
                self.last_valid = Some(CachedMermaidAsset {
                    svg: Arc::new(compiled.svg),
                    diagram_kind: compiled.diagram_kind,
                    natural_size: compiled.natural_size,
                    texture: None,
                    texture_scale_q: 0,
                    actual_scale: 0.0,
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

    fn poll_completed(&mut self, ctx: &egui::Context) {
        while let Ok(res) = self.rx.try_recv() {
            if res.slot == WorkerSlot::StandaloneDetail(self.owner_id) {
                self.detail
                    .handle_result(ctx, "mermaid_standalone_detail", res);
                continue;
            }
            if res.slot != WorkerSlot::Standalone(self.owner_id) {
                continue;
            }
            let finished_key = (res.code_hash, res.theme_id.clone(), res.scale_q);
            if self.in_flight_key.as_ref() == Some(&finished_key) {
                self.in_flight_key = None;
            }
            self.rendered_key = Some(finished_key);

            let had_prev = self.last_valid.is_some();
            match res.outcome {
                Ok(payload) => {
                    self.status_text = Some(format!(
                        "{} · {}×{}",
                        payload.diagram_kind,
                        payload.natural_size.x.round() as u32,
                        payload.natural_size.y.round() as u32
                    ));
                    let (texture, raster_error) = match payload.image {
                        Ok(img) => {
                            let tex_name = format!(
                                "mermaid_standalone_{:x}_{}_{}",
                                res.code_hash, res.theme_id, res.scale_q
                            );
                            (
                                Some(ctx.load_texture(tex_name, img, TextureOptions::LINEAR)),
                                None,
                            )
                        }
                        Err(e) => (None, Some(e)),
                    };
                    self.last_valid = Some(CachedMermaidAsset {
                        svg: payload.svg,
                        diagram_kind: payload.diagram_kind,
                        natural_size: payload.natural_size,
                        texture,
                        texture_scale_q: res.scale_q,
                        actual_scale: payload.actual_scale,
                        raster_error,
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
    }

    fn schedule_async_render(
        &mut self,
        ctx: &egui::Context,
        source: &str,
        revision: u64,
        palette: &ThemePalette,
        style: &MermaidStyleConfig,
        target_scale_q: u16,
    ) {
        let code_hash = hash_str(source);
        let style_key = style.cache_key(&palette.id);
        let needs_compile = self
            .rendered_key
            .as_ref()
            .is_none_or(|(h, tid, _)| *h != code_hash || tid != &style_key);
        let needs_reraster = !needs_compile
            && self.last_valid.as_ref().is_some_and(|a| {
                a.texture.is_none() || a.texture_scale_q < target_scale_q
            });

        if !needs_compile && !needs_reraster {
            self.debounce = None;
            self.cache_key = Some((revision, style_key));
            return;
        }

        let desired = (code_hash, style_key.clone(), target_scale_q);
        if self.in_flight_key.as_ref() == Some(&desired) {
            return;
        }

        let now = Instant::now();
        let has_no_texture = self
            .last_valid
            .as_ref()
            .is_none_or(|a| a.texture.is_none());
        let is_first = has_no_texture && self.last_error.is_none();
        let theme_changed_only = self
            .rendered_key
            .as_ref()
            .is_some_and(|(h, tid, _)| *h == code_hash && tid != &style_key);

        let delay = if is_first || theme_changed_only {
            Duration::ZERO
        } else if needs_reraster {
            ZOOM_DEBOUNCE
        } else {
            EDIT_DEBOUNCE
        };

        let should_submit = if delay.is_zero() {
            self.debounce = None;
            true
        } else {
            let entry = self.debounce.get_or_insert_with(|| BlockDebounce {
                code_hash,
                theme_id: style_key.clone(),
                scale_q: target_scale_q,
                ready_at: now + delay,
            });
            if entry.code_hash != code_hash
                || entry.theme_id != style_key
                || entry.scale_q != target_scale_q
            {
                entry.code_hash = code_hash;
                entry.theme_id = style_key.clone();
                entry.scale_q = target_scale_q;
                entry.ready_at = now + delay;
            }
            if now >= entry.ready_at {
                self.debounce = None;
                true
            } else {
                ctx.request_repaint_after(entry.ready_at.saturating_duration_since(now));
                false
            }
        };

        if should_submit {
            self.cache_key = Some((revision, style_key.clone()));
            self.in_flight_key = Some(desired);
            MermaidWorker::global().submit(
                WorkerSlot::Standalone(self.owner_id),
                RenderJob {
                    code_hash,
                    theme_id: style_key,
                    scale_q: target_scale_q,
                    crop_svg_rect: None,
                    source: source.to_owned(),
                    palette: palette.clone(),
                    style: Some(style.clone()),
                    ctx: ctx.clone(),
                    reply: self.tx.clone(),
                },
            );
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
        style: &MermaidStyleConfig,
        zoom: ZoomState,
        i18n: &I18n,
    ) -> Vec<StandaloneMermaidAction> {
        let mut actions = Vec::new();
        self.poll_completed(ui.ctx());

        let ppp = ui.ctx().pixels_per_point();
        let eff_scale = self.canvas.canvas_zoom * zoom.factor;
        let base_cap = self
            .last_valid
            .as_ref()
            .map_or(3.5, |a| base_scale_cap_for_size(a.natural_size));
        let target_scale_q = quantize_scale((ppp * eff_scale).min(base_cap).clamp(1.0, 3.5));
        self.schedule_async_render(ui.ctx(), source, revision, palette, style, target_scale_q);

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

        let Some(asset) = self.last_valid.as_ref() else {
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
                                if source.trim().is_empty() {
                                    ui.add_space(zoom.scaled(10.0));
                                    let btn = Button::new(
                                        RichText::new(i18n.t("mermaid.load_starter"))
                                            .size(scaled_font(zoom, 12.5))
                                            .color(palette.ui.accent_text.to_color32())
                                            .strong(),
                                    )
                                    .fill(palette.ui.accent.to_color32())
                                    .corner_radius(CornerRadius::same(5));
                                    if ui.add(btn).clicked() {
                                        actions.push(StandaloneMermaidAction::LoadStarterExample);
                                    }
                                }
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

        let nat_size = asset.natural_size;
        let hud_svg = Arc::clone(&asset.svg);
        let hud_kind = asset.diagram_kind;
        let tex_id = asset.texture.as_ref().map(TextureHandle::id);
        let base_actual_scale = asset.actual_scale;
        let code_hash = hash_str(source);
        let style_key = style.cache_key(&palette.id);

        let avail = ui.available_size().max(Vec2::new(100.0, 100.0));
        let (canvas_rect, canvas_resp) = ui.allocate_exact_size(avail, Sense::click_and_drag());

        if self.canvas.pending_fit {
            self.canvas.fit_to_rect(canvas_rect, nat_size, zoom.factor);
            self.canvas.pending_fit = false;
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
                self.canvas.fit_to_rect(canvas_rect, nat_size, zoom.factor);
            }
        }

        let eff_scale = self.canvas.canvas_zoom * zoom.factor;
        let draw_size = nat_size * eff_scale;
        let img_rect = Rect::from_center_size(canvas_rect.center() + self.canvas.pan, draw_size);

        if tex_id.is_some() {
            self.detail.update_and_schedule(
                ui.ctx(),
                WorkerSlot::StandaloneDetail(self.owner_id),
                &self.tx,
                source,
                code_hash,
                &style_key,
                palette,
                Some(style),
                nat_size,
                base_actual_scale,
                canvas_rect,
                img_rect,
                eff_scale,
            );
        }

        // Paint canvas background, dot grid, and diagram texture (with crisp viewport detail tile when zoomed)
        {
            let painter = ui.painter_at(canvas_rect);
            let bg_color = palette.preview.bg.to_color32();
            let border_color = palette.ui.border.to_color32();
            painter.rect_filled(canvas_rect, CornerRadius::ZERO, bg_color);
            paint_dot_grid(
                &painter,
                canvas_rect,
                self.canvas.pan,
                eff_scale,
                border_color,
            );

            if let Some(tid) = tex_id {
                self.detail.paint_diagram(
                    &painter,
                    canvas_rect,
                    img_rect,
                    tid,
                    base_actual_scale,
                    code_hash,
                    &style_key,
                    eff_scale,
                    self.canvas.pan,
                    bg_color,
                    border_color,
                );
            }
        }

        // Floating HUD in bottom-right corner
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
                        svg: (*hud_svg).clone(),
                        suggested_name: format!(
                            "mermaid-{}.svg",
                            hud_kind.to_ascii_lowercase().replace(' ', "-")
                        ),
                    });
                }

                if ui
                    .button(RichText::new(i18n.t("preview.export_pdf_short")).size(fs))
                    .on_hover_text(i18n.t("preview.export_pdf"))
                    .clicked()
                {
                    actions.push(StandaloneMermaidAction::ExportPdf);
                }

                if ui
                    .button(RichText::new(i18n.t("diagram.btn_fit")).size(fs))
                    .clicked()
                {
                    self.canvas.fit_to_rect(canvas_rect, nat_size, zoom.factor);
                }

                if ui
                    .button(crate::ui_icons::atom(
                        crate::ui_icons::UiIcon::Plus,
                        fs.clamp(11.0, 14.0),
                        palette.ui.text_primary.to_color32(),
                    ))
                    .clicked()
                {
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

                if ui
                    .button(crate::ui_icons::atom(
                        crate::ui_icons::UiIcon::Minus,
                        fs.clamp(11.0, 14.0),
                        palette.ui.text_primary.to_color32(),
                    ))
                    .clicked()
                {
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
        if ui
            .add(Button::new(i18n.t("preview.export_pdf")).shortcut_text("Ctrl+Shift+E"))
            .clicked()
        {
            actions.push(StandaloneMermaidAction::ExportPdf);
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
pub struct ExpandedMermaidModal {
    pub title: String,
    pub code: String,
    owner_id: u64,
    tx: mpsc::Sender<RenderJobResult>,
    rx: mpsc::Receiver<RenderJobResult>,
    theme_id: String,
    in_flight_key: Option<(u64, String, u16)>,
    debounce: Option<BlockDebounce>,
    asset: Option<CachedMermaidAsset>,
    error: Option<MermaidError>,
    canvas: MermaidCanvasState,
    detail: DetailTileController,
}

impl std::fmt::Debug for ExpandedMermaidModal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ExpandedMermaidModal")
            .field("title", &self.title)
            .field("theme_id", &self.theme_id)
            .finish()
    }
}

impl ExpandedMermaidModal {
    pub fn new(title: String, code: String) -> Self {
        let (tx, rx) = mpsc::channel();
        Self {
            title,
            code,
            owner_id: next_owner_id(),
            tx,
            rx,
            theme_id: String::new(),
            in_flight_key: None,
            debounce: None,
            asset: None,
            error: None,
            canvas: MermaidCanvasState::default(),
            detail: DetailTileController::default(),
        }
    }

    fn poll_completed(&mut self, ctx: &egui::Context) {
        while let Ok(res) = self.rx.try_recv() {
            if res.slot == WorkerSlot::ModalDetail(self.owner_id) {
                self.detail.handle_result(ctx, "mermaid_modal_detail", res);
                continue;
            }
            if res.slot != WorkerSlot::Modal(self.owner_id) {
                continue;
            }
            let finished = (res.code_hash, res.theme_id.clone(), res.scale_q);
            if self.in_flight_key.as_ref() == Some(&finished) {
                self.in_flight_key = None;
            }
            match res.outcome {
                Ok(payload) => {
                    let (texture, raster_error) = match payload.image {
                        Ok(img) => {
                            let tex_name = format!(
                                "mermaid_modal_{:x}_{}_{}",
                                res.code_hash, res.theme_id, res.scale_q
                            );
                            (
                                Some(ctx.load_texture(tex_name, img, TextureOptions::LINEAR)),
                                None,
                            )
                        }
                        Err(e) => (None, Some(e)),
                    };
                    self.asset = Some(CachedMermaidAsset {
                        svg: payload.svg,
                        diagram_kind: payload.diagram_kind,
                        natural_size: payload.natural_size,
                        texture,
                        texture_scale_q: res.scale_q,
                        actual_scale: payload.actual_scale,
                        raster_error,
                    });
                    self.error = None;
                }
                Err(e) => {
                    self.asset = None;
                    self.error = Some(e);
                }
            }
        }
    }

    pub fn show(
        &mut self,
        ctx: &egui::Context,
        palette: &ThemePalette,
        style: Option<&MermaidStyleConfig>,
        i18n: &I18n,
    ) -> Option<ExpandedMermaidModalAction> {
        self.poll_completed(ctx);

        let code_hash = hash_str(&self.code);
        let style_key = style
            .map(|s| s.cache_key(&palette.id))
            .unwrap_or_else(|| palette.id.clone());
        let ppp = ctx.pixels_per_point();
        let base_cap = self
            .asset
            .as_ref()
            .map_or(3.5, |a| base_scale_cap_for_size(a.natural_size));
        let target_q = quantize_scale((ppp * self.canvas.canvas_zoom).min(base_cap).clamp(1.0, 3.5));
        let theme_changed = self.theme_id != style_key;
        let needs_work = theme_changed
            || (self.asset.is_none() && self.error.is_none())
            || self
                .asset
                .as_ref()
                .is_some_and(|a| a.texture.is_none() || a.texture_scale_q < target_q);

        if needs_work {
            let desired = (code_hash, style_key.clone(), target_q);
            if self.in_flight_key.as_ref() != Some(&desired) {
                let immediate = theme_changed || self.asset.is_none();
                let now = Instant::now();
                let should_submit = if immediate {
                    self.debounce = None;
                    true
                } else {
                    let entry = self.debounce.get_or_insert_with(|| BlockDebounce {
                        code_hash,
                        theme_id: style_key.clone(),
                        scale_q: target_q,
                        ready_at: now + ZOOM_DEBOUNCE,
                    });
                    if entry.scale_q != target_q || entry.theme_id != style_key {
                        entry.scale_q = target_q;
                        entry.theme_id = style_key.clone();
                        entry.ready_at = now + ZOOM_DEBOUNCE;
                    }
                    if now >= entry.ready_at {
                        self.debounce = None;
                        true
                    } else {
                        ctx.request_repaint_after(entry.ready_at.saturating_duration_since(now));
                        false
                    }
                };
                if should_submit {
                    self.theme_id = style_key.clone();
                    self.in_flight_key = Some(desired);
                    MermaidWorker::global().submit(
                        WorkerSlot::Modal(self.owner_id),
                        RenderJob {
                            code_hash,
                            theme_id: style_key.clone(),
                            scale_q: target_q,
                            crop_svg_rect: None,
                            source: self.code.clone(),
                            palette: palette.clone(),
                            style: style.cloned(),
                            ctx: ctx.clone(),
                            reply: self.tx.clone(),
                        },
                    );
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
                                action =
                                    Some(ExpandedMermaidModalAction::CopySvg((*asset.svg).clone()));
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
                                    svg: (*asset.svg).clone(),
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

                let Some(asset) = self.asset.as_ref() else {
                    ui.centered_and_justified(|ui| {
                        ui.label(
                            RichText::new("…")
                                .size(18.0)
                                .color(palette.ui.text_muted.to_color32()),
                        );
                    });
                    return;
                };

                let nat_size = asset.natural_size;
                let tex_id = asset.texture.as_ref().map(TextureHandle::id);
                let base_actual_scale = asset.actual_scale;

                let canvas_avail = ui.available_size().max(Vec2::new(200.0, 160.0));
                let (canvas_rect, canvas_resp) =
                    ui.allocate_exact_size(canvas_avail, Sense::click_and_drag());

                if self.canvas.pending_fit {
                    self.canvas.fit_to_rect(canvas_rect, nat_size, 1.0);
                    self.canvas.pending_fit = false;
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
                    self.canvas.fit_to_rect(canvas_rect, nat_size, 1.0);
                }

                let eff_scale = self.canvas.canvas_zoom;
                let draw_size = nat_size * eff_scale;
                let img_rect =
                    Rect::from_center_size(canvas_rect.center() + self.canvas.pan, draw_size);

                if tex_id.is_some() {
                    self.detail.update_and_schedule(
                        ui.ctx(),
                        WorkerSlot::ModalDetail(self.owner_id),
                        &self.tx,
                        &self.code,
                        code_hash,
                        &style_key,
                        palette,
                        style,
                        nat_size,
                        base_actual_scale,
                        canvas_rect,
                        img_rect,
                        eff_scale,
                    );
                }

                {
                    let painter = ui.painter_at(canvas_rect);
                    let bg_color = palette.preview.bg.to_color32();
                    let border_color = palette.ui.border.to_color32();
                    painter.rect_filled(canvas_rect, CornerRadius::same(6), bg_color);
                    paint_dot_grid(&painter, canvas_rect, self.canvas.pan, eff_scale, border_color);
                    if let Some(tid) = tex_id {
                        self.detail.paint_diagram(
                            &painter,
                            canvas_rect,
                            img_rect,
                            tid,
                            base_actual_scale,
                            code_hash,
                            &style_key,
                            eff_scale,
                            self.canvas.pan,
                            bg_color,
                            border_color,
                        );
                    }
                }

                // Bottom-right zoom HUD inside modal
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
                        if ui
                            .button(crate::ui_icons::atom(
                                crate::ui_icons::UiIcon::Plus,
                                12.5,
                                palette.ui.text_primary.to_color32(),
                            ))
                            .clicked()
                        {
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
                        if ui
                            .button(crate::ui_icons::atom(
                                crate::ui_icons::UiIcon::Minus,
                                12.5,
                                palette.ui.text_primary.to_color32(),
                            ))
                            .clicked()
                        {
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

/// Choice returned by the Mermaid Theme & Custom Styling modal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MermaidStyleModalAction {
    EmbedInitDirective,
    Close,
}

fn edit_rgb_color_row(
    ui: &mut Ui,
    label: &str,
    color: &mut RgbColor,
    palette: &ThemePalette,
    ui_dir: crate::bidi::TextDir,
) {
    ui.label(crate::toolbar::ui_widget_text(
        label,
        FontId::proportional(12.5),
        palette.ui.text_primary.to_color32(),
        ui_dir,
    ));
    ui.horizontal(|ui| {
        let mut srgb = [color.r, color.g, color.b];
        if ui.color_edit_button_srgb(&mut srgb).changed() {
            *color = RgbColor::rgb(srgb[0], srgb[1], srgb[2]);
        }
        ui.label(
            RichText::new(rgb_hex(*color))
                .size(11.5)
                .monospace()
                .color(palette.ui.text_muted.to_color32()),
        );
    });
}

/// Modal dialog allowing selection of built-in Mermaid themes (`default`, `dark`,
/// `forest`, `neutral`, `base`) and custom `themeVariables` overrides.
pub fn render_mermaid_style_modal(
    ctx: &egui::Context,
    style: &mut MermaidStyleConfig,
    app_palette: &ThemePalette,
    i18n: &I18n,
) -> Option<MermaidStyleModalAction> {
    let mut action = None;
    let ui_dir = i18n.direction();
    let is_rtl = ui_dir.is_rtl();

    let frame = Frame::new()
        .fill(app_palette.ui.bg_elevated.to_color32())
        .stroke(Stroke::new(1.0, app_palette.ui.border.to_color32()))
        .corner_radius(CornerRadius::same(10))
        .inner_margin(Margin::same(18));

    let resp = Modal::new(Id::unique("mymd_mermaid_style_modal"))
        .frame(frame)
        .show(ctx, |ui| {
            ui.set_width(480.0);

            // Title row
            ui.with_layout(crate::bidi::row_layout(is_rtl), |ui| {
                ui.label(crate::toolbar::ui_widget_text(
                    i18n.t("mermaid.custom_style_title"),
                    FontId::proportional(16.0),
                    app_palette.ui.text_primary.to_color32(),
                    ui_dir,
                ));
            });

            ui.add_space(10.0);

            // Base theme selector
            ui.with_layout(
                egui::Layout::top_down(crate::bidi::start_align(is_rtl)),
                |ui| {
                    ui.label(crate::toolbar::ui_widget_text(
                        i18n.t("mermaid.base_theme"),
                        FontId::proportional(12.0),
                        app_palette.ui.text_muted.to_color32(),
                        ui_dir,
                    ));
                },
            );
            ui.add_space(4.0);
            ui.with_layout(
                crate::bidi::row_layout(is_rtl).with_main_wrap(true),
                |ui| {
                    ui.spacing_mut().item_spacing = vec2(6.0, 6.0);
                    for &preset in MermaidThemePreset::ALL {
                        let active = style.theme == preset;
                        let (sw_bg, sw_accent) = preset.swatch_colors(app_palette);
                        let fill = if active {
                            app_palette.ui.selection_bg.to_color32()
                        } else {
                            app_palette.ui.bg_panel.to_color32()
                        };
                        let stroke = if active {
                            Stroke::new(1.5, app_palette.ui.accent.to_color32())
                        } else {
                            Stroke::new(1.0, app_palette.ui.border.to_color32())
                        };
                        let label = i18n.t(preset.label_key());
                        let btn_text = format!("● {label}");
                        let btn = Button::new(crate::toolbar::ui_widget_text(
                            &btn_text,
                            FontId::proportional(12.5),
                            app_palette.ui.text_primary.to_color32(),
                            ui_dir,
                        ))
                        .fill(fill)
                        .stroke(stroke)
                        .corner_radius(CornerRadius::same(6));
                        let resp = ui.add(btn);
                        // Paint miniature swatch over the leading bullet area for clarity
                        let dot_x = if is_rtl {
                            resp.rect.right() - 11.0
                        } else {
                            resp.rect.left() + 11.0
                        };
                        let dot_center = pos2(dot_x, resp.rect.center().y);
                        ui.painter()
                            .circle_filled(dot_center, 4.5, sw_bg.to_color32());
                        ui.painter().circle_stroke(
                            dot_center,
                            4.5,
                            Stroke::new(1.1, sw_accent.to_color32()),
                        );
                        if resp.clicked() {
                            style.theme = preset;
                            if !style.custom_enabled {
                                style.seed_custom_from_preset(app_palette);
                            }
                        }
                    }
                },
            );

            ui.add_space(10.0);
            ui.separator();
            ui.add_space(8.0);

            // Enable custom styling + utility buttons
            ui.with_layout(crate::bidi::row_layout(is_rtl), |ui| {
                if ui
                    .checkbox(
                        &mut style.custom_enabled,
                        crate::toolbar::ui_widget_text(
                            i18n.t("mermaid.enable_custom"),
                            FontId::proportional(13.0),
                            app_palette.ui.text_primary.to_color32(),
                            ui_dir,
                        ),
                    )
                    .changed()
                    && style.custom_enabled
                {
                    // Keep user's existing custom colors when toggling back on.
                }

                ui.with_layout(crate::bidi::opposite_row_layout(is_rtl), |ui| {
                    if ui
                        .button(crate::toolbar::ui_menu_text(
                            ui,
                            i18n.t("mermaid.reset_style"),
                            ui_dir,
                        ))
                        .clicked()
                    {
                        style.custom_enabled = false;
                        style.seed_custom_from_preset(app_palette);
                    }
                    if ui
                        .button(crate::toolbar::ui_menu_text(
                            ui,
                            i18n.t("mermaid.seed_from_theme"),
                            ui_dir,
                        ))
                        .clicked()
                    {
                        style.seed_custom_from_preset(app_palette);
                    }
                });
            });

            ui.add_space(8.0);

            // Custom variable pickers
            ui.add_enabled_ui(style.custom_enabled, |ui| {
                egui::Grid::new("mymd_mermaid_style_grid")
                    .num_columns(2)
                    .spacing(vec2(16.0, 8.0))
                    .show(ui, |ui| {
                        edit_rgb_color_row(
                            ui,
                            i18n.t("mermaid.primary_color"),
                            &mut style.primary_color,
                            app_palette,
                            ui_dir,
                        );
                        ui.end_row();

                        edit_rgb_color_row(
                            ui,
                            i18n.t("mermaid.border_color"),
                            &mut style.primary_border_color,
                            app_palette,
                            ui_dir,
                        );
                        ui.end_row();

                        edit_rgb_color_row(
                            ui,
                            i18n.t("mermaid.text_color"),
                            &mut style.primary_text_color,
                            app_palette,
                            ui_dir,
                        );
                        ui.end_row();

                        edit_rgb_color_row(
                            ui,
                            i18n.t("mermaid.line_color"),
                            &mut style.line_color,
                            app_palette,
                            ui_dir,
                        );
                        ui.end_row();

                        edit_rgb_color_row(
                            ui,
                            i18n.t("mermaid.secondary_color"),
                            &mut style.secondary_color,
                            app_palette,
                            ui_dir,
                        );
                        ui.end_row();

                        edit_rgb_color_row(
                            ui,
                            i18n.t("mermaid.edge_label_bg"),
                            &mut style.edge_label_bg,
                            app_palette,
                            ui_dir,
                        );
                        ui.end_row();

                        ui.label(crate::toolbar::ui_widget_text(
                            i18n.t("mermaid.font_size"),
                            FontId::proportional(12.5),
                            app_palette.ui.text_primary.to_color32(),
                            ui_dir,
                        ));
                        ui.add(
                            egui::Slider::new(&mut style.font_size, 10.0..=22.0)
                                .step_by(1.0)
                                .suffix(" px"),
                        );
                        ui.end_row();
                    });
            });

            ui.add_space(10.0);

            // Directive preview
            ui.with_layout(
                egui::Layout::top_down(crate::bidi::start_align(is_rtl)),
                |ui| {
                    ui.label(crate::toolbar::ui_widget_text(
                        i18n.t("mermaid.init_preview"),
                        FontId::proportional(11.5),
                        app_palette.ui.text_muted.to_color32(),
                        ui_dir,
                    ));
                },
            );
            ui.add_space(3.0);
            let directive = style.to_init_directive(app_palette);
            Frame::NONE
                .fill(app_palette.preview.code_block_bg.to_color32())
                .stroke(Stroke::new(1.0, app_palette.ui.border.to_color32()))
                .corner_radius(CornerRadius::same(6))
                .inner_margin(Margin::same(8))
                .show(ui, |ui| {
                    ui.set_min_width(ui.available_width());
                    ui.add(
                        egui::Label::new(
                            RichText::new(directive)
                                .size(11.0)
                                .monospace()
                                .color(app_palette.ui.text_primary.to_color32()),
                        )
                        .wrap(),
                    );
                });

            ui.add_space(14.0);

            // Footer actions (flipped to left_to_right inner in RTL)
            ui.with_layout(crate::bidi::row_layout(is_rtl), |ui| {
                let embed_btn = Button::new(crate::toolbar::ui_widget_text(
                    i18n.t("mermaid.embed_init"),
                    egui::TextStyle::Button.resolve(ui.style()),
                    app_palette.ui.accent_text.to_color32(),
                    ui_dir,
                ))
                .fill(app_palette.ui.accent.to_color32())
                .corner_radius(CornerRadius::same(6));
                if ui.add(embed_btn).clicked() {
                    action = Some(MermaidStyleModalAction::EmbedInitDirective);
                }

                ui.with_layout(crate::bidi::opposite_row_layout(is_rtl), |ui| {
                    if ui
                        .button(crate::toolbar::ui_menu_text(
                            ui,
                            i18n.t("about.close"),
                            ui_dir,
                        ))
                        .clicked()
                    {
                        action = Some(MermaidStyleModalAction::Close);
                    }
                });
            });
        });

    if action.is_none() && resp.should_close() {
        action = Some(MermaidStyleModalAction::Close);
    }
    action
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::preview::mermaid_templates::{
        INITIAL_MERMAID_EXAMPLE, MERMAID_TEMPLATES, upsert_mermaid_init_directive,
    };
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
    fn all_mermaid_templates_and_starter_compile_and_rasterize() {
        assert_eq!(MERMAID_TEMPLATES.len(), 25);
        let reg = ThemeRegistry::new_with_builtins();
        let palette = reg.get("github-light");

        let starter = compile_mermaid(INITIAL_MERMAID_EXAMPLE, palette)
            .expect("starter example should compile");
        assert!(starter.svg.contains("<svg"));
        let starter_raster =
            rasterize_svg(&starter.svg, 1.0).expect("starter example should rasterize");
        assert!(starter_raster.image.width() > 10);

        for tmpl in MERMAID_TEMPLATES {
            let compiled = compile_mermaid(tmpl.source, palette)
                .unwrap_or_else(|e| panic!("template '{}' failed to compile: {:?}", tmpl.id, e));
            assert!(
                compiled.svg.contains("<svg"),
                "template '{}' missing <svg>",
                tmpl.id
            );
            let raster = rasterize_svg(&compiled.svg, 1.0)
                .unwrap_or_else(|e| panic!("template '{}' failed to rasterize: {e}", tmpl.id));
            assert!(
                raster.image.width() > 10 && raster.image.height() > 10,
                "template '{}' produced empty raster",
                tmpl.id
            );
        }
    }

    #[test]
    fn mermaid_theme_presets_and_custom_styling_compile_distinctly() {
        let reg = ThemeRegistry::new_with_builtins();
        let palette = reg.get("github-light");
        let src = "flowchart TD\n  A[Start] --> B[End]";

        let mut svgs = HashSet::new();
        for &preset in MermaidThemePreset::ALL {
            let style = MermaidStyleConfig {
                theme: preset,
                ..MermaidStyleConfig::default()
            };
            let compiled = compile_mermaid_with_style(src, palette, Some(&style))
                .unwrap_or_else(|e| panic!("preset {:?} failed: {:?}", preset, e));
            assert!(compiled.svg.contains("<svg"));
            svgs.insert(compiled.svg);
        }
        // Built-in themes should produce multiple distinct styled SVGs.
        assert!(svgs.len() >= 5);

        let mut custom = MermaidStyleConfig {
            theme: MermaidThemePreset::Base,
            custom_enabled: true,
            primary_color: RgbColor::rgb(0x12, 0x34, 0x56),
            primary_border_color: RgbColor::rgb(0xAB, 0xCD, 0xEF),
            ..MermaidStyleConfig::default()
        };
        let compiled_custom = compile_mermaid_with_style(src, palette, Some(&custom))
            .expect("custom style should compile");
        assert!(compiled_custom.svg.contains("#123456"));
        assert!(compiled_custom.svg.contains("#abcdef"));

        // Directive roundtrip parses and compiles cleanly too.
        let directive = custom.to_init_directive(palette);
        let embedded = upsert_mermaid_init_directive(src, &directive);
        let compiled_embedded =
            compile_mermaid(&embedded, palette).expect("embedded init directive should compile");
        assert!(compiled_embedded.svg.contains("#123456"));

        // Replacing an existing init directive updates it without duplicating.
        custom.primary_color = RgbColor::rgb(0x99, 0x88, 0x77);
        let directive2 = custom.to_init_directive(palette);
        let replaced = upsert_mermaid_init_directive(&embedded, &directive2);
        assert_eq!(replaced.matches("%%{init:").count(), 1);
        assert!(replaced.contains("#998877"));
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
        let style = MermaidStyleConfig::default();
        let mut preview = StandaloneMermaidPreview::new();

        preview.ensure_compiled("flowchart LR\n  A --> B", 1, palette, &style);
        assert!(!preview.has_error());
        assert!(preview.current_svg().is_some());

        // Broken syntax during live editing preserves last valid SVG
        preview.ensure_compiled("unknownHeader\n  broken", 2, palette, &style);
        assert!(preview.has_error());
        assert!(preview.current_svg().is_some());
    }

    #[test]
    fn async_standalone_render_completes_off_thread_without_blocking_ui() {
        let reg = ThemeRegistry::new_with_builtins();
        let palette = reg.get("one-dark");
        let style = MermaidStyleConfig::default();
        let i18n = I18n::default();
        let ctx = egui::Context::default();
        let mut preview = StandaloneMermaidPreview::new();

        // First render dispatches immediately to background worker and returns without blocking.
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            preview.render(
                ui,
                "flowchart LR\n  A[Edit] --> B[Preview]",
                1,
                ViewMode::Split,
                palette,
                &style,
                ZoomState::default(),
                &i18n,
            );
        });
        out.textures_delta.clear();

        // Wait briefly for the background worker to finish compiling + rasterizing.
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            let mut out2 = ctx.run_ui(egui::RawInput::default(), |ui| {
                preview.render(
                    ui,
                    "flowchart LR\n  A[Edit] --> B[Preview]",
                    1,
                    ViewMode::Split,
                    palette,
                    &style,
                    ZoomState::default(),
                    &i18n,
                );
            });
            out2.textures_delta.clear();
            if preview
                .last_valid
                .as_ref()
                .is_some_and(|a| a.texture.is_some())
            {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }

        assert!(!preview.has_error());
        assert!(preview.current_svg().is_some());
        assert!(
            preview
                .last_valid
                .as_ref()
                .is_some_and(|a| a.texture.is_some()),
            "expected background worker to deliver rasterized texture"
        );
    }

    #[test]
    fn cjk_flowchart_compiles_and_rasterizes_without_repeated_font_io_stall() {
        let reg = ThemeRegistry::new_with_builtins();
        let palette = reg.get("one-dark");
        let src = r#"flowchart LR
    PB["PowerBuilder 視窗<br/>(oleobject)"] -->|"1. ConnectToNewObject<br/>CreateView / ExecuteScript"| COM["32-bit COM Bridge<br/>PBWebView2Bridge.dll<br/>(IBridge / Bridge)"]
    COM -->|"2. WinForms Panel +<br/>SetParent(PB HWND)"| WV2["Microsoft Edge WebView2<br/>(CoreWebView2)"]
    WV2 -->|"3. 載入網頁 / 注入 JS/CSS"| WEB["Web 頁面<br/>(HTML / JavaScript)"]
    WEB -->|"4. postMessage() 或<br/>document.title"| COM
    COM -->|"5. PB Timer 輪詢<br/>ReadMessage() / ReadTitle()"| PB"#;

        let compiled = compile_mermaid(src, palette).expect("compile CJK flowchart");
        assert_eq!(compiled.diagram_kind, "Flowchart");

        // Warm up once, then verify subsequent rasterization stays fast (well under 1s even in debug).
        let first = rasterize_svg(&compiled.svg, 2.0).expect("initial CJK rasterize");
        assert!(first.image.width() > 100 && first.image.height() > 50);

        let start = Instant::now();
        let second = rasterize_svg(&compiled.svg, 2.0).expect("warm CJK rasterize");
        let elapsed = start.elapsed();
        assert_eq!(second.image.size, first.image.size);
        assert!(
            elapsed < Duration::from_secs(2),
            "CJK flowchart rasterization regressed to {:?}",
            elapsed
        );
    }

    #[test]
    fn viewport_cropped_raster_stays_sharp_on_oversized_svg_and_aligns_coordinates() {
        // Oversized 8000x2000 SVG with a distinct red box at (5000..5200, 400..600)
        let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" width="8000" height="2000" viewBox="0 0 8000 2000">
            <rect x="0" y="0" width="8000" height="2000" fill="#ffffff"/>
            <rect x="5000" y="400" width="200" height="200" fill="#ff0000"/>
        </svg>"##;
        let tree = parse_usvg_tree(svg).expect("parse oversized svg");

        // Full-diagram base raster gets capped at MAX_RASTER_DIM (4096 / 8000 = 0.512x)
        let base = rasterize_usvg_tree_region(&tree, 2.5, None).expect("base raster");
        assert!(base.actual_scale < 0.6, "expected base scale to be capped");
        assert_eq!(base.image.width() as u32, MAX_RASTER_DIM);

        // Viewport-cropped detail tile over (4900..5300, 300..700) renders at full 2.5x!
        let crop = Rect::from_min_max(pos2(4900.0, 300.0), pos2(5300.0, 700.0));
        let detail = rasterize_usvg_tree_region(&tree, 2.5, Some(crop)).expect("detail raster");
        assert!((detail.actual_scale - 2.5).abs() < 0.05);
        assert_eq!(detail.image.width(), 1000);
        assert_eq!(detail.image.height(), 1000);

        // Verify coordinate alignment:
        // Corner (0,0) of tile corresponds to SVG (4900, 300) -> white
        let corner = detail.image[(10, 10)];
        assert_eq!((corner.r(), corner.g(), corner.b()), (255, 255, 255));
        // Center (500,500) of tile corresponds to SVG (5100, 500) -> red
        let center = detail.image[(500, 500)];
        assert_eq!((center.r(), center.g(), center.b()), (255, 0, 0));
    }

    #[test]
    fn treeview_compiles_and_rasterizes_for_indented_and_box_drawing_in_dark_and_light() {
        let reg = ThemeRegistry::new_with_builtins();
        let box_drawing = r#"---
config:
  treeView:
    showIcons: true
---
treeView-beta
├── src/
│   ├── App.tsx :::highlight icon(logos:react) ## main component
│   └── index.ts ## entry point
├── .env icon(none) ## environment variables
└── package.json
"#;
        let indented = r#"treeView-beta
"Team Drive"/
  "Quarterly Reports"/
    "Q1 Review.pdf"
  Meeting-Notes.txt
"#;
        for theme_id in ["github-light", "one-dark"] {
            let palette = reg.get(theme_id);
            for src in [box_drawing, indented] {
                let compiled = compile_mermaid(src, palette)
                    .unwrap_or_else(|e| panic!("treeView failed on {theme_id}: {:?}", e));
                assert_eq!(compiled.diagram_kind, "TreeView");
                assert!(compiled.svg.contains("aria-roledescription=\"treeView\""));
                let raster = rasterize_svg(&compiled.svg, 1.5)
                    .unwrap_or_else(|e| panic!("treeView rasterize failed on {theme_id}: {e}"));
                assert!(raster.image.width() > 40 && raster.image.height() > 40);
                assert!(raster.image.pixels.iter().any(|p| p.a() > 0));
            }
        }
    }
}
