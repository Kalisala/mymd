pub mod ast;
pub mod renderer;
pub mod syntax;

use std::collections::HashMap;
use std::path::Path;

use egui::text::LayoutJob;

use crate::model::{PreviewAction, ThemePalette, ZoomState};
use crate::preview::ast::{parse_markdown_with_offsets, Block};
use crate::preview::renderer::{render_blocks, RenderContext};
use crate::preview::syntax::SyntaxHighlighter;

pub fn parse_markdown(markdown: &str) -> Vec<Block> {
    ast::parse_markdown(markdown)
}

#[derive(Debug, Default)]
pub struct PreviewCache {
    blocks: Vec<Block>,
    heading_byte_offsets: HashMap<String, usize>,
    cached_revision: Option<u64>,
    heading_offsets: HashMap<String, f32>,
    syntax: SyntaxHighlighter,
    layout_key: Option<(u64, u32, u32, String)>,
    block_heights: Vec<Option<f32>>,
    block_jobs: HashMap<u64, LayoutJob>,
    table_metrics_key: Option<(u64, String)>,
    table_base_metrics: HashMap<usize, (Vec<f32>, Vec<f32>)>,
}

impl PreviewCache {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn render(
        &mut self,
        ui: &mut egui::Ui,
        markdown: &str,
        revision: u64,
        base_dir: Option<&Path>,
        palette: &ThemePalette,
        zoom: ZoomState,
    ) -> Vec<PreviewAction> {
        if self.cached_revision != Some(revision) {
            let parsed = parse_markdown_with_offsets(markdown);
            self.blocks = parsed.blocks;
            self.heading_byte_offsets = parsed.heading_byte_offsets;
            self.cached_revision = Some(revision);
            self.layout_key = None;
            self.table_metrics_key = None;
        }

        let avail_w_px = ui.available_width().max(1.0).round() as u32;
        let zoom_pct = zoom.percent();
        let needs_layout_reset = self.layout_key.as_ref().is_none_or(|(rev, w, z, tid)| {
            *rev != revision || *w != avail_w_px || *z != zoom_pct || tid != &palette.id
        });
        if needs_layout_reset {
            self.layout_key = Some((revision, avail_w_px, zoom_pct, palette.id.clone()));
            self.block_heights = vec![None; self.blocks.len()];
            self.block_jobs.clear();
        } else if self.block_heights.len() != self.blocks.len() {
            self.block_heights.resize(self.blocks.len(), None);
        }

        let needs_table_reset = self
            .table_metrics_key
            .as_ref()
            .is_none_or(|(rev, tid)| *rev != revision || tid != &palette.id);
        if needs_table_reset {
            self.table_metrics_key = Some((revision, palette.id.clone()));
            self.table_base_metrics.clear();
        }

        let origin_top = ui.cursor().top();
        self.heading_offsets.clear();
        let mut actions = Vec::new();

        let mut ctx = RenderContext {
            base_dir,
            palette,
            zoom,
            syntax: &mut self.syntax,
            heading_offsets: &mut self.heading_offsets,
            heading_byte_offsets: &self.heading_byte_offsets,
            origin_top,
            actions: &mut actions,
            block_heights: &mut self.block_heights,
            block_jobs: &mut self.block_jobs,
            table_base_metrics: &mut self.table_base_metrics,
        };

        render_blocks(ui, &self.blocks, &mut ctx);
        actions
    }

    pub fn heading_offset(&self, slug: &str) -> Option<f32> {
        self.heading_offsets.get(slug).copied()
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
}
