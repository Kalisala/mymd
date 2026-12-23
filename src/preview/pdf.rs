use std::cell::RefCell;
use std::collections::HashMap;
use std::fmt::Write as _;
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use egui::Color32;
use image::codecs::jpeg::JpegEncoder;
use image::ColorType;
use resvg::{tiny_skia, usvg};

use crate::bidi::{self, DirHint, TextDir};
use crate::model::{CsvDelimiter, FileType, MermaidStyleConfig, ThemeMode, ThemePalette};
use crate::preview::ast::{
    Alignment, Block, CalloutKind, HtmlImage, Inline, ListItem, collect_blocks_plain_text,
    collect_plain_text, parse_markdown,
};
use crate::preview::math::{
    AccentKind, DelimKind, LimitsMode, MathAtomKind, MathFontStyle, MathNode, MatrixAlign,
    is_math_lang, parse_math, transform_styled_text,
};
use crate::preview::mermaid::{
    compile_mermaid, compile_mermaid_with_style, is_mermaid_lang, shared_fontdb_for_svg,
};
use crate::preview::renderer::effective_table_stripe_bg;
use crate::preview::syntax::SyntaxHighlighter;

// A4 page dimensions in PDF points (1 pt = 1/72 inch).
const A4_PORTRAIT_W: f32 = 595.28;
const A4_PORTRAIT_H: f32 = 841.89;
const MARGIN_X: f32 = 44.0;
const MARGIN_TOP: f32 = 46.0;
const MARGIN_BOTTOM: f32 = 48.0;
// 2.5x over 72 pt/in = 180 DPI (1488 x 2105 px per A4 page): crisp text/math/diagrams & compact PDF.
const RENDER_SCALE: f32 = 2.5;
const JPEG_QUALITY: u8 = 92;

const SANS_FAMILY: &str = "Segoe UI, Arial, Tahoma, Helvetica Neue, Geeza Pro, Arial Hebrew, DejaVu Sans, Noto Sans Arabic, Noto Sans Hebrew, Microsoft JhengHei, Microsoft YaHei, Meiryo, Malgun Gothic, Segoe UI Symbol, sans-serif";
const MONO_FAMILY: &str = "Consolas, Menlo, DejaVu Sans Mono, Arial, Tahoma, Geeza Pro, Arial Hebrew, Noto Sans Arabic, Noto Sans Hebrew, Microsoft JhengHei, Microsoft YaHei, monospace";
const MATH_FAMILY: &str = "Cambria Math, Times New Roman, Segoe UI Symbol, DejaVu Serif, Microsoft JhengHei, serif";

#[derive(Debug, Clone)]
pub struct CalloutLabels {
    pub note: String,
    pub tip: String,
    pub important: String,
    pub warning: String,
    pub caution: String,
    pub ui_dir: TextDir,
    pub content_direction: DirHint,
}

impl Default for CalloutLabels {
    fn default() -> Self {
        Self {
            note: "NOTE".to_owned(),
            tip: "TIP".to_owned(),
            important: "IMPORTANT".to_owned(),
            warning: "WARNING".to_owned(),
            caution: "CAUTION".to_owned(),
            ui_dir: TextDir::Ltr,
            content_direction: DirHint::Auto,
        }
    }
}

impl CalloutLabels {
    pub fn from_i18n(i18n: &crate::i18n::I18n) -> Self {
        Self {
            note: i18n.t("callout.note").to_owned(),
            tip: i18n.t("callout.tip").to_owned(),
            important: i18n.t("callout.important").to_owned(),
            warning: i18n.t("callout.warning").to_owned(),
            caution: i18n.t("callout.caution").to_owned(),
            ui_dir: i18n.direction(),
            content_direction: DirHint::Auto,
        }
    }

    fn label_for(&self, kind: CalloutKind) -> &str {
        match kind {
            CalloutKind::Note => &self.note,
            CalloutKind::Tip => &self.tip,
            CalloutKind::Important => &self.important,
            CalloutKind::Warning => &self.warning,
            CalloutKind::Caution => &self.caution,
        }
    }
}

#[derive(Debug, Clone)]
pub struct PdfExportRequest {
    pub title: String,
    pub content: String,
    pub file_type: FileType,
    pub base_dir: Option<PathBuf>,
    pub palette: ThemePalette,
    pub mermaid_style: MermaidStyleConfig,
    pub csv_delimiter: CsvDelimiter,
    pub csv_has_header: bool,
    pub callout_labels: CalloutLabels,
}

#[derive(Debug, Clone)]
pub struct PdfExportResult {
    pub bytes: Vec<u8>,
    pub page_count: usize,
}

#[derive(Debug, Clone)]
struct PdfLinkAnnot {
    /// Top-down SVG coordinates `(x0, y0, x1, y1)` in points.
    x0: f32,
    y0: f32,
    x1: f32,
    y1: f32,
    url: String,
}

#[derive(Debug, Clone)]
struct PdfBookmark {
    page_idx: usize,
    y_pt: f32,
    title: String,
}

enum OverlaySource {
    /// Vector SVG (Mermaid diagram or `.svg` image) rendered directly via `resvg` onto the page pixmap.
    Svg(String),
    /// Decoded premultiplied RGBA8 bitmap (PNG/JPEG/WebP/GIF) composited directly onto the page pixmap.
    Rgba {
        width: u32,
        height: u32,
        premul_rgba: Vec<u8>,
    },
}

struct PageOverlay {
    x_pt: f32,
    y_pt: f32,
    w_pt: f32,
    h_pt: f32,
    source: OverlaySource,
}

struct PageDoc {
    width: f32,
    height: f32,
    svg_body: String,
    overlays: Vec<PageOverlay>,
    links: Vec<PdfLinkAnnot>,
}

struct PdfLayouter<'a> {
    req: &'a PdfExportRequest,
    syntax: SyntaxHighlighter,
    pages: Vec<PageDoc>,
    bookmarks: Vec<PdfBookmark>,
    page_w: f32,
    page_h: f32,
    cursor_y: f32,
    /// Text alignment for headings and paragraphs, set inside `Block::Aligned`.
    block_align: Alignment,
    /// Direction hint for headings, paragraphs, lists, blockquotes, and tables.
    block_dir: DirHint,
    /// Shaped advance widths for RTL lines.
    measured: RefCell<HashMap<MeasureKey, f32>>,
}

/// Text, font size bits, bold, italic and mono.
type MeasureKey = (String, u32, bool, bool, bool);

impl<'a> PdfLayouter<'a> {
    fn new(req: &'a PdfExportRequest, page_w: f32, page_h: f32) -> Self {
        let mut layouter = Self {
            req,
            syntax: SyntaxHighlighter::new(),
            pages: Vec::new(),
            bookmarks: Vec::new(),
            page_w,
            page_h,
            cursor_y: MARGIN_TOP,
            block_align: Alignment::None,
            block_dir: req.callout_labels.content_direction,
            measured: RefCell::new(HashMap::new()),
        };
        layouter.start_new_page();
        layouter
    }

    fn detect_inlines_dir(&self, inlines: &[Inline]) -> TextDir {
        bidi::detect_paragraph_dir(&collect_plain_text(inlines), self.block_dir, TextDir::Ltr)
    }

    fn detect_blocks_dir(&self, blocks: &[Block]) -> TextDir {
        bidi::detect_paragraph_dir(
            &collect_blocks_plain_text(blocks),
            self.block_dir,
            TextDir::Ltr,
        )
    }

    fn detect_table_dir(&self, headers: &[Vec<Inline>], rows: &[Vec<Vec<Inline>>]) -> TextDir {
        match self.block_dir {
            DirHint::Rtl => return TextDir::Rtl,
            DirHint::Ltr => return TextDir::Ltr,
            DirHint::Auto => {}
        }
        let mut rtl_votes = 0usize;
        let mut ltr_votes = 0usize;
        let cells: &[Vec<Inline>] = if !headers.is_empty() {
            headers
        } else if let Some(first_row) = rows.first() {
            first_row
        } else {
            &[]
        };
        for cell in cells {
            let plain = collect_plain_text(cell);
            let d_rtl = bidi::detect_paragraph_dir(&plain, DirHint::Auto, TextDir::Rtl);
            let d_ltr = bidi::detect_paragraph_dir(&plain, DirHint::Auto, TextDir::Ltr);
            if d_rtl == d_ltr {
                if d_rtl.is_rtl() {
                    rtl_votes += 1;
                } else {
                    ltr_votes += 1;
                }
            }
        }
        if rtl_votes > ltr_votes {
            TextDir::Rtl
        } else {
            TextDir::Ltr
        }
    }

    fn effective_align(&self, para_dir: TextDir) -> Alignment {
        match self.block_align {
            Alignment::None => {
                if para_dir.is_rtl() {
                    Alignment::Right
                } else {
                    Alignment::Left
                }
            }
            other => other,
        }
    }

    fn content_left(&self) -> f32 {
        MARGIN_X
    }

    fn content_width(&self) -> f32 {
        (self.page_w - 2.0 * MARGIN_X).max(120.0)
    }

    fn content_bottom(&self) -> f32 {
        self.page_h - MARGIN_BOTTOM
    }

    fn remaining_height(&self) -> f32 {
        (self.content_bottom() - self.cursor_y).max(0.0)
    }

    fn current_page_mut(&mut self) -> &mut PageDoc {
        self.pages.last_mut().expect("at least one page exists")
    }

    fn start_new_page(&mut self) {
        let bg = color_hex(self.req.palette.preview.bg.to_color32());
        let mut svg_body = String::with_capacity(4096);
        let _ = writeln!(
            svg_body,
            r#"<rect x="0" y="0" width="{:.2}" height="{:.2}" fill="{bg}"/>"#,
            self.page_w, self.page_h
        );
        self.pages.push(PageDoc {
            width: self.page_w,
            height: self.page_h,
            svg_body,
            overlays: Vec::new(),
            links: Vec::new(),
        });
        self.cursor_y = MARGIN_TOP;
    }

    fn ensure_space(&mut self, needed: f32) {
        if self.cursor_y > MARGIN_TOP + 1.0 && self.cursor_y + needed > self.content_bottom() {
            self.start_new_page();
        }
    }

    fn push_svg(&mut self, fragment: &str) {
        self.current_page_mut().svg_body.push_str(fragment);
    }

    fn push_overlay(&mut self, x_pt: f32, y_pt: f32, w_pt: f32, h_pt: f32, source: OverlaySource) {
        self.current_page_mut().overlays.push(PageOverlay {
            x_pt,
            y_pt,
            w_pt,
            h_pt,
            source,
        });
    }

    fn add_link(&mut self, x0: f32, y0: f32, x1: f32, y1: f32, url: &str) {
        if url.starts_with("http://") || url.starts_with("https://") || url.starts_with("mailto:") {
            self.current_page_mut().links.push(PdfLinkAnnot {
                x0,
                y0,
                x1,
                y1,
                url: url.to_owned(),
            });
        }
    }

    fn add_page_numbers(&mut self) {
        let total = self.pages.len();
        if total <= 1 {
            return;
        }
        let muted = color_hex(self.req.palette.ui.text_muted.to_color32());
        let rule = color_hex(blend_color(
            self.req.palette.preview.bg.to_color32(),
            self.req.palette.preview.hr.to_color32(),
            0.55,
        ));
        for (idx, page) in self.pages.iter_mut().enumerate() {
            let line_y = page.height - 32.0;
            let text_y = page.height - 18.0;
            let _ = writeln!(
                page.svg_body,
                r#"<line x1="{:.2}" y1="{:.2}" x2="{:.2}" y2="{:.2}" stroke="{rule}" stroke-width="0.6"/>"#,
                MARGIN_X,
                line_y,
                page.width - MARGIN_X,
                line_y
            );
            let _ = writeln!(
                page.svg_body,
                r#"<text x="{:.2}" y="{:.2}" text-anchor="middle" font-family="{SANS_FAMILY}" font-size="9" fill="{muted}">{} / {}</text>"#,
                page.width * 0.5,
                text_y,
                idx + 1,
                total
            );
        }
    }
}

/// Export the current preview document into a self-contained multi-page PDF 1.4 byte buffer.
pub fn export_preview_to_pdf(req: &PdfExportRequest) -> Result<PdfExportResult, String> {
    let (pages, bookmarks) = match req.file_type {
        FileType::Markdown => layout_markdown_pages(req)?,
        FileType::Mermaid => layout_standalone_mermaid_pages(req)?,
        FileType::Csv => layout_csv_pages(req)?,
        FileType::Json | FileType::Xml | FileType::Code(_) => layout_structured_code_pages(req)?,
        FileType::PlainText => layout_plain_text_pages(req)?,
    };

    let page_count = pages.len();
    let bytes = render_pages_to_pdf(&req.title, &pages, &bookmarks, req.palette.preview.bg.to_color32())?;
    Ok(PdfExportResult { bytes, page_count })
}

// ---------------------------------------------------------------------------
// High-Level Document Entry Points
// ---------------------------------------------------------------------------

fn layout_markdown_pages(
    req: &PdfExportRequest,
) -> Result<(Vec<PageDoc>, Vec<PdfBookmark>), String> {
    let blocks = parse_markdown(&req.content);
    let mut layouter = PdfLayouter::new(req, A4_PORTRAIT_W, A4_PORTRAIT_H);
    let left = layouter.content_left();
    let width = layouter.content_width();
    layouter.render_blocks(&blocks, left, width, 0);
    layouter.add_page_numbers();
    Ok((layouter.pages, layouter.bookmarks))
}

fn layout_standalone_mermaid_pages(
    req: &PdfExportRequest,
) -> Result<(Vec<PageDoc>, Vec<PdfBookmark>), String> {
    let compiled = compile_mermaid_with_style(&req.content, &req.palette, Some(&req.mermaid_style))
        .map_err(|e| e.message)?;
    let (nat_w, nat_h) = probe_svg_dimensions(&compiled.svg).unwrap_or((800.0, 500.0));
    let landscape = nat_w > nat_h * 1.15;
    let (page_w, page_h) = if landscape {
        (A4_PORTRAIT_H, A4_PORTRAIT_W)
    } else {
        (A4_PORTRAIT_W, A4_PORTRAIT_H)
    };

    let mut layouter = PdfLayouter::new(req, page_w, page_h);
    let avail_w = layouter.content_width();
    let avail_h = (layouter.content_bottom() - MARGIN_TOP).max(120.0);

    let scale = (avail_w / nat_w.max(1.0)).min(avail_h / nat_h.max(1.0)).min(2.5);
    let draw_w = (nat_w * scale).max(20.0);
    let draw_h = (nat_h * scale).max(20.0);
    let x = MARGIN_X + ((avail_w - draw_w) * 0.5).max(0.0);
    let y = MARGIN_TOP + ((avail_h - draw_h) * 0.5).max(0.0);

    layouter.push_overlay(x, y, draw_w, draw_h, OverlaySource::Svg(compiled.svg));

    Ok((layouter.pages, layouter.bookmarks))
}

fn layout_csv_pages(req: &PdfExportRequest) -> Result<(Vec<PageDoc>, Vec<PdfBookmark>), String> {
    let doc = crate::structured::csv::parse_csv_for_mode(
        &req.content,
        req.csv_delimiter,
        req.csv_has_header,
        crate::model::StructuredViewMode::Table,
    );
    let mut layouter = PdfLayouter::new(req, A4_PORTRAIT_W, A4_PORTRAIT_H);
    let left = layouter.content_left();
    let width = layouter.content_width();

    if let Some(ds) = doc.document.as_ref().and_then(|d| d.tables.first()) {
        let alignments = vec![Alignment::Left; ds.columns.len()];
        let headers: Vec<Vec<Inline>> = ds
            .columns
            .iter()
            .map(|c| vec![Inline::Text(c.name.clone())])
            .collect();
        let rows: Vec<Vec<Vec<Inline>>> = ds
            .rows
            .iter()
            .map(|r| r.iter().map(|cell| vec![Inline::Text(cell.clone())]).collect())
            .collect();
        layouter.render_table(&alignments, &headers, &rows, left, width);
    } else {
        layouter.render_code_block(Some("csv"), &req.content, left, width);
    }
    layouter.add_page_numbers();
    Ok((layouter.pages, layouter.bookmarks))
}

fn layout_structured_code_pages(
    req: &PdfExportRequest,
) -> Result<(Vec<PageDoc>, Vec<PdfBookmark>), String> {
    let lang = match req.file_type {
        FileType::Json => Some("json"),
        FileType::Xml => Some("xml"),
        FileType::Code(lang) => Some(lang.tag()),
        _ => None,
    };
    let mut layouter = PdfLayouter::new(req, A4_PORTRAIT_W, A4_PORTRAIT_H);
    let left = layouter.content_left();
    let width = layouter.content_width();
    layouter.render_code_block(lang, &req.content, left, width);
    layouter.add_page_numbers();
    Ok((layouter.pages, layouter.bookmarks))
}

fn layout_plain_text_pages(
    req: &PdfExportRequest,
) -> Result<(Vec<PageDoc>, Vec<PdfBookmark>), String> {
    let mut layouter = PdfLayouter::new(req, A4_PORTRAIT_W, A4_PORTRAIT_H);
    let left = layouter.content_left();
    let width = layouter.content_width();
    layouter.render_code_block(None, &req.content, left, width);
    layouter.add_page_numbers();
    Ok((layouter.pages, layouter.bookmarks))
}

// ---------------------------------------------------------------------------
// Markdown Block Layout -> SVG Pages
// ---------------------------------------------------------------------------

impl<'a> PdfLayouter<'a> {
    fn render_blocks(&mut self, blocks: &[Block], left: f32, width: f32, depth: usize) {
        for (idx, block) in blocks.iter().enumerate() {
            if idx > 0 {
                self.cursor_y += if depth == 0 { 8.0 } else { 5.0 };
            }
            self.render_block(block, left, width, depth);
        }
    }

    fn render_block(&mut self, block: &Block, left: f32, width: f32, depth: usize) {
        match block {
            Block::Heading {
                level,
                inlines,
                ..
            } => {
                let (font_size, top_pad) = match level {
                    1 => (20.5, 10.0),
                    2 => (16.5, 8.0),
                    3 => (13.8, 6.0),
                    4 => (12.2, 4.0),
                    _ => (11.2, 3.0),
                };
                if self.cursor_y > MARGIN_TOP + 2.0 {
                    self.cursor_y += top_pad;
                }
                // Prevent orphaned headings at bottom of page.
                self.ensure_space(font_size * 1.6 + 40.0);

                let bookmark_title = crate::preview::ast::collect_plain_text(inlines);
                if !bookmark_title.trim().is_empty() && depth == 0 {
                    self.bookmarks.push(PdfBookmark {
                        page_idx: self.pages.len() - 1,
                        y_pt: self.cursor_y,
                        title: bookmark_title.trim().to_owned(),
                    });
                }

                let style = PdfInlineStyle {
                    font_size,
                    color: self.req.palette.preview.heading.to_color32(),
                    bold: true,
                    ..PdfInlineStyle::default()
                };
                let para_dir = self.detect_inlines_dir(inlines);
                let align = self.effective_align(para_dir);
                self.render_inlines(inlines, style, left, width, align, para_dir);

                if *level <= 2 {
                    self.cursor_y += 3.0;
                    let hr_hex = color_hex(self.req.palette.preview.hr.to_color32());
                    let y = self.cursor_y;
                    let frag = format!(
                        "<line x1=\"{left:.2}\" y1=\"{y:.2}\" x2=\"{:.2}\" y2=\"{y:.2}\" stroke=\"{hr_hex}\" stroke-width=\"0.9\"/>\n",
                        left + width
                    );
                    self.push_svg(&frag);
                    self.cursor_y += 4.0;
                }
            }
            Block::Paragraph(inlines) => {
                if let [Inline::Image { url, alt, .. }] = inlines.as_slice() {
                    self.render_image(url, alt, left, width);
                    return;
                }
                if let [Inline::HtmlImage(img)] = inlines.as_slice() {
                    self.render_html_image(img, left, width);
                    return;
                }
                if let [Inline::DisplayMath(latex)] = inlines.as_slice() {
                    self.render_display_math(latex, left, width);
                    return;
                }
                let style = self.body_style();
                let para_dir = self.detect_inlines_dir(inlines);
                let align = self.effective_align(para_dir);
                self.render_inlines(inlines, style, left, width, align, para_dir);
            }
            Block::Aligned { align, dir, blocks } => {
                let outer_align = self.block_align;
                let outer_dir = self.block_dir;
                if *align != Alignment::None {
                    self.block_align = *align;
                }
                if let Some(d) = dir {
                    self.block_dir = *d;
                }
                self.render_blocks(blocks, left, width, depth);
                self.block_align = outer_align;
                self.block_dir = outer_dir;
            }
            Block::List { start, items } => {
                self.render_list(*start, items, left, width, depth);
            }
            Block::BlockQuote(inner) => {
                self.render_blockquote(
                    inner,
                    self.req.palette.preview.blockquote_border.to_color32(),
                    self.req.palette.preview.blockquote_bg.to_color32(),
                    None,
                    left,
                    width,
                    depth,
                );
            }
            Block::Callout { kind, blocks } => {
                let accent = callout_color(*kind, &self.req.palette);
                let bg = blend_color(
                    self.req.palette.preview.bg.to_color32(),
                    accent,
                    if self.req.palette.mode == ThemeMode::Dark {
                        0.13
                    } else {
                        0.09
                    },
                );
                self.render_blockquote(blocks, accent, bg, Some(*kind), left, width, depth);
            }
            Block::CodeBlock { lang, code } => {
                if is_mermaid_lang(lang.as_deref()) {
                    self.render_mermaid_block(code, left, width);
                } else if is_math_lang(lang.as_deref()) {
                    self.render_display_math(code, left, width);
                } else {
                    self.render_code_block(lang.as_deref(), code, left, width);
                }
            }
            Block::Table {
                alignments,
                headers,
                rows,
                ..
            } => {
                self.render_table(alignments, headers, rows, left, width);
            }
            Block::HorizontalRule => {
                self.ensure_space(14.0);
                self.cursor_y += 5.0;
                let hr_hex = color_hex(self.req.palette.preview.hr.to_color32());
                let y = self.cursor_y;
                let frag = format!(
                    "<line x1=\"{left:.2}\" y1=\"{y:.2}\" x2=\"{:.2}\" y2=\"{y:.2}\" stroke=\"{hr_hex}\" stroke-width=\"1.1\"/>\n",
                    left + width
                );
                self.push_svg(&frag);
                self.cursor_y += 6.0;
            }
            Block::FootnoteDefinition { label, blocks } => {
                let muted = color_hex(self.req.palette.ui.text_muted.to_color32());
                self.ensure_space(18.0);
                let lbl = format!("[{label}]:");
                let lbl_w = (estimate_text_width(&lbl, 9.5, true, false) + 6.0).max(24.0);
                let base_y = self.cursor_y + 10.0;
                let is_rtl = self.detect_blocks_dir(blocks).is_rtl();
                if is_rtl {
                    let frag = format!(
                        "<text x=\"{:.2}\" y=\"{base_y:.2}\" text-anchor=\"end\" font-family=\"{SANS_FAMILY}\" font-size=\"9.5\" font-weight=\"bold\" fill=\"{muted}\">{}</text>\n",
                        left + width,
                        xml_escape(&lbl)
                    );
                    self.push_svg(&frag);
                    self.render_blocks(blocks, left, (width - lbl_w).max(60.0), depth + 1);
                } else {
                    let frag = format!(
                        "<text x=\"{left:.2}\" y=\"{base_y:.2}\" font-family=\"{SANS_FAMILY}\" font-size=\"9.5\" font-weight=\"bold\" fill=\"{muted}\">{}</text>\n",
                        xml_escape(&lbl)
                    );
                    self.push_svg(&frag);
                    self.render_blocks(blocks, left + lbl_w, (width - lbl_w).max(60.0), depth + 1);
                }
            }
            Block::HtmlBlock(html) => {
                let trimmed = html.trim();
                if !trimmed.is_empty() {
                    self.render_code_block(Some("html"), trimmed, left, width);
                }
            }
        }
    }

    fn body_style(&self) -> PdfInlineStyle {
        PdfInlineStyle {
            font_size: 10.8,
            color: self.req.palette.preview.text.to_color32(),
            ..PdfInlineStyle::default()
        }
    }

    fn render_list(
        &mut self,
        start: Option<u64>,
        items: &[ListItem],
        left: f32,
        width: f32,
        depth: usize,
    ) {
        let indent = 18.0;
        let marker_color = color_hex(self.req.palette.editor.list_marker.to_color32());
        let accent_color = color_hex(self.req.palette.ui.accent.to_color32());
        let border_color = color_hex(self.req.palette.ui.border.to_color32());

        for (i, item) in items.iter().enumerate() {
            if i > 0 {
                self.cursor_y += 3.5;
            }
            self.ensure_space(18.0);

            let marker_y = self.cursor_y;
            let item_rtl = self.detect_blocks_dir(&item.blocks).is_rtl();
            if let Some(checked) = item.checked {
                let box_sz = 9.0;
                let bx = if item_rtl {
                    left + width - 3.0 - box_sz
                } else {
                    left + 3.0
                };
                let by = marker_y + 2.5;
                let mut frag = String::new();
                if checked {
                    let _ = writeln!(
                        frag,
                        r#"<rect x="{bx:.2}" y="{by:.2}" width="{box_sz:.2}" height="{box_sz:.2}" rx="1.8" fill="{accent_color}"/>"#
                    );
                    let _ = writeln!(
                        frag,
                        r#"<polyline points="{:.2},{:.2} {:.2},{:.2} {:.2},{:.2}" fill="none" stroke="white" stroke-width="1.3" stroke-linecap="round" stroke-linejoin="round"/>"#,
                        bx + 2.0,
                        by + 4.7,
                        bx + 3.9,
                        by + 6.7,
                        bx + 7.2,
                        by + 2.4
                    );
                } else {
                    let _ = writeln!(
                        frag,
                        r#"<rect x="{bx:.2}" y="{by:.2}" width="{box_sz:.2}" height="{box_sz:.2}" rx="1.8" fill="none" stroke="{border_color}" stroke-width="1.0"/>"#
                    );
                }
                self.push_svg(&frag);
            } else {
                let marker = match start {
                    Some(n) => format!("{}.", n + i as u64),
                    None => match depth % 3 {
                        0 => "•".to_owned(),
                        1 => "◦".to_owned(),
                        _ => "▪".to_owned(),
                    },
                };
                let frag = if item_rtl {
                    format!(
                        "<text x=\"{:.2}\" y=\"{:.2}\" text-anchor=\"end\" font-family=\"{SANS_FAMILY}\" font-size=\"10.8\" font-weight=\"bold\" fill=\"{marker_color}\">{}</text>\n",
                        left + width - 3.0,
                        marker_y + 10.6,
                        xml_escape(&marker)
                    )
                } else {
                    format!(
                        "<text x=\"{:.2}\" y=\"{:.2}\" font-family=\"{SANS_FAMILY}\" font-size=\"10.8\" font-weight=\"bold\" fill=\"{marker_color}\">{}</text>\n",
                        left + 3.0,
                        marker_y + 10.6,
                        xml_escape(&marker)
                    )
                };
                self.push_svg(&frag);
            }

            let child_left = if item_rtl { left } else { left + indent };
            self.render_blocks(
                &item.blocks,
                child_left,
                (width - indent).max(60.0),
                depth + 1,
            );
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn render_blockquote(
        &mut self,
        blocks: &[Block],
        accent: Color32,
        bg: Color32,
        callout: Option<CalloutKind>,
        left: f32,
        width: f32,
        depth: usize,
    ) {
        self.ensure_space(28.0);
        let start_page = self.pages.len() - 1;
        let start_y = self.cursor_y;
        let insert_pos = self.pages[start_page].svg_body.len();
        let is_rtl = self.detect_blocks_dir(blocks).is_rtl();

        let pad_x = 12.0;
        let pad_y = 7.0;
        self.cursor_y += pad_y;

        if let Some(kind) = callout {
            let label = self.req.callout_labels.label_for(kind).to_owned();
            let accent_hex = color_hex(accent);
            let y_base = self.cursor_y + 10.5;
            let frag = if is_rtl {
                format!(
                    "<text x=\"{:.2}\" y=\"{y_base:.2}\" text-anchor=\"end\" font-family=\"{SANS_FAMILY}\" font-size=\"10.5\" font-weight=\"bold\" fill=\"{accent_hex}\">{}</text>\n",
                    left + width - pad_x,
                    xml_escape(&label)
                )
            } else {
                format!(
                    "<text x=\"{:.2}\" y=\"{y_base:.2}\" font-family=\"{SANS_FAMILY}\" font-size=\"10.5\" font-weight=\"bold\" fill=\"{accent_hex}\">{}</text>\n",
                    left + pad_x,
                    xml_escape(&label)
                )
            };
            self.push_svg(&frag);
            self.cursor_y += 16.0;
        }

        let inner_left = if is_rtl { left + 8.0 } else { left + pad_x };
        self.render_blocks(blocks, inner_left, (width - pad_x - 8.0).max(60.0), depth + 1);
        self.cursor_y += pad_y;

        let end_page = self.pages.len() - 1;
        let end_y = self.cursor_y;
        let bg_hex = color_hex(bg);
        let accent_hex = color_hex(accent);
        let bar_x = if is_rtl { left + width - 3.2 } else { left };

        if start_page == end_page {
            let h = (end_y - start_y).max(16.0);
            let backdrop = format!(
                "<rect x=\"{left:.2}\" y=\"{start_y:.2}\" width=\"{width:.2}\" height=\"{h:.2}\" rx=\"3\" fill=\"{bg_hex}\"/>\n\
                 <rect x=\"{bar_x:.2}\" y=\"{start_y:.2}\" width=\"3.2\" height=\"{h:.2}\" rx=\"1.5\" fill=\"{accent_hex}\"/>\n"
            );
            self.pages[start_page]
                .svg_body
                .insert_str(insert_pos, &backdrop);
        } else {
            // Quote spanned multiple pages: paint background bar cleanly on first and continuation pages.
            let h0 = (self.content_bottom() - start_y).max(16.0);
            let b0 = format!(
                "<rect x=\"{left:.2}\" y=\"{start_y:.2}\" width=\"{width:.2}\" height=\"{h0:.2}\" rx=\"3\" fill=\"{bg_hex}\"/>\n\
                 <rect x=\"{bar_x:.2}\" y=\"{start_y:.2}\" width=\"3.2\" height=\"{h0:.2}\" rx=\"1.5\" fill=\"{accent_hex}\"/>\n"
            );
            self.pages[start_page].svg_body.insert_str(insert_pos, &b0);

            for p in (start_page + 1)..=end_page {
                let py0 = MARGIN_TOP;
                let py1 = if p == end_page {
                    end_y
                } else {
                    self.content_bottom()
                };
                let hp = (py1 - py0).max(12.0);
                // Insert right after the page background rect (first newline).
                let pos = self.pages[p]
                    .svg_body
                    .find('\n')
                    .map_or(0, |i| i + 1);
                let bp = format!(
                    "<rect x=\"{left:.2}\" y=\"{py0:.2}\" width=\"{width:.2}\" height=\"{hp:.2}\" rx=\"3\" fill=\"{bg_hex}\"/>\n\
                     <rect x=\"{bar_x:.2}\" y=\"{py0:.2}\" width=\"3.2\" height=\"{hp:.2}\" rx=\"1.5\" fill=\"{accent_hex}\"/>\n"
                );
                self.pages[p].svg_body.insert_str(pos, &bp);
            }
        }
    }

    fn render_code_block(&mut self, lang: Option<&str>, code: &str, left: f32, width: f32) {
        let font_size = 9.2;
        let line_h = 13.4;
        let pad_x = 10.0;
        let pad_y = 8.0;
        let inner_w = (width - pad_x * 2.0).max(60.0);
        let max_cols = ((inner_w / (font_size * 0.56)).floor() as usize).max(16);

        let highlighted = self
            .syntax
            .highlight_lines_with_palette(code, lang, &self.req.palette);

        // Soft-wrap overly long code lines so nothing overflows the right margin.
        let mut wrapped_lines: Vec<Vec<(Color32, String)>> = Vec::new();
        for spans in highlighted.iter() {
            let mut cur_line: Vec<(Color32, String)> = Vec::new();
            let mut cur_col = 0usize;
            if spans.is_empty() {
                wrapped_lines.push(Vec::new());
                continue;
            }
            for (color, seg) in spans {
                let mut rest = seg.as_str();
                while !rest.is_empty() {
                    let avail = max_cols.saturating_sub(cur_col).max(1);
                    let take_chars = rest.chars().count().min(avail);
                    let split_byte = rest
                        .char_indices()
                        .nth(take_chars)
                        .map_or(rest.len(), |(bi, _)| bi);
                    let chunk = &rest[..split_byte];
                    if !chunk.is_empty() {
                        cur_line.push((*color, chunk.to_owned()));
                        cur_col += take_chars;
                    }
                    rest = &rest[split_byte..];
                    if !rest.is_empty() {
                        wrapped_lines.push(std::mem::take(&mut cur_line));
                        cur_col = 0;
                    }
                }
            }
            wrapped_lines.push(cur_line);
        }
        if wrapped_lines.is_empty() {
            wrapped_lines.push(Vec::new());
        }

        let bg_hex = color_hex(self.req.palette.preview.code_block_bg.to_color32());
        let border_hex = color_hex(self.req.palette.preview.code_block_border.to_color32());
        let muted_hex = color_hex(self.req.palette.ui.text_muted.to_color32());

        let mut line_idx = 0usize;
        let mut show_lang_badge = lang.is_some_and(|l| !l.trim().is_empty());

        while line_idx < wrapped_lines.len() {
            let header_h = if show_lang_badge { 14.0 } else { 0.0 };
            let min_chunk_h = pad_y * 2.0 + header_h + line_h;
            if self.remaining_height() < min_chunk_h && self.cursor_y > MARGIN_TOP + 1.0 {
                self.start_new_page();
            }

            let avail_lines = (((self.remaining_height() - pad_y * 2.0 - header_h) / line_h)
                .floor() as usize)
                .max(1);
            let take = (wrapped_lines.len() - line_idx).min(avail_lines);
            let box_h = pad_y * 2.0 + header_h + (take as f32) * line_h;
            let box_y = self.cursor_y;

            let mut frag = String::with_capacity(512 + take * 96);
            let _ = writeln!(
                frag,
                r#"<rect x="{left:.2}" y="{box_y:.2}" width="{width:.2}" height="{box_h:.2}" rx="4" fill="{bg_hex}" stroke="{border_hex}" stroke-width="0.8"/>"#
            );

            let mut text_y = box_y + pad_y;
            if show_lang_badge && let Some(lang_label) = lang {
                let _ = writeln!(
                    frag,
                    r#"<text x="{:.2}" y="{:.2}" font-family="{SANS_FAMILY}" font-size="8.0" font-weight="bold" fill="{muted_hex}">{}</text>"#,
                    left + pad_x,
                    text_y + 8.0,
                    xml_escape(&lang_label.to_uppercase())
                );
                text_y += header_h;
                show_lang_badge = false;
            }

            for spans in &wrapped_lines[line_idx..line_idx + take] {
                let baseline_y = text_y + font_size * 0.95;
                if !spans.is_empty() {
                    let _ = write!(
                        frag,
                        r#"<text x="{:.2}" y="{baseline_y:.2}" font-family="{MONO_FAMILY}" font-size="{font_size:.2}" xml:space="preserve">"#,
                        left + pad_x
                    );
                    for (color, seg) in spans {
                        let _ = write!(
                            frag,
                            r#"<tspan fill="{}">{}</tspan>"#,
                            color_hex(*color),
                            xml_escape(seg)
                        );
                    }
                    frag.push_str("</text>\n");
                }
                text_y += line_h;
            }

            self.push_svg(&frag);
            self.cursor_y = box_y + box_h;
            line_idx += take;
            if line_idx < wrapped_lines.len() {
                self.start_new_page();
            }
        }
    }

    fn render_display_math(&mut self, latex: &str, left: f32, width: f32) {
        let color = self.req.palette.preview.text.to_color32();
        let pad_x = 14.0;
        let pad_y = 10.0;
        let inner_w = (width - pad_x * 2.0).max(60.0);

        let mbox = layout_svg_math(latex, 13.5, true, color);
        let scale = if mbox.width > inner_w && mbox.width > 1.0 {
            (inner_w / mbox.width).clamp(0.45, 1.0)
        } else {
            1.0
        };
        let draw_w = mbox.width * scale;
        let draw_h = mbox.height() * scale;
        let card_h = draw_h + pad_y * 2.0;

        self.ensure_space(card_h);
        let card_y = self.cursor_y;

        let bg = color_hex(blend_color(
            self.req.palette.preview.bg.to_color32(),
            self.req.palette.preview.code_block_bg.to_color32(),
            0.55,
        ));
        let border = color_hex(blend_color(
            self.req.palette.preview.bg.to_color32(),
            self.req.palette.preview.code_block_border.to_color32(),
            0.55,
        ));

        let origin_x = left + pad_x + ((inner_w - draw_w) * 0.5).max(0.0);
        let origin_y = card_y + pad_y + mbox.ascent * scale;

        let mut frag = String::with_capacity(mbox.svg.len() + 256);
        let _ = writeln!(
            frag,
            r#"<rect x="{left:.2}" y="{card_y:.2}" width="{width:.2}" height="{card_h:.2}" rx="4" fill="{bg}" stroke="{border}" stroke-width="0.8"/>"#
        );
        if (scale - 1.0).abs() > 1e-3 {
            let _ = writeln!(
                frag,
                r#"<g transform="translate({origin_x:.2},{origin_y:.2}) scale({scale:.4})">{}</g>"#,
                mbox.svg
            );
        } else {
            let _ = writeln!(
                frag,
                r#"<g transform="translate({origin_x:.2},{origin_y:.2})">{}</g>"#,
                mbox.svg
            );
        }

        self.push_svg(&frag);
        self.cursor_y = card_y + card_h;
    }

    fn render_mermaid_block(&mut self, code: &str, left: f32, width: f32) {
        let compiled = match compile_mermaid(code, &self.req.palette) {
            Ok(c) => c,
            Err(_) => {
                self.render_code_block(Some("mermaid"), code, left, width);
                return;
            }
        };

        let (nat_w, nat_h) = probe_svg_dimensions(&compiled.svg).unwrap_or((600.0, 320.0));
        let pad = 10.0;
        let inner_w = (width - pad * 2.0).max(80.0);
        let max_h = (self.content_bottom() - MARGIN_TOP - pad * 2.0).min(520.0);
        let scale = (inner_w / nat_w.max(1.0)).min(max_h / nat_h.max(1.0)).min(1.1);
        let draw_w = (nat_w * scale).max(24.0);
        let draw_h = (nat_h * scale).max(24.0);
        let card_h = draw_h + pad * 2.0;

        self.ensure_space(card_h);
        let card_y = self.cursor_y;

        let bg = color_hex(self.req.palette.preview.code_block_bg.to_color32());
        let border = color_hex(self.req.palette.preview.code_block_border.to_color32());
        let img_x = left + pad + ((inner_w - draw_w) * 0.5).max(0.0);
        let img_y = card_y + pad;
        let frag = format!(
            "<rect x=\"{left:.2}\" y=\"{card_y:.2}\" width=\"{width:.2}\" height=\"{card_h:.2}\" rx=\"4\" fill=\"{bg}\" stroke=\"{border}\" stroke-width=\"0.8\"/>\n"
        );
        self.push_svg(&frag);
        self.push_overlay(
            img_x,
            img_y,
            draw_w,
            draw_h,
            OverlaySource::Svg(compiled.svg),
        );
        self.cursor_y = card_y + card_h;
    }

    fn render_image(&mut self, url: &str, alt: &str, left: f32, width: f32) {
        let Some((source, nat_w, nat_h)) = load_image_overlay(url, self.req.base_dir.as_deref())
        else {
            // Graceful fallback when an external URL or missing local image cannot be embedded offline.
            let label = if alt.is_empty() { url } else { alt };
            let style = PdfInlineStyle {
                font_size: 9.8,
                color: self.req.palette.ui.text_muted.to_color32(),
                italic: true,
                ..PdfInlineStyle::default()
            };
            self.render_inlines(
                &[Inline::Text(format!("[Image: {label}]"))],
                style,
                left,
                width,
                Alignment::Left,
                TextDir::Ltr,
            );
            return;
        };

        let max_h = 420.0_f32.min(self.content_bottom() - MARGIN_TOP - 24.0);
        let scale = (width / nat_w.max(1.0)).min(max_h / nat_h.max(1.0)).min(0.75);
        let draw_w = (nat_w * scale).max(16.0);
        let draw_h = (nat_h * scale).max(16.0);
        let caption_h = if alt.is_empty() { 0.0 } else { 15.0 };

        self.ensure_space(draw_h + caption_h + 4.0);
        let y = self.cursor_y;
        let x = left + ((width - draw_w) * 0.5).max(0.0);
        self.push_overlay(x, y, draw_w, draw_h, source);
        if !alt.is_empty() {
            let muted = color_hex(self.req.palette.ui.text_muted.to_color32());
            let frag = format!(
                "<text x=\"{:.2}\" y=\"{:.2}\" text-anchor=\"middle\" font-family=\"{SANS_FAMILY}\" font-size=\"9.0\" font-style=\"italic\" fill=\"{muted}\">{}</text>\n",
                left + width * 0.5,
                y + draw_h + 11.5,
                xml_escape(alt)
            );
            self.push_svg(&frag);
        }
        self.cursor_y = y + draw_h + caption_h;
    }

    /// An HTML `<img>`: drawn at its `width`/`height` (CSS px, 0.75 pt each) when given,
    /// placed by the current block alignment, and never captioned.
    fn render_html_image(&mut self, img: &HtmlImage, left: f32, width: f32) {
        let Some((source, nat_w, nat_h)) =
            load_image_overlay(&img.url, self.req.base_dir.as_deref())
        else {
            let label = if img.alt.is_empty() { &img.url } else { &img.alt };
            let style = PdfInlineStyle {
                font_size: 9.8,
                color: self.req.palette.ui.text_muted.to_color32(),
                italic: true,
                ..PdfInlineStyle::default()
            };
            let para_dir = self.detect_inlines_dir(&[Inline::Text(label.to_owned())]);
            self.render_inlines(
                &[Inline::Text(format!("[Image: {label}]"))],
                style,
                left,
                width,
                self.effective_align(para_dir),
                para_dir,
            );
            return;
        };

        let (nat_w, nat_h) = (nat_w.max(1.0), nat_h.max(1.0));
        const PT_PER_PX: f32 = 0.75;
        let (mut draw_w, mut draw_h) = match (img.width, img.height) {
            (Some(w), Some(h)) => (w as f32 * PT_PER_PX, h as f32 * PT_PER_PX),
            (Some(w), None) => {
                let w = w as f32 * PT_PER_PX;
                (w, w * nat_h / nat_w)
            }
            (None, Some(h)) => {
                let h = h as f32 * PT_PER_PX;
                (h * nat_w / nat_h, h)
            }
            (None, None) => (nat_w * PT_PER_PX, nat_h * PT_PER_PX),
        };
        let max_h = 420.0_f32.min(self.content_bottom() - MARGIN_TOP - 24.0);
        let fit = (width / draw_w).min(max_h / draw_h).min(1.0);
        draw_w = (draw_w * fit).max(4.0);
        draw_h = (draw_h * fit).max(4.0);

        self.ensure_space(draw_h + 4.0);
        let y = self.cursor_y;
        let x = match self.block_align {
            Alignment::Center => left + ((width - draw_w) * 0.5).max(0.0),
            Alignment::Right => left + (width - draw_w).max(0.0),
            Alignment::None | Alignment::Left => left,
        };
        self.push_overlay(x, y, draw_w, draw_h, source);
        self.cursor_y = y + draw_h;
    }

    fn render_table(
        &mut self,
        alignments: &[Alignment],
        headers: &[Vec<Inline>],
        rows: &[Vec<Vec<Inline>>],
        left: f32,
        width: f32,
    ) {
        let col_count = headers
            .len()
            .max(rows.iter().map(Vec::len).max().unwrap_or(0));
        if col_count == 0 {
            return;
        }

        let pad_x = 7.5;
        let pad_y = 5.5;
        let min_row_h = 20.0;
        let header_style = PdfInlineStyle {
            font_size: 9.8,
            color: self.req.palette.preview.heading.to_color32(),
            bold: true,
            ..PdfInlineStyle::default()
        };
        let cell_style = PdfInlineStyle {
            font_size: 9.6,
            color: self.req.palette.preview.text.to_color32(),
            ..PdfInlineStyle::default()
        };

        // Measure natural column widths across header + rows.
        let mut natural = vec![36.0_f32; col_count];
        let mut min_col = vec![36.0_f32; col_count];
        for col in 0..col_count {
            let mut max_line = 0.0_f32;
            let mut max_word = 0.0_f32;
            if let Some(cell) = headers.get(col) {
                let (lw, ww) = self.measure_inlines_widths(cell, header_style);
                max_line = max_line.max(lw);
                max_word = max_word.max(ww);
            }
            for row in rows {
                if let Some(cell) = row.get(col) {
                    let (lw, ww) = self.measure_inlines_widths(cell, cell_style);
                    max_line = max_line.max(lw);
                    max_word = max_word.max(ww);
                }
            }
            let nat = (max_line + pad_x * 2.0 + 4.0).max(36.0);
            let fl = (max_word + pad_x * 2.0 + 4.0).max(40.0).min(115.0).min(nat);
            natural[col] = nat;
            min_col[col] = fl;
        }

        let col_widths = distribute_pdf_column_widths(&natural, &min_col, width);
        let table_w: f32 = col_widths.iter().sum();
        let table_dir = self.detect_table_dir(headers, rows);
        let table_rtl = table_dir.is_rtl();
        let mut col_x = vec![0.0_f32; col_count];
        if table_rtl {
            let mut acc = table_w;
            for col in 0..col_count {
                acc -= col_widths[col];
                col_x[col] = acc;
            }
        } else {
            let mut acc = 0.0;
            for col in 0..col_count {
                col_x[col] = acc;
                acc += col_widths[col];
            }
        }

        let border_hex = color_hex(self.req.palette.preview.table_border.to_color32());
        let header_bg = self.req.palette.preview.table_header_bg.to_color32();
        let base_bg = self.req.palette.preview.bg.to_color32();
        let stripe_bg = effective_table_stripe_bg(
            base_bg,
            self.req.palette.preview.table_stripe_bg.to_color32(),
            self.req.palette.mode,
        );

        let prepared_header = (!headers.is_empty())
            .then(|| self.prepare_table_row(headers, &col_widths, header_style, pad_x, pad_y, min_row_h));

        let prepared_rows: Vec<PreparedTableRow> = rows
            .iter()
            .map(|r| self.prepare_table_row(r, &col_widths, cell_style, pad_x, pad_y, min_row_h))
            .collect();

        let header_h = prepared_header.as_ref().map_or(0.0, |h| h.height);
        let first_body_h = prepared_rows.first().map_or(0.0, |r| r.height);
        self.ensure_space(header_h + first_body_h);

        let mut slice_top = self.cursor_y;
        let mut row_idx = 0usize;

        loop {
            let mut slice_row_bottoms: Vec<f32> = Vec::new();
            let mut slice_has_header = false;

            if let Some(hdr) = prepared_header.as_ref() {
                self.paint_prepared_table_row(
                    hdr,
                    left,
                    &col_x,
                    &col_widths,
                    alignments,
                    header_bg,
                    pad_x,
                    pad_y,
                    table_rtl,
                );
                slice_row_bottoms.push(self.cursor_y);
                slice_has_header = true;
            }

            while row_idx < prepared_rows.len() {
                let row = &prepared_rows[row_idx];
                if self.cursor_y + row.height > self.content_bottom()
                    && (!slice_row_bottoms.is_empty() || self.cursor_y > MARGIN_TOP + 1.0)
                {
                    break;
                }
                let row_bg = if row_idx % 2 == 1 { stripe_bg } else { base_bg };
                self.paint_prepared_table_row(
                    row,
                    left,
                    &col_x,
                    &col_widths,
                    alignments,
                    row_bg,
                    pad_x,
                    pad_y,
                    table_rtl,
                );
                slice_row_bottoms.push(self.cursor_y);
                row_idx += 1;
            }

            // Paint borders & grid lines for this page's table slice.
            if let Some(&slice_bottom) = slice_row_bottoms.last() {
                let slice_h = (slice_bottom - slice_top).max(1.0);
                let mut grid = String::new();
                for (div_idx, &y) in slice_row_bottoms
                    .iter()
                    .take(slice_row_bottoms.len().saturating_sub(1))
                    .enumerate()
                {
                    let sw = if slice_has_header && div_idx == 0 {
                        1.2
                    } else {
                        0.75
                    };
                    let _ = writeln!(
                        grid,
                        r#"<line x1="{left:.2}" y1="{y:.2}" x2="{:.2}" y2="{y:.2}" stroke="{border_hex}" stroke-width="{sw}"/>"#,
                        left + table_w
                    );
                }
                for &ox in &col_x {
                    if ox > 0.5 && ox < table_w - 0.5 {
                        let x = left + ox;
                        let _ = writeln!(
                            grid,
                            r#"<line x1="{x:.2}" y1="{slice_top:.2}" x2="{x:.2}" y2="{slice_bottom:.2}" stroke="{border_hex}" stroke-width="0.75"/>"#
                        );
                    }
                }
                let _ = writeln!(
                    grid,
                    r#"<rect x="{left:.2}" y="{slice_top:.2}" width="{table_w:.2}" height="{slice_h:.2}" rx="3" fill="none" stroke="{border_hex}" stroke-width="0.9"/>"#
                );
                self.push_svg(&grid);
            }

            if row_idx >= prepared_rows.len() {
                break;
            }
            self.start_new_page();
            slice_top = self.cursor_y;
        }
    }

    fn prepare_table_row(
        &self,
        cells: &[Vec<Inline>],
        col_widths: &[f32],
        style: PdfInlineStyle,
        pad_x: f32,
        pad_y: f32,
        min_row_h: f32,
    ) -> PreparedTableRow {
        let mut cell_lines = Vec::with_capacity(col_widths.len());
        let mut cell_dirs = Vec::with_capacity(col_widths.len());
        let mut max_content_h = (min_row_h - pad_y * 2.0).max(0.0);

        for (col, &cw) in col_widths.iter().enumerate() {
            let inner_w = (cw - pad_x * 2.0).max(16.0);
            let (lines, dir) = if let Some(inlines) = cells.get(col) {
                (
                    self.wrap_inlines(inlines, style, inner_w),
                    self.detect_inlines_dir(inlines),
                )
            } else {
                (Vec::new(), TextDir::Ltr)
            };
            let h: f32 = lines.iter().map(|l| l.height).sum();
            max_content_h = max_content_h.max(h);
            cell_lines.push(lines);
            cell_dirs.push(dir);
        }

        PreparedTableRow {
            cell_lines,
            cell_dirs,
            height: max_content_h + pad_y * 2.0,
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn paint_prepared_table_row(
        &mut self,
        row: &PreparedTableRow,
        table_left: f32,
        col_x: &[f32],
        col_widths: &[f32],
        alignments: &[Alignment],
        row_bg: Color32,
        pad_x: f32,
        pad_y: f32,
        table_rtl: bool,
    ) {
        let row_top = self.cursor_y;
        let table_w: f32 = col_widths.iter().sum();
        let bg_hex = color_hex(row_bg);
        let bg_rect = format!(
            "<rect x=\"{table_left:.2}\" y=\"{row_top:.2}\" width=\"{table_w:.2}\" height=\"{:.2}\" fill=\"{bg_hex}\"/>\n",
            row.height
        );
        self.push_svg(&bg_rect);

        for (col, lines) in row.cell_lines.iter().enumerate() {
            let cell_left = table_left + col_x[col] + pad_x;
            let inner_w = (col_widths[col] - pad_x * 2.0).max(16.0);
            let cell_dir = row.cell_dirs.get(col).copied().unwrap_or(TextDir::Ltr);
            let raw_align = alignments.get(col).copied().unwrap_or(Alignment::None);
            let align = match raw_align {
                Alignment::None => {
                    if table_rtl || cell_dir.is_rtl() {
                        Alignment::Right
                    } else {
                        Alignment::Left
                    }
                }
                other => other,
            };
            let mut y = row_top + pad_y;
            for line in lines {
                self.paint_wrapped_line(line, cell_left, y, inner_w, align, cell_dir);
                y += line.height;
            }
        }

        self.cursor_y = row_top + row.height;
    }

    fn measure_inlines_widths(&self, inlines: &[Inline], base_style: PdfInlineStyle) -> (f32, f32) {
        let atoms = self.inlines_to_atoms(inlines, base_style);
        let mut line_w = 0.0_f32;
        let mut max_line = 0.0_f32;
        let mut max_word = 0.0_f32;
        for atom in &atoms {
            match atom {
                InlineAtom::HardBreak => {
                    max_line = max_line.max(line_w);
                    line_w = 0.0;
                }
                InlineAtom::Word { width, .. } => {
                    line_w += *width;
                    max_word = max_word.max(*width);
                }
                InlineAtom::Math { mbox, .. } => {
                    let w = mbox.width + 3.0;
                    line_w += w;
                    max_word = max_word.max(w);
                }
            }
        }
        (max_line.max(line_w), max_word)
    }

    fn render_inlines(
        &mut self,
        inlines: &[Inline],
        base_style: PdfInlineStyle,
        left: f32,
        width: f32,
        align: Alignment,
        base_dir: TextDir,
    ) {
        let lines = self.wrap_inlines(inlines, base_style, width);
        for line in &lines {
            self.ensure_space(line.height);
            let y = self.cursor_y;
            self.paint_wrapped_line(line, left, y, width, align, base_dir);
            self.cursor_y = y + line.height;
        }
    }

    fn wrap_inlines(
        &self,
        inlines: &[Inline],
        base_style: PdfInlineStyle,
        max_width: f32,
    ) -> Vec<WrappedLine> {
        let mut atoms = self.inlines_to_atoms(inlines, base_style);
        // The estimate is too far off for Arabic and Hebrew: a wide guess opens a gap and a narrow
        // one swallows the space next to it. Measure the shaped words of RTL paragraphs instead.
        let has_rtl = atoms.iter().any(
            |a| matches!(a, InlineAtom::Word { text, .. } if bidi::contains_rtl_char(text)),
        );
        if has_rtl {
            for atom in &mut atoms {
                if let InlineAtom::Word {
                    text, style, width, ..
                } = atom
                    && !style.code
                    && !style.superscript
                {
                    *width = self.measure_word(text, *style);
                }
            }
        }
        let mut lines = Vec::new();
        let mut cur_items: Vec<WrappedItem> = Vec::new();
        let mut cur_x = 0.0_f32;
        let mut cur_ascent = base_style.font_size * 0.92;
        let mut cur_descent = base_style.font_size * 0.34;

        let flush = |items: &mut Vec<WrappedItem>,
                     x: &mut f32,
                     asc: &mut f32,
                     desc: &mut f32,
                     out: &mut Vec<WrappedLine>| {
            let line_items = std::mem::take(items);
            let line_w = *x;
            let height = (*asc + *desc).max(base_style.font_size * 1.32);
            out.push(WrappedLine {
                items: line_items,
                width: line_w,
                ascent: *asc,
                height,
            });
            *x = 0.0;
            *asc = base_style.font_size * 0.92;
            *desc = base_style.font_size * 0.34;
        };

        for atom in atoms {
            match atom {
                InlineAtom::HardBreak => {
                    flush(
                        &mut cur_items,
                        &mut cur_x,
                        &mut cur_ascent,
                        &mut cur_descent,
                        &mut lines,
                    );
                }
                InlineAtom::Word {
                    text,
                    style,
                    link_url,
                    width,
                } => {
                    if text.trim().is_empty() && cur_items.is_empty() {
                        continue;
                    }
                    if !cur_items.is_empty() && cur_x + width > max_width {
                        flush(
                            &mut cur_items,
                            &mut cur_x,
                            &mut cur_ascent,
                            &mut cur_descent,
                            &mut lines,
                        );
                        if text.trim().is_empty() {
                            continue;
                        }
                    }
                    cur_ascent = cur_ascent.max(style.font_size * 0.96);
                    cur_descent = cur_descent.max(style.font_size * 0.36);
                    cur_items.push(WrappedItem::Text {
                        x: cur_x,
                        width,
                        text,
                        style,
                        link_url,
                    });
                    cur_x += width;
                }
                InlineAtom::Math { mbox } => {
                    let pad = 2.0;
                    let total_w = mbox.width + pad * 2.0;
                    if !cur_items.is_empty() && cur_x + total_w > max_width {
                        flush(
                            &mut cur_items,
                            &mut cur_x,
                            &mut cur_ascent,
                            &mut cur_descent,
                            &mut lines,
                        );
                    }
                    cur_ascent = cur_ascent.max(mbox.ascent + 2.0);
                    cur_descent = cur_descent.max(mbox.descent + 2.0);
                    cur_items.push(WrappedItem::Math {
                        x: cur_x + pad,
                        mbox,
                    });
                    cur_x += total_w;
                }
            }
        }

        if !cur_items.is_empty() {
            flush(
                &mut cur_items,
                &mut cur_x,
                &mut cur_ascent,
                &mut cur_descent,
                &mut lines,
            );
        }

        lines
    }

    fn paint_wrapped_line(
        &mut self,
        line: &WrappedLine,
        left: f32,
        top_y: f32,
        max_width: f32,
        align: Alignment,
        base_dir: TextDir,
    ) {
        let baseline_y = top_y + line.ascent;
        let code_bg_hex = color_hex(self.req.palette.preview.inline_code_bg.to_color32());
        let code_fg_hex = color_hex(self.req.palette.preview.inline_code_fg.to_color32());
        let link_hex = color_hex(self.req.palette.preview.link.to_color32());

        let needs_bidi = base_dir.is_rtl()
            || line.items.iter().any(|item| {
                matches!(
                    item,
                    WrappedItem::Text { text, .. }
                        if bidi::contains_rtl_char(text) || bidi::contains_bidi_control(text)
                )
            });

        let (visual_order, line_width) = if needs_bidi {
            self.visual_line_parts(line, base_dir)
        } else {
            let parts = line
                .items
                .iter()
                .enumerate()
                .map(|(idx, item)| match item {
                    WrappedItem::Text {
                        x, width, text, ..
                    } => LinePart::new(idx, *x, *width, text.clone()),
                    WrappedItem::Math { x, .. } => LinePart::new(idx, *x, 0.0, String::new()),
                })
                .collect::<Vec<_>>();
            (parts, line.width)
        };
        let offset_x = match align {
            Alignment::Center => ((max_width - line_width) * 0.5).max(0.0),
            Alignment::Right => (max_width - line_width).max(0.0),
            Alignment::None | Alignment::Left => 0.0,
        };

        let mut frag = String::new();
        for LinePart {
            item: idx,
            x: item_x,
            width,
            text,
            is_rtl_level,
        } in visual_order
        {
            match &line.items[idx] {
                WrappedItem::Text {
                    style, link_url, ..
                } => {
                    let width = &width;
                    let text = &text;
                    let draw_x = left + offset_x + item_x;
                    let fill_hex = if link_url.is_some() || style.superscript {
                        link_hex.clone()
                    } else if style.code {
                        code_fg_hex.clone()
                    } else {
                        color_hex(style.color)
                    };
                    let font_size = if style.code {
                        (style.font_size * 0.90).max(7.5)
                    } else {
                        style.font_size
                    };
                    let text_y = if style.superscript {
                        baseline_y - font_size * 0.42
                    } else {
                        baseline_y
                    };
                    let family = if style.code { MONO_FAMILY } else { SANS_FAMILY };
                    let weight = if style.bold { "bold" } else { "normal" };
                    let fstyle = if style.italic && !style.code {
                        "italic"
                    } else {
                        "normal"
                    };

                    let display_text = if needs_bidi {
                        let cleaned = bidi::strip_bidi_controls(text);
                        if is_rtl_level
                            && !style.code
                            && !style.superscript
                            && !pdf_looks_like_url(&cleaned)
                            && !bidi::contains_rtl_char(&cleaned)
                        {
                            mirror_odd_neutral_text(&cleaned)
                        } else {
                            cleaned
                        }
                    } else {
                        text.clone()
                    };

                    if style.code && !display_text.trim().is_empty() {
                        let py = text_y - font_size * 0.92;
                        let ph = font_size * 1.24;
                        let _ = writeln!(
                            frag,
                            r#"<rect x="{:.2}" y="{py:.2}" width="{:.2}" height="{ph:.2}" rx="2.5" fill="{code_bg_hex}"/>"#,
                            draw_x - 1.5,
                            *width + 3.0
                        );
                    }

                    let _ = writeln!(
                        frag,
                        r#"<text x="{draw_x:.2}" y="{text_y:.2}" font-family="{family}" font-size="{font_size:.2}" font-weight="{weight}" font-style="{fstyle}" fill="{fill_hex}" xml:space="preserve">{}</text>"#,
                        xml_escape(&display_text)
                    );

                    if style.strikethrough && !display_text.trim().is_empty() {
                        let sy = baseline_y - font_size * 0.30;
                        let _ = writeln!(
                            frag,
                            r#"<line x1="{draw_x:.2}" y1="{sy:.2}" x2="{:.2}" y2="{sy:.2}" stroke="{fill_hex}" stroke-width="0.85"/>"#,
                            draw_x + *width
                        );
                    }
                    if let Some(url) = link_url
                        && !display_text.trim().is_empty()
                    {
                        let uy = baseline_y + 1.6;
                        let _ = writeln!(
                            frag,
                            r#"<line x1="{draw_x:.2}" y1="{uy:.2}" x2="{:.2}" y2="{uy:.2}" stroke="{link_hex}" stroke-width="0.7"/>"#,
                            draw_x + *width
                        );
                        self.add_link(
                            draw_x,
                            baseline_y - font_size,
                            draw_x + *width,
                            baseline_y + 2.5,
                            url,
                        );
                    }
                }
                WrappedItem::Math { mbox, .. } => {
                    let mx = left + offset_x + item_x;
                    let _ = writeln!(
                        frag,
                        r#"<g transform="translate({mx:.2},{baseline_y:.2})">{}</g>"#,
                        mbox.svg
                    );
                }
            }
        }
        self.push_svg(&frag);
    }

    /// Split the words of one bidi line into punctuation and core parts, reorder them per UAX #9,
    /// and place them left to right. Returns the parts and the line's painted width.
    fn visual_line_parts(&self, line: &WrappedLine, base_dir: TextDir) -> (Vec<LinePart>, f32) {
        let mut parts: Vec<(String, LinePart)> = Vec::with_capacity(line.items.len());
        for (idx, item) in line.items.iter().enumerate() {
            match item {
                WrappedItem::Text {
                    width, text, style, ..
                } => {
                    if style.code || style.superscript {
                        parts.push((
                            bidi::ltr_isolate(text),
                            LinePart::new(idx, 0.0, *width, text.clone()),
                        ));
                        continue;
                    }
                    for seg in split_edge_punctuation(text) {
                        let key = if pdf_is_ltr_atom(seg) {
                            bidi::ltr_isolate(seg)
                        } else {
                            seg.to_owned()
                        };
                        let w = self.measure_word(seg, *style);
                        parts.push((key, LinePart::new(idx, 0.0, w, seg.to_owned())));
                    }
                }
                WrappedItem::Math { mbox, .. } => parts.push((
                    bidi::ltr_isolate("x"),
                    LinePart::new(idx, 0.0, mbox.width + 4.0, String::new()),
                )),
            }
        }
        // A space left at the logical end of a wrapped line would push an RTL line off its edge.
        while parts.last().is_some_and(|(key, _)| key.trim().is_empty()) {
            parts.pop();
        }

        let mut cur_x = 0.0_f32;
        let placed = bidi::reorder_visual_items(parts, base_dir)
            .into_iter()
            .map(|(_, mut part, is_rtl_level)| {
                let inset = match line.items[part.item] {
                    WrappedItem::Math { .. } => 2.0,
                    WrappedItem::Text { .. } => 0.0,
                };
                part.x = cur_x + inset;
                part.is_rtl_level = is_rtl_level;
                cur_x += part.width;
                part
            })
            .collect();
        (placed, cur_x)
    }

    /// Advance width of `text` as `usvg` will shape it, falling back to the estimate.
    fn measure_word(&self, text: &str, style: PdfInlineStyle) -> f32 {
        let key = (
            text.to_owned(),
            style.font_size.to_bits(),
            style.bold,
            style.italic,
            style.code,
        );
        if let Some(width) = self.measured.borrow().get(&key) {
            return *width;
        }
        let width = shaped_text_width(text, style).unwrap_or_else(|| {
            estimate_text_width(text, style.font_size, style.bold, style.code)
        });
        self.measured.borrow_mut().insert(key, width);
        width
    }

    fn inlines_to_atoms(&self, inlines: &[Inline], base_style: PdfInlineStyle) -> Vec<InlineAtom> {
        let mut out = Vec::new();
        self.flatten_inlines_to_atoms(inlines, base_style, None, &mut out);
        out
    }

    fn flatten_inlines_to_atoms(
        &self,
        inlines: &[Inline],
        style: PdfInlineStyle,
        link_url: Option<&str>,
        out: &mut Vec<InlineAtom>,
    ) {
        for inline in inlines {
            match inline {
                Inline::Text(text) => {
                    push_tokenized_words(text, style, link_url, out);
                }
                Inline::Strong(children) => {
                    let mut next = style;
                    next.bold = true;
                    self.flatten_inlines_to_atoms(children, next, link_url, out);
                }
                Inline::Emphasis(children) => {
                    let mut next = style;
                    next.italic = true;
                    self.flatten_inlines_to_atoms(children, next, link_url, out);
                }
                Inline::Strikethrough(children) => {
                    let mut next = style;
                    next.strikethrough = true;
                    self.flatten_inlines_to_atoms(children, next, link_url, out);
                }
                Inline::Code(code) => {
                    let mut next = style;
                    next.code = true;
                    let fs = (style.font_size * 0.90).max(7.5);
                    let w = estimate_text_width(code, fs, false, true) + 3.0;
                    out.push(InlineAtom::Word {
                        text: code.clone(),
                        style: next,
                        link_url: link_url.map(str::to_owned),
                        width: w,
                    });
                }
                Inline::InlineMath(latex) => {
                    let mbox = layout_svg_math(latex, style.font_size, false, style.color);
                    out.push(InlineAtom::Math { mbox });
                }
                Inline::DisplayMath(latex) => {
                    let mbox = layout_svg_math(latex, style.font_size * 1.12, true, style.color);
                    out.push(InlineAtom::Math { mbox });
                }
                Inline::Link {
                    url,
                    inlines: children,
                    ..
                } => {
                    self.flatten_inlines_to_atoms(children, style, Some(url.as_str()), out);
                }
                Inline::Image { alt, url, .. } => {
                    let label = if alt.is_empty() { url } else { alt };
                    push_tokenized_words(&format!("[{label}]"), style, link_url, out);
                }
                Inline::HtmlImage(img) => {
                    let label = if img.alt.is_empty() { &img.url } else { &img.alt };
                    push_tokenized_words(&format!("[{label}]"), style, link_url, out);
                }
                Inline::SoftBreak => {
                    let w = estimate_text_width(" ", style.font_size, style.bold, style.code);
                    out.push(InlineAtom::Word {
                        text: " ".to_owned(),
                        style,
                        link_url: link_url.map(str::to_owned),
                        width: w,
                    });
                }
                Inline::HardBreak => out.push(InlineAtom::HardBreak),
                Inline::FootnoteRef(label) => {
                    let mut next = style;
                    next.font_size = (style.font_size * 0.72).max(7.0);
                    next.bold = true;
                    next.superscript = true;
                    let text = format!("[{label}]");
                    let w = estimate_text_width(&text, next.font_size, true, false);
                    out.push(InlineAtom::Word {
                        text,
                        style: next,
                        link_url: link_url.map(str::to_owned),
                        width: w,
                    });
                }
                Inline::HtmlInline(html) => {
                    if html.eq_ignore_ascii_case("<br>")
                        || html.eq_ignore_ascii_case("<br/>")
                        || html.eq_ignore_ascii_case("<br />")
                    {
                        out.push(InlineAtom::HardBreak);
                    }
                }
            }
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct PdfInlineStyle {
    font_size: f32,
    color: Color32,
    bold: bool,
    italic: bool,
    strikethrough: bool,
    code: bool,
    superscript: bool,
}

impl Default for PdfInlineStyle {
    fn default() -> Self {
        Self {
            font_size: 10.8,
            color: Color32::BLACK,
            bold: false,
            italic: false,
            strikethrough: false,
            code: false,
            superscript: false,
        }
    }
}

enum InlineAtom {
    Word {
        text: String,
        style: PdfInlineStyle,
        link_url: Option<String>,
        width: f32,
    },
    Math {
        mbox: SvgMathBox,
    },
    HardBreak,
}

enum WrappedItem {
    Text {
        x: f32,
        width: f32,
        text: String,
        style: PdfInlineStyle,
        link_url: Option<String>,
    },
    Math {
        x: f32,
        mbox: SvgMathBox,
    },
}

/// One painted piece of a wrapped line: `item` indexes `WrappedLine::items`.
struct LinePart {
    item: usize,
    x: f32,
    width: f32,
    text: String,
    is_rtl_level: bool,
}

impl LinePart {
    fn new(item: usize, x: f32, width: f32, text: String) -> Self {
        Self {
            item,
            x,
            width,
            text,
            is_rtl_level: false,
        }
    }
}

struct WrappedLine {
    items: Vec<WrappedItem>,
    width: f32,
    ascent: f32,
    height: f32,
}

struct PreparedTableRow {
    cell_lines: Vec<Vec<WrappedLine>>,
    cell_dirs: Vec<TextDir>,
    height: f32,
}

fn pdf_looks_like_url(text: &str) -> bool {
    let lower = text.trim().to_ascii_lowercase();
    lower.starts_with("http://")
        || lower.starts_with("https://")
        || lower.starts_with("ftp://")
        || lower.starts_with("mailto:")
        || lower.starts_with("www.")
}

/// Mirror a punctuation atom that resolved to an RTL level. Atoms with letters or digits are
/// returned unchanged: `usvg` shapes their characters itself, so reversing them would garble them.
fn mirror_odd_neutral_text(text: &str) -> String {
    if text.chars().any(char::is_alphanumeric) {
        return text.to_owned();
    }
    text.chars()
        .rev()
        .map(|ch| unicode_bidi_mirroring::get_mirrored(ch).unwrap_or(ch))
        .collect()
}

/// Split the punctuation that wraps a word off it, one part per character, so each takes its own
/// UAX #9 level and can be mirrored without touching the word itself.
///
/// A bracket whose partner is inside the word, as in `f(x)` or a Wikipedia URL, stays attached.
/// Right-to-left letters end such a stretch, so both brackets in `و(Rust)` are split off.
fn split_edge_punctuation(word: &str) -> Vec<&str> {
    let chars: Vec<(usize, char)> = word.char_indices().collect();
    let mut split = vec![false; chars.len()];
    let is_rtl_letter = |c: char| !is_word_punctuation(c) && bidi::is_rtl_script_char(c);
    let mut start = 0;
    while start < chars.len() {
        if is_rtl_letter(chars[start].1) {
            start += 1;
            continue;
        }
        let end = chars[start..]
            .iter()
            .position(|&(_, c)| is_rtl_letter(c))
            .map_or(chars.len(), |len| start + len);
        mark_wrapping_punctuation(
            &chars[start..end],
            start == 0,
            end == chars.len(),
            &mut split[start..end],
        );
        start = end;
    }

    let mut parts = Vec::new();
    let mut kept_from = 0;
    for (&(at, c), split) in chars.iter().zip(split) {
        if split {
            if kept_from < at {
                parts.push(&word[kept_from..at]);
            }
            kept_from = at + c.len_utf8();
            parts.push(&word[at..kept_from]);
        }
    }
    if kept_from < word.len() || parts.is_empty() {
        parts.push(&word[kept_from..]);
    }
    parts
}

/// Mark the punctuation to split off one stretch of a word that has no right-to-left letters. A
/// side is peeled when it is an edge of the word, or when the stretch holds a bracket.
fn mark_wrapping_punctuation(
    stretch: &[(usize, char)],
    at_word_start: bool,
    at_word_end: bool,
    split: &mut [bool],
) {
    let mut partner = vec![None; stretch.len()];
    let mut open: Vec<usize> = Vec::new();
    let mut has_bracket = false;
    for (i, &(_, c)) in stretch.iter().enumerate() {
        if closing_bracket(c).is_some() {
            open.push(i);
            has_bracket = true;
        } else if let Some(depth) = open
            .iter()
            .rposition(|&o| closing_bracket(stretch[o].1) == Some(c))
        {
            partner[i] = Some(open[depth]);
            partner[open[depth]] = Some(i);
            open.truncate(depth);
        } else {
            has_bracket |= matches!(c, ')' | ']' | '}' | '>' | '\u{00BB}');
        }
    }

    let peel_start = at_word_start || has_bracket;
    let peel_end = at_word_end || has_bracket;
    let (mut lo, mut hi) = (0, stretch.len());
    loop {
        let before = (lo, hi);
        if peel_start && lo < hi && is_word_punctuation(stretch[lo].1) {
            match partner[lo] {
                None => {
                    split[lo] = true;
                    lo += 1;
                }
                Some(other) if other + 1 == hi => {
                    split[lo] = true;
                    split[other] = true;
                    lo += 1;
                    hi -= 1;
                }
                Some(_) => {}
            }
        }
        if peel_end
            && lo < hi
            && is_word_punctuation(stretch[hi - 1].1)
            && partner[hi - 1].is_none()
        {
            split[hi - 1] = true;
            hi -= 1;
        }
        if before == (lo, hi) {
            break;
        }
    }
}

fn is_word_punctuation(c: char) -> bool {
    closing_bracket(c).is_some()
        || matches!(
            c,
            ')' | ']'
                | '}'
                | '>'
                | '"'
                | '\''
                | ','
                | ':'
                | ';'
                | '.'
                | '!'
                | '?'
                | '\u{060C}'
                | '\u{061B}'
                | '\u{061F}'
                | '\u{00BB}'
                | '\u{2018}'
                | '\u{2019}'
                | '\u{201C}'
                | '\u{201D}'
                | '\u{2026}'
        )
}

fn closing_bracket(c: char) -> Option<char> {
    match c {
        '(' => Some(')'),
        '[' => Some(']'),
        '{' => Some('}'),
        '<' => Some('>'),
        '\u{00AB}' => Some('\u{00BB}'),
        _ => None,
    }
}

/// Whether a part must keep its own left-to-right order inside an RTL line: a URL, or Latin text
/// that opens with a bracket it did not lose, such as `(a)(b)`.
fn pdf_is_ltr_atom(part: &str) -> bool {
    pdf_looks_like_url(part)
        || (part.starts_with(|c: char| closing_bracket(c).is_some())
            && part.chars().any(char::is_alphanumeric)
            && !bidi::contains_rtl_char(part))
}

fn shaped_text_width(text: &str, style: PdfInlineStyle) -> Option<f32> {
    let family = if style.code { MONO_FAMILY } else { SANS_FAMILY };
    let weight = if style.bold { "bold" } else { "normal" };
    let fstyle = if style.italic && !style.code {
        "italic"
    } else {
        "normal"
    };
    let svg = format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="4000" height="100"><text x="0" y="60" font-family="{family}" font-size="{:.2}" font-weight="{weight}" font-style="{fstyle}" xml:space="preserve">{}</text></svg>"#,
        style.font_size,
        xml_escape(text)
    );
    // A non-ASCII probe picks the database with the Arabic and Hebrew fonts, which is the one the
    // finished page is rendered with.
    let opts = usvg::Options {
        fontdb: Arc::clone(shared_fontdb_for_svg("\u{0627}")),
        ..Default::default()
    };
    let tree = usvg::Tree::from_str(&svg, &opts).ok()?;
    tree.root().children().iter().find_map(|node| match node {
        usvg::Node::Text(text) => Some(text.bounding_box().width()),
        _ => None,
    })
}

fn is_zero_width_rtl_mark_or_control(ch: char) -> bool {
    matches!(
        ch as u32,
        0x0591..=0x05C7
            | 0x064B..=0x065F
            | 0x0670
            | 0x200E..=0x200F
            | 0x202A..=0x202E
            | 0x2066..=0x2069
    )
}

fn push_tokenized_words(
    text: &str,
    style: PdfInlineStyle,
    link_url: Option<&str>,
    out: &mut Vec<InlineAtom>,
) {
    let mut buf = String::new();
    let flush_buf = |buf: &mut String, out: &mut Vec<InlineAtom>| {
        if buf.is_empty() {
            return;
        }
        let s = std::mem::take(buf);
        let w = estimate_text_width(&s, style.font_size, style.bold, style.code);
        out.push(InlineAtom::Word {
            text: s,
            style,
            link_url: link_url.map(str::to_owned),
            width: w,
        });
    };

    for ch in text.chars() {
        if ch.is_whitespace() {
            flush_buf(&mut buf, out);
            let sp = " ".to_owned();
            let w = estimate_text_width(&sp, style.font_size, style.bold, style.code);
            out.push(InlineAtom::Word {
                text: sp,
                style,
                link_url: link_url.map(str::to_owned),
                width: w,
            });
        } else if is_cjk_breakable(ch) {
            flush_buf(&mut buf, out);
            let s = ch.to_string();
            let w = estimate_text_width(&s, style.font_size, style.bold, style.code);
            out.push(InlineAtom::Word {
                text: s,
                style,
                link_url: link_url.map(str::to_owned),
                width: w,
            });
        } else {
            buf.push(ch);
        }
    }
    flush_buf(&mut buf, out);
}

fn is_cjk_breakable(ch: char) -> bool {
    let u = ch as u32;
    matches!(
        u,
        0x2E80..=0x9FFF | 0xAC00..=0xD7AF | 0xF900..=0xFAFF | 0xFE30..=0xFE4F | 0xFF00..=0xFFEF
    )
}

fn estimate_text_width(text: &str, font_size: f32, bold: bool, mono: bool) -> f32 {
    if text.is_empty() {
        return 0.0;
    }
    if mono {
        let mut units = 0.0_f32;
        for ch in text.chars() {
            if is_zero_width_rtl_mark_or_control(ch) {
                continue;
            }
            units += if is_cjk_breakable(ch) { 1.05 } else { 0.56 };
        }
        return units * font_size;
    }
    let mut units = 0.0_f32;
    for ch in text.chars() {
        if is_zero_width_rtl_mark_or_control(ch) {
            continue;
        }
        units += match ch {
            ' ' => 0.28,
            'i' | 'l' | '!' | '|' | '.' | ',' | ':' | ';' | '\'' | '`' => 0.27,
            'f' | 'j' | 'r' | 't' | '(' | ')' | '[' | ']' | '{' | '}' | '/' | '\\' => 0.34,
            'I' | '-' | '"' => 0.36,
            'm' | 'w' | 'W' | 'M' | '@' | '%' => 0.84,
            'A'..='Z' => 0.66,
            '0'..='9' => 0.56,
            c if is_cjk_breakable(c) => 1.02,
            c if c.is_ascii() => 0.53,
            _ => 0.68,
        };
    }
    if bold {
        units *= 1.05;
    }
    units * font_size
}

fn distribute_pdf_column_widths(natural: &[f32], min_col: &[f32], avail_w: f32) -> Vec<f32> {
    if natural.is_empty() {
        return Vec::new();
    }
    let total_nat: f32 = natural.iter().sum();
    if total_nat <= avail_w {
        let extra = avail_w - total_nat;
        let denom = total_nat.max(1.0);
        natural.iter().map(|&w| w + extra * (w / denom)).collect()
    } else {
        let excess = total_nat - avail_w;
        let shrinkable: Vec<f32> = natural
            .iter()
            .zip(min_col.iter())
            .map(|(&n, &m)| (n - m).max(0.0))
            .collect();
        let total_shrinkable: f32 = shrinkable.iter().sum();
        if total_shrinkable >= excess && total_shrinkable > 0.0 {
            let ratio = (excess / total_shrinkable).min(1.0);
            natural
                .iter()
                .zip(shrinkable.iter())
                .map(|(&n, &s)| n - s * ratio)
                .collect()
        } else {
            let scale = (avail_w / total_nat.max(1.0)).max(0.1);
            natural.iter().map(|&w| w * scale).collect()
        }
    }
}

// ---------------------------------------------------------------------------
// Vector SVG Math Layout (reusing `preview::math::parse_math` AST)
// ---------------------------------------------------------------------------

struct SvgMathBox {
    width: f32,
    ascent: f32,
    descent: f32,
    svg: String,
}

impl SvgMathBox {
    fn height(&self) -> f32 {
        (self.ascent + self.descent).max(1.0)
    }

    fn empty(fs: f32) -> Self {
        Self {
            width: 0.0,
            ascent: fs * 0.72,
            descent: fs * 0.22,
            svg: String::new(),
        }
    }

    fn push_child(&mut self, child: SvgMathBox, dx: f32, dy: f32) {
        if child.svg.is_empty() {
            return;
        }
        if dx.abs() < 1e-3 && dy.abs() < 1e-3 {
            self.svg.push_str(&child.svg);
        } else {
            let _ = write!(
                self.svg,
                r#"<g transform="translate({dx:.2},{dy:.2})">{}</g>"#,
                child.svg
            );
        }
    }
}

#[derive(Clone, Copy)]
struct SvgMathEnv {
    font_size: f32,
    display: bool,
    style: MathFontStyle,
    color: Color32,
}

impl SvgMathEnv {
    fn axis(self) -> f32 {
        self.font_size * 0.28
    }
    fn rule(self) -> f32 {
        (self.font_size * 0.062).max(0.75)
    }
    fn script(self) -> Self {
        Self {
            font_size: (self.font_size * 0.70).max(7.0),
            display: false,
            ..self
        }
    }
    fn frac_child(self, force_display: Option<bool>) -> Self {
        let scale = if force_display.unwrap_or(self.display) {
            0.90
        } else {
            0.76
        };
        Self {
            font_size: (self.font_size * scale).max(7.0),
            display: false,
            ..self
        }
    }
}

fn layout_svg_math(
    latex: &str,
    font_size: f32,
    display: bool,
    color: Color32,
) -> SvgMathBox {
    let nodes = parse_math(latex);
    let env = SvgMathEnv {
        font_size: font_size.max(7.0),
        display,
        style: MathFontStyle::Normal,
        color,
    };
    layout_svg_math_row(&nodes, env)
}

fn svg_math_atom_kind(node: &MathNode) -> MathAtomKind {
    match node {
        MathNode::Symbol { kind, .. } | MathNode::Text { kind, .. } => *kind,
        MathNode::Scripts { base, .. } => svg_math_atom_kind(base),
        MathNode::BigOp { .. } => MathAtomKind::Operator,
        _ => MathAtomKind::Ordinary,
    }
}

fn svg_math_text(
    text: &str,
    font_size: f32,
    italic: bool,
    bold: bool,
    mono: bool,
    color: Color32,
) -> SvgMathBox {
    if text.is_empty() {
        return SvgMathBox::empty(font_size);
    }
    let w = estimate_text_width(text, font_size, bold, mono)
        + if italic { font_size * 0.06 } else { 0.0 };
    let ascent = font_size * 0.80;
    let descent = font_size * 0.24;
    let family = if mono { MONO_FAMILY } else { MATH_FAMILY };
    let fstyle = if italic { "italic" } else { "normal" };
    let fweight = if bold { "bold" } else { "normal" };
    let fill = color_hex(color);
    let svg = format!(
        "<text x=\"0\" y=\"0\" font-family=\"{family}\" font-size=\"{font_size:.2}\" font-style=\"{fstyle}\" font-weight=\"{fweight}\" fill=\"{fill}\" xml:space=\"preserve\">{}</text>",
        xml_escape(text)
    );
    SvgMathBox {
        width: w,
        ascent,
        descent,
        svg,
    }
}

fn layout_svg_math_row(nodes: &[MathNode], env: SvgMathEnv) -> SvgMathBox {
    if nodes.is_empty() {
        return SvgMathBox::empty(env.font_size);
    }
    let mut out = SvgMathBox {
        width: 0.0,
        ascent: env.font_size * 0.65,
        descent: env.font_size * 0.20,
        svg: String::new(),
    };
    let mut x = 0.0_f32;
    let mut prev_kind: Option<MathAtomKind> = None;

    for (idx, node) in nodes.iter().enumerate() {
        if let MathNode::Space(em) = node {
            x = (x + em * env.font_size).max(0.0);
            continue;
        }
        let mut kind = svg_math_atom_kind(node);
        if kind == MathAtomKind::Operator
            && !matches!(node, MathNode::BigOp { .. } | MathNode::Text { .. })
            && matches!(
                prev_kind,
                None | Some(
                    MathAtomKind::Open
                        | MathAtomKind::Operator
                        | MathAtomKind::Relation
                        | MathAtomKind::Punct
                )
            )
        {
            kind = MathAtomKind::Ordinary;
        }
        if let Some(pk) = prev_kind {
            let space_em = match (pk, kind) {
                (MathAtomKind::Relation, _) | (_, MathAtomKind::Relation) => 0.26,
                (MathAtomKind::Operator, _) | (_, MathAtomKind::Operator) => 0.20,
                (MathAtomKind::Punct, _) => 0.18,
                _ => 0.0,
            };
            x += space_em * env.font_size;
        }

        let child = layout_svg_math_node(node, env);
        out.ascent = out.ascent.max(child.ascent);
        out.descent = out.descent.max(child.descent);
        let cw = child.width;
        out.push_child(child, x, 0.0);
        x += cw;

        if matches!(
            node,
            MathNode::Text {
                kind: MathAtomKind::Operator,
                ..
            }
        ) && let Some(next) = nodes.get(idx + 1)
            && matches!(svg_math_atom_kind(next), MathAtomKind::Ordinary)
        {
            x += 0.14 * env.font_size;
        }
        prev_kind = Some(kind);
    }

    out.width = x;
    out
}

fn layout_svg_math_node(node: &MathNode, env: SvgMathEnv) -> SvgMathBox {
    match node {
        MathNode::Symbol {
            text,
            italic_if_normal,
            ..
        } => {
            let transformed = transform_styled_text(text, env.style);
            let italic = match env.style {
                MathFontStyle::Normal => *italic_if_normal,
                MathFontStyle::Italic => true,
                _ => false,
            };
            let bold = env.style == MathFontStyle::Bold;
            let mono = env.style == MathFontStyle::Mono;
            svg_math_text(&transformed, env.font_size, italic, bold, mono, env.color)
        }
        MathNode::Text { text, .. } => svg_math_text(
            text,
            env.font_size,
            env.style == MathFontStyle::Italic,
            env.style == MathFontStyle::Bold,
            env.style == MathFontStyle::Mono,
            env.color,
        ),
        MathNode::Row(children) => layout_svg_math_row(children, env),
        MathNode::Space(em) => SvgMathBox {
            width: (em * env.font_size).max(0.0),
            ascent: env.font_size * 0.65,
            descent: env.font_size * 0.20,
            svg: String::new(),
        },
        MathNode::Phantom(body) => {
            let b = layout_svg_math_row(body, env);
            SvgMathBox {
                width: b.width,
                ascent: b.ascent,
                descent: b.descent,
                svg: String::new(),
            }
        }
        MathNode::Styled { style, body } => layout_svg_math_row(
            body,
            SvgMathEnv {
                style: *style,
                ..env
            },
        ),
        MathNode::Colored { color, body } => layout_svg_math_row(
            body,
            SvgMathEnv {
                color: *color,
                ..env
            },
        ),
        MathNode::Frac {
            num,
            den,
            has_bar,
            force_display,
        } => {
            let cenv = env.frac_child(*force_display);
            let nb = layout_svg_math_row(num, cenv);
            let db = layout_svg_math_row(den, cenv);
            let axis = env.axis();
            let gap = (env.font_size * 0.14).max(1.8);
            let side = (env.font_size * 0.14).max(1.8);
            let inner_w = nb.width.max(db.width);
            let total_w = inner_w + side * 2.0;
            let num_y = -axis - gap - nb.descent;
            let den_y = -axis + gap + db.ascent;
            let ascent = (axis + gap + nb.height()).max(env.font_size * 0.75);
            let descent = (gap + db.height() - axis).max(env.font_size * 0.25);

            let mut out = SvgMathBox {
                width: total_w,
                ascent,
                descent,
                svg: String::new(),
            };
            let nx = side + (inner_w - nb.width) * 0.5;
            let dx = side + (inner_w - db.width) * 0.5;
            out.push_child(nb, nx, num_y);
            out.push_child(db, dx, den_y);
            if *has_bar {
                let _ = write!(
                    out.svg,
                    r#"<line x1="{:.2}" y1="{:.2}" x2="{:.2}" y2="{:.2}" stroke="{}" stroke-width="{:.2}"/>"#,
                    side * 0.5,
                    -axis,
                    total_w - side * 0.5,
                    -axis,
                    color_hex(env.color),
                    env.rule()
                );
            }
            out
        }
        MathNode::Sqrt { index, body } => {
            let bb = layout_svg_math_row(body, env);
            let rule = env.rule();
            let top_pad = (env.font_size * 0.16).max(2.0);
            let right_pad = (env.font_size * 0.12).max(1.8);
            let hook_w = (env.font_size * 0.58).max(6.5);
            let top_y = -(bb.ascent + top_pad);
            let bot_y = bb.descent + rule * 0.5;

            let (idx_opt, idx_extra) = if let Some(idx_nodes) = index {
                let ib = layout_svg_math_row(
                    idx_nodes,
                    SvgMathEnv {
                        font_size: (env.font_size * 0.58).max(6.5),
                        display: false,
                        ..env
                    },
                );
                let extra = (ib.width - hook_w * 0.45).max(0.0);
                (Some(ib), extra)
            } else {
                (None, 0.0)
            };

            let rad_x = idx_extra;
            let body_x = rad_x + hook_w;
            let total_w = body_x + bb.width + right_pad;
            let mut ascent = -top_y + rule;
            let descent = bot_y + rule * 0.5;

            let mut out = SvgMathBox {
                width: total_w,
                ascent,
                descent,
                svg: String::new(),
            };
            if let Some(ib) = idx_opt {
                let iy = (top_y + bot_y) * 0.48 - ib.descent - env.font_size * 0.08;
                ascent = ascent.max(-(iy - ib.ascent));
                let ix = (rad_x + hook_w * 0.45 - ib.width).max(0.0);
                out.push_child(ib, ix, iy);
                out.ascent = ascent;
            }
            let hy = top_y + (bot_y - top_y) * 0.56;
            let _ = write!(
                out.svg,
                r#"<polyline points="{:.2},{:.2} {:.2},{:.2} {:.2},{:.2} {:.2},{:.2} {:.2},{:.2}" fill="none" stroke="{}" stroke-width="{rule:.2}" stroke-linejoin="round"/>"#,
                rad_x,
                hy + env.font_size * 0.06,
                rad_x + hook_w * 0.18,
                hy,
                rad_x + hook_w * 0.44,
                bot_y,
                rad_x + hook_w * 0.92,
                top_y,
                total_w,
                top_y,
                color_hex(env.color)
            );
            out.push_child(bb, body_x, 0.0);
            out
        }
        MathNode::BigOp {
            symbol,
            is_text_op,
            ..
        } => {
            let scale = if *is_text_op {
                1.0
            } else if env.display {
                1.52
            } else {
                1.16
            };
            let op_size = (env.font_size * scale).max(8.5);
            let raw = svg_math_text(symbol, op_size, false, false, false, env.color);
            if *is_text_op {
                return raw;
            }
            let mid = (raw.descent - raw.ascent) * 0.5;
            let dy = -env.axis() - mid;
            let mut out = SvgMathBox {
                width: raw.width + env.font_size * 0.08,
                ascent: (raw.ascent - dy).max(env.font_size * 0.72),
                descent: (raw.descent + dy).max(env.font_size * 0.25),
                svg: String::new(),
            };
            out.push_child(raw, env.font_size * 0.04, dy);
            out
        }
        MathNode::Scripts {
            base,
            sub,
            sup,
            limits,
        } => {
            let above_below = match base.as_ref() {
                MathNode::BigOp {
                    default_limits_above_below,
                    ..
                } => match limits {
                    LimitsMode::Limits => true,
                    LimitsMode::NoLimits => false,
                    LimitsMode::Auto => env.display && *default_limits_above_below,
                },
                MathNode::Accent {
                    kind: AccentKind::Overbrace | AccentKind::Underbrace,
                    ..
                } => true,
                _ => *limits == LimitsMode::Limits,
            };

            let base_box = layout_svg_math_node(base, env);
            let senv = env.script();
            let sub_box = sub.as_deref().map(|s| layout_svg_math_row(s, senv));
            let sup_box = sup.as_deref().map(|s| layout_svg_math_row(s, senv));

            if above_below {
                let gap = (env.font_size * 0.12).max(1.4);
                let max_w = base_box
                    .width
                    .max(sub_box.as_ref().map_or(0.0, |b| b.width))
                    .max(sup_box.as_ref().map_or(0.0, |b| b.width));
                let mut ascent = base_box.ascent;
                let mut descent = base_box.descent;
                let base_top = -base_box.ascent;
                let base_bot = base_box.descent;
                let bx = (max_w - base_box.width) * 0.5;
                let mut out = SvgMathBox {
                    width: max_w,
                    ascent,
                    descent,
                    svg: String::new(),
                };
                out.push_child(base_box, bx, 0.0);
                if let Some(sb) = sup_box {
                    let sy = base_top - gap - sb.descent;
                    ascent = ascent.max(-(sy - sb.ascent));
                    let sx = (max_w - sb.width) * 0.5;
                    out.push_child(sb, sx, sy);
                }
                if let Some(sb) = sub_box {
                    let by = base_bot + gap + sb.ascent;
                    descent = descent.max(by + sb.descent);
                    let sx = (max_w - sb.width) * 0.5;
                    out.push_child(sb, sx, by);
                }
                out.ascent = ascent;
                out.descent = descent;
                return out;
            }

            let script_x = base_box.width + env.font_size * 0.04;
            let mut sup_y = sup_box
                .as_ref()
                .map(|sb| -((base_box.ascent * 0.52 + sb.descent).max(env.font_size * 0.42)));
            let mut sub_y = sub_box
                .as_ref()
                .map(|sb| (base_box.descent * 0.35 + sb.ascent * 0.52).max(env.font_size * 0.24));

            if let (Some(sy), Some(by), Some(sup_b), Some(sub_b)) =
                (&mut sup_y, &mut sub_y, &sup_box, &sub_box)
            {
                let min_gap = (env.font_size * 0.10).max(1.2);
                let cur_gap = (*by - sub_b.ascent) - (*sy + sup_b.descent);
                if cur_gap < min_gap {
                    let push = (min_gap - cur_gap) * 0.5;
                    *sy -= push;
                    *by += push;
                }
            }

            let mut ascent = base_box.ascent;
            let mut descent = base_box.descent;
            let mut max_sw = 0.0_f32;
            if let (Some(sy), Some(sb)) = (sup_y, &sup_box) {
                ascent = ascent.max(-(sy - sb.ascent));
                max_sw = max_sw.max(sb.width);
            }
            if let (Some(by), Some(sb)) = (sub_y, &sub_box) {
                descent = descent.max(by + sb.descent);
                max_sw = max_sw.max(sb.width);
            }

            let mut out = SvgMathBox {
                width: script_x + max_sw,
                ascent,
                descent,
                svg: String::new(),
            };
            out.push_child(base_box, 0.0, 0.0);
            if let (Some(sy), Some(sb)) = (sup_y, sup_box) {
                out.push_child(sb, script_x, sy);
            }
            if let (Some(by), Some(sb)) = (sub_y, sub_box) {
                out.push_child(sb, script_x, by);
            }
            out
        }
        MathNode::Accent { kind, body } => layout_svg_math_accent(*kind, body, env),
        MathNode::Stack { base, over, under } => {
            let bb = layout_svg_math_row(base, env);
            let senv = env.script();
            let ob = over.as_deref().map(|o| layout_svg_math_row(o, senv));
            let ub = under.as_deref().map(|u| layout_svg_math_row(u, senv));
            let gap = (env.font_size * 0.12).max(1.4);
            let max_w = bb
                .width
                .max(ob.as_ref().map_or(0.0, |b| b.width))
                .max(ub.as_ref().map_or(0.0, |b| b.width));
            let mut ascent = bb.ascent;
            let mut descent = bb.descent;
            let btop = -bb.ascent;
            let bbot = bb.descent;
            let bx = (max_w - bb.width) * 0.5;
            let mut out = SvgMathBox {
                width: max_w,
                ascent,
                descent,
                svg: String::new(),
            };
            out.push_child(bb, bx, 0.0);
            if let Some(o) = ob {
                let oy = btop - gap - o.descent;
                ascent = ascent.max(-(oy - o.ascent));
                let ox = (max_w - o.width) * 0.5;
                out.push_child(o, ox, oy);
            }
            if let Some(u) = ub {
                let uy = bbot + gap + u.ascent;
                descent = descent.max(uy + u.descent);
                let ux = (max_w - u.width) * 0.5;
                out.push_child(u, ux, uy);
            }
            out.ascent = ascent;
            out.descent = descent;
            out
        }
        MathNode::Delimited { left, right, body } => {
            let inner = layout_svg_math_row(body, env);
            wrap_svg_math_delimiters(inner, *left, *right, env)
        }
        MathNode::Matrix {
            rows,
            col_aligns,
            left,
            right,
            row_gap_em,
            col_gap_em,
            small,
        } => {
            if rows.is_empty() {
                return SvgMathBox::empty(env.font_size);
            }
            let cenv = SvgMathEnv {
                font_size: if *small {
                    (env.font_size * 0.78).max(7.0)
                } else {
                    env.font_size
                },
                display: false,
                ..env
            };
            let num_cols = rows.iter().map(Vec::len).max().unwrap_or(0);
            let mut cell_boxes: Vec<Vec<SvgMathBox>> = Vec::with_capacity(rows.len());
            let mut col_widths = vec![0.0_f32; num_cols];
            let mut row_asc = vec![cenv.font_size * 0.65; rows.len()];
            let mut row_desc = vec![cenv.font_size * 0.20; rows.len()];

            for (r, row) in rows.iter().enumerate() {
                let mut rboxes = Vec::with_capacity(row.len());
                for (c, cell) in row.iter().enumerate() {
                    let b = layout_svg_math_row(cell, cenv);
                    col_widths[c] = col_widths[c].max(b.width);
                    row_asc[r] = row_asc[r].max(b.ascent);
                    row_desc[r] = row_desc[r].max(b.descent);
                    rboxes.push(b);
                }
                cell_boxes.push(rboxes);
            }

            let row_gap = row_gap_em * cenv.font_size;
            let col_gap = col_gap_em * cenv.font_size;
            let total_w: f32 =
                col_widths.iter().sum::<f32>() + col_gap * (num_cols.saturating_sub(1) as f32);
            let total_h: f32 = (0..rows.len())
                .map(|r| row_asc[r] + row_desc[r])
                .sum::<f32>()
                + row_gap * (rows.len().saturating_sub(1) as f32);

            let axis = env.axis();
            let ascent = total_h * 0.5 + axis;
            let descent = (total_h * 0.5 - axis).max(env.font_size * 0.25);
            let mut inner = SvgMathBox {
                width: total_w,
                ascent,
                descent,
                svg: String::new(),
            };

            let mut cur_y = -ascent;
            for (r, rboxes) in cell_boxes.into_iter().enumerate() {
                let by = cur_y + row_asc[r];
                let mut cur_x = 0.0_f32;
                for (c, b) in rboxes.into_iter().enumerate() {
                    let cw = col_widths[c];
                    let align = col_aligns.get(c).copied().unwrap_or(MatrixAlign::Center);
                    let dx = match align {
                        MatrixAlign::Left => cur_x,
                        MatrixAlign::Center => cur_x + (cw - b.width) * 0.5,
                        MatrixAlign::Right => cur_x + (cw - b.width),
                    };
                    inner.push_child(b, dx, by);
                    cur_x += cw + col_gap;
                }
                cur_y += row_asc[r] + row_desc[r] + row_gap;
            }

            wrap_svg_math_delimiters(inner, *left, *right, env)
        }
    }
}

fn layout_svg_math_accent(kind: AccentKind, body: &[MathNode], env: SvgMathEnv) -> SvgMathBox {
    let bb = layout_svg_math_row(body, env);
    let w = bb.width.max(env.font_size * 0.45);
    let rule = env.rule();
    let gap = (env.font_size * 0.10).max(1.3);
    let top_y = -bb.ascent - gap;
    let bot_y = bb.descent + gap;
    let col = color_hex(env.color);

    let mut out = SvgMathBox {
        width: w,
        ascent: bb.ascent,
        descent: bb.descent,
        svg: String::new(),
    };
    let bx = (w - bb.width) * 0.5;
    out.push_child(bb, bx, 0.0);

    match kind {
        AccentKind::Bar | AccentKind::Overline => {
            let inset = if kind == AccentKind::Bar { w * 0.12 } else { 0.0 };
            let _ = write!(
                out.svg,
                r#"<line x1="{inset:.2}" y1="{top_y:.2}" x2="{:.2}" y2="{top_y:.2}" stroke="{col}" stroke-width="{rule:.2}"/>"#,
                w - inset
            );
            out.ascent = out.ascent.max(-top_y + rule * 1.2);
        }
        AccentKind::Underline => {
            let _ = write!(
                out.svg,
                r#"<line x1="0" y1="{bot_y:.2}" x2="{w:.2}" y2="{bot_y:.2}" stroke="{col}" stroke-width="{rule:.2}"/>"#
            );
            out.descent = out.descent.max(bot_y + rule * 1.2);
        }
        AccentKind::Hat | AccentKind::WideHat => {
            let h = (env.font_size * 0.22).max(2.5);
            let span = if kind == AccentKind::Hat {
                w.min(env.font_size * 0.65)
            } else {
                w
            };
            let x0 = (w - span) * 0.5;
            let _ = write!(
                out.svg,
                r#"<polyline points="{x0:.2},{top_y:.2} {:.2},{:.2} {:.2},{top_y:.2}" fill="none" stroke="{col}" stroke-width="{rule:.2}"/>"#,
                w * 0.5,
                top_y - h,
                x0 + span
            );
            out.ascent = out.ascent.max(-(top_y - h) + rule);
        }
        AccentKind::Check => {
            let h = (env.font_size * 0.20).max(2.5);
            let span = w.min(env.font_size * 0.60);
            let x0 = (w - span) * 0.5;
            let _ = write!(
                out.svg,
                r#"<polyline points="{x0:.2},{:.2} {:.2},{top_y:.2} {:.2},{:.2}" fill="none" stroke="{col}" stroke-width="{rule:.2}"/>"#,
                top_y - h,
                w * 0.5,
                x0 + span,
                top_y - h
            );
            out.ascent = out.ascent.max(-(top_y - h) + rule);
        }
        AccentKind::Breve | AccentKind::Tilde | AccentKind::WideTilde => {
            let amp = (env.font_size * 0.10).max(1.3);
            let span = if kind == AccentKind::WideTilde {
                w
            } else {
                w.min(env.font_size * 0.65)
            };
            let x0 = (w - span) * 0.5;
            let mid_y = top_y - amp;
            let mut pts = String::new();
            for i in 0..=10 {
                let t = i as f32 / 10.0;
                let y = if kind == AccentKind::Breve {
                    let u = 2.0 * t - 1.0;
                    top_y - amp * 1.6 * u * u
                } else {
                    mid_y - amp * (t * std::f32::consts::TAU).sin()
                };
                if i > 0 {
                    pts.push(' ');
                }
                let _ = write!(pts, "{:.2},{:.2}", x0 + span * t, y);
            }
            let _ = write!(
                out.svg,
                r#"<polyline points="{pts}" fill="none" stroke="{col}" stroke-width="{rule:.2}"/>"#
            );
            out.ascent = out.ascent.max(-(mid_y - amp) + rule);
        }
        AccentKind::Vec | AccentKind::OverRightArrow | AccentKind::OverLeftArrow => {
            let ay = top_y - env.font_size * 0.08;
            let head = (env.font_size * 0.16).max(2.0);
            let _ = write!(
                out.svg,
                r#"<line x1="0" y1="{ay:.2}" x2="{w:.2}" y2="{ay:.2}" stroke="{col}" stroke-width="{rule:.2}"/>"#
            );
            if kind == AccentKind::OverLeftArrow {
                let _ = write!(
                    out.svg,
                    r#"<polyline points="{head:.2},{:.2} 0,{ay:.2} {head:.2},{:.2}" fill="none" stroke="{col}" stroke-width="{rule:.2}"/>"#,
                    ay - head * 0.75,
                    ay + head * 0.75
                );
            } else {
                let _ = write!(
                    out.svg,
                    r#"<polyline points="{:.2},{:.2} {w:.2},{ay:.2} {:.2},{:.2}" fill="none" stroke="{col}" stroke-width="{rule:.2}"/>"#,
                    w - head,
                    ay - head * 0.75,
                    w - head,
                    ay + head * 0.75
                );
            }
            out.ascent = out.ascent.max(-(ay - head) + rule);
        }
        AccentKind::Dot => {
            let r = (env.font_size * 0.075).max(1.0);
            let cy = top_y - r;
            let _ = write!(
                out.svg,
                r#"<circle cx="{:.2}" cy="{cy:.2}" r="{r:.2}" fill="{col}"/>"#,
                w * 0.5
            );
            out.ascent = out.ascent.max(-(cy - r) + 1.0);
        }
        AccentKind::DDot => {
            let r = (env.font_size * 0.075).max(1.0);
            let cy = top_y - r;
            let dx = (env.font_size * 0.14).max(1.8);
            let _ = write!(
                out.svg,
                r#"<circle cx="{:.2}" cy="{cy:.2}" r="{r:.2}" fill="{col}"/><circle cx="{:.2}" cy="{cy:.2}" r="{r:.2}" fill="{col}"/>"#,
                w * 0.5 - dx,
                w * 0.5 + dx
            );
            out.ascent = out.ascent.max(-(cy - r) + 1.0);
        }
        AccentKind::Overbrace | AccentKind::Underbrace => {
            let bh = (env.font_size * 0.28).max(3.2);
            let (edge_y, tip_y) = if kind == AccentKind::Overbrace {
                out.ascent = out.ascent.max(-(top_y - bh) + rule);
                (top_y, top_y - bh)
            } else {
                out.descent = out.descent.max(bot_y + bh + rule);
                (bot_y, bot_y + bh)
            };
            let mx = w * 0.5;
            let my = (edge_y + tip_y) * 0.5;
            let r = (w * 0.12).min(bh).max(1.6);
            let _ = write!(
                out.svg,
                r#"<polyline points="0,{edge_y:.2} {:.2},{my:.2} {:.2},{my:.2} {mx:.2},{tip_y:.2} {:.2},{my:.2} {:.2},{my:.2} {w:.2},{edge_y:.2}" fill="none" stroke="{col}" stroke-width="{rule:.2}"/>"#,
                r * 0.6,
                mx - r * 0.6,
                mx + r * 0.6,
                w - r * 0.6
            );
        }
        AccentKind::Cancel => {
            let _ = write!(
                out.svg,
                r#"<line x1="0" y1="{:.2}" x2="{w:.2}" y2="{:.2}" stroke="{col}" stroke-width="{rule:.2}"/>"#,
                out.descent, -out.ascent
            );
        }
    }
    out
}

fn wrap_svg_math_delimiters(
    inner: SvgMathBox,
    left: DelimKind,
    right: DelimKind,
    env: SvgMathEnv,
) -> SvgMathBox {
    if left == DelimKind::None && right == DelimKind::None {
        return inner;
    }
    let v_pad = (env.font_size * 0.08).max(1.2);
    let ascent = (inner.ascent + v_pad).max(env.font_size * 0.80);
    let descent = (inner.descent + v_pad).max(env.font_size * 0.25);
    let top_y = -ascent;
    let bot_y = descent;
    let h = bot_y - top_y;
    let sw = (env.font_size * 0.068).max(0.9);
    let col = color_hex(env.color);

    let lw = svg_delim_width(left, h, env.font_size);
    let rw = svg_delim_width(right, h, env.font_size);
    let gap = (env.font_size * 0.14).max(1.6);
    let lpad = if left != DelimKind::None { lw + gap } else { 0.0 };
    let rpad = if right != DelimKind::None { rw + gap } else { 0.0 };
    let total_w = lpad + inner.width + rpad;

    let mut out = SvgMathBox {
        width: total_w,
        ascent,
        descent,
        svg: String::new(),
    };
    if left != DelimKind::None {
        emit_svg_delim(&mut out.svg, left, 0.0, lw, top_y, bot_y, sw, &col);
    }
    let iw = inner.width;
    out.push_child(inner, lpad, 0.0);
    if right != DelimKind::None {
        emit_svg_delim(&mut out.svg, right, lpad + iw + gap, rw, top_y, bot_y, sw, &col);
    }
    out
}

fn svg_delim_width(kind: DelimKind, height: f32, fs: f32) -> f32 {
    let base = (fs * 0.34).max(4.0);
    let scale = (height / (fs * 1.4)).clamp(1.0, 2.0);
    match kind {
        DelimKind::None => 0.0,
        DelimKind::Pipe => (fs * 0.22).max(2.6),
        DelimKind::DoublePipe => (fs * 0.36).max(4.6),
        DelimKind::LBrace | DelimKind::RBrace => base * (1.15 + 0.25 * (scale - 1.0)),
        _ => base * (0.95 + 0.22 * (scale - 1.0)),
    }
}

#[allow(clippy::too_many_arguments)]
fn emit_svg_delim(
    out: &mut String,
    kind: DelimKind,
    x0: f32,
    w: f32,
    top_y: f32,
    bot_y: f32,
    sw: f32,
    col: &str,
) {
    let mid_y = (top_y + bot_y) * 0.5;
    let x1 = x0 + w;
    let inset = w * 0.18;

    match kind {
        DelimKind::None => {}
        DelimKind::LParen | DelimKind::RParen => {
            let mut pts = String::new();
            for i in 0..=12 {
                let t = i as f32 / 12.0;
                let u = 2.0 * t - 1.0;
                let x = if kind == DelimKind::LParen {
                    x0 + inset + (w - 2.0 * inset) * (u * u)
                } else {
                    x1 - inset - (w - 2.0 * inset) * (u * u)
                };
                let y = top_y + (bot_y - top_y) * t;
                if i > 0 {
                    pts.push(' ');
                }
                let _ = write!(pts, "{x:.2},{y:.2}");
            }
            let _ = write!(
                out,
                r#"<polyline points="{pts}" fill="none" stroke="{col}" stroke-width="{sw:.2}"/>"#
            );
        }
        DelimKind::LBracket => {
            let _ = write!(
                out,
                r#"<polyline points="{:.2},{top_y:.2} {:.2},{top_y:.2} {:.2},{bot_y:.2} {:.2},{bot_y:.2}" fill="none" stroke="{col}" stroke-width="{sw:.2}"/>"#,
                x1 - inset * 0.5,
                x0 + inset,
                x0 + inset,
                x1 - inset * 0.5
            );
        }
        DelimKind::RBracket => {
            let _ = write!(
                out,
                r#"<polyline points="{:.2},{top_y:.2} {:.2},{top_y:.2} {:.2},{bot_y:.2} {:.2},{bot_y:.2}" fill="none" stroke="{col}" stroke-width="{sw:.2}"/>"#,
                x0 + inset * 0.5,
                x1 - inset,
                x1 - inset,
                x0 + inset * 0.5
            );
        }
        DelimKind::LFloor => {
            let _ = write!(
                out,
                r#"<polyline points="{:.2},{top_y:.2} {:.2},{bot_y:.2} {:.2},{bot_y:.2}" fill="none" stroke="{col}" stroke-width="{sw:.2}"/>"#,
                x0 + inset,
                x0 + inset,
                x1 - inset * 0.5
            );
        }
        DelimKind::RFloor => {
            let _ = write!(
                out,
                r#"<polyline points="{:.2},{top_y:.2} {:.2},{bot_y:.2} {:.2},{bot_y:.2}" fill="none" stroke="{col}" stroke-width="{sw:.2}"/>"#,
                x1 - inset,
                x1 - inset,
                x0 + inset * 0.5
            );
        }
        DelimKind::LCeil => {
            let _ = write!(
                out,
                r#"<polyline points="{:.2},{top_y:.2} {:.2},{top_y:.2} {:.2},{bot_y:.2}" fill="none" stroke="{col}" stroke-width="{sw:.2}"/>"#,
                x1 - inset * 0.5,
                x0 + inset,
                x0 + inset
            );
        }
        DelimKind::RCeil => {
            let _ = write!(
                out,
                r#"<polyline points="{:.2},{top_y:.2} {:.2},{top_y:.2} {:.2},{bot_y:.2}" fill="none" stroke="{col}" stroke-width="{sw:.2}"/>"#,
                x0 + inset * 0.5,
                x1 - inset,
                x1 - inset
            );
        }
        DelimKind::LBrace => {
            let mx = x0 + w * 0.52;
            let r = (w * 0.42).min((bot_y - top_y) * 0.18).max(1.6);
            let _ = write!(
                out,
                r#"<polyline points="{:.2},{top_y:.2} {mx:.2},{:.2} {mx:.2},{:.2} {:.2},{mid_y:.2} {mx:.2},{:.2} {mx:.2},{:.2} {:.2},{bot_y:.2}" fill="none" stroke="{col}" stroke-width="{sw:.2}"/>"#,
                x1 - inset * 0.3,
                top_y + r * 0.65,
                mid_y - r * 0.75,
                x0 + inset * 0.3,
                mid_y + r * 0.75,
                bot_y - r * 0.65,
                x1 - inset * 0.3
            );
        }
        DelimKind::RBrace => {
            let mx = x0 + w * 0.48;
            let r = (w * 0.42).min((bot_y - top_y) * 0.18).max(1.6);
            let _ = write!(
                out,
                r#"<polyline points="{:.2},{top_y:.2} {mx:.2},{:.2} {mx:.2},{:.2} {:.2},{mid_y:.2} {mx:.2},{:.2} {mx:.2},{:.2} {:.2},{bot_y:.2}" fill="none" stroke="{col}" stroke-width="{sw:.2}"/>"#,
                x0 + inset * 0.3,
                top_y + r * 0.65,
                mid_y - r * 0.75,
                x1 - inset * 0.3,
                mid_y + r * 0.75,
                bot_y - r * 0.65,
                x0 + inset * 0.3
            );
        }
        DelimKind::Pipe => {
            let cx = x0 + w * 0.5;
            let _ = write!(
                out,
                r#"<line x1="{cx:.2}" y1="{top_y:.2}" x2="{cx:.2}" y2="{bot_y:.2}" stroke="{col}" stroke-width="{sw:.2}"/>"#
            );
        }
        DelimKind::DoublePipe => {
            let cx = x0 + w * 0.5;
            let dx = (w * 0.22).max(1.2);
            let _ = write!(
                out,
                r#"<line x1="{:.2}" y1="{top_y:.2}" x2="{:.2}" y2="{bot_y:.2}" stroke="{col}" stroke-width="{sw:.2}"/><line x1="{:.2}" y1="{top_y:.2}" x2="{:.2}" y2="{bot_y:.2}" stroke="{col}" stroke-width="{sw:.2}"/>"#,
                cx - dx,
                cx - dx,
                cx + dx,
                cx + dx
            );
        }
        DelimKind::LAngle => {
            let _ = write!(
                out,
                r#"<polyline points="{:.2},{top_y:.2} {:.2},{mid_y:.2} {:.2},{bot_y:.2}" fill="none" stroke="{col}" stroke-width="{sw:.2}"/>"#,
                x1 - inset * 0.5,
                x0 + inset * 0.5,
                x1 - inset * 0.5
            );
        }
        DelimKind::RAngle => {
            let _ = write!(
                out,
                r#"<polyline points="{:.2},{top_y:.2} {:.2},{mid_y:.2} {:.2},{bot_y:.2}" fill="none" stroke="{col}" stroke-width="{sw:.2}"/>"#,
                x0 + inset * 0.5,
                x1 - inset * 0.5,
                x0 + inset * 0.5
            );
        }
        DelimKind::Slash => {
            let _ = write!(
                out,
                r#"<line x1="{:.2}" y1="{bot_y:.2}" x2="{:.2}" y2="{top_y:.2}" stroke="{col}" stroke-width="{sw:.2}"/>"#,
                x0 + inset,
                x1 - inset
            );
        }
        DelimKind::Backslash => {
            let _ = write!(
                out,
                r#"<line x1="{:.2}" y1="{top_y:.2}" x2="{:.2}" y2="{bot_y:.2}" stroke="{col}" stroke-width="{sw:.2}"/>"#,
                x0 + inset,
                x1 - inset
            );
        }
    }
}

// ---------------------------------------------------------------------------
// SVG & Local Image Embedding Helpers
// ---------------------------------------------------------------------------

fn probe_svg_dimensions(svg: &str) -> Option<(f32, f32)> {
    let tag_end = svg.find('>')?;
    let header = &svg[..tag_end];
    if let Some(vb) = extract_xml_attr(header, "viewBox") {
        let nums: Vec<f32> = vb
            .split(|c: char| c.is_whitespace() || c == ',')
            .filter(|s| !s.is_empty())
            .filter_map(|s| s.parse::<f32>().ok())
            .collect();
        if nums.len() == 4 && nums[2] > 0.0 && nums[3] > 0.0 {
            return Some((nums[2], nums[3]));
        }
    }
    let w = extract_xml_attr(header, "width")
        .and_then(|s| s.trim_end_matches("px").parse::<f32>().ok());
    let h = extract_xml_attr(header, "height")
        .and_then(|s| s.trim_end_matches("px").parse::<f32>().ok());
    match (w, h) {
        (Some(w), Some(h)) if w > 0.0 && h > 0.0 => Some((w, h)),
        _ => None,
    }
}

fn extract_xml_attr<'a>(tag: &'a str, name: &str) -> Option<&'a str> {
    let needle = format!("{name}=\"");
    let start = tag.find(&needle)? + needle.len();
    let end = tag[start..].find('"')?;
    Some(&tag[start..start + end])
}

fn decode_rgba_overlay(raw: &[u8]) -> Option<(OverlaySource, f32, f32)> {
    let dyn_img = image::load_from_memory(raw).ok()?;
    let rgba = dyn_img.to_rgba8();
    let (w, h) = (rgba.width(), rgba.height());
    if w == 0 || h == 0 {
        return None;
    }
    let premul_rgba = premultiply_rgba(rgba.as_raw());
    Some((
        OverlaySource::Rgba {
            width: w,
            height: h,
            premul_rgba,
        },
        w as f32,
        h as f32,
    ))
}

fn load_image_overlay(url: &str, base_dir: Option<&Path>) -> Option<(OverlaySource, f32, f32)> {
    let trimmed = url.trim();
    if trimmed.is_empty()
        || trimmed.starts_with("http://")
        || trimmed.starts_with("https://")
    {
        return None;
    }

    if let Some(rest) = trimmed.strip_prefix("data:") {
        let (meta, payload) = rest.split_once(',')?;
        if !meta.contains(";base64") {
            return None;
        }
        let decoded = base64_decode(payload)?;
        if meta.contains("image/svg+xml") {
            let svg_str = std::str::from_utf8(&decoded).ok()?.to_owned();
            let (nw, nh) = probe_svg_dimensions(&svg_str).unwrap_or((400.0, 260.0));
            return Some((OverlaySource::Svg(svg_str), nw, nh));
        }
        return decode_rgba_overlay(&decoded);
    }

    let path = resolve_local_image_path(trimmed, base_dir)?;
    let raw = std::fs::read(&path).ok()?;
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase)
        .unwrap_or_default();

    if ext == "svg" {
        let svg_str = std::str::from_utf8(&raw).ok()?.to_owned();
        let (nw, nh) = probe_svg_dimensions(&svg_str).unwrap_or((400.0, 260.0));
        return Some((OverlaySource::Svg(svg_str), nw, nh));
    }

    decode_rgba_overlay(&raw)
}

fn resolve_local_image_path(raw: &str, base_dir: Option<&Path>) -> Option<PathBuf> {
    let cleaned = if let Some(uri_rest) = raw.strip_prefix("file://") {
        let p = uri_rest.strip_prefix('/').unwrap_or(uri_rest);
        // Handle `/C:/...` on Windows
        let p = if p.as_bytes().get(1) == Some(&b':') {
            p.to_owned()
        } else {
            format!("/{p}")
        };
        percent_decode_simple(&p)
    } else {
        raw.to_owned()
    };
    let candidate = PathBuf::from(&cleaned);
    if candidate.is_absolute() && candidate.is_file() {
        return Some(candidate);
    }
    if let Some(dir) = base_dir {
        let joined = dir.join(&candidate);
        if joined.is_file() {
            return Some(joined);
        }
    }
    None
}

fn percent_decode_simple(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%'
            && i + 2 < b.len()
            && let (Some(h), Some(l)) = (hex_val(b[i + 1]), hex_val(b[i + 2]))
        {
            out.push((h << 4) | l);
            i += 3;
            continue;
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8(out).unwrap_or_else(|_| s.to_owned())
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

// ---------------------------------------------------------------------------
// Rasterize SVG Pages -> Standards-Compliant PDF 1.4 Writer
// ---------------------------------------------------------------------------

struct RenderedPdfPage {
    width_pt: f32,
    height_pt: f32,
    px_w: u32,
    px_h: u32,
    jpeg: Vec<u8>,
    links: Vec<PdfLinkAnnot>,
}

fn render_pages_to_pdf(
    title: &str,
    pages: &[PageDoc],
    bookmarks: &[PdfBookmark],
    fallback_bg: Color32,
) -> Result<Vec<u8>, String> {
    if pages.is_empty() {
        return Err("No pages to export".to_owned());
    }

    let mut rendered = Vec::with_capacity(pages.len());
    for page in pages {
        let full_svg = format!(
            "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{:.2}\" height=\"{:.2}\" viewBox=\"0 0 {:.2} {:.2}\">\n{}</svg>",
            page.width, page.height, page.width, page.height, page.svg_body
        );
        let mut opts = usvg::Options::default();
        opts.fontdb = Arc::clone(shared_fontdb_for_svg(&full_svg));
        let tree = usvg::Tree::from_str(&full_svg, &opts)
            .map_err(|e| format!("PDF page SVG parse error: {e}"))?;

        let px_w = ((page.width * RENDER_SCALE).ceil() as u32).max(16);
        let px_h = ((page.height * RENDER_SCALE).ceil() as u32).max(16);
        let sx = px_w as f32 / tree.size().width().max(1.0);
        let sy = px_h as f32 / tree.size().height().max(1.0);

        let mut pixmap = tiny_skia::Pixmap::new(px_w, px_h)
            .ok_or_else(|| "Failed to allocate PDF page pixmap".to_owned())?;
        pixmap.fill(tiny_skia::Color::from_rgba8(
            fallback_bg.r(),
            fallback_bg.g(),
            fallback_bg.b(),
            255,
        ));
        let mut pm_mut = pixmap.as_mut();
        resvg::render(
            &tree,
            tiny_skia::Transform::from_scale(sx, sy),
            &mut pm_mut,
        );

        // Directly composite Mermaid diagrams, SVGs, and raster images onto the page pixmap
        // (avoids resvg's disabled `raster-images` feature and eliminates PNG/base64 round-trips).
        for overlay in &page.overlays {
            composite_overlay_onto_pixmap(&mut pixmap, overlay)?;
        }

        let rgb = flatten_premultiplied_to_rgb(pixmap.data(), fallback_bg);
        let mut jpeg = Vec::new();
        {
            let mut enc = JpegEncoder::new_with_quality(Cursor::new(&mut jpeg), JPEG_QUALITY);
            enc.encode(&rgb, px_w, px_h, ColorType::Rgb8.into())
                .map_err(|e| format!("PDF JPEG encode error: {e}"))?;
        }

        rendered.push(RenderedPdfPage {
            width_pt: page.width,
            height_pt: page.height,
            px_w,
            px_h,
            jpeg,
            links: page.links.clone(),
        });
    }

    Ok(assemble_pdf_1_4(title, &rendered, bookmarks))
}

fn assemble_pdf_1_4(
    title: &str,
    pages: &[RenderedPdfPage],
    bookmarks: &[PdfBookmark],
) -> Vec<u8> {
    // Object ID layout:
    // 1 = Catalog
    // 2 = Pages
    // 3 = Info
    // Optional Outlines root + bookmark items
    // Per page: Image XObject, Content stream, optional Link Annot objects, Page object.
    let mut objects: Vec<(u32, Vec<u8>)> = Vec::new();
    let mut next_id: u32 = 4;

    let mut page_ids: Vec<u32> = Vec::with_capacity(pages.len());
    let mut page_records: Vec<(u32, u32, u32, Vec<u32>, &RenderedPdfPage)> =
        Vec::with_capacity(pages.len());

    for page in pages {
        let img_id = next_id;
        next_id += 1;
        let content_id = next_id;
        next_id += 1;
        let mut annot_ids = Vec::with_capacity(page.links.len());
        for _ in &page.links {
            annot_ids.push(next_id);
            next_id += 1;
        }
        let page_id = next_id;
        next_id += 1;
        page_ids.push(page_id);
        page_records.push((page_id, img_id, content_id, annot_ids, page));
    }

    let outlines_root_id = if !bookmarks.is_empty() {
        let id = next_id;
        next_id += 1;
        Some(id)
    } else {
        None
    };

    // 1: Catalog
    let mut catalog = String::from("<< /Type /Catalog /Pages 2 0 R");
    if let Some(outlines_id) = outlines_root_id {
        let _ = write!(catalog, " /Outlines {outlines_id} 0 R /PageMode /UseOutlines");
    }
    catalog.push_str(" >>");
    objects.push((1, catalog.into_bytes()));

    // 2: Pages
    let mut kids = String::new();
    for pid in &page_ids {
        let _ = write!(kids, "{pid} 0 R ");
    }
    let pages_dict = format!(
        "<< /Type /Pages /Kids [ {kids}] /Count {} >>",
        page_ids.len()
    );
    objects.push((2, pages_dict.into_bytes()));

    // 3: Info
    let info_dict = format!(
        "<< /Title {} /Creator (MyMD) /Producer (MyMD Pure-Rust PDF Exporter) >>",
        pdf_string_literal(title)
    );
    objects.push((3, info_dict.into_bytes()));

    // Per-page objects
    for (page_id, img_id, content_id, annot_ids, page) in page_records {
        // Image XObject
        let mut img_obj = format!(
            "<< /Type /XObject /Subtype /Image /Width {} /Height {} /ColorSpace /DeviceRGB /BitsPerComponent 8 /Filter /DCTDecode /Length {} >>\nstream\n",
            page.px_w,
            page.px_h,
            page.jpeg.len()
        )
        .into_bytes();
        img_obj.extend_from_slice(&page.jpeg);
        img_obj.extend_from_slice(b"\nendstream");
        objects.push((img_id, img_obj));

        // Content stream: draw image filling the entire MediaBox
        let stream = format!(
            "q {:.2} 0 0 {:.2} 0 0 cm /Im0 Do Q",
            page.width_pt, page.height_pt
        );
        let content_obj = format!(
            "<< /Length {} >>\nstream\n{stream}\nendstream",
            stream.len()
        );
        objects.push((content_id, content_obj.into_bytes()));

        // Clickable URI Link annotations (flip top-down SVG Y to bottom-up PDF Y)
        for (&annot_id, link) in annot_ids.iter().zip(page.links.iter()) {
            let pdf_y0 = (page.height_pt - link.y1).max(0.0);
            let pdf_y1 = (page.height_pt - link.y0).min(page.height_pt);
            let annot_obj = format!(
                "<< /Type /Annot /Subtype /Link /Rect [{:.2} {:.2} {:.2} {:.2}] /Border [0 0 0] /A << /S /URI /URI {} >> >>",
                link.x0,
                pdf_y0,
                link.x1,
                pdf_y1,
                pdf_ascii_string(&link.url)
            );
            objects.push((annot_id, annot_obj.into_bytes()));
        }

        // Page dictionary
        let mut page_dict = format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {:.2} {:.2}] /Resources << /XObject << /Im0 {img_id} 0 R >> >> /Contents {content_id} 0 R",
            page.width_pt, page.height_pt
        );
        if !annot_ids.is_empty() {
            page_dict.push_str(" /Annots [ ");
            for aid in &annot_ids {
                let _ = write!(page_dict, "{aid} 0 R ");
            }
            page_dict.push(']');
        }
        page_dict.push_str(" >>");
        objects.push((page_id, page_dict.into_bytes()));
    }

    // Optional PDF Document Outlines (Heading Bookmarks)
    if let Some(root_id) = outlines_root_id {
        let mut bm_ids = Vec::with_capacity(bookmarks.len());
        for _ in bookmarks {
            bm_ids.push(next_id);
            next_id += 1;
        }
        let root_obj = format!(
            "<< /Type /Outlines /First {} 0 R /Last {} 0 R /Count {} >>",
            bm_ids[0],
            bm_ids[bm_ids.len() - 1],
            bm_ids.len()
        );
        objects.push((root_id, root_obj.into_bytes()));

        for (i, bm) in bookmarks.iter().enumerate() {
            let pid = page_ids[bm.page_idx.min(page_ids.len() - 1)];
            let page_h = pages[bm.page_idx.min(pages.len() - 1)].height_pt;
            let pdf_top = (page_h - bm.y_pt + 10.0).clamp(0.0, page_h);
            let mut item = format!(
                "<< /Title {} /Parent {root_id} 0 R /Dest [{pid} 0 R /XYZ null {pdf_top:.2} null]",
                pdf_string_literal(&bm.title)
            );
            if i > 0 {
                let _ = write!(item, " /Prev {} 0 R", bm_ids[i - 1]);
            }
            if i + 1 < bm_ids.len() {
                let _ = write!(item, " /Next {} 0 R", bm_ids[i + 1]);
            }
            item.push_str(" >>");
            objects.push((bm_ids[i], item.into_bytes()));
        }
    }

    objects.sort_by_key(|(id, _)| *id);
    let max_id = objects.last().map_or(0, |(id, _)| *id);

    let mut pdf: Vec<u8> = Vec::with_capacity(pages.len() * 180_000);
    pdf.extend_from_slice(b"%PDF-1.4\n%\xE2\xE3\xCF\xD3\n");

    let mut offsets = vec![0usize; (max_id + 1) as usize];
    for (id, body) in &objects {
        offsets[*id as usize] = pdf.len();
        let _ = write!(pdf_buf_writer(&mut pdf), "{id} 0 obj\n");
        pdf.extend_from_slice(body);
        pdf.extend_from_slice(b"\nendobj\n");
    }

    let xref_offset = pdf.len();
    let _ = write!(
        pdf_buf_writer(&mut pdf),
        "xref\n0 {}\n0000000000 65535 f \n",
        max_id + 1
    );
    for off in offsets.iter().skip(1) {
        let _ = write!(pdf_buf_writer(&mut pdf), "{off:010} 00000 n \n");
    }

    let _ = write!(
        pdf_buf_writer(&mut pdf),
        "trailer\n<< /Size {} /Root 1 0 R /Info 3 0 R >>\nstartxref\n{xref_offset}\n%%EOF\n",
        max_id + 1
    );
    pdf
}

struct VecByteWriter<'a>(&'a mut Vec<u8>);

impl std::fmt::Write for VecByteWriter<'_> {
    fn write_str(&mut self, s: &str) -> std::fmt::Result {
        self.0.extend_from_slice(s.as_bytes());
        Ok(())
    }
}

fn pdf_buf_writer(buf: &mut Vec<u8>) -> VecByteWriter<'_> {
    VecByteWriter(buf)
}

fn pdf_ascii_string(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('(');
    for ch in s.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '(' => out.push_str("\\("),
            ')' => out.push_str("\\)"),
            c if c.is_ascii() && !c.is_ascii_control() => out.push(c),
            _ => {}
        }
    }
    out.push(')');
    out
}

fn pdf_string_literal(s: &str) -> String {
    if s.is_ascii() {
        return pdf_ascii_string(s);
    }
    // UTF-16BE with BOM `<FEFF...>` for full Unicode/CJK PDF bookmark & title support.
    let mut out = String::from("<FEFF");
    for unit in s.encode_utf16() {
        let _ = write!(out, "{unit:04X}");
    }
    out.push('>');
    out
}

// ---------------------------------------------------------------------------
// Pixel, Color, XML, and Base64 Utilities
// ---------------------------------------------------------------------------

fn composite_overlay_onto_pixmap(
    dst: &mut tiny_skia::Pixmap,
    overlay: &PageOverlay,
) -> Result<(), String> {
    let dst_x = (overlay.x_pt * RENDER_SCALE).round() as i32;
    let dst_y = (overlay.y_pt * RENDER_SCALE).round() as i32;
    let dst_w = ((overlay.w_pt * RENDER_SCALE).ceil() as u32).clamp(1, 4096);
    let dst_h = ((overlay.h_pt * RENDER_SCALE).ceil() as u32).clamp(1, 4096);

    match &overlay.source {
        OverlaySource::Svg(svg) => {
            let mut opts = usvg::Options::default();
            opts.fontdb = Arc::clone(shared_fontdb_for_svg(svg));
            let sub_tree =
                usvg::Tree::from_str(svg, &opts).map_err(|e| format!("Overlay SVG error: {e}"))?;
            let nat_w = sub_tree.size().width().max(1.0);
            let nat_h = sub_tree.size().height().max(1.0);
            let mut sub_pm = tiny_skia::Pixmap::new(dst_w, dst_h)
                .ok_or_else(|| "Failed to allocate overlay pixmap".to_owned())?;
            let mut sub_mut = sub_pm.as_mut();
            resvg::render(
                &sub_tree,
                tiny_skia::Transform::from_scale(dst_w as f32 / nat_w, dst_h as f32 / nat_h),
                &mut sub_mut,
            );
            dst.draw_pixmap(
                dst_x,
                dst_y,
                sub_pm.as_ref(),
                &tiny_skia::PixmapPaint::default(),
                tiny_skia::Transform::identity(),
                None,
            );
        }
        OverlaySource::Rgba {
            width,
            height,
            premul_rgba,
        } => {
            if let Some(src_ref) = tiny_skia::PixmapRef::from_bytes(premul_rgba, *width, *height) {
                let paint = tiny_skia::PixmapPaint {
                    quality: tiny_skia::FilterQuality::Bicubic,
                    ..tiny_skia::PixmapPaint::default()
                };
                let sx = dst_w as f32 / (*width).max(1) as f32;
                let sy = dst_h as f32 / (*height).max(1) as f32;
                dst.draw_pixmap(
                    0,
                    0,
                    src_ref,
                    &paint,
                    tiny_skia::Transform::from_scale(sx, sy)
                        .post_translate(dst_x as f32, dst_y as f32),
                    None,
                );
            }
        }
    }
    Ok(())
}

fn premultiply_rgba(straight: &[u8]) -> Vec<u8> {
    let mut out = vec![0u8; straight.len()];
    for (src, dst) in straight.chunks_exact(4).zip(out.chunks_exact_mut(4)) {
        let a = src[3] as u16;
        if a == 255 {
            dst.copy_from_slice(src);
        } else if a == 0 {
            dst.copy_from_slice(&[0, 0, 0, 0]);
        } else {
            dst[0] = ((src[0] as u16 * a + 127) / 255) as u8;
            dst[1] = ((src[1] as u16 * a + 127) / 255) as u8;
            dst[2] = ((src[2] as u16 * a + 127) / 255) as u8;
            dst[3] = src[3];
        }
    }
    out
}

fn flatten_premultiplied_to_rgb(premul: &[u8], bg: Color32) -> Vec<u8> {
    let mut rgb = Vec::with_capacity((premul.len() / 4) * 3);
    let br = bg.r() as u32;
    let bg_g = bg.g() as u32;
    let bb = bg.b() as u32;
    for px in premul.chunks_exact(4) {
        let a = px[3] as u32;
        if a == 255 {
            rgb.push(px[0]);
            rgb.push(px[1]);
            rgb.push(px[2]);
        } else {
            let inv = 255 - a;
            rgb.push((px[0] as u32 + (br * inv + 127) / 255).min(255) as u8);
            rgb.push((px[1] as u32 + (bg_g * inv + 127) / 255).min(255) as u8);
            rgb.push((px[2] as u32 + (bb * inv + 127) / 255).min(255) as u8);
        }
    }
    rgb
}

fn color_hex(c: Color32) -> String {
    format!("#{:02x}{:02x}{:02x}", c.r(), c.g(), c.b())
}

fn blend_color(a: Color32, b: Color32, t: f32) -> Color32 {
    let t = t.clamp(0.0, 1.0);
    let inv = 1.0 - t;
    Color32::from_rgba_unmultiplied(
        (a.r() as f32 * inv + b.r() as f32 * t).round() as u8,
        (a.g() as f32 * inv + b.g() as f32 * t).round() as u8,
        (a.b() as f32 * inv + b.b() as f32 * t).round() as u8,
        a.a(),
    )
}

fn callout_color(kind: CalloutKind, palette: &ThemePalette) -> Color32 {
    match kind {
        CalloutKind::Note => palette.preview.callout_note.to_color32(),
        CalloutKind::Tip => palette.preview.callout_tip.to_color32(),
        CalloutKind::Important => palette.preview.callout_important.to_color32(),
        CalloutKind::Warning => palette.preview.callout_warning.to_color32(),
        CalloutKind::Caution => palette.preview.callout_caution.to_color32(),
    }
}

fn xml_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            c if c.is_control() && c != '\t' => {}
            other => out.push(other),
        }
    }
    out
}

fn base64_decode(input: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity((input.len() * 3) / 4);
    let mut buf = [0u8; 4];
    let mut count = 0usize;
    let mut pad = 0usize;

    for b in input.bytes() {
        if b.is_ascii_whitespace() {
            continue;
        }
        let val = match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            b'=' => {
                pad += 1;
                0
            }
            _ => return None,
        };
        buf[count] = val;
        count += 1;
        if count == 4 {
            let n = ((buf[0] as u32) << 18)
                | ((buf[1] as u32) << 12)
                | ((buf[2] as u32) << 6)
                | (buf[3] as u32);
            out.push(((n >> 16) & 0xFF) as u8);
            if pad < 2 {
                out.push(((n >> 8) & 0xFF) as u8);
            }
            if pad < 1 {
                out.push((n & 0xFF) as u8);
            }
            count = 0;
            pad = 0;
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::ThemeRegistry;

    #[test]
    fn exports_rich_markdown_with_math_tables_mermaid_links_and_bookmarks_to_valid_pdf() {
        let md = "\
# Export Test 測試

Visit [Example](https://example.com) and inline math $E = mc^2$.

$$
x = \\frac{-b \\pm \\sqrt{b^2 - 4ac}}{2a}
$$

> [!TIP]
> Zebra tables and callouts export cleanly.

| Item | Formula | Value |
| :--- | :---: | ---: |
| Alpha | $\\alpha + \\beta$ | 1 |
| Beta | $\\sum_{i=1}^{n} i$ | 2 |
| Gamma | $\\sqrt{2}$ | 3 |

```rust
fn main() {
    println!(\"hello pdf\");
}
```

```mermaid
flowchart LR
    A[Edit] --> B[PDF]
```
";
        let registry = ThemeRegistry::new_with_builtins();
        let req = PdfExportRequest {
            title: "Export Test".to_owned(),
            content: md.to_owned(),
            file_type: FileType::Markdown,
            base_dir: None,
            palette: registry.get("github_light").clone(),
            mermaid_style: MermaidStyleConfig::default(),
            csv_delimiter: CsvDelimiter::Auto,
            csv_has_header: true,
            callout_labels: CalloutLabels::default(),
        };

        let res = export_preview_to_pdf(&req).expect("PDF export succeeds");
        assert!(res.page_count >= 1);
        assert!(res.bytes.starts_with(b"%PDF-1.4\n"));
        assert!(res.bytes.ends_with(b"%%EOF\n"));
        let text_lossy = String::from_utf8_lossy(&res.bytes);
        assert!(text_lossy.contains("/Subtype /Image"));
        assert!(text_lossy.contains("/URI (https://example.com)"));
        assert!(text_lossy.contains("/Type /Outlines"));
        assert!(text_lossy.contains("xref\n"));
    }

    #[test]
    fn exports_multipage_table_with_repeated_headers_and_standalone_mermaid() {
        let mut md = String::from("# Big Table\n\n| # | Name | Description |\n|---|---|---|\n");
        for i in 1..=65 {
            let _ = writeln!(md, "| {i} | Row {i} | Interlaced table entry number {i} |");
        }
        let registry = ThemeRegistry::new_with_builtins();
        let req = PdfExportRequest {
            title: "Big Table".to_owned(),
            content: md,
            file_type: FileType::Markdown,
            base_dir: None,
            palette: registry.get("one_dark").clone(),
            mermaid_style: MermaidStyleConfig::default(),
            csv_delimiter: CsvDelimiter::Auto,
            csv_has_header: true,
            callout_labels: CalloutLabels::default(),
        };
        let res = export_preview_to_pdf(&req).expect("multipage PDF succeeds");
        assert!(
            res.page_count >= 2,
            "expected >= 2 pages for 65-row table, got {}",
            res.page_count
        );

        let mmd_req = PdfExportRequest {
            title: "Flow".to_owned(),
            content: "flowchart LR\n  A[Start] --> B[Middle] --> C[End]\n".to_owned(),
            file_type: FileType::Mermaid,
            base_dir: None,
            palette: registry.get("github_light").clone(),
            mermaid_style: MermaidStyleConfig::default(),
            csv_delimiter: CsvDelimiter::Auto,
            csv_has_header: true,
            callout_labels: CalloutLabels::default(),
        };
        let mmd_res = export_preview_to_pdf(&mmd_req).expect("standalone mermaid PDF succeeds");
        assert_eq!(mmd_res.page_count, 1);
        assert!(mmd_res.bytes.starts_with(b"%PDF-1.4\n"));

        // Verify the rendered standalone Mermaid PDF is NOT blank by decoding the embedded JPEG
        // stream and asserting thousands of non-background pixels were actually painted.
        let soi = mmd_res
            .bytes
            .windows(2)
            .position(|w| w == [0xFF, 0xD8])
            .expect("JPEG SOI marker present in PDF");
        let eoi = mmd_res
            .bytes[soi..]
            .windows(2)
            .rposition(|w| w == [0xFF, 0xD9])
            .map(|rel| soi + rel + 2)
            .expect("JPEG EOI marker present in PDF");
        let decoded = image::load_from_memory(&mmd_res.bytes[soi..eoi])
            .expect("embedded PDF JPEG decodes cleanly")
            .to_rgb8();
        let non_white = decoded
            .pixels()
            .filter(|p| p[0] < 245 || p[1] < 245 || p[2] < 245)
            .count();
        assert!(
            non_white > 10_000,
            "standalone Mermaid PDF appears blank (only {non_white} non-white pixels)"
        );
    }

    #[test]
    fn rtl_pdf_svg_layout_mirrors_blockquote_list_word_order_and_ignores_diacritics() {
        let registry = ThemeRegistry::new_with_builtins();
        let palette = registry.get("github_light").clone();

        // 1. Zero-width combining marks must not inflate width estimates.
        let ar_plain = estimate_text_width("مرحبا", 11.0, false, false);
        let ar_harakat = estimate_text_width("مَرحَباً", 11.0, false, false);
        assert!(
            (ar_plain - ar_harakat).abs() < 1e-4,
            "Arabic diacritics must be zero-width: plain={ar_plain}, harakat={ar_harakat}"
        );
        let he_plain = estimate_text_width("שלום", 11.0, false, false);
        let he_niqqud = estimate_text_width("שָׁלוֹם", 11.0, false, false);
        assert!(
            (he_plain - he_niqqud).abs() < 1e-4,
            "Hebrew niqqud must be zero-width: plain={he_plain}, niqqud={he_niqqud}"
        );

        // 2. Inspect generated SVG for RTL blockquote bar, RTL list marker, and RTL visual word order.
        let md = "\
الأولى الثانية

> اقتباس عربي

- بند أول
";
        let req = PdfExportRequest {
            title: "RTL SVG".to_owned(),
            content: md.to_owned(),
            file_type: FileType::Markdown,
            base_dir: None,
            palette,
            mermaid_style: MermaidStyleConfig::default(),
            csv_delimiter: CsvDelimiter::Auto,
            csv_has_header: true,
            callout_labels: CalloutLabels::default(),
        };
        let (pages, _) = layout_markdown_pages(&req).expect("layout markdown pages");
        let svg = &pages[0].svg_body;
        let expected_right = MARGIN_X + (A4_PORTRAIT_W - 2.0 * MARGIN_X);

        // Blockquote accent bar must sit at left + width - 3.2.
        let expected_bar_x = format!("x=\"{:.2}\" y=\"", expected_right - 3.2);
        assert!(
            svg.contains(&expected_bar_x) && svg.contains("width=\"3.2\""),
            "expected RTL blockquote bar at {expected_bar_x} in SVG:\n{svg}"
        );

        // List marker must sit at left + width - 3.0 with text-anchor="end".
        let expected_marker_x = format!("x=\"{:.2}\"", expected_right - 3.0);
        assert!(
            svg.contains(&expected_marker_x) && svg.contains("text-anchor=\"end\""),
            "expected RTL list marker at {expected_marker_x} with text-anchor=\"end\" in SVG:\n{svg}"
        );

        // Visual word order on RTL line "الأولى الثانية": "الثانية" must be placed at a smaller x
        // (left) than "الأولى" (right).
        let extract_text_x = |needle: &str| -> f32 {
            let line = svg
                .lines()
                .find(|l| l.contains("<text ") && l.contains(needle))
                .unwrap_or_else(|| panic!("expected <text> containing {needle:?} in SVG:\n{svg}"));
            let after_x = line.split("x=\"").nth(1).expect("x attr");
            let num = after_x.split('"').next().expect("x value");
            num.parse::<f32>().expect("float x")
        };
        let x_first = extract_text_x("الأولى");
        let x_second = extract_text_x("الثانية");
        assert!(
            x_second < x_first,
            "RTL visual order: second logical word ({x_second}) must be left of first ({x_first})"
        );

        // 3. End-to-end PDF export succeeds cleanly with Arabic + Hebrew content.
        let res = export_preview_to_pdf(&req).expect("RTL PDF export succeeds");
        assert!(res.page_count >= 1);
        assert!(res.bytes.starts_with(b"%PDF-1.4\n"));
        assert!(res.bytes.ends_with(b"%%EOF\n"));
    }

    /// The words of the first page as `usvg` shapes them, left to right: text, left edge, right
    /// edge. Blank atoms and the page number are left out.
    fn rtl_page_words(markdown: &str) -> Vec<(String, f32, f32)> {
        let req = PdfExportRequest {
            title: "RTL words".to_owned(),
            content: markdown.to_owned(),
            file_type: FileType::Markdown,
            base_dir: None,
            palette: ThemeRegistry::new_with_builtins()
                .get("github_light")
                .clone(),
            mermaid_style: MermaidStyleConfig::default(),
            csv_delimiter: CsvDelimiter::Auto,
            csv_has_header: true,
            callout_labels: CalloutLabels::default(),
        };
        let (pages, _) = layout_markdown_pages(&req).expect("layout markdown pages");
        let page = &pages[0];
        let svg = format!(
            "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{}\" height=\"{}\">{}</svg>",
            page.width, page.height, page.svg_body
        );
        let opts = usvg::Options {
            fontdb: Arc::clone(shared_fontdb_for_svg(&svg)),
            ..Default::default()
        };
        let tree = usvg::Tree::from_str(&svg, &opts).expect("page SVG parses");
        let mut words: Vec<(String, f32, f32)> = tree
            .root()
            .children()
            .iter()
            .filter_map(|node| match node {
                usvg::Node::Text(text) => {
                    let content: String = text.chunks().iter().map(|c| c.text()).collect();
                    let bbox = text.abs_bounding_box();
                    (!content.trim().is_empty() && bbox.top() < page.height * 0.5)
                        .then(|| (content, bbox.left(), bbox.right()))
                }
                _ => None,
            })
            .collect();
        words.sort_by(|a, b| a.1.total_cmp(&b.1));
        words
    }

    fn word_texts(words: &[(String, f32, f32)]) -> Vec<&str> {
        words.iter().map(|w| w.0.as_str()).collect()
    }

    /// Words named in `spaced` must be one space apart; every other neighbour pair must touch.
    fn assert_word_gaps(words: &[(String, f32, f32)], spaced: &[(usize, usize)]) {
        // `usvg` drops a text node with nothing visible, so take the space from a pair of words.
        let width = |text| shaped_text_width(text, PdfInlineStyle::default()).expect("width");
        let space = width("a a") - width("aa");
        for i in 0..words.len() - 1 {
            let gap = words[i + 1].1 - words[i].2;
            let expected = if spaced.contains(&(i, i + 1)) {
                space
            } else {
                0.0
            };
            assert!(
                (gap - expected).abs() < 1.0,
                "gap between {:?} and {:?} is {gap}, expected {expected}: {words:?}",
                words[i].0,
                words[i + 1].0
            );
        }
    }

    #[test]
    fn rtl_pdf_keeps_latin_and_digits_readable_inside_mirrored_parentheses() {
        for (markdown, inner, first, last) in [
            ("مرحبا (Rust) عالم", "Rust", "مرحبا", "عالم"),
            ("السنة (2024) هنا", "2024", "السنة", "هنا"),
        ] {
            let words = rtl_page_words(markdown);
            // Read left to right: the last word, "(", the Latin or digit run, ")", the first word.
            assert_eq!(word_texts(&words), vec![last, "(", inner, ")", first]);
            assert_word_gaps(&words, &[(0, 1), (3, 4)]);
        }
    }

    #[test]
    fn rtl_pdf_keeps_one_space_around_a_latin_link() {
        let words = rtl_page_words("هذا رابط [GitHub](https://github.com) هنا");
        assert_eq!(word_texts(&words), vec!["هنا", "GitHub", "رابط", "هذا"]);
        assert_word_gaps(&words, &[(0, 1), (1, 2), (2, 3)]);
    }

    #[test]
    fn rtl_pdf_keeps_bare_urls_with_brackets_intact() {
        let wiki = "https://en.wikipedia.org/wiki/Rust_(programming_language)";
        for url in [wiki, "https://example.com/a(b)"] {
            let words = rtl_page_words(&format!("انظر {url} هنا"));
            assert_eq!(word_texts(&words), vec!["هنا", url, "انظر"]);
            assert_word_gaps(&words, &[(0, 1), (1, 2)]);

            // Punctuation around the URL still belongs to the right-to-left sentence.
            let words = rtl_page_words(&format!("انظر ({url}). هنا"));
            assert_eq!(
                word_texts(&words),
                vec!["هنا", ".", "(", url, ")", "انظر"]
            );
        }
    }

    #[test]
    fn rtl_pdf_keeps_both_brackets_of_a_word_with_an_attached_bracket() {
        let words = rtl_page_words("هذا و(Rust) هنا");
        // Read left to right: "(Rust)" and then the letter it is attached to.
        assert_eq!(
            word_texts(&words),
            vec!["هنا", "(", "Rust", ")", "و", "هذا"]
        );
        assert_word_gaps(&words, &[(0, 1), (4, 5)]);
    }

    #[test]
    fn edge_punctuation_split_keeps_balanced_brackets_inside_atoms() {
        for atom in [
            "f(x)",
            "main()",
            "arr[0]",
            "(a)(b)",
            "https://example.com/a(b)",
        ] {
            assert_eq!(split_edge_punctuation(atom), vec![atom]);
        }
        assert_eq!(
            split_edge_punctuation("(https://example.com/a(b))."),
            vec!["(", "https://example.com/a(b)", ")", "."]
        );
        assert_eq!(split_edge_punctuation("(f(x)"), vec!["(", "f(x)"]);
        assert_eq!(
            split_edge_punctuation("و(Rust)"),
            vec!["و", "(", "Rust", ")"]
        );
        assert_eq!(
            split_edge_punctuation("وَ(f(x))،"),
            vec!["وَ", "(", "f(x)", ")", "،"]
        );
        assert_eq!(
            split_edge_punctuation("Rust(و)"),
            vec!["Rust", "(", "و", ")"]
        );
        assert_eq!(split_edge_punctuation("هنا.Rust"), vec!["هنا.Rust"]);
    }

    #[test]
    fn mirroring_never_reverses_letters_or_digits() {
        assert_eq!(mirror_odd_neutral_text("Rust"), "Rust");
        assert_eq!(mirror_odd_neutral_text("2024"), "2024");
        assert_eq!(mirror_odd_neutral_text("("), ")");
        assert_eq!(split_edge_punctuation("(2024)."), vec!["(", "2024", ")", "."]);
        assert_eq!(split_edge_punctuation("e.g"), vec!["e.g"]);
        assert_eq!(split_edge_punctuation("..."), vec![".", ".", "."]);
    }
}
