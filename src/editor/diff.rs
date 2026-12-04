use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};

use egui::{
    Color32, ColorImage, Mesh, Pos2, Rect, Shape, Stroke, TextureFilter, TextureHandle,
    TextureOptions, TextureWrapMode,
};

use crate::model::{ThemeMode, ThemePalette};

/// Maximum Myers edit distance before falling back to a single-hunk summary.
/// Keeps worst-case diffing well under a few milliseconds even on huge files.
const MAX_MYERS_D: usize = 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LineDiffKind {
    Unchanged,
    Added,
    Modified,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RangeDiffStatus {
    /// Highlight kind for a byte range: `Added` (green), `Modified` (amber), or `Unchanged`.
    pub kind: LineDiffKind,
    /// True if a deletion boundary falls strictly inside the byte range's lines.
    pub has_deleted: bool,
}

impl Default for LineDiffKind {
    fn default() -> Self {
        Self::Unchanged
    }
}

/// Fast `O(log L)` byte-range diff lookup built once per document revision and shared across
/// the editor, Markdown preview, and structured Tree / Diagram / Table views.
#[derive(Debug, Clone, Default)]
pub struct SourceDiffIndex {
    pub line_diff: LineDiffMap,
    line_starts: Vec<usize>,
    line_is_blank: Vec<bool>,
    added_prefix: Vec<u32>,
    modified_prefix: Vec<u32>,
}

impl SourceDiffIndex {
    pub fn build(baseline: &str, current: &str) -> Self {
        let line_diff = compute_line_diff(baseline, current);
        if line_diff.is_empty() {
            return Self::default();
        }

        let mut line_starts = Vec::with_capacity(line_diff.line_status.len().max(1));
        line_starts.push(0);
        for (i, &b) in current.as_bytes().iter().enumerate() {
            if b == b'\n' {
                line_starts.push(i + 1);
            }
        }

        let mut line_is_blank = Vec::with_capacity(line_starts.len());
        for (i, &start) in line_starts.iter().enumerate() {
            let end = line_starts
                .get(i + 1)
                .copied()
                .unwrap_or(current.len());
            let slice = &current.as_bytes()[start..end];
            line_is_blank.push(slice.iter().all(|b| b.is_ascii_whitespace()));
        }

        let n = line_diff.line_status.len();
        let mut added_prefix = Vec::with_capacity(n + 1);
        let mut modified_prefix = Vec::with_capacity(n + 1);
        added_prefix.push(0);
        modified_prefix.push(0);
        let mut added_acc = 0u32;
        let mut mod_acc = 0u32;
        for &k in &line_diff.line_status {
            match k {
                LineDiffKind::Added => added_acc += 1,
                LineDiffKind::Modified => mod_acc += 1,
                LineDiffKind::Unchanged => {}
            }
            added_prefix.push(added_acc);
            modified_prefix.push(mod_acc);
        }

        Self {
            line_diff,
            line_starts,
            line_is_blank,
            added_prefix,
            modified_prefix,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.line_diff.is_empty()
    }

    pub fn line_count(&self) -> usize {
        self.line_diff.line_status.len()
    }

    pub fn line_of_byte(&self, byte_offset: usize) -> usize {
        if self.line_starts.is_empty() {
            return 0;
        }
        let idx = self
            .line_starts
            .partition_point(|&start| start <= byte_offset)
            .saturating_sub(1);
        idx.min(self.line_starts.len().saturating_sub(1))
    }

    /// Inclusive `(start_line, end_line)` covered by `[byte_start, byte_end)`, trimming any
    /// trailing blank/whitespace-only separator lines that parsers like `pulldown-cmark` attach
    /// to the end of lists or blocks.
    pub fn line_span_for_bytes(&self, byte_start: usize, byte_end: usize) -> (usize, usize) {
        let start_line = self.line_of_byte(byte_start);
        let end_byte = if byte_end > byte_start {
            byte_end - 1
        } else {
            byte_start
        };
        let mut end_line = self.line_of_byte(end_byte).max(start_line);
        while end_line > start_line
            && self.line_is_blank.get(end_line).copied().unwrap_or(false)
        {
            end_line -= 1;
        }
        (start_line, end_line)
    }

    pub fn status_for_line(&self, line_idx: usize) -> LineDiffKind {
        self.line_diff.status_for_line(line_idx)
    }

    /// Classify a source byte range `[byte_start, byte_end)` in `O(log L)`.
    pub fn status_for_byte_range(&self, byte_start: usize, byte_end: usize) -> RangeDiffStatus {
        if self.is_empty() {
            return RangeDiffStatus::default();
        }
        let n = self.line_diff.line_status.len();
        if n == 0 {
            return RangeDiffStatus {
                kind: LineDiffKind::Unchanged,
                has_deleted: !self.line_diff.deleted_boundaries.is_empty(),
            };
        }

        let (start_line, raw_end_line) = self.line_span_for_bytes(byte_start, byte_end);
        let start_line = start_line.min(n - 1);
        let end_line = raw_end_line.min(n - 1).max(start_line);

        let total = (end_line - start_line + 1) as u32;
        let added = self.added_prefix[end_line + 1] - self.added_prefix[start_line];
        let modified = self.modified_prefix[end_line + 1] - self.modified_prefix[start_line];

        let kind = if added == total {
            LineDiffKind::Added
        } else if added > 0 || modified > 0 {
            LineDiffKind::Modified
        } else {
            LineDiffKind::Unchanged
        };

        let has_deleted = if end_line > start_line {
            self.has_deletion_in_line_range(start_line + 1, end_line)
        } else {
            false
        };

        RangeDiffStatus { kind, has_deleted }
    }

    /// Returns true if any deletion boundary `b` satisfies `start_line <= b <= end_line_inclusive`.
    pub fn has_deletion_in_line_range(&self, start_line: usize, end_line_inclusive: usize) -> bool {
        if start_line > end_line_inclusive || self.line_diff.deleted_boundaries.is_empty() {
            return false;
        }
        let pos = self
            .line_diff
            .deleted_boundaries
            .partition_point(|&b| b < start_line);
        self.line_diff
            .deleted_boundaries
            .get(pos)
            .is_some_and(|&b| b <= end_line_inclusive)
    }

    /// Returns true if any deletion boundary `b` satisfies `b >= line_idx`.
    pub fn has_deletion_at_or_after(&self, line_idx: usize) -> bool {
        self.line_diff
            .deleted_boundaries
            .last()
            .is_some_and(|&b| b >= line_idx)
    }
}

/// Dedicated high-contrast diff hues chosen to remain distinct from every built-in
/// dark/light theme's syntax tokens, blue selection/accent, and neutral stripes.
fn diff_accent_rgb(kind: LineDiffKind, mode: ThemeMode) -> Option<(u8, u8, u8)> {
    match (kind, mode) {
        (LineDiffKind::Unchanged, _) => None,
        // Vivid emerald green (distinct from muted sage/olive syntax greens)
        (LineDiffKind::Added, ThemeMode::Dark) => Some((0x1f, 0xd6, 0x72)),
        (LineDiffKind::Added, ThemeMode::Light) => Some((0x0d, 0x9f, 0x4f)),
        // Saturated amber-orange (distinct from pale sand warnings, blue selection, and crimson red)
        (LineDiffKind::Modified, ThemeMode::Dark) => Some((0xff, 0xa2, 0x1a)),
        (LineDiffKind::Modified, ThemeMode::Light) => Some((0xd9, 0x6b, 0x00)),
    }
}

fn diff_tint_rgb(kind: LineDiffKind, mode: ThemeMode) -> Option<(u8, u8, u8)> {
    match (kind, mode) {
        (LineDiffKind::Unchanged, _) => None,
        (LineDiffKind::Added, ThemeMode::Dark) => Some((0x16, 0xc7, 0x64)),
        (LineDiffKind::Added, ThemeMode::Light) => Some((0x16, 0xc7, 0x64)),
        (LineDiffKind::Modified, ThemeMode::Dark) => Some((0xff, 0x98, 0x00)),
        (LineDiffKind::Modified, ThemeMode::Light) => Some((0xff, 0x95, 0x00)),
    }
}

/// Clear, readable translucent background tint for Added (emerald) and Modified (amber-orange) lines.
pub fn diff_tint_color(kind: LineDiffKind, palette: &ThemePalette) -> Option<Color32> {
    let (r, g, b) = diff_tint_rgb(kind, palette.mode)?;
    let alpha = match (kind, palette.mode) {
        (LineDiffKind::Added, ThemeMode::Dark) => 54,
        (LineDiffKind::Added, ThemeMode::Light) => 58,
        (LineDiffKind::Modified, ThemeMode::Dark) => 56,
        (LineDiffKind::Modified, ThemeMode::Light) => 60,
        (LineDiffKind::Unchanged, _) => 0,
    };
    Some(Color32::from_rgba_unmultiplied(r, g, b, alpha))
}

/// Opaque-blended background tint over an opaque `base` color (for tables, tree rows, diagram cards).
pub fn blend_diff_bg(base: Color32, kind: LineDiffKind, palette: &ThemePalette, strength: f32) -> Color32 {
    let Some((ar, ag, ab)) = diff_tint_rgb(kind, palette.mode) else {
        return base;
    };
    let boost = if palette.mode == ThemeMode::Light { 1.25 } else { 1.15 };
    let t = (strength * boost).clamp(0.0, 0.55);
    let inv = 1.0 - t;
    Color32::from_rgb(
        (base.r() as f32 * inv + ar as f32 * t).round() as u8,
        (base.g() as f32 * inv + ag as f32 * t).round() as u8,
        (base.b() as f32 * inv + ab as f32 * t).round() as u8,
    )
}

/// Crisp vertical bar / border accent color for Added (emerald) and Modified (amber-orange).
pub fn diff_bar_color(kind: LineDiffKind, palette: &ThemePalette) -> Option<Color32> {
    let (r, g, b) = diff_accent_rgb(kind, palette.mode)?;
    Some(Color32::from_rgba_unmultiplied(r, g, b, 245))
}

/// Crisp crimson red color for deletion triangles and card borders.
pub fn diff_delete_color(palette: &ThemePalette) -> Color32 {
    match palette.mode {
        ThemeMode::Dark => Color32::from_rgba_unmultiplied(0xff, 0x3b, 0x4e, 248),
        ThemeMode::Light => Color32::from_rgba_unmultiplied(0xd9, 0x1e, 0x36, 245),
    }
}

/// Crisp 2px crimson red horizontal hairline stroke for deletion boundaries.
pub fn diff_delete_line_stroke(palette: &ThemePalette) -> Stroke {
    let c = match palette.mode {
        ThemeMode::Dark => Color32::from_rgba_unmultiplied(0xff, 0x3b, 0x4e, 230),
        ThemeMode::Light => Color32::from_rgba_unmultiplied(0xd9, 0x1e, 0x36, 220),
    };
    Stroke::new(2.0, c)
}

const PATTERN_TEX_PX: usize = 32;
const BG_TILE_PT: f32 = 16.0;
const BAR_TILE_PT: f32 = 12.0;

#[derive(Clone)]
struct ModePatternSet {
    added_bg: TextureHandle,
    modified_bg: TextureHandle,
    added_bar: TextureHandle,
    modified_bar: TextureHandle,
    deleted_ribbon: TextureHandle,
}

#[derive(Clone)]
struct DiffPatternCache {
    dark: ModePatternSet,
    light: ModePatternSet,
}

fn lerp_u8(a: u8, b: u8, t: f32) -> u8 {
    (a as f32 + (b as f32 - a as f32) * t.clamp(0.0, 1.0)).round() as u8
}

fn lerp_rgba(a: [u8; 4], b: [u8; 4], t: f32) -> [u8; 4] {
    [
        lerp_u8(a[0], b[0], t),
        lerp_u8(a[1], b[1], t),
        lerp_u8(a[2], b[2], t),
        lerp_u8(a[3], b[3], t),
    ]
}

/// Seamless 32x32 45-degree diagonal stripe tile (`///`) with smooth 1-texel AA.
fn make_diagonal_stripe_tile(deep: [u8; 4], light: [u8; 4], period: usize, light_w: usize) -> ColorImage {
    let mut bytes = Vec::with_capacity(PATTERN_TEX_PX * PATTERN_TEX_PX * 4);
    for y in 0..PATTERN_TEX_PX {
        for x in 0..PATTERN_TEX_PX {
            let phase = (x + y) % period;
            let rgba = if phase == 0 {
                lerp_rgba(deep, light, 0.5)
            } else if phase < light_w {
                light
            } else if phase == light_w {
                lerp_rgba(light, deep, 0.5)
            } else {
                deep
            };
            bytes.extend_from_slice(&rgba);
        }
    }
    ColorImage::from_rgba_unmultiplied([PATTERN_TEX_PX, PATTERN_TEX_PX], &bytes)
}

/// Seamless 32x32 45-degree chevron wave tile (`^^^`) with smooth 1-texel AA.
fn make_chevron_tile(deep: [u8; 4], light: [u8; 4], period: usize, light_w: usize) -> ColorImage {
    let half = period / 2;
    let mut bytes = Vec::with_capacity(PATTERN_TEX_PX * PATTERN_TEX_PX * 4);
    for y in 0..PATTERN_TEX_PX {
        for x in 0..PATTERN_TEX_PX {
            let tx = x % period;
            let wave = if tx < half { tx } else { period - tx };
            let phase = (y + wave) % period;
            let rgba = if phase == 0 {
                lerp_rgba(deep, light, 0.5)
            } else if phase < light_w {
                light
            } else if phase == light_w {
                lerp_rgba(light, deep, 0.5)
            } else {
                deep
            };
            bytes.extend_from_slice(&rgba);
        }
    }
    ColorImage::from_rgba_unmultiplied([PATTERN_TEX_PX, PATTERN_TEX_PX], &bytes)
}

fn pattern_tex_options() -> TextureOptions {
    TextureOptions {
        magnification: TextureFilter::Linear,
        minification: TextureFilter::Linear,
        wrap_mode: TextureWrapMode::Repeat,
        mipmap_mode: None,
    }
}

fn build_mode_patterns(ctx: &egui::Context, mode: ThemeMode) -> ModePatternSet {
    let opts = pattern_tex_options();
    let tag = match mode {
        ThemeMode::Dark => "dark",
        ThemeMode::Light => "light",
    };

    // Duo-color dark/light pairs with zero white so diff regions pop off every theme cleanly.
    let (add_bg_deep, add_bg_light, mod_bg_deep, mod_bg_light) = match mode {
        ThemeMode::Dark => (
            [0x06, 0x5c, 0x32, 108],
            [0x22, 0xe8, 0x80, 44],
            [0x8f, 0x3c, 0x00, 112],
            [0xff, 0xb8, 0x22, 46],
        ),
        ThemeMode::Light => (
            [0x0a, 0x8f, 0x47, 74],
            [0x2c, 0xe6, 0x82, 34],
            [0xd9, 0x68, 0x00, 76],
            [0xff, 0xc2, 0x33, 34],
        ),
    };

    let (add_bar_deep, add_bar_light, mod_bar_deep, mod_bar_light, del_deep, del_light) =
        match mode {
            ThemeMode::Dark => (
                [0x0a, 0x78, 0x40, 250],
                [0x34, 0xf2, 0x8e, 250],
                [0xb0, 0x4e, 0x00, 250],
                [0xff, 0xc4, 0x2e, 250],
                [0x7d, 0x0d, 0x20, 245],
                [0xff, 0x38, 0x50, 245],
            ),
            ThemeMode::Light => (
                [0x09, 0x70, 0x3b, 250],
                [0x2a, 0xd9, 0x7a, 250],
                [0xa8, 0x46, 0x00, 250],
                [0xff, 0x9f, 0x1a, 250],
                [0x8c, 0x0f, 0x24, 240],
                [0xeb, 0x24, 0x3c, 240],
            ),
        };

    ModePatternSet {
        added_bg: ctx.load_texture(
            format!("mymd_diff_add_bg_{tag}"),
            make_diagonal_stripe_tile(add_bg_deep, add_bg_light, 16, 7),
            opts,
        ),
        modified_bg: ctx.load_texture(
            format!("mymd_diff_mod_bg_{tag}"),
            make_chevron_tile(mod_bg_deep, mod_bg_light, 16, 7),
            opts,
        ),
        added_bar: ctx.load_texture(
            format!("mymd_diff_add_bar_{tag}"),
            make_diagonal_stripe_tile(add_bar_deep, add_bar_light, 16, 8),
            opts,
        ),
        modified_bar: ctx.load_texture(
            format!("mymd_diff_mod_bar_{tag}"),
            make_chevron_tile(mod_bar_deep, mod_bar_light, 16, 8),
            opts,
        ),
        deleted_ribbon: ctx.load_texture(
            format!("mymd_diff_del_rib_{tag}"),
            make_diagonal_stripe_tile(del_deep, del_light, 16, 8),
            opts,
        ),
    }
}

fn get_pattern_set(ctx: &egui::Context, mode: ThemeMode) -> ModePatternSet {
    let cache_id = egui::Id::unique("mymd_diff_pattern_textures");
    let cache = if let Some(existing) = ctx.data(|d| d.get_temp::<DiffPatternCache>(cache_id)) {
        existing
    } else {
        // Create textures outside `ctx.data_mut` so `ctx.load_texture` does not deadlock on the context RwLock.
        let created = DiffPatternCache {
            dark: build_mode_patterns(ctx, ThemeMode::Dark),
            light: build_mode_patterns(ctx, ThemeMode::Light),
        };
        ctx.data_mut(|d| d.insert_temp(cache_id, created.clone()));
        created
    };
    match mode {
        ThemeMode::Dark => cache.dark,
        ThemeMode::Light => cache.light,
    }
}

fn repeating_quad_shape(tex: &TextureHandle, rect: Rect, anchor: Pos2, tile_pt: f32) -> Shape {
    let mut mesh = Mesh::with_texture(tex.id());
    let uv = Rect::from_min_max(
        Pos2::new((rect.left() - anchor.x) / tile_pt, (rect.top() - anchor.y) / tile_pt),
        Pos2::new((rect.right() - anchor.x) / tile_pt, (rect.bottom() - anchor.y) / tile_pt),
    );
    mesh.add_rect_with_uv(rect, uv, Color32::WHITE);
    Shape::mesh(mesh)
}

/// Build a repeating duo-tone geometric pattern `Shape` for a diff background area:
/// - `Added`: emerald 45° diagonal stripes (`///`)
/// - `Modified`: amber-orange chevron waves (`^^^`)
///
/// UVs are anchored to `anchor` so patterns scroll locked to document content without swimming.
pub fn diff_bg_pattern_shape(
    ctx: &egui::Context,
    rect: Rect,
    anchor: Pos2,
    kind: LineDiffKind,
    palette: &ThemePalette,
) -> Option<Shape> {
    if kind == LineDiffKind::Unchanged || !rect.is_positive() {
        return None;
    }
    let set = get_pattern_set(ctx, palette.mode);
    let tex = match kind {
        LineDiffKind::Added => &set.added_bg,
        LineDiffKind::Modified => &set.modified_bg,
        LineDiffKind::Unchanged => return None,
    };
    Some(repeating_quad_shape(tex, rect, anchor, BG_TILE_PT))
}

/// Paint a crisp, 100%-opaque duo-tone patterned vertical/horizontal diff indicator bar.
pub fn paint_diff_bar(
    painter: &egui::Painter,
    rect: Rect,
    anchor: Pos2,
    kind: LineDiffKind,
    palette: &ThemePalette,
) {
    if kind == LineDiffKind::Unchanged || !rect.is_positive() {
        return;
    }
    let set = get_pattern_set(painter.ctx(), palette.mode);
    let tex = match kind {
        LineDiffKind::Added => &set.added_bar,
        LineDiffKind::Modified => &set.modified_bar,
        LineDiffKind::Unchanged => return,
    };
    painter.add(repeating_quad_shape(tex, rect, anchor, BAR_TILE_PT));
}

/// Paint a distinctive 3.5px crimson duo-tone diagonal-striped deletion ribbon across
/// `[left_x..right_x]` centered at `y`, with an optional bold crimson `▸` triangle at `tri_x`.
pub fn paint_diff_deletion_ribbon(
    painter: &egui::Painter,
    left_x: f32,
    right_x: f32,
    y: f32,
    tri_x: Option<f32>,
    palette: &ThemePalette,
) {
    if right_x <= left_x {
        return;
    }
    let ribbon_rect = Rect::from_min_max(
        Pos2::new(left_x, y - 1.75),
        Pos2::new(right_x, y + 1.75),
    );
    let set = get_pattern_set(painter.ctx(), palette.mode);
    painter.add(repeating_quad_shape(
        &set.deleted_ribbon,
        ribbon_rect,
        Pos2::new(left_x, y - 1.75),
        BAR_TILE_PT,
    ));

    if let Some(tx) = tri_x {
        let tri = vec![
            Pos2::new(tx, y - 5.0),
            Pos2::new(tx + 6.5, y),
            Pos2::new(tx, y + 5.0),
        ];
        painter.add(Shape::convex_polygon(
            tri,
            diff_delete_color(palette),
            Stroke::NONE,
        ));
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LineDiffMap {
    /// 0-indexed status for each logical line in the current document.
    /// Empty when the document has no changes relative to the baseline.
    pub line_status: Vec<LineDiffKind>,
    /// Sorted 0-indexed logical line boundaries where one or more baseline lines were deleted.
    /// `k` means deletion occurred immediately before logical line `k` (`k == line_status.len()`
    /// means deletion occurred after the final line).
    pub deleted_boundaries: Vec<usize>,
}

impl LineDiffMap {
    pub fn is_empty(&self) -> bool {
        self.line_status.is_empty() && self.deleted_boundaries.is_empty()
    }

    pub fn status_for_line(&self, line_idx: usize) -> LineDiffKind {
        self.line_status
            .get(line_idx)
            .copied()
            .unwrap_or(LineDiffKind::Unchanged)
    }

    pub fn has_deletion_at(&self, boundary_idx: usize) -> bool {
        self.deleted_boundaries.binary_search(&boundary_idx).is_ok()
    }
}

fn hash_line(line: &str) -> u64 {
    let mut hasher = DefaultHasher::new();
    line.hash(&mut hasher);
    hasher.finish()
}

pub(crate) fn split_logical_lines(text: &str) -> Vec<&str> {
    text.split('\n')
        .map(|l| l.strip_suffix('\r').unwrap_or(l))
        .collect()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DiffOp {
    Equal,
    Delete,
    Insert,
}

fn apply_hunk(
    line_status: &mut [LineDiffKind],
    deleted_boundaries: &mut Vec<usize>,
    new_start: usize,
    del_count: usize,
    ins_count: usize,
) {
    let paired = del_count.min(ins_count);
    for slot in &mut line_status[new_start..new_start + paired] {
        *slot = LineDiffKind::Modified;
    }
    if ins_count > paired {
        for slot in &mut line_status[new_start + paired..new_start + ins_count] {
            *slot = LineDiffKind::Added;
        }
    }
    if del_count > paired {
        let boundary = new_start + paired;
        if deleted_boundaries.last().copied() != Some(boundary) {
            deleted_boundaries.push(boundary);
        }
    }
}

/// Compute per-line visual diff markers comparing `current` against `baseline`.
pub fn compute_line_diff(baseline: &str, current: &str) -> LineDiffMap {
    if baseline == current {
        return LineDiffMap::default();
    }

    if baseline.is_empty() {
        let count = current.split('\n').count();
        return LineDiffMap {
            line_status: vec![LineDiffKind::Added; count],
            deleted_boundaries: Vec::new(),
        };
    }

    if current.is_empty() {
        return LineDiffMap {
            line_status: Vec::new(),
            deleted_boundaries: vec![0],
        };
    }

    let a = split_logical_lines(baseline);
    let b = split_logical_lines(current);

    let min_len = a.len().min(b.len());
    let mut prefix = 0usize;
    while prefix < min_len && a[prefix] == b[prefix] {
        prefix += 1;
    }

    let mut suffix = 0usize;
    while suffix < min_len - prefix && a[a.len() - 1 - suffix] == b[b.len() - 1 - suffix] {
        suffix += 1;
    }

    let a_mid = &a[prefix..a.len() - suffix];
    let b_mid = &b[prefix..b.len() - suffix];

    if a_mid.is_empty() && b_mid.is_empty() {
        return LineDiffMap::default();
    }

    let mut line_status = vec![LineDiffKind::Unchanged; b.len()];
    let mut deleted_boundaries = Vec::new();

    if a_mid.is_empty() {
        apply_hunk(
            &mut line_status,
            &mut deleted_boundaries,
            prefix,
            0,
            b_mid.len(),
        );
        return LineDiffMap {
            line_status,
            deleted_boundaries,
        };
    }

    if b_mid.is_empty() {
        apply_hunk(
            &mut line_status,
            &mut deleted_boundaries,
            prefix,
            a_mid.len(),
            0,
        );
        return LineDiffMap {
            line_status,
            deleted_boundaries,
        };
    }

    if let Some(ops) = myers_diff_ops(a_mid, b_mid) {
        let mut cur_new = prefix;
        let mut idx = 0usize;
        while idx < ops.len() {
            if ops[idx] == DiffOp::Equal {
                cur_new += 1;
                idx += 1;
                continue;
            }
            let mut del_count = 0usize;
            let mut ins_count = 0usize;
            while idx < ops.len() && ops[idx] != DiffOp::Equal {
                match ops[idx] {
                    DiffOp::Delete => del_count += 1,
                    DiffOp::Insert => ins_count += 1,
                    DiffOp::Equal => unreachable!(),
                }
                idx += 1;
            }
            apply_hunk(
                &mut line_status,
                &mut deleted_boundaries,
                cur_new,
                del_count,
                ins_count,
            );
            cur_new += ins_count;
        }
    } else {
        apply_hunk(
            &mut line_status,
            &mut deleted_boundaries,
            prefix,
            a_mid.len(),
            b_mid.len(),
        );
    }

    LineDiffMap {
        line_status,
        deleted_boundaries,
    }
}

fn myers_diff_ops(a: &[&str], b: &[&str]) -> Option<Vec<DiffOp>> {
    myers_diff_ops_with_limit(a, b, MAX_MYERS_D)
}

pub(crate) fn myers_diff_ops_with_limit(
    a: &[&str],
    b: &[&str],
    max_edit_distance: usize,
) -> Option<Vec<DiffOp>> {
    let n = a.len();
    let m = b.len();
    if n >= i32::MAX as usize || m >= i32::MAX as usize {
        return None;
    }

    let max_d = (n + m).min(max_edit_distance);
    let offset = max_d as isize;
    let a_hashes: Vec<u64> = a.iter().map(|s| hash_line(s)).collect();
    let b_hashes: Vec<u64> = b.iter().map(|s| hash_line(s)).collect();

    let mut v = vec![0i32; 2 * max_d + 1];
    let mut trace: Vec<Vec<i32>> = Vec::new();
    let mut found_d: Option<usize> = None;

    'outer: for d in 0..=max_d {
        let d_i = d as isize;
        let lo = (offset - d_i) as usize;
        let hi = (offset + d_i) as usize;
        trace.push(v[lo..=hi].to_vec());

        let mut k = -d_i;
        while k <= d_i {
            let idx = (offset + k) as usize;
            let mut x: usize = if k == -d_i
                || (k != d_i && v[(offset + k - 1) as usize] < v[(offset + k + 1) as usize])
            {
                v[(offset + k + 1) as usize] as usize
            } else {
                (v[(offset + k - 1) as usize] + 1) as usize
            };
            let mut y = (x as isize - k) as usize;
            while x < n && y < m && a_hashes[x] == b_hashes[y] && a[x] == b[y] {
                x += 1;
                y += 1;
            }
            v[idx] = x as i32;
            if x >= n && y >= m {
                found_d = Some(d);
                break 'outer;
            }
            k += 2;
        }
    }

    let d_final = found_d?;
    let mut ops = Vec::with_capacity(n + m);
    let mut x = n;
    let mut y = m;

    for d in (1..=d_final).rev() {
        let d_i = d as isize;
        let prev_v = &trace[d];
        let get_prev = |k_val: isize| -> i32 { prev_v[(k_val + d_i) as usize] };

        let k = x as isize - y as isize;
        let prev_k = if k == -d_i || (k != d_i && get_prev(k - 1) < get_prev(k + 1)) {
            k + 1
        } else {
            k - 1
        };
        let prev_x = get_prev(prev_k) as usize;
        let prev_y = (prev_x as isize - prev_k) as usize;

        while x > prev_x && y > prev_y {
            ops.push(DiffOp::Equal);
            x -= 1;
            y -= 1;
        }
        if x > prev_x {
            ops.push(DiffOp::Delete);
            x -= 1;
        } else if y > prev_y {
            ops.push(DiffOp::Insert);
            y -= 1;
        }
    }

    while x > 0 && y > 0 {
        ops.push(DiffOp::Equal);
        x -= 1;
        y -= 1;
    }

    ops.reverse();
    Some(ops)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identical_text_returns_empty_diff() {
        let d = compute_line_diff("a\nb\nc", "a\nb\nc");
        assert!(d.is_empty());
        let d_crlf = compute_line_diff("a\r\nb\r\nc", "a\nb\nc");
        assert!(d_crlf.is_empty());
    }

    #[test]
    fn marks_added_modified_and_deleted_lines_accurately() {
        let base = "line 1\nline 2\nline 3\nline 4\nline 5";

        // Modify line 2
        let mod_case = "line 1\nline 2 edited\nline 3\nline 4\nline 5";
        let d_mod = compute_line_diff(base, mod_case);
        assert_eq!(
            d_mod.line_status,
            vec![
                LineDiffKind::Unchanged,
                LineDiffKind::Modified,
                LineDiffKind::Unchanged,
                LineDiffKind::Unchanged,
                LineDiffKind::Unchanged,
            ]
        );
        assert!(d_mod.deleted_boundaries.is_empty());

        // Insert a new line after line 2
        let add_case = "line 1\nline 2\nnew line\nline 3\nline 4\nline 5";
        let d_add = compute_line_diff(base, add_case);
        assert_eq!(d_add.status_for_line(1), LineDiffKind::Unchanged);
        assert_eq!(d_add.status_for_line(2), LineDiffKind::Added);
        assert_eq!(d_add.status_for_line(3), LineDiffKind::Unchanged);
        assert!(d_add.deleted_boundaries.is_empty());

        // Delete line 3
        let del_case = "line 1\nline 2\nline 4\nline 5";
        let d_del = compute_line_diff(base, del_case);
        assert!(d_del.line_status.iter().all(|&k| k == LineDiffKind::Unchanged));
        assert_eq!(d_del.deleted_boundaries, vec![2]);

        // Replace 1 line with 2 lines -> first Modified, second Added
        let grow_case = "line 1\nline 2 changed\nextra added\nline 3\nline 4\nline 5";
        let d_grow = compute_line_diff(base, grow_case);
        assert_eq!(d_grow.status_for_line(1), LineDiffKind::Modified);
        assert_eq!(d_grow.status_for_line(2), LineDiffKind::Added);
        assert_eq!(d_grow.status_for_line(3), LineDiffKind::Unchanged);

        // Replace 2 lines with 1 line -> 1 Modified + 1 deletion boundary below it
        let shrink_case = "line 1\nmerged 2+3\nline 4\nline 5";
        let d_shrink = compute_line_diff(base, shrink_case);
        assert_eq!(d_shrink.status_for_line(1), LineDiffKind::Modified);
        assert_eq!(d_shrink.deleted_boundaries, vec![2]);
    }

    #[test]
    fn handles_empty_baseline_and_empty_current() {
        let added = compute_line_diff("", "hello\nworld");
        assert_eq!(added.line_status, vec![LineDiffKind::Added, LineDiffKind::Added]);
        assert!(added.deleted_boundaries.is_empty());

        let deleted_all = compute_line_diff("hello\nworld", "");
        assert!(deleted_all.line_status.is_empty());
        assert_eq!(deleted_all.deleted_boundaries, vec![0]);
    }

    #[test]
    fn source_diff_index_maps_byte_ranges_to_added_modified_and_deleted() {
        let base = "line 0\nline 1\nline 2\nline 3\nline 4\n";
        let cur = "line 0\nline 1 edited\nnew added line\nline 2\nline 4\n";
        let idx = SourceDiffIndex::build(base, cur);
        assert!(!idx.is_empty());

        let l0_start = 0;
        let l0_end = cur.find('\n').unwrap() + 1;
        assert_eq!(idx.status_for_byte_range(l0_start, l0_end).kind, LineDiffKind::Unchanged);

        let l1_start = cur.find("line 1 edited").unwrap();
        let l1_end = l1_start + "line 1 edited\n".len();
        assert_eq!(idx.status_for_byte_range(l1_start, l1_end).kind, LineDiffKind::Modified);

        let l2_start = cur.find("new added line").unwrap();
        let l2_end = l2_start + "new added line\n".len();
        assert_eq!(idx.status_for_byte_range(l2_start, l2_end).kind, LineDiffKind::Added);

        // Multi-line span covering both modified + added -> Modified.
        assert_eq!(idx.status_for_byte_range(l1_start, l2_end).kind, LineDiffKind::Modified);

        // Deletion of "line 3" sits between "line 2" (line 3) and "line 4" (line 4).
        let l4_start = cur.find("line 4").unwrap();
        let l4_line = idx.line_of_byte(l4_start);
        assert!(idx.has_deletion_in_line_range(l4_line, l4_line));
    }
}
