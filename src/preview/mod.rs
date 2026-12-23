pub mod ast;
pub mod math;
pub mod mermaid;
pub mod mermaid_templates;
pub mod pdf;
pub mod renderer;
pub(crate) mod code_lexer;
pub(crate) mod html;
pub mod syntax;

use std::collections::HashMap;
use std::ops::Range;
use std::path::Path;

use egui::text::LayoutJob;
use egui::{Button, FontFamily};

use crate::bidi::{DirHint, TextDir};
use crate::editor::diff::SourceDiffIndex;
use crate::i18n::I18n;
use crate::model::{PreviewAction, ThemePalette, ViewMode, ZoomState};
use crate::preview::ast::{lookup_footnote, parse_markdown_with_offsets, Block, FootnoteDef};
use crate::preview::mermaid::MermaidRenderCache;
use crate::preview::renderer::{render_blocks, resolve_image_uri, RenderContext};
use crate::preview::syntax::SyntaxHighlighter;

pub fn parse_markdown(markdown: &str) -> Vec<Block> {
    ast::parse_markdown(markdown)
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum PreviewContextTarget {
    #[default]
    General,
    Block {
        byte_offset: usize,
    },
    Link {
        url: String,
        block_byte_offset: Option<usize>,
    },
    Footnote {
        label: String,
        block_byte_offset: Option<usize>,
    },
    CodeBlock {
        lang: Option<String>,
        code: String,
        block_byte_offset: Option<usize>,
    },
    Image {
        url: String,
        alt: String,
        block_byte_offset: Option<usize>,
    },
}

impl PreviewContextTarget {
    pub fn block_byte_offset(&self) -> Option<usize> {
        match self {
            Self::General => None,
            Self::Block { byte_offset } => Some(*byte_offset),
            Self::Link {
                block_byte_offset, ..
            }
            | Self::Footnote {
                block_byte_offset, ..
            }
            | Self::CodeBlock {
                block_byte_offset, ..
            }
            | Self::Image {
                block_byte_offset, ..
            } => *block_byte_offset,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PreviewMenuContext {
    pub view_mode: ViewMode,
    pub show_outline: bool,
    pub scroll_sync: bool,
    pub load_remote_images: bool,
}

#[derive(Debug, Default)]
pub struct PreviewCache {
    blocks: Vec<Block>,
    block_ranges: Vec<Range<usize>>,
    heading_byte_offsets: HashMap<String, usize>,
    footnote_defs: HashMap<String, FootnoteDef>,
    footnote_ref_blocks: HashMap<String, (usize, usize)>,
    last_clicked_footnote_ref: HashMap<String, (usize, usize)>,
    cached_revision: Option<u64>,
    heading_offsets: HashMap<String, f32>,
    footnote_offsets: HashMap<String, f32>,
    syntax: SyntaxHighlighter,
    mermaid: MermaidRenderCache,
    layout_key: Option<(u64, u32, u32, String, String, TextDir, DirHint)>,
    block_heights: Vec<Option<f32>>,
    block_y_offsets: Vec<Option<f32>>,
    block_jobs: HashMap<u64, LayoutJob>,
    table_metrics_key: Option<(u64, String, TextDir, DirHint)>,
    table_base_metrics: HashMap<usize, (Vec<f32>, Vec<f32>)>,
    highlighted_block: Option<usize>,
    pending_reveal_block: Option<usize>,
    last_hovered_target: PreviewContextTarget,
    context_target: PreviewContextTarget,
    context_selected_text: Option<String>,
    preview_font_family: FontFamily,
    preview_bold_font_family: FontFamily,
    preview_inline_code_scale: f32,
    font_generation: u64,
    load_remote_images: bool,
    /// Document-level content direction hint (`Auto`, `Ltr`, or `Rtl`), decoupled from UI locale.
    pub content_direction: DirHint,
}

impl PreviewCache {
    pub fn new() -> Self {
        Self {
            preview_inline_code_scale: crate::fonts::DEFAULT_INLINE_CODE_SCALE,
            ..Self::default()
        }
    }

    /// Turns fetching of `http(s)` images on or off; changing it re-measures the layout.
    pub fn set_load_remote_images(&mut self, enabled: bool) {
        if self.load_remote_images != enabled {
            self.load_remote_images = enabled;
            self.layout_key = None;
        }
    }

    /// Sets the document-level content direction hint and invalidates cached layout metrics.
    pub fn set_content_direction(&mut self, dir: DirHint) {
        if self.content_direction != dir {
            self.content_direction = dir;
            self.layout_key = None;
            self.table_metrics_key = None;
            self.block_heights.clear();
            self.block_y_offsets.clear();
            self.block_jobs.clear();
            self.table_base_metrics.clear();
        }
    }

    pub fn set_fonts(
        &mut self,
        regular: FontFamily,
        bold: FontFamily,
        inline_code_scale: f32,
        generation: u64,
    ) {
        if self.preview_font_family != regular
            || self.preview_bold_font_family != bold
            || (self.preview_inline_code_scale - inline_code_scale).abs() > 1e-4
            || self.font_generation != generation
        {
            self.preview_font_family = regular;
            self.preview_bold_font_family = bold;
            self.preview_inline_code_scale = inline_code_scale;
            self.font_generation = generation;
            self.layout_key = None;
            self.table_metrics_key = None;
            self.block_heights.clear();
            self.block_y_offsets.clear();
            self.block_jobs.clear();
            self.table_base_metrics.clear();
        }
    }

    pub fn ensure_parsed(&mut self, markdown: &str, revision: u64) {
        if self.cached_revision != Some(revision) {
            let parsed = parse_markdown_with_offsets(markdown);
            self.blocks = parsed.blocks;
            self.block_ranges = parsed.block_ranges;
            self.heading_byte_offsets = parsed.heading_byte_offsets;
            self.footnote_defs = parsed.footnote_defs;
            self.footnote_ref_blocks = parsed.footnote_ref_blocks;
            self.last_clicked_footnote_ref.clear();
            self.cached_revision = Some(revision);
            self.layout_key = None;
            self.table_metrics_key = None;
            self.highlighted_block = None;
        }
    }

    /// Highlight a specific top-level preview block and return its Y offset if measured,
    /// or schedule a deferred scroll on the next render frame.
    pub fn reveal_block_index(&mut self, target_idx: usize) -> Option<f32> {
        if target_idx >= self.blocks.len() {
            return None;
        }
        self.highlighted_block = Some(target_idx);
        if let Some(Some(y)) = self.block_y_offsets.get(target_idx).copied() {
            self.pending_reveal_block = None;
            Some(y)
        } else {
            self.pending_reveal_block = Some(target_idx);
            None
        }
    }

    /// Highlight and scroll to the footnote definition matching `label`.
    pub fn reveal_footnote(&mut self, label: &str) -> Option<f32> {
        let def = lookup_footnote(&self.footnote_defs, label)?;
        let target_idx = def.block_idx?;
        self.highlighted_block = Some(target_idx);
        if let Some(&y) = lookup_footnote(&self.footnote_offsets, label) {
            self.pending_reveal_block = None;
            Some(y)
        } else if let Some(Some(y)) = self.block_y_offsets.get(target_idx).copied() {
            self.pending_reveal_block = None;
            Some(y)
        } else {
            self.pending_reveal_block = Some(target_idx);
            None
        }
    }

    /// Map a source byte offset in the Markdown editor to the matching preview block,
    /// highlight it, and return its Y offset if already measured (or schedule scroll on next render).
    pub fn reveal_byte_offset(&mut self, byte_offset: usize) -> Option<f32> {
        if self.block_ranges.is_empty() {
            return None;
        }

        let target_idx = self
            .block_ranges
            .iter()
            .position(|r| byte_offset >= r.start && byte_offset <= r.end)
            .or_else(|| {
                self.block_ranges
                    .iter()
                    .enumerate()
                    .rev()
                    .find(|(_, r)| r.start <= byte_offset)
                    .map(|(i, _)| i)
            })
            .unwrap_or(0);

        self.reveal_block_index(target_idx)
    }

    /// Take the resolved Y offset for a deferred reveal once its block was measured during render.
    pub fn take_revealed_scroll_y(&mut self) -> Option<f32> {
        let idx = self.pending_reveal_block?;
        let y = self.block_y_offsets.get(idx).copied().flatten()?;
        self.pending_reveal_block = None;
        Some(y)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn render(
        &mut self,
        ui: &mut egui::Ui,
        markdown: &str,
        revision: u64,
        base_dir: Option<&Path>,
        diff: Option<&SourceDiffIndex>,
        palette: &ThemePalette,
        zoom: ZoomState,
        i18n: &I18n,
    ) -> Vec<PreviewAction> {
        self.ensure_parsed(markdown, revision);

        let avail_w_px = ui.available_width().max(1.0).round() as u32;
        let zoom_pct = zoom.percent();
        let locale_id = i18n.locale_id();
        let ui_dir = i18n.direction();
        let content_dir = self.content_direction;
        let needs_layout_reset = self.layout_key.as_ref().is_none_or(
            |(rev, w, z, tid, lid, udir, cdir)| {
                *rev != revision
                    || *w != avail_w_px
                    || *z != zoom_pct
                    || tid != &palette.id
                    || lid != locale_id
                    || *udir != ui_dir
                    || *cdir != content_dir
            },
        );
        if needs_layout_reset {
            self.layout_key = Some((
                revision,
                avail_w_px,
                zoom_pct,
                palette.id.clone(),
                locale_id.to_owned(),
                ui_dir,
                content_dir,
            ));
            self.block_heights = vec![None; self.blocks.len()];
            self.block_y_offsets = vec![None; self.blocks.len()];
            self.block_jobs.clear();
        } else {
            if self.block_heights.len() != self.blocks.len() {
                self.block_heights.resize(self.blocks.len(), None);
            }
            if self.block_y_offsets.len() != self.blocks.len() {
                self.block_y_offsets.resize(self.blocks.len(), None);
            }
        }

        let needs_table_reset = self.table_metrics_key.as_ref().is_none_or(
            |(rev, tid, udir, cdir)| {
                *rev != revision || tid != &palette.id || *udir != ui_dir || *cdir != content_dir
            },
        );
        if needs_table_reset {
            self.table_metrics_key = Some((revision, palette.id.clone(), ui_dir, content_dir));
            self.table_base_metrics.clear();
        }

        let origin_top = ui.cursor().top();
        self.heading_offsets.clear();
        self.footnote_offsets.clear();
        let mut actions = Vec::new();
        let mut hovered_target = PreviewContextTarget::General;

        let inline_code_scale = if self.preview_inline_code_scale > 0.0 {
            self.preview_inline_code_scale
        } else {
            crate::fonts::DEFAULT_INLINE_CODE_SCALE
        };

        let mut ctx = RenderContext {
            base_dir,
            palette,
            i18n,
            zoom,
            preview_font_family: &self.preview_font_family,
            preview_bold_font_family: &self.preview_bold_font_family,
            inline_code_scale,
            syntax: &mut self.syntax,
            mermaid: &mut self.mermaid,
            heading_offsets: &mut self.heading_offsets,
            heading_byte_offsets: &self.heading_byte_offsets,
            footnote_defs: &self.footnote_defs,
            footnote_ref_blocks: &self.footnote_ref_blocks,
            last_clicked_footnote_ref: &mut self.last_clicked_footnote_ref,
            footnote_offsets: &mut self.footnote_offsets,
            block_ranges: &self.block_ranges,
            origin_top,
            actions: &mut actions,
            block_heights: &mut self.block_heights,
            block_y_offsets: &mut self.block_y_offsets,
            block_jobs: &mut self.block_jobs,
            table_base_metrics: &mut self.table_base_metrics,
            highlighted_block: self.highlighted_block,
            force_measure_through: self.pending_reveal_block,
            active_block_idx: None,
            active_block_byte_offset: None,
            hovered_target: &mut hovered_target,
            diff: diff.filter(|d| !d.is_empty()),
            load_remote_images: self.load_remote_images,
            ui_dir,
            current_dir: content_dir,
            explicit_align: None,
        };

        render_blocks(ui, &self.blocks, &mut ctx);
        self.last_hovered_target = hovered_target;
        actions
    }

    #[allow(clippy::too_many_arguments)]
    pub fn show_context_menu(
        &mut self,
        resp: &egui::Response,
        menu_ctx: PreviewMenuContext,
        base_dir: Option<&Path>,
        full_markdown: &str,
        live_selected_text: Option<&str>,
        i18n: &I18n,
        actions: &mut Vec<PreviewAction>,
    ) {
        if resp.container_secondary_clicked() {
            self.context_target = self.last_hovered_target.clone();
            self.context_selected_text = live_selected_text
                .filter(|s| !s.is_empty())
                .map(str::to_owned);
        }

        let target = self.context_target.clone();
        let selected_text = self.context_selected_text.clone();

        resp.container_context_menu(|ui| {
            ui.set_min_width(215.0);

            let mut had_target_items = false;
            match &target {
                PreviewContextTarget::Link { url, .. } => {
                    had_target_items = true;
                    if let Some(slug) = url.strip_prefix('#') {
                        if ui.button(i18n.t("preview.jump_to_heading")).clicked() {
                            let byte_offset = self
                                .heading_byte_offsets
                                .get(slug)
                                .copied()
                                .unwrap_or(0);
                            actions.push(PreviewAction::JumpToHeading {
                                slug: slug.to_owned(),
                                byte_offset,
                            });
                            ui.close();
                        }
                    } else if ui.button(i18n.t("preview.open_link")).clicked() {
                        actions.push(PreviewAction::OpenUrl(url.clone()));
                        ui.close();
                    }
                    if ui.button(i18n.t("preview.copy_link_address")).clicked() {
                        actions.push(PreviewAction::CopyText {
                            label: i18n.t("preview.label_link_address").to_owned(),
                            text: url.clone(),
                        });
                        ui.close();
                    }
                }
                PreviewContextTarget::Footnote { label, .. } => {
                    if let Some(def) = lookup_footnote(&self.footnote_defs, label) {
                        had_target_items = true;
                        if ui.button(i18n.t("preview.jump_to_footnote")).clicked() {
                            actions.push(PreviewAction::JumpToFootnote {
                                label: label.clone(),
                                byte_offset: def.byte_offset,
                            });
                            ui.close();
                        }
                        if !def.preview_text.is_empty()
                            && ui.button(i18n.t("preview.copy_footnote")).clicked()
                        {
                            actions.push(PreviewAction::CopyText {
                                label: i18n.t("preview.label_footnote").to_owned(),
                                text: def.preview_text.clone(),
                            });
                            ui.close();
                        }
                    }
                }
                PreviewContextTarget::CodeBlock { code, .. } => {
                    had_target_items = true;
                    if ui.button(i18n.t("preview.copy_code_block")).clicked() {
                        actions.push(PreviewAction::CopyCode(code.clone()));
                        ui.close();
                    }
                }
                PreviewContextTarget::Image { url, .. } => {
                    had_target_items = true;
                    let resolved = resolve_image_uri(url, base_dir);
                    if !resolved.starts_with("data:")
                        && ui.button(i18n.t("preview.open_image")).clicked()
                    {
                        actions.push(PreviewAction::OpenUrl(resolved));
                        ui.close();
                    }
                    if ui.button(i18n.t("preview.copy_image_url")).clicked() {
                        actions.push(PreviewAction::CopyText {
                            label: i18n.t("preview.label_image_url").to_owned(),
                            text: url.clone(),
                        });
                        ui.close();
                    }
                }
                PreviewContextTarget::Block { .. } | PreviewContextTarget::General => {}
            }

            if had_target_items {
                ui.separator();
            }

            if ui
                .add_enabled(
                    selected_text.is_some(),
                    Button::new(i18n.t("preview.copy")).shortcut_text("Ctrl+C"),
                )
                .clicked()
            {
                if let Some(sel) = selected_text.clone() {
                    actions.push(PreviewAction::CopyText {
                        label: i18n.t("preview.label_selection").to_owned(),
                        text: sel,
                    });
                }
                ui.close();
            }

            if let Some(byte_offset) = target.block_byte_offset()
                && ui.button(i18n.t("preview.jump_to_source")).clicked()
            {
                actions.push(PreviewAction::JumpToByte(byte_offset));
                ui.close();
            }

            if ui
                .add_enabled(
                    !full_markdown.is_empty(),
                    Button::new(i18n.t("preview.copy_source_markdown")),
                )
                .clicked()
            {
                actions.push(PreviewAction::CopyText {
                    label: i18n.t("preview.label_markdown_source").to_owned(),
                    text: full_markdown.to_owned(),
                });
                ui.close();
            }

            if ui
                .add(Button::new(i18n.t("preview.export_pdf")).shortcut_text("Ctrl+Shift+E"))
                .clicked()
            {
                actions.push(PreviewAction::ExportPdf);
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
                    let label = if mode == menu_ctx.view_mode {
                        format!("✓ {name}")
                    } else {
                        format!("   {name}")
                    };
                    if ui.button(label).clicked() {
                        actions.push(PreviewAction::SetViewMode(mode));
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
                    actions.push(PreviewAction::ZoomIn);
                    ui.close();
                }
                if ui
                    .add(Button::new(i18n.t("preview.zoom_out")).shortcut_text("Ctrl+-"))
                    .clicked()
                {
                    actions.push(PreviewAction::ZoomOut);
                    ui.close();
                }
                if ui
                    .add(Button::new(i18n.t("preview.zoom_reset")).shortcut_text("Ctrl+0"))
                    .clicked()
                {
                    actions.push(PreviewAction::ZoomReset);
                    ui.close();
                }
            });

            let show_outline_text = i18n.t("preview.show_outline");
            let outline_label = if menu_ctx.show_outline {
                format!("✓ {show_outline_text}")
            } else {
                format!("   {show_outline_text}")
            };
            if ui.button(outline_label).clicked() {
                actions.push(PreviewAction::ToggleOutline);
                ui.close();
            }

            let sync_text = i18n.t("preview.sync_scrolling");
            let sync_label = if menu_ctx.scroll_sync {
                format!("✓ {sync_text}")
            } else {
                format!("   {sync_text}")
            };
            if ui.button(sync_label).clicked() {
                actions.push(PreviewAction::ToggleScrollSync);
                ui.close();
            }

            let remote_text = i18n.t("preview.load_remote_images");
            let remote_label = if menu_ctx.load_remote_images {
                format!("✓ {remote_text}")
            } else {
                format!("   {remote_text}")
            };
            if ui
                .button(remote_label)
                .on_hover_text(i18n.t("preview.load_remote_images_hint"))
                .clicked()
            {
                actions.push(PreviewAction::ToggleRemoteImages);
                ui.close();
            }
        });
    }

    pub fn heading_offset(&self, slug: &str) -> Option<f32> {
        self.heading_offsets.get(slug).copied()
    }

    pub fn footnote_offset(&self, label: &str) -> Option<f32> {
        lookup_footnote(&self.footnote_offsets, label).copied()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::preview::renderer::resolve_image_uri;

    #[test]
    fn image_uri_resolution_handles_relative_and_remote_uris() {
        assert_eq!(
            resolve_image_uri("https://example.com/pic.png", None),
            "https://example.com/pic.png"
        );
        assert_eq!(
            resolve_image_uri("http://localhost:8080/a.jpg", Some(Path::new("/docs"))),
            "http://localhost:8080/a.jpg"
        );
        assert_eq!(
            resolve_image_uri("data:image/png;base64,AAAA", Some(Path::new("/docs"))),
            "data:image/png;base64,AAAA"
        );
        assert_eq!(
            resolve_image_uri("file:///C:/img/logo.png", Some(Path::new("/docs"))),
            "file:///C:/img/logo.png"
        );

        let base = Path::new(r"C:\Notes\project");
        let resolved = resolve_image_uri("assets/diagram 1.png", Some(base));
        assert!(resolved.starts_with("file:///C:/Notes/project/"));
        assert!(resolved.ends_with("diagram%201.png"));
    }

    #[test]
    fn parse_markdown_export_works_for_empty_and_rich_documents() {
        assert!(parse_markdown("").is_empty());

        let md = "# Title\n\nParagraph with **bold** and `code`.\n";
        let blocks = parse_markdown(md);
        assert_eq!(blocks.len(), 2);
        assert!(matches!(blocks[0], Block::Heading { level: 1, .. }));
        assert!(matches!(blocks[1], Block::Paragraph(_)));
    }

    #[test]
    fn reveal_byte_offset_highlights_matching_markdown_block() {
        let md = "# Title\n\nParagraph text here.\n\n```rust\nlet x = 1;\n```\n";
        let mut cache = PreviewCache::new();
        cache.ensure_parsed(md, 1);
        assert_eq!(cache.blocks.len(), 3);
        assert_eq!(cache.block_ranges.len(), 3);

        let para_off = md.find("Paragraph").unwrap() + 4;
        cache.reveal_byte_offset(para_off);
        assert_eq!(cache.highlighted_block, Some(1));

        let code_off = md.find("let x").unwrap();
        cache.reveal_byte_offset(code_off);
        assert_eq!(cache.highlighted_block, Some(2));
    }

    #[test]
    fn preview_renders_deletion_ribbon_between_list_and_heading_with_blank_line() {
        let base = "- **Zoom**: Adjust editor and preview.\n- **Deleted item**: Gone.\n\nRemoved intro line.\n## Interactive Task List\n";
        let cur = "- **Zoom**: Adjust editor and preview.\n\n## Interactive Task List\n";
        let diff = SourceDiffIndex::build(base, cur);
        assert!(!diff.line_diff.deleted_boundaries.is_empty());

        let mut cache = PreviewCache::new();
        cache.ensure_parsed(cur, 1);
        assert_eq!(cache.blocks.len(), 2);

        // Verify list's trimmed line span stops at line 0 (not line 1 blank separator),
        // so the deletion boundaries at lines 1 and 2 fall cleanly between the list and heading.
        let list_span = diff.line_span_for_bytes(cache.block_ranges[0].start, cache.block_ranges[0].end);
        let heading_span = diff.line_span_for_bytes(cache.block_ranges[1].start, cache.block_ranges[1].end);
        assert_eq!(list_span, (0, 0));
        assert_eq!(heading_span, (2, 2));
        assert!(diff.has_deletion_in_line_range(list_span.1 + 1, heading_span.0));

        let palette = crate::editor::highlighter::test_helpers::dummy_palette();
        let i18n = I18n::default();
        let ctx = egui::Context::default();
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            cache.render(ui, cur, 1, None, Some(&diff), &palette, ZoomState::default(), &i18n);
        });
        out.textures_delta.clear();

        let del_color = crate::editor::diff::diff_delete_color(&palette);
        let has_del_triangle = out.shapes.iter().any(|cs| match &cs.shape {
            egui::Shape::Path(p) => p.fill == del_color,
            _ => false,
        });
        assert!(
            has_del_triangle,
            "Markdown preview must paint crimson deletion ribbon/triangle between list and heading"
        );
    }
}
