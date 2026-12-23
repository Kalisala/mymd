use std::collections::HashMap;

use pulldown_cmark::{
    Alignment as CmarkAlignment, BlockQuoteKind, CodeBlockKind, Event, HeadingLevel, LinkType,
    Options, Parser, Tag, TagEnd,
};

use super::html::{convert_html_block, fold_inline_html, HtmlBlockForm};
use crate::bidi::DirHint;
use crate::model::slugify_heading;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Alignment {
    None,
    Left,
    Center,
    Right,
}

impl From<CmarkAlignment> for Alignment {
    fn from(value: CmarkAlignment) -> Self {
        match value {
            CmarkAlignment::None => Self::None,
            CmarkAlignment::Left => Self::Left,
            CmarkAlignment::Center => Self::Center,
            CmarkAlignment::Right => Self::Right,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CalloutKind {
    Note,
    Tip,
    Important,
    Warning,
    Caution,
}

impl CalloutKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Note => "NOTE",
            Self::Tip => "TIP",
            Self::Important => "IMPORTANT",
            Self::Warning => "WARNING",
            Self::Caution => "CAUTION",
        }
    }

    pub fn localized_label<'a>(self, i18n: &'a crate::i18n::I18n) -> &'a str {
        match self {
            Self::Note => i18n.t("callout.note"),
            Self::Tip => i18n.t("callout.tip"),
            Self::Important => i18n.t("callout.important"),
            Self::Warning => i18n.t("callout.warning"),
            Self::Caution => i18n.t("callout.caution"),
        }
    }

    fn from_marker(marker: &str) -> Option<Self> {
        match marker.to_ascii_uppercase().as_str() {
            "NOTE" => Some(Self::Note),
            "TIP" => Some(Self::Tip),
            "IMPORTANT" => Some(Self::Important),
            "WARNING" => Some(Self::Warning),
            "CAUTION" => Some(Self::Caution),
            _ => None,
        }
    }
}

impl From<BlockQuoteKind> for CalloutKind {
    fn from(value: BlockQuoteKind) -> Self {
        match value {
            BlockQuoteKind::Note => Self::Note,
            BlockQuoteKind::Tip => Self::Tip,
            BlockQuoteKind::Important => Self::Important,
            BlockQuoteKind::Warning => Self::Warning,
            BlockQuoteKind::Caution => Self::Caution,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListItem {
    pub checked: Option<bool>,
    pub task_byte_offset: Option<usize>,
    pub byte_range: std::ops::Range<usize>,
    pub blocks: Vec<Block>,
}

/// An `<img>` from raw HTML: unlike a Markdown image it can carry a size and shows no caption.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HtmlImage {
    pub url: String,
    pub alt: String,
    pub title: String,
    /// CSS pixels from the `width` attribute.
    pub width: Option<u32>,
    /// CSS pixels from the `height` attribute.
    pub height: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Inline {
    Text(String),
    Strong(Vec<Inline>),
    Emphasis(Vec<Inline>),
    Strikethrough(Vec<Inline>),
    Code(String),
    InlineMath(String),
    DisplayMath(String),
    Link {
        url: String,
        title: String,
        inlines: Vec<Inline>,
    },
    Image {
        url: String,
        alt: String,
        title: String,
    },
    SoftBreak,
    HardBreak,
    FootnoteRef(String),
    HtmlInline(String),
    HtmlImage(HtmlImage),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Block {
    Heading {
        level: u8,
        slug: String,
        inlines: Vec<Inline>,
    },
    Paragraph(Vec<Inline>),
    List {
        start: Option<u64>,
        items: Vec<ListItem>,
    },
    BlockQuote(Vec<Block>),
    Callout {
        kind: CalloutKind,
        blocks: Vec<Block>,
    },
    CodeBlock {
        lang: Option<String>,
        code: String,
    },
    Table {
        alignments: Vec<Alignment>,
        headers: Vec<Vec<Inline>>,
        rows: Vec<Vec<Vec<Inline>>>,
        header_byte_range: Option<std::ops::Range<usize>>,
        row_byte_ranges: Vec<std::ops::Range<usize>>,
    },
    HorizontalRule,
    FootnoteDefinition {
        label: String,
        blocks: Vec<Block>,
    },
    /// Raw HTML outside the supported subset, shown as source.
    HtmlBlock(String),
    /// Blocks converted from raw HTML (`<p align="center">`, `<div dir="rtl">` around Markdown, …).
    /// `Alignment::None` with `dir: None` only groups blocks that came from one HTML block.
    Aligned {
        align: Alignment,
        dir: Option<DirHint>,
        blocks: Vec<Block>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FootnoteDef {
    pub byte_offset: usize,
    pub block_idx: Option<usize>,
    pub preview_text: String,
    pub blocks: Vec<Block>,
}

#[derive(Debug, Clone, Default)]
pub(crate) struct ParsedDocument {
    pub blocks: Vec<Block>,
    pub block_ranges: Vec<std::ops::Range<usize>>,
    pub heading_byte_offsets: HashMap<String, usize>,
    pub footnote_defs: HashMap<String, FootnoteDef>,
    pub footnote_ref_blocks: HashMap<String, (usize, usize)>,
}

pub(crate) fn lookup_footnote<'a, V>(map: &'a HashMap<String, V>, label: &str) -> Option<&'a V> {
    if let Some(val) = map.get(label) {
        return Some(val);
    }
    let lower = label.to_lowercase();
    map.iter()
        .find(|(k, _)| k.to_lowercase() == lower)
        .map(|(_, v)| v)
}

pub fn parse_markdown(markdown: &str) -> Vec<Block> {
    parse_markdown_with_offsets(markdown).blocks
}

/// URL prefix marking a `[[wikilink]]` target in the preview AST.
pub const WIKILINK_SCHEME: &str = "wikilink:";

pub(crate) fn parse_markdown_with_offsets(markdown: &str) -> ParsedDocument {
    let options = Options::ENABLE_TABLES
        | Options::ENABLE_FOOTNOTES
        | Options::ENABLE_STRIKETHROUGH
        | Options::ENABLE_TASKLISTS
        | Options::ENABLE_HEADING_ATTRIBUTES
        | Options::ENABLE_MATH
        | Options::ENABLE_WIKILINKS;

    let mut iter = Parser::new_ext(markdown, options).into_offset_iter();
    let mut state = ParserState {
        markdown,
        slug_counts: HashMap::new(),
        heading_byte_offsets: HashMap::new(),
        footnote_byte_offsets: HashMap::new(),
    };
    let mut block_ranges = Vec::new();
    let mut blocks = state.parse_blocks(&mut iter, None, Some(&mut block_ranges));
    autolink_blocks(&mut blocks);

    let mut footnote_defs = HashMap::new();
    let mut footnote_ref_blocks = HashMap::new();
    for (top_idx, block) in blocks.iter().enumerate() {
        let top_byte_offset = block_ranges.get(top_idx).map_or(0, |r| r.start);
        collect_footnote_defs(
            block,
            top_idx,
            &state.footnote_byte_offsets,
            &mut footnote_defs,
        );
        collect_footnote_refs(block, top_idx, top_byte_offset, &mut footnote_ref_blocks);
    }

    ParsedDocument {
        blocks,
        block_ranges,
        heading_byte_offsets: state.heading_byte_offsets,
        footnote_defs,
        footnote_ref_blocks,
    }
}

/// A `<div align="center">` or `<div dir="rtl">` (or similar) on its own, waiting for its close
/// tag so the Markdown blocks in between can be grouped under it.
struct OpenHtmlWrapper {
    tag: String,
    align: Alignment,
    dir: Option<DirHint>,
    first_block: usize,
    first_range: usize,
    start: usize,
}

/// One block for a run of blocks converted from HTML; `None` when there is nothing to show.
fn group_html_blocks(
    align: Alignment,
    dir: Option<DirHint>,
    mut blocks: Vec<Block>,
) -> Option<Block> {
    if blocks.is_empty() {
        return None;
    }
    if matches!(align, Alignment::Center | Alignment::Right) || dir.is_some() {
        return Some(Block::Aligned { align, dir, blocks });
    }
    match blocks.len() {
        1 => blocks.pop(),
        _ => Some(Block::Aligned {
            align: Alignment::None,
            dir: None,
            blocks,
        }),
    }
}

struct ParserState<'a> {
    markdown: &'a str,
    slug_counts: HashMap<String, usize>,
    heading_byte_offsets: HashMap<String, usize>,
    footnote_byte_offsets: HashMap<String, usize>,
}

impl<'a> ParserState<'a> {
    fn next_slug(&mut self, base: String) -> String {
        let count = self.slug_counts.entry(base.clone()).or_insert(0);
        let slug = if *count == 0 {
            base
        } else {
            format!("{base}-{count}")
        };
        *count += 1;
        slug
    }

    fn parse_blocks<'b, I>(
        &mut self,
        iter: &mut I,
        stop_at: Option<TagEnd>,
        mut out_ranges: Option<&mut Vec<std::ops::Range<usize>>>,
    ) -> Vec<Block>
    where
        I: Iterator<Item = (Event<'b>, std::ops::Range<usize>)>,
    {
        let mut blocks = Vec::new();
        let mut loose_inlines = InlineBuilder::new(self.markdown);
        let mut loose_range: Option<std::ops::Range<usize>> = None;
        let mut open_wrappers: Vec<OpenHtmlWrapper> = Vec::new();

        let flush_with_range = |inlines: &mut InlineBuilder<'a>,
                                range: &mut Option<std::ops::Range<usize>>,
                                blocks: &mut Vec<Block>,
                                out_ranges: &mut Option<&mut Vec<std::ops::Range<usize>>>| {
            let before = blocks.len();
            inlines.flush_into_blocks(blocks);
            if blocks.len() > before
                && let Some(r_vec) = out_ranges.as_deref_mut()
            {
                r_vec.push(range.take().unwrap_or(0..0));
            } else {
                *range = None;
            }
        };

        while let Some((event, range)) = iter.next() {
            match event {
                Event::End(tag_end) if Some(tag_end) == stop_at => {
                    flush_with_range(&mut loose_inlines, &mut loose_range, &mut blocks, &mut out_ranges);
                    break;
                }
                Event::Start(Tag::Paragraph) => {
                    flush_with_range(&mut loose_inlines, &mut loose_range, &mut blocks, &mut out_ranges);
                    let inlines = self.parse_inlines(iter, TagEnd::Paragraph, None);
                    blocks.push(Block::Paragraph(inlines));
                    if let Some(r_vec) = out_ranges.as_deref_mut() {
                        r_vec.push(range);
                    }
                }
                Event::Start(Tag::Heading { level, id, .. }) => {
                    flush_with_range(&mut loose_inlines, &mut loose_range, &mut blocks, &mut out_ranges);
                    let inlines = self.parse_inlines(iter, TagEnd::Heading(level), None);
                    let base = id
                        .map(|s| s.into_string())
                        .filter(|s| !s.is_empty())
                        .unwrap_or_else(|| slugify_heading(&collect_plain_text(&inlines)));
                    let slug = self.next_slug(base);
                    self.heading_byte_offsets
                        .entry(slug.clone())
                        .or_insert(range.start);
                    blocks.push(Block::Heading {
                        level: heading_level_to_u8(level),
                        slug,
                        inlines,
                    });
                    if let Some(r_vec) = out_ranges.as_deref_mut() {
                        r_vec.push(range);
                    }
                }
                Event::Start(Tag::BlockQuote(kind)) => {
                    flush_with_range(&mut loose_inlines, &mut loose_range, &mut blocks, &mut out_ranges);
                    let inner = self.parse_blocks(iter, Some(TagEnd::BlockQuote(kind)), None);
                    blocks.push(build_blockquote_or_callout(
                        kind.map(CalloutKind::from),
                        inner,
                    ));
                    if let Some(r_vec) = out_ranges.as_deref_mut() {
                        r_vec.push(range);
                    }
                }
                Event::Start(Tag::CodeBlock(kind)) => {
                    flush_with_range(&mut loose_inlines, &mut loose_range, &mut blocks, &mut out_ranges);
                    let lang = match kind {
                        CodeBlockKind::Fenced(info) => {
                            let token = info.split_whitespace().next().unwrap_or("").trim();
                            if token.is_empty() {
                                None
                            } else {
                                Some(token.to_owned())
                            }
                        }
                        CodeBlockKind::Indented => None,
                    };
                    let code = self.parse_code_block(iter);
                    blocks.push(Block::CodeBlock { lang, code });
                    if let Some(r_vec) = out_ranges.as_deref_mut() {
                        r_vec.push(range);
                    }
                }
                Event::Start(Tag::HtmlBlock) => {
                    flush_with_range(&mut loose_inlines, &mut loose_range, &mut blocks, &mut out_ranges);
                    let html = self.parse_html_block(iter);
                    match self.convert_html(&html, range.start) {
                        HtmlBlockForm::OpenWrapper { tag, align, dir } => {
                            open_wrappers.push(OpenHtmlWrapper {
                                tag,
                                align,
                                dir,
                                first_block: blocks.len(),
                                first_range: out_ranges.as_deref().map_or(0, Vec::len),
                                start: range.start,
                            });
                        }
                        HtmlBlockForm::CloseWrapper { tag } => {
                            if let Some(pos) = open_wrappers.iter().rposition(|w| w.tag == tag) {
                                let wrapper = open_wrappers.remove(pos);
                                // Wrappers opened inside it and never closed end here too.
                                open_wrappers.truncate(pos);
                                let inner: Vec<Block> = blocks.drain(wrapper.first_block..).collect();
                                if let Some(r_vec) = out_ranges.as_deref_mut() {
                                    r_vec.truncate(wrapper.first_range);
                                }
                                if let Some(block) =
                                    group_html_blocks(wrapper.align, wrapper.dir, inner)
                                {
                                    blocks.push(block);
                                    if let Some(r_vec) = out_ranges.as_deref_mut() {
                                        r_vec.push(wrapper.start..range.end);
                                    }
                                }
                            }
                        }
                        HtmlBlockForm::Blocks(converted) => {
                            if let Some(block) =
                                group_html_blocks(Alignment::None, None, converted)
                            {
                                blocks.push(block);
                                if let Some(r_vec) = out_ranges.as_deref_mut() {
                                    r_vec.push(range);
                                }
                            }
                        }
                        HtmlBlockForm::Raw => {
                            blocks.push(Block::HtmlBlock(html));
                            if let Some(r_vec) = out_ranges.as_deref_mut() {
                                r_vec.push(range);
                            }
                        }
                    }
                }
                Event::Start(Tag::List(start)) => {
                    flush_with_range(&mut loose_inlines, &mut loose_range, &mut blocks, &mut out_ranges);
                    let items = self.parse_list_items(iter, start.is_some());
                    blocks.push(Block::List { start, items });
                    if let Some(r_vec) = out_ranges.as_deref_mut() {
                        r_vec.push(range);
                    }
                }
                Event::Start(Tag::Table(alignments)) => {
                    flush_with_range(&mut loose_inlines, &mut loose_range, &mut blocks, &mut out_ranges);
                    let alignments = alignments.into_iter().map(Alignment::from).collect();
                    let (headers, rows, header_byte_range, row_byte_ranges) =
                        self.parse_table(iter);
                    blocks.push(Block::Table {
                        alignments,
                        headers,
                        rows,
                        header_byte_range,
                        row_byte_ranges,
                    });
                    if let Some(r_vec) = out_ranges.as_deref_mut() {
                        r_vec.push(range);
                    }
                }
                Event::Start(Tag::FootnoteDefinition(label)) => {
                    flush_with_range(&mut loose_inlines, &mut loose_range, &mut blocks, &mut out_ranges);
                    let inner = self.parse_blocks(iter, Some(TagEnd::FootnoteDefinition), None);
                    let label = label.into_string();
                    self.footnote_byte_offsets
                        .entry(label.clone())
                        .or_insert(range.start);
                    blocks.push(Block::FootnoteDefinition {
                        label,
                        blocks: inner,
                    });
                    if let Some(r_vec) = out_ranges.as_deref_mut() {
                        r_vec.push(range);
                    }
                }
                Event::Rule => {
                    flush_with_range(&mut loose_inlines, &mut loose_range, &mut blocks, &mut out_ranges);
                    blocks.push(Block::HorizontalRule);
                    if let Some(r_vec) = out_ranges.as_deref_mut() {
                        r_vec.push(range);
                    }
                }
                // Handle unexpected/loose inline events gracefully at block level.
                other => {
                    match &mut loose_range {
                        Some(r) => r.end = r.end.max(range.end),
                        None => loose_range = Some(range.clone()),
                    }
                    self.push_inline_event(other, range, iter, &mut loose_inlines, None);
                }
            }
        }

        flush_with_range(&mut loose_inlines, &mut loose_range, &mut blocks, &mut out_ranges);
        blocks
    }

    fn parse_list_items<'b, I>(&mut self, iter: &mut I, ordered: bool) -> Vec<ListItem>
    where
        I: Iterator<Item = (Event<'b>, std::ops::Range<usize>)>,
    {
        let mut items = Vec::new();
        while let Some((event, range)) = iter.next() {
            match event {
                Event::End(TagEnd::List(is_ordered)) if is_ordered == ordered => break,
                Event::Start(Tag::Item) => {
                    items.push(self.parse_single_list_item(iter, range));
                }
                _ => {}
            }
        }
        items
    }

    fn parse_single_list_item<'b, I>(
        &mut self,
        iter: &mut I,
        item_range: std::ops::Range<usize>,
    ) -> ListItem
    where
        I: Iterator<Item = (Event<'b>, std::ops::Range<usize>)>,
    {
        let mut blocks = Vec::new();
        let mut loose_inlines = InlineBuilder::new(self.markdown);
        let mut task_info: Option<(bool, usize)> = None;

        while let Some((event, range)) = iter.next() {
            match event {
                Event::End(TagEnd::Item) => {
                    loose_inlines.flush_into_blocks(&mut blocks);
                    break;
                }
                Event::TaskListMarker(checked) => {
                    if task_info.is_none() {
                        task_info = Some((checked, self.task_marker_offset(range)));
                    }
                }
                Event::Start(Tag::Paragraph) => {
                    loose_inlines.flush_into_blocks(&mut blocks);
                    let inlines = self.parse_inlines(iter, TagEnd::Paragraph, Some(&mut task_info));
                    blocks.push(Block::Paragraph(inlines));
                }
                Event::Start(Tag::Heading { level, id, .. }) => {
                    loose_inlines.flush_into_blocks(&mut blocks);
                    let inlines = self.parse_inlines(iter, TagEnd::Heading(level), None);
                    let base = id
                        .map(|s| s.into_string())
                        .filter(|s| !s.is_empty())
                        .unwrap_or_else(|| slugify_heading(&collect_plain_text(&inlines)));
                    let slug = self.next_slug(base);
                    self.heading_byte_offsets
                        .entry(slug.clone())
                        .or_insert(range.start);
                    blocks.push(Block::Heading {
                        level: heading_level_to_u8(level),
                        slug,
                        inlines,
                    });
                }
                Event::Start(Tag::BlockQuote(kind)) => {
                    loose_inlines.flush_into_blocks(&mut blocks);
                    let inner = self.parse_blocks(iter, Some(TagEnd::BlockQuote(kind)), None);
                    blocks.push(build_blockquote_or_callout(
                        kind.map(CalloutKind::from),
                        inner,
                    ));
                }
                Event::Start(Tag::CodeBlock(kind)) => {
                    loose_inlines.flush_into_blocks(&mut blocks);
                    let lang = match kind {
                        CodeBlockKind::Fenced(info) => {
                            let token = info.split_whitespace().next().unwrap_or("").trim();
                            if token.is_empty() {
                                None
                            } else {
                                Some(token.to_owned())
                            }
                        }
                        CodeBlockKind::Indented => None,
                    };
                    let code = self.parse_code_block(iter);
                    blocks.push(Block::CodeBlock { lang, code });
                }
                Event::Start(Tag::HtmlBlock) => {
                    loose_inlines.flush_into_blocks(&mut blocks);
                    let html = self.parse_html_block(iter);
                    match self.convert_html(&html, range.start) {
                        HtmlBlockForm::Blocks(converted) => {
                            blocks.extend(group_html_blocks(Alignment::None, None, converted));
                        }
                        // Wrappers around Markdown are only honoured at block level.
                        HtmlBlockForm::OpenWrapper { .. } | HtmlBlockForm::CloseWrapper { .. } => {}
                        HtmlBlockForm::Raw => blocks.push(Block::HtmlBlock(html)),
                    }
                }
                Event::Start(Tag::List(start)) => {
                    loose_inlines.flush_into_blocks(&mut blocks);
                    let nested = self.parse_list_items(iter, start.is_some());
                    blocks.push(Block::List {
                        start,
                        items: nested,
                    });
                }
                Event::Start(Tag::Table(alignments)) => {
                    loose_inlines.flush_into_blocks(&mut blocks);
                    let alignments = alignments.into_iter().map(Alignment::from).collect();
                    let (headers, rows, header_byte_range, row_byte_ranges) =
                        self.parse_table(iter);
                    blocks.push(Block::Table {
                        alignments,
                        headers,
                        rows,
                        header_byte_range,
                        row_byte_ranges,
                    });
                }
                Event::Rule => {
                    loose_inlines.flush_into_blocks(&mut blocks);
                    blocks.push(Block::HorizontalRule);
                }
                other => {
                    self.push_inline_event(
                        other,
                        range,
                        iter,
                        &mut loose_inlines,
                        Some(&mut task_info),
                    );
                }
            }
        }

        loose_inlines.flush_into_blocks(&mut blocks);
        ListItem {
            checked: task_info.map(|(c, _)| c),
            task_byte_offset: task_info.map(|(_, off)| off),
            byte_range: item_range,
            blocks,
        }
    }

    fn task_marker_offset(&self, range: std::ops::Range<usize>) -> usize {
        if let Some(slice) = self.markdown.get(range.clone())
            && let Some(rel) = slice.find('[')
        {
            return range.start + rel;
        }
        range.start
    }

    fn parse_code_block<'b, I>(&self, iter: &mut I) -> String
    where
        I: Iterator<Item = (Event<'b>, std::ops::Range<usize>)>,
    {
        let mut code = String::new();
        while let Some((event, _range)) = iter.next() {
            match event {
                Event::End(TagEnd::CodeBlock) => break,
                Event::Text(s) | Event::Html(s) => code.push_str(&s),
                _ => {}
            }
        }
        if code.ends_with('\n') {
            code.pop();
            if code.ends_with('\r') {
                code.pop();
            }
        }
        code
    }

    /// Converts a raw HTML block, registering a slug for each heading it contains.
    fn convert_html(&mut self, html: &str, byte_offset: usize) -> HtmlBlockForm {
        let mut slug_for = |inlines: &[Inline]| {
            let slug = self.next_slug(slugify_heading(&collect_plain_text(inlines)));
            self.heading_byte_offsets
                .entry(slug.clone())
                .or_insert(byte_offset);
            slug
        };
        convert_html_block(html, &mut slug_for)
    }

    fn parse_html_block<'b, I>(&self, iter: &mut I) -> String
    where
        I: Iterator<Item = (Event<'b>, std::ops::Range<usize>)>,
    {
        let mut html = String::new();
        while let Some((event, _range)) = iter.next() {
            match event {
                Event::End(TagEnd::HtmlBlock) => break,
                Event::Html(s) | Event::Text(s) => html.push_str(&s),
                _ => {}
            }
        }
        html
    }

    #[allow(clippy::type_complexity)]
    fn parse_table<'b, I>(
        &mut self,
        iter: &mut I,
    ) -> (
        Vec<Vec<Inline>>,
        Vec<Vec<Vec<Inline>>>,
        Option<std::ops::Range<usize>>,
        Vec<std::ops::Range<usize>>,
    )
    where
        I: Iterator<Item = (Event<'b>, std::ops::Range<usize>)>,
    {
        let mut headers = Vec::new();
        let mut rows = Vec::new();
        let mut header_byte_range = None;
        let mut row_byte_ranges = Vec::new();

        while let Some((event, range)) = iter.next() {
            match event {
                Event::End(TagEnd::Table) => break,
                Event::Start(Tag::TableHead) => {
                    header_byte_range = Some(range);
                    while let Some((ev, _)) = iter.next() {
                        match ev {
                            Event::End(TagEnd::TableHead) => break,
                            Event::Start(Tag::TableCell) => {
                                headers.push(self.parse_inlines(iter, TagEnd::TableCell, None));
                            }
                            _ => {}
                        }
                    }
                }
                Event::Start(Tag::TableRow) => {
                    let mut row = Vec::new();
                    while let Some((ev, _)) = iter.next() {
                        match ev {
                            Event::End(TagEnd::TableRow) => break,
                            Event::Start(Tag::TableCell) => {
                                row.push(self.parse_inlines(iter, TagEnd::TableCell, None));
                            }
                            _ => {}
                        }
                    }
                    rows.push(row);
                    row_byte_ranges.push(range);
                }
                _ => {}
            }
        }

        (headers, rows, header_byte_range, row_byte_ranges)
    }

    fn parse_inlines<'b, I>(
        &mut self,
        iter: &mut I,
        stop_at: TagEnd,
        mut task_info: Option<&mut Option<(bool, usize)>>,
    ) -> Vec<Inline>
    where
        I: Iterator<Item = (Event<'b>, std::ops::Range<usize>)>,
    {
        let mut inlines = InlineBuilder::new(self.markdown);
        while let Some((event, range)) = iter.next() {
            if let Event::End(tag_end) = event
                && tag_end == stop_at
            {
                break;
            }
            self.push_inline_event(event, range, iter, &mut inlines, task_info.as_deref_mut());
        }
        fold_inline_html(inlines.finish())
    }

    fn push_inline_event<'b, I>(
        &mut self,
        event: Event<'b>,
        range: std::ops::Range<usize>,
        iter: &mut I,
        out: &mut InlineBuilder<'a>,
        task_info: Option<&mut Option<(bool, usize)>>,
    ) where
        I: Iterator<Item = (Event<'b>, std::ops::Range<usize>)>,
    {
        match event {
            Event::Text(text) => out.push_text(&text, range),
            Event::Code(code) => out.push_inline(Inline::Code(code.into_string())),
            Event::SoftBreak => out.push_inline(Inline::SoftBreak),
            Event::HardBreak => out.push_inline(Inline::HardBreak),
            Event::FootnoteReference(label) => {
                out.push_inline(Inline::FootnoteRef(label.into_string()));
            }
            Event::InlineHtml(html) | Event::Html(html) => {
                out.push_inline(Inline::HtmlInline(html.into_string()));
            }
            Event::InlineMath(math) => {
                out.push_inline(Inline::InlineMath(math.into_string()));
            }
            Event::DisplayMath(math) => {
                out.push_inline(Inline::DisplayMath(math.into_string()));
            }
            Event::TaskListMarker(checked) => {
                if let Some(info) = task_info
                    && info.is_none()
                {
                    *info = Some((checked, self.task_marker_offset(range)));
                }
            }
            Event::Start(Tag::Strong) => {
                let children = self.parse_inlines(iter, TagEnd::Strong, None);
                out.push_inline(Inline::Strong(children));
            }
            Event::Start(Tag::Emphasis) => {
                let children = self.parse_inlines(iter, TagEnd::Emphasis, None);
                out.push_inline(Inline::Emphasis(children));
            }
            Event::Start(Tag::Strikethrough) => {
                let children = self.parse_inlines(iter, TagEnd::Strikethrough, None);
                out.push_inline(Inline::Strikethrough(children));
            }
            Event::Start(Tag::Link {
                link_type,
                dest_url,
                title,
                ..
            }) => {
                let children = self.parse_inlines(iter, TagEnd::Link, None);
                // `[[Target]]` links are resolved by the knowledge engine (or a local fallback)
                // when clicked, so tag them with a private scheme.
                let url = if matches!(link_type, LinkType::WikiLink { .. }) {
                    format!("{WIKILINK_SCHEME}{dest_url}")
                } else {
                    dest_url.into_string()
                };
                out.push_inline(Inline::Link {
                    url,
                    title: title.into_string(),
                    inlines: children,
                });
            }
            Event::Start(Tag::Image {
                dest_url, title, ..
            }) => {
                let children = self.parse_inlines(iter, TagEnd::Image, None);
                let alt = collect_plain_text(&children);
                let mut url = extract_raw_windows_image_dest(self.markdown.get(range))
                    .unwrap_or_else(|| dest_url.into_string());
                let mut title = title.into_string();
                if url.is_empty() && !title.is_empty() {
                    let candidate = strip_matching_delimiters(&title);
                    if looks_like_image_destination(candidate) {
                        url = candidate.to_owned();
                        title.clear();
                    }
                }
                out.push_inline(Inline::Image { url, alt, title });
            }
            Event::Start(other) => {
                let end = other.to_end();
                let children = self.parse_inlines(iter, end, None);
                out.extend_inlines(children);
            }
            Event::Rule | Event::End(_) => {}
        }
    }
}

struct InlineBuilder<'a> {
    markdown: &'a str,
    inlines: Vec<Inline>,
    pending_text: String,
    pending_range: Option<std::ops::Range<usize>>,
}

impl<'a> InlineBuilder<'a> {
    fn new(markdown: &'a str) -> Self {
        Self {
            markdown,
            inlines: Vec::new(),
            pending_text: String::new(),
            pending_range: None,
        }
    }

    fn push_text(&mut self, text: &str, range: std::ops::Range<usize>) {
        if text.is_empty() {
            return;
        }
        if let Some(existing) = &mut self.pending_range {
            let contiguous = existing.end == range.start
                || (range.start == existing.end + 1
                    && self.markdown.as_bytes().get(existing.end) == Some(&b'\\'));
            if contiguous {
                existing.end = range.end;
            } else {
                self.flush_text();
                self.pending_range = Some(range);
            }
        } else {
            self.pending_range = Some(range);
        }
        self.pending_text.push_str(text);
    }

    fn flush_text(&mut self) {
        if self.pending_text.is_empty() {
            self.pending_range = None;
            return;
        }
        let text = std::mem::take(&mut self.pending_text);
        let range = self.pending_range.take();

        if text.contains("![") {
            if let Some(raw) = range.and_then(|r| self.markdown.get(r))
                && raw.contains("![")
                && raw.contains("](")
                && split_text_with_relaxed_images(raw, &mut self.inlines)
            {
                return;
            }
            if text.contains("](") && split_text_with_relaxed_images(&text, &mut self.inlines) {
                return;
            }
        }

        push_text_merged(&mut self.inlines, &text);
    }

    fn push_inline(&mut self, inline: Inline) {
        self.flush_text();
        self.inlines.push(inline);
    }

    fn extend_inlines(&mut self, items: Vec<Inline>) {
        self.flush_text();
        self.inlines.extend(items);
    }

    fn flush_into_blocks(&mut self, blocks: &mut Vec<Block>) {
        self.flush_text();
        if !self.inlines.is_empty() {
            blocks.push(Block::Paragraph(fold_inline_html(std::mem::take(
                &mut self.inlines,
            ))));
        }
    }

    fn finish(mut self) -> Vec<Inline> {
        self.flush_text();
        self.inlines
    }
}

fn strip_matching_delimiters(raw: &str) -> &str {
    let trimmed = raw.trim();
    trimmed
        .strip_prefix('<')
        .and_then(|s| s.strip_suffix('>'))
        .or_else(|| trimmed.strip_prefix('"').and_then(|s| s.strip_suffix('"')))
        .or_else(|| trimmed.strip_prefix('\'').and_then(|s| s.strip_suffix('\'')))
        .map(str::trim)
        .unwrap_or(trimmed)
}

fn is_windows_backslash_path(s: &str) -> bool {
    let bytes = s.as_bytes();
    (bytes.len() >= 3 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' && bytes[2] == b'\\')
        || s.starts_with(r"\\")
}

fn extract_raw_windows_image_dest(raw_markdown: Option<&str>) -> Option<String> {
    let raw = raw_markdown?;
    if !raw.starts_with("![") || !raw.ends_with(')') {
        return None;
    }
    let sep = raw.find("](")?;
    let dest_raw = &raw[sep + 2..raw.len() - 1];
    let cleaned = strip_matching_delimiters(dest_raw);
    if is_windows_backslash_path(cleaned) {
        Some(cleaned.to_owned())
    } else {
        None
    }
}

fn looks_like_image_destination(dest: &str) -> bool {
    if dest.is_empty() || dest.contains('\n') || dest.contains('\r') {
        return false;
    }
    let bytes = dest.as_bytes();
    if bytes
        .get(..7)
        .is_some_and(|b| b.eq_ignore_ascii_case(b"http://"))
        || bytes
            .get(..8)
            .is_some_and(|b| b.eq_ignore_ascii_case(b"https://"))
        || bytes
            .get(..7)
            .is_some_and(|b| b.eq_ignore_ascii_case(b"file://"))
        || bytes
            .get(..5)
            .is_some_and(|b| b.eq_ignore_ascii_case(b"data:"))
    {
        return true;
    }
    if is_windows_backslash_path(dest)
        || (bytes.len() >= 3
            && bytes[0].is_ascii_alphabetic()
            && bytes[1] == b':'
            && bytes[2] == b'/')
        || dest.contains('/')
        || dest.contains('\\')
    {
        return true;
    }
    let path_part = dest.split(['?', '#']).next().unwrap_or(dest);
    if let Some((_, ext)) = path_part.rsplit_once('.') {
        return matches!(
            ext.to_ascii_lowercase().as_str(),
            "png"
                | "jpg"
                | "jpeg"
                | "gif"
                | "webp"
                | "svg"
                | "bmp"
                | "ico"
                | "avif"
                | "tif"
                | "tiff"
        );
    }
    false
}

fn find_alt_close(text: &str, alt_start: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    let mut i = alt_start;
    let mut bracket_depth = 0usize;
    while i < bytes.len() {
        match bytes[i] {
            b'\n' | b'\r' => return None,
            b'\\' if i + 1 < bytes.len() => i += 2,
            b'[' => {
                bracket_depth += 1;
                i += 1;
            }
            b']' => {
                if bracket_depth == 0 {
                    return Some(i);
                }
                bracket_depth -= 1;
                i += 1;
            }
            _ => i += 1,
        }
    }
    None
}

fn find_dest_close(text: &str, dest_start: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    let mut i = dest_start;
    while i < bytes.len() && matches!(bytes[i], b' ' | b'\t') {
        i += 1;
    }
    if i >= bytes.len() {
        return None;
    }

    match bytes[i] {
        b'"' | b'\'' => {
            let quote = bytes[i];
            i += 1;
            while i < bytes.len() {
                if matches!(bytes[i], b'\n' | b'\r') {
                    return None;
                }
                if bytes[i] == quote {
                    let mut j = i + 1;
                    while j < bytes.len() && matches!(bytes[j], b' ' | b'\t') {
                        j += 1;
                    }
                    if j < bytes.len() && bytes[j] == b')' {
                        return Some(j);
                    }
                    return None;
                }
                i += 1;
            }
            None
        }
        b'<' => {
            i += 1;
            while i < bytes.len() {
                if matches!(bytes[i], b'\n' | b'\r') {
                    return None;
                }
                if bytes[i] == b'>' {
                    let mut j = i + 1;
                    while j < bytes.len() && matches!(bytes[j], b' ' | b'\t') {
                        j += 1;
                    }
                    if j < bytes.len() && bytes[j] == b')' {
                        return Some(j);
                    }
                    return None;
                }
                i += 1;
            }
            None
        }
        _ => {
            let mut paren_depth = 0usize;
            while i < bytes.len() {
                match bytes[i] {
                    b'\n' | b'\r' => return None,
                    b'(' => {
                        paren_depth += 1;
                        i += 1;
                    }
                    b')' => {
                        if paren_depth == 0 {
                            return Some(i);
                        }
                        paren_depth -= 1;
                        i += 1;
                    }
                    _ => i += 1,
                }
            }
            None
        }
    }
}

fn split_text_with_relaxed_images(text: &str, out: &mut Vec<Inline>) -> bool {
    let mut cursor = 0usize;
    let mut search_from = 0usize;
    let mut found_any = false;

    while let Some(rel) = text[search_from..].find("![") {
        let start = search_from + rel;
        // Skip backslash-escaped `\![`
        let preceded_by_backslash = start > 0 && text.as_bytes()[start - 1] == b'\\';
        if preceded_by_backslash {
            search_from = start + 2;
            continue;
        }

        let alt_start = start + 2;
        if let Some(alt_end) = find_alt_close(text, alt_start)
            && text.as_bytes().get(alt_end + 1) == Some(&b'(')
            && let Some(dest_end) = find_dest_close(text, alt_end + 2)
        {
            let raw_dest = &text[alt_end + 2..dest_end];
            let cleaned_dest = strip_matching_delimiters(raw_dest);
            if looks_like_image_destination(cleaned_dest) {
                if start > cursor {
                    push_text_merged(out, &text[cursor..start]);
                }
                out.push(Inline::Image {
                    url: cleaned_dest.to_owned(),
                    alt: text[alt_start..alt_end].to_owned(),
                    title: String::new(),
                });
                cursor = dest_end + 1;
                search_from = cursor;
                found_any = true;
                continue;
            }
        }

        search_from = start + 2;
    }

    if found_any && cursor < text.len() {
        push_text_merged(out, &text[cursor..]);
    }

    found_any
}

fn heading_level_to_u8(level: HeadingLevel) -> u8 {
    match level {
        HeadingLevel::H1 => 1,
        HeadingLevel::H2 => 2,
        HeadingLevel::H3 => 3,
        HeadingLevel::H4 => 4,
        HeadingLevel::H5 => 5,
        HeadingLevel::H6 => 6,
    }
}

fn push_text_merged(out: &mut Vec<Inline>, text: &str) {
    if text.is_empty() {
        return;
    }
    if let Some(Inline::Text(existing)) = out.last_mut() {
        existing.push_str(text);
    } else {
        out.push(Inline::Text(text.to_owned()));
    }
}

pub(crate) fn collect_plain_text(inlines: &[Inline]) -> String {
    let mut out = String::new();
    for inline in inlines {
        match inline {
            Inline::Text(s)
            | Inline::Code(s)
            | Inline::InlineMath(s)
            | Inline::DisplayMath(s) => out.push_str(s),
            Inline::Strong(children)
            | Inline::Emphasis(children)
            | Inline::Strikethrough(children)
            | Inline::Link {
                inlines: children, ..
            } => out.push_str(&collect_plain_text(children)),
            Inline::Image { alt, .. } => out.push_str(alt),
            Inline::HtmlImage(img) => out.push_str(&img.alt),
            Inline::SoftBreak | Inline::HardBreak => out.push(' '),
            Inline::FootnoteRef(label) => {
                out.push('[');
                out.push_str(label);
                out.push(']');
            }
            Inline::HtmlInline(_) => {}
        }
    }
    out
}

pub(crate) fn collect_blocks_plain_text(blocks: &[Block]) -> String {
    let mut parts = Vec::new();
    for block in blocks {
        let text = match block {
            Block::Heading { inlines, .. } | Block::Paragraph(inlines) => {
                collect_plain_text(inlines).trim().to_owned()
            }
            Block::List { start, items } => items
                .iter()
                .enumerate()
                .filter_map(|(idx, item)| {
                    let body = collect_blocks_plain_text(&item.blocks);
                    if body.is_empty() {
                        return None;
                    }
                    let prefix = match start {
                        Some(n) => format!("{}. ", n + idx as u64),
                        None => "• ".to_owned(),
                    };
                    Some(format!("{prefix}{body}"))
                })
                .collect::<Vec<_>>()
                .join("\n"),
            Block::BlockQuote(inner)
            | Block::Callout { blocks: inner, .. }
            | Block::FootnoteDefinition { blocks: inner, .. }
            | Block::Aligned { blocks: inner, .. } => collect_blocks_plain_text(inner),
            Block::CodeBlock { code, .. } => code.trim().to_owned(),
            Block::Table { headers, rows, .. } => {
                let mut lines = Vec::new();
                if !headers.is_empty() {
                    lines.push(
                        headers
                            .iter()
                            .map(|c| collect_plain_text(c).trim().to_owned())
                            .collect::<Vec<_>>()
                            .join(" | "),
                    );
                }
                for row in rows {
                    lines.push(
                        row.iter()
                            .map(|c| collect_plain_text(c).trim().to_owned())
                            .collect::<Vec<_>>()
                            .join(" | "),
                    );
                }
                lines.join("\n")
            }
            Block::HorizontalRule => "---".to_owned(),
            Block::HtmlBlock(html) => html.trim().to_owned(),
        };
        if !text.is_empty() {
            parts.push(text);
        }
    }
    parts.join("\n\n")
}

fn collect_footnote_defs(
    block: &Block,
    top_idx: usize,
    byte_offsets: &HashMap<String, usize>,
    out: &mut HashMap<String, FootnoteDef>,
) {
    match block {
        Block::FootnoteDefinition { label, blocks } => {
            out.entry(label.clone()).or_insert_with(|| FootnoteDef {
                byte_offset: byte_offsets.get(label).copied().unwrap_or(0),
                block_idx: Some(top_idx),
                preview_text: collect_blocks_plain_text(blocks),
                blocks: blocks.clone(),
            });
            for inner in blocks {
                collect_footnote_defs(inner, top_idx, byte_offsets, out);
            }
        }
        Block::BlockQuote(inner)
        | Block::Callout { blocks: inner, .. }
        | Block::Aligned { blocks: inner, .. } => {
            for b in inner {
                collect_footnote_defs(b, top_idx, byte_offsets, out);
            }
        }
        Block::List { items, .. } => {
            for item in items {
                for b in &item.blocks {
                    collect_footnote_defs(b, top_idx, byte_offsets, out);
                }
            }
        }
        Block::Heading { .. }
        | Block::Paragraph(_)
        | Block::CodeBlock { .. }
        | Block::Table { .. }
        | Block::HorizontalRule
        | Block::HtmlBlock(_) => {}
    }
}

fn collect_footnote_refs(
    block: &Block,
    top_idx: usize,
    top_byte_offset: usize,
    out: &mut HashMap<String, (usize, usize)>,
) {
    collect_footnote_refs_inner(block, top_idx, top_byte_offset, None, out);
}

fn collect_footnote_refs_inner(
    block: &Block,
    top_idx: usize,
    top_byte_offset: usize,
    skip_label: Option<&str>,
    out: &mut HashMap<String, (usize, usize)>,
) {
    match block {
        Block::Heading { inlines, .. } | Block::Paragraph(inlines) => {
            collect_footnote_refs_inlines(inlines, top_idx, top_byte_offset, skip_label, out);
        }
        Block::List { items, .. } => {
            for item in items {
                for b in &item.blocks {
                    collect_footnote_refs_inner(b, top_idx, top_byte_offset, skip_label, out);
                }
            }
        }
        Block::BlockQuote(inner)
        | Block::Callout { blocks: inner, .. }
        | Block::Aligned { blocks: inner, .. } => {
            for b in inner {
                collect_footnote_refs_inner(b, top_idx, top_byte_offset, skip_label, out);
            }
        }
        Block::FootnoteDefinition { label, blocks } => {
            for b in blocks {
                collect_footnote_refs_inner(
                    b,
                    top_idx,
                    top_byte_offset,
                    Some(label.as_str()),
                    out,
                );
            }
        }
        Block::Table { headers, rows, .. } => {
            for cell in headers {
                collect_footnote_refs_inlines(cell, top_idx, top_byte_offset, skip_label, out);
            }
            for row in rows {
                for cell in row {
                    collect_footnote_refs_inlines(cell, top_idx, top_byte_offset, skip_label, out);
                }
            }
        }
        Block::CodeBlock { .. } | Block::HorizontalRule | Block::HtmlBlock(_) => {}
    }
}

fn collect_footnote_refs_inlines(
    inlines: &[Inline],
    top_idx: usize,
    top_byte_offset: usize,
    skip_label: Option<&str>,
    out: &mut HashMap<String, (usize, usize)>,
) {
    for inline in inlines {
        match inline {
            Inline::FootnoteRef(label) => {
                if skip_label.is_some_and(|s| s.eq_ignore_ascii_case(label)) {
                    continue;
                }
                out.entry(label.clone())
                    .or_insert((top_idx, top_byte_offset));
            }
            Inline::Strong(children)
            | Inline::Emphasis(children)
            | Inline::Strikethrough(children)
            | Inline::Link {
                inlines: children, ..
            } => {
                collect_footnote_refs_inlines(children, top_idx, top_byte_offset, skip_label, out);
            }
            Inline::Text(_)
            | Inline::Code(_)
            | Inline::InlineMath(_)
            | Inline::DisplayMath(_)
            | Inline::Image { .. }
            | Inline::HtmlImage(_)
            | Inline::SoftBreak
            | Inline::HardBreak
            | Inline::HtmlInline(_) => {}
        }
    }
}

fn build_blockquote_or_callout(explicit_kind: Option<CalloutKind>, mut blocks: Vec<Block>) -> Block {
    if let Some(kind) = explicit_kind {
        strip_callout_marker(&mut blocks);
        return Block::Callout { kind, blocks };
    }

    if let Some(kind) = detect_callout_in_first_paragraph(&mut blocks) {
        return Block::Callout { kind, blocks };
    }

    Block::BlockQuote(blocks)
}

fn detect_callout_in_first_paragraph(blocks: &mut Vec<Block>) -> Option<CalloutKind> {
    let Some(Block::Paragraph(inlines)) = blocks.first_mut() else {
        return None;
    };
    let Some(Inline::Text(first_text)) = inlines.first_mut() else {
        return None;
    };

    let trimmed = first_text.trim_start();
    let rest = trimmed.strip_prefix("[!")?;
    let close_idx = rest.find(']')?;
    let marker = &rest[..close_idx];
    let kind = CalloutKind::from_marker(marker)?;

    let after_bracket = &rest[close_idx + 1..];
    // Only recognize `[!KIND]` if followed by end of text or whitespace/newline.
    if let Some(next_ch) = after_bracket.chars().next()
        && !next_ch.is_whitespace()
    {
        return None;
    }

    let cleaned = after_bracket.trim_start_matches([' ', '\t', '\r', '\n']);
    *first_text = cleaned.to_owned();
    if first_text.is_empty() {
        inlines.remove(0);
        while matches!(inlines.first(), Some(Inline::SoftBreak | Inline::HardBreak)) {
            inlines.remove(0);
        }
    }
    if inlines.is_empty() {
        blocks.remove(0);
    }

    Some(kind)
}

fn strip_callout_marker(blocks: &mut Vec<Block>) {
    let _ = detect_callout_in_first_paragraph(blocks);
}

fn autolink_blocks(blocks: &mut [Block]) {
    for block in blocks {
        match block {
            Block::Heading { inlines, .. } | Block::Paragraph(inlines) => {
                autolink_inlines(inlines);
            }
            Block::List { items, .. } => {
                for item in items {
                    autolink_blocks(&mut item.blocks);
                }
            }
            Block::BlockQuote(inner)
            | Block::Callout { blocks: inner, .. }
            | Block::FootnoteDefinition { blocks: inner, .. }
            | Block::Aligned { blocks: inner, .. } => {
                autolink_blocks(inner);
            }
            Block::Table { headers, rows, .. } => {
                for cell in headers {
                    autolink_inlines(cell);
                }
                for row in rows {
                    for cell in row {
                        autolink_inlines(cell);
                    }
                }
            }
            Block::CodeBlock { .. } | Block::HorizontalRule | Block::HtmlBlock(_) => {}
        }
    }
}

fn autolink_inlines(inlines: &mut Vec<Inline>) {
    let mut out = Vec::with_capacity(inlines.len());
    for inline in std::mem::take(inlines) {
        match inline {
            Inline::Text(text) => split_text_with_autolinks(&text, &mut out),
            Inline::Strong(mut children) => {
                autolink_inlines(&mut children);
                out.push(Inline::Strong(children));
            }
            Inline::Emphasis(mut children) => {
                autolink_inlines(&mut children);
                out.push(Inline::Emphasis(children));
            }
            Inline::Strikethrough(mut children) => {
                autolink_inlines(&mut children);
                out.push(Inline::Strikethrough(children));
            }
            // Never autolink inside existing links, inline code, images, or raw HTML.
            other => out.push(other),
        }
    }
    *inlines = out;
}

fn is_autolink_boundary_before(text: &str, start: usize) -> bool {
    let Some(prev) = text[..start].chars().next_back() else {
        return true;
    };
    prev.is_whitespace()
        || matches!(
            prev,
            '(' | '[' | '{' | '<' | '\'' | '"' | '*' | '_' | '~' | '（' | '【' | '「' | '『'
                | '《' | '：' | '，' | '。'
        )
}

fn is_autolink_stop_char(ch: char) -> bool {
    ch.is_whitespace()
        || matches!(
            ch,
            '<' | '>' | '"' | '`' | '（' | '）' | '【' | '】' | '「' | '」' | '『' | '』'
                | '《' | '》' | '，' | '。' | '；' | '：' | '！' | '？'
        )
}

fn trim_autolink_trailing(mut candidate: &str) -> &str {
    loop {
        if let Some(last) = candidate.chars().next_back() {
            if matches!(
                last,
                '.' | ',' | ':' | ';' | '!' | '?' | '\'' | '*' | '_' | '~' | ']' | '}'
            ) {
                candidate = &candidate[..candidate.len() - last.len_utf8()];
                continue;
            }
            if last == ')' {
                let open = candidate.bytes().filter(|&b| b == b'(').count();
                let close = candidate.bytes().filter(|&b| b == b')').count();
                if close > open {
                    candidate = &candidate[..candidate.len() - 1];
                    continue;
                }
            }
        }
        break;
    }
    candidate
}

fn validate_autolink_url(candidate: &str, is_www: bool) -> Option<String> {
    let after_prefix = if is_www {
        candidate.get(4..)?
    } else {
        let idx = candidate.find("://")?;
        candidate.get(idx + 3..)?
    };
    let host = after_prefix.split(['/', '?', '#']).next().unwrap_or("");
    if host.is_empty() || host.starts_with('.') || host.ends_with('.') {
        return None;
    }
    if is_www {
        let dot_idx = host.find('.')?;
        if dot_idx == 0 || dot_idx + 1 >= host.len() {
            return None;
        }
        Some(format!("https://{candidate}"))
    } else {
        Some(candidate.to_owned())
    }
}

fn find_next_autolink(text: &str, from: usize) -> Option<(usize, usize, String)> {
    let bytes = text.as_bytes();
    let mut i = from;
    while i < bytes.len() {
        let rest = &text[i..];
        let rest_bytes = rest.as_bytes();
        let matched = if rest_bytes.len() >= 8 && rest_bytes[..8].eq_ignore_ascii_case(b"https://") {
            Some((false, 8))
        } else if rest_bytes.len() >= 7 && rest_bytes[..7].eq_ignore_ascii_case(b"http://") {
            Some((false, 7))
        } else if rest_bytes.len() >= 4 && rest_bytes[..4].eq_ignore_ascii_case(b"www.") {
            Some((true, 4))
        } else {
            None
        };

        if let Some((is_www, min_len)) = matched
            && is_autolink_boundary_before(text, i)
        {
            let base = i + min_len;
            let mut end = base;
            for (rel, ch) in text[base..].char_indices() {
                if is_autolink_stop_char(ch) {
                    end = base + rel;
                    break;
                }
                end = base + rel + ch.len_utf8();
            }
            let candidate = trim_autolink_trailing(&text[i..end]);
            if let Some(url) = validate_autolink_url(candidate, is_www) {
                return Some((i, i + candidate.len(), url));
            }
        }

        let ch_len = rest.chars().next().map_or(1, char::len_utf8);
        i += ch_len;
    }
    None
}

fn split_text_with_autolinks(text: &str, out: &mut Vec<Inline>) {
    let mut cursor = 0;
    while let Some((start, end, url)) = find_next_autolink(text, cursor) {
        if start > cursor {
            push_text_merged(out, &text[cursor..start]);
        }
        let display = text[start..end].to_owned();
        out.push(Inline::Link {
            url,
            title: String::new(),
            inlines: vec![Inline::Text(display)],
        });
        cursor = end;
    }
    if cursor < text.len() {
        push_text_merged(out, &text[cursor..]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn duplicate_heading_slugs_get_numbered_suffixes() {
        let md = "# Intro\n\n## Intro\n\n### Intro\n\n## Next Step";
        let blocks = parse_markdown(md);
        let headings: Vec<(u8, String)> = blocks
            .into_iter()
            .filter_map(|b| match b {
                Block::Heading { level, slug, .. } => Some((level, slug)),
                _ => None,
            })
            .collect();

        assert_eq!(
            headings,
            vec![
                (1, "intro".to_owned()),
                (2, "intro-1".to_owned()),
                (3, "intro-2".to_owned()),
                (2, "next-step".to_owned()),
            ]
        );
    }

    #[test]
    fn gfm_table_parses_alignments_headers_and_rows() {
        let md = "\
| Left | Center | Right | Default |
| :--- | :----: | ----: | ------- |
| a    |   b    |     c | d       |
| 1    |   2    |     3 | 4       |
";
        let blocks = parse_markdown(md);
        assert_eq!(blocks.len(), 1);
        match &blocks[0] {
            Block::Table {
                alignments,
                headers,
                rows,
                ..
            } => {
                assert_eq!(
                    alignments,
                    &[
                        Alignment::Left,
                        Alignment::Center,
                        Alignment::Right,
                        Alignment::None
                    ]
                );
                assert_eq!(headers.len(), 4);
                assert_eq!(collect_plain_text(&headers[0]), "Left");
                assert_eq!(collect_plain_text(&headers[2]), "Right");
                assert_eq!(rows.len(), 2);
                assert_eq!(collect_plain_text(&rows[0][1]), "b");
                assert_eq!(collect_plain_text(&rows[1][3]), "4");
            }
            other => panic!("expected Table, got {other:?}"),
        }
    }

    #[test]
    fn task_list_extracts_exact_byte_offsets_and_checked_state() {
        let md = "- [ ] First task\n- [x] Second task\n- Plain item\n";
        let blocks = parse_markdown(md);
        assert_eq!(blocks.len(), 1);
        let Block::List { start, items } = &blocks[0] else {
            panic!("expected List");
        };
        assert_eq!(*start, None);
        assert_eq!(items.len(), 3);

        assert_eq!(items[0].checked, Some(false));
        let off0 = items[0].task_byte_offset.expect("task 0 offset");
        assert_eq!(&md[off0..off0 + 3], "[ ]");

        assert_eq!(items[1].checked, Some(true));
        let off1 = items[1].task_byte_offset.expect("task 1 offset");
        assert_eq!(&md[off1..off1 + 3], "[x]");

        assert_eq!(items[2].checked, None);
        assert_eq!(items[2].task_byte_offset, None);
    }

    #[test]
    fn callout_detection_strips_marker_and_preserves_body() {
        let md = "\
> [!NOTE]
> Helpful context here.

> [!WARNING] Watch out!
> Second line.

> Regular quote.
";
        let blocks = parse_markdown(md);
        assert_eq!(blocks.len(), 3);

        match &blocks[0] {
            Block::Callout { kind, blocks } => {
                assert_eq!(*kind, CalloutKind::Note);
                assert_eq!(blocks.len(), 1);
                let Block::Paragraph(inlines) = &blocks[0] else {
                    panic!("expected paragraph in NOTE callout");
                };
                assert_eq!(collect_plain_text(inlines), "Helpful context here.");
            }
            other => panic!("expected Note callout, got {other:?}"),
        }

        match &blocks[1] {
            Block::Callout { kind, blocks } => {
                assert_eq!(*kind, CalloutKind::Warning);
                assert_eq!(blocks.len(), 1);
                let Block::Paragraph(inlines) = &blocks[0] else {
                    panic!("expected paragraph in WARNING callout");
                };
                assert_eq!(collect_plain_text(inlines), "Watch out! Second line.");
            }
            other => panic!("expected Warning callout, got {other:?}"),
        }

        match &blocks[2] {
            Block::BlockQuote(blocks) => {
                assert_eq!(blocks.len(), 1);
            }
            other => panic!("expected BlockQuote, got {other:?}"),
        }
    }

    #[test]
    fn callout_all_kinds_recognized() {
        let md = "\
> [!TIP]
> A

> [!IMPORTANT]
> B

> [!CAUTION]
> C
";
        let blocks = parse_markdown(md);
        let kinds: Vec<CalloutKind> = blocks
            .into_iter()
            .filter_map(|b| match b {
                Block::Callout { kind, .. } => Some(kind),
                _ => None,
            })
            .collect();
        assert_eq!(
            kinds,
            vec![
                CalloutKind::Tip,
                CalloutKind::Important,
                CalloutKind::Caution,
            ]
        );
    }

    #[test]
    fn wikilinks_become_private_scheme_links_with_alias_text() {
        let blocks = parse_markdown("See [[Project Plan#Goals|the plan]] and [[Other]].");
        let Block::Paragraph(inlines) = &blocks[0] else {
            panic!("expected paragraph");
        };
        let links: Vec<(String, String)> = inlines
            .iter()
            .filter_map(|i| match i {
                Inline::Link { url, inlines, .. } => {
                    Some((url.clone(), collect_plain_text(inlines)))
                }
                _ => None,
            })
            .collect();
        assert_eq!(
            links,
            vec![
                ("wikilink:Project Plan#Goals".to_owned(), "the plan".to_owned()),
                ("wikilink:Other".to_owned(), "Other".to_owned()),
            ]
        );
    }

    #[test]
    fn bare_urls_are_autolinked_outside_links_and_code() {
        let md = "\
- Ticket: https://www.miniatur-wunderland.de/
- See (https://example.com/a_(b)).
- Visit www.example.org/path, please!
- Already [https://example.com](https://other.test) and `https://code.test`

```
https://fenced.test
```
";
        let blocks = parse_markdown(md);
        let Block::List { items, .. } = &blocks[0] else {
            panic!("expected list");
        };

        // 1. Bare https URL
        let Block::Paragraph(inlines0) = &items[0].blocks[0] else {
            panic!("expected paragraph");
        };
        assert_eq!(
            inlines0,
            &vec![
                Inline::Text("Ticket: ".to_owned()),
                Inline::Link {
                    url: "https://www.miniatur-wunderland.de/".to_owned(),
                    title: String::new(),
                    inlines: vec![Inline::Text(
                        "https://www.miniatur-wunderland.de/".to_owned()
                    )],
                },
            ]
        );

        // 2. Balanced parentheses + trailing period stripped
        let Block::Paragraph(inlines1) = &items[1].blocks[0] else {
            panic!("expected paragraph");
        };
        assert_eq!(
            inlines1,
            &vec![
                Inline::Text("See (".to_owned()),
                Inline::Link {
                    url: "https://example.com/a_(b)".to_owned(),
                    title: String::new(),
                    inlines: vec![Inline::Text("https://example.com/a_(b)".to_owned())],
                },
                Inline::Text(").".to_owned()),
            ]
        );

        // 3. Bare www. URL gets https:// scheme and trailing comma stripped
        let Block::Paragraph(inlines2) = &items[2].blocks[0] else {
            panic!("expected paragraph");
        };
        assert_eq!(
            inlines2,
            &vec![
                Inline::Text("Visit ".to_owned()),
                Inline::Link {
                    url: "https://www.example.org/path".to_owned(),
                    title: String::new(),
                    inlines: vec![Inline::Text("www.example.org/path".to_owned())],
                },
                Inline::Text(", please!".to_owned()),
            ]
        );

        // 4. Existing link and inline code are not double-linked
        let Block::Paragraph(inlines3) = &items[3].blocks[0] else {
            panic!("expected paragraph");
        };
        assert!(matches!(
            &inlines3[1],
            Inline::Link { url, inlines, .. }
                if url == "https://other.test"
                    && matches!(inlines.as_slice(), [Inline::Text(t)] if t == "https://example.com")
        ));
        assert!(matches!(&inlines3[3], Inline::Code(c) if c == "https://code.test"));

        // 5. Code block untouched
        assert!(matches!(&blocks[1], Block::CodeBlock { code, .. } if code == "https://fenced.test"));
    }

    #[test]
    fn autolink_handles_multibyte_utf8_emojis_and_umlauts_without_panicking() {
        let md = "\
# Germany Itinerary — Revised Version

> 🟨 **Highlight legend:** Lübeck → Meßberg — €300.05

- ✅ **BOOKED** — 07:30–11:45 — Ticket: https://www.miniatur-wunderland.de/
- 中文：https://example.com/path?a=1&b=2#top，結束
";
        let blocks = parse_markdown(md);
        assert_eq!(blocks.len(), 3);

        let Block::List { items, .. } = &blocks[2] else {
            panic!("expected list");
        };
        let Block::Paragraph(inlines0) = &items[0].blocks[0] else {
            panic!("expected paragraph");
        };
        assert!(inlines0.iter().any(|inline| matches!(
            inline,
            Inline::Link { url, .. } if url == "https://www.miniatur-wunderland.de/"
        )));

        let Block::Paragraph(inlines1) = &items[1].blocks[0] else {
            panic!("expected paragraph");
        };
        assert_eq!(
            inlines1,
            &vec![
                Inline::Text("中文：".to_owned()),
                Inline::Link {
                    url: "https://example.com/path?a=1&b=2#top".to_owned(),
                    title: String::new(),
                    inlines: vec![Inline::Text(
                        "https://example.com/path?a=1&b=2#top".to_owned()
                    )],
                },
                Inline::Text("，結束".to_owned()),
            ]
        );
    }

    #[test]
    fn images_support_quoted_windows_paths_and_unescaped_spaces() {
        let md = r#"![Screenshot 2026-06-10 165603]("C:\Users\Michael\Pictures\Screenshots\Screenshot 2026-06-10 165603.png")

![Unquoted](C:\Users\Michael\_shots\my pic (1).png)

![Angle](<C:\Users\Michael\_shots\pic.png>)

`![InCode]("C:\Users\Michael\a.png")`
"#;
        let blocks = parse_markdown(md);
        assert_eq!(blocks.len(), 4);

        assert_eq!(
            blocks[0],
            Block::Paragraph(vec![Inline::Image {
                url: r"C:\Users\Michael\Pictures\Screenshots\Screenshot 2026-06-10 165603.png"
                    .to_owned(),
                alt: "Screenshot 2026-06-10 165603".to_owned(),
                title: String::new(),
            }])
        );

        assert_eq!(
            blocks[1],
            Block::Paragraph(vec![Inline::Image {
                url: r"C:\Users\Michael\_shots\my pic (1).png".to_owned(),
                alt: "Unquoted".to_owned(),
                title: String::new(),
            }])
        );

        assert_eq!(
            blocks[2],
            Block::Paragraph(vec![Inline::Image {
                url: r"C:\Users\Michael\_shots\pic.png".to_owned(),
                alt: "Angle".to_owned(),
                title: String::new(),
            }])
        );

        assert!(matches!(
            &blocks[3],
            Block::Paragraph(inlines) if matches!(inlines.as_slice(), [Inline::Code(_)])
        ));
    }

    #[test]
    fn parses_inline_and_display_math_without_mangling_currency() {
        let md = "\
Inline $E = mc^2$ costs $5 and $10.

$$
x = \\frac{-b \\pm \\sqrt{b^2 - 4ac}}{2a}
$$
";
        let blocks = parse_markdown(md);
        assert_eq!(blocks.len(), 2);

        let Block::Paragraph(inlines0) = &blocks[0] else {
            panic!("expected paragraph");
        };
        assert!(inlines0.iter().any(|i| matches!(i, Inline::InlineMath(s) if s == "E = mc^2")));
        let plain0 = collect_plain_text(inlines0);
        assert!(plain0.contains("$5 and $10."));

        let Block::Paragraph(inlines1) = &blocks[1] else {
            panic!("expected display math paragraph");
        };
        assert!(matches!(
            inlines1.as_slice(),
            [Inline::DisplayMath(s)] if s.contains(r"\frac{-b \pm \sqrt{b^2 - 4ac}}{2a}")
        ));
    }

    #[test]
    fn parses_footnote_reference_and_indexes_definition_preview_and_offsets() {
        let md = "\
Markdown was created in 2004[^1]. See also[^Note] and[^missing].

[^1]: John Gruber and Aaron Swartz collaborated on the original syntax.

[^note]: Multi-part **formatted** `note`.

    Second paragraph with https://example.com.
";
        let parsed = parse_markdown_with_offsets(md);
        assert_eq!(parsed.blocks.len(), 3);

        let Block::Paragraph(inlines0) = &parsed.blocks[0] else {
            panic!("expected paragraph");
        };
        assert!(inlines0.iter().any(|i| matches!(i, Inline::FootnoteRef(l) if l == "1")));
        assert!(inlines0.iter().any(|i| matches!(i, Inline::FootnoteRef(l) if l == "Note")));
        // GFM footnotes keep undefined [^missing] as literal text rather than a broken reference.
        assert!(collect_plain_text(inlines0).contains("[^missing]"));

        let def1 = lookup_footnote(&parsed.footnote_defs, "1").expect("footnote 1");
        assert_eq!(def1.byte_offset, md.find("[^1]:").unwrap());
        assert_eq!(def1.block_idx, Some(1));
        assert_eq!(
            def1.preview_text,
            "John Gruber and Aaron Swartz collaborated on the original syntax."
        );

        let def_note = lookup_footnote(&parsed.footnote_defs, "Note").expect("case-insensitive lookup");
        assert_eq!(def_note.byte_offset, md.find("[^note]:").unwrap());
        assert_eq!(def_note.block_idx, Some(2));
        assert!(def_note.preview_text.contains("Multi-part formatted note."));
        assert!(def_note.preview_text.contains("Second paragraph with https://example.com."));

        assert!(lookup_footnote(&parsed.footnote_defs, "missing").is_none());
        assert_eq!(lookup_footnote(&parsed.footnote_ref_blocks, "1"), Some(&(0, 0)));
    }

    #[test]
    fn readme_html_header_becomes_aligned_blocks_with_one_range_each() {
        let md = "<p align=\"center\">\n  <img src=\"assets/icon.svg\" width=\"72\" height=\"72\" alt=\"MyMD logo\">\n</p>\n\n<h1 align=\"center\">MyMD</h1>\n\n<!-- hidden -->\n\n## Highlights\n";
        let parsed = parse_markdown_with_offsets(md);
        assert_eq!(parsed.blocks.len(), 3, "{:#?}", parsed.blocks);
        assert_eq!(parsed.block_ranges.len(), parsed.blocks.len());
        assert!(matches!(
            &parsed.blocks[0],
            Block::Aligned { align: Alignment::Center, dir: None, blocks }
                if matches!(blocks.as_slice(), [Block::Paragraph(i)] if matches!(i.as_slice(), [Inline::HtmlImage(img)] if img.width == Some(72)))
        ));
        assert!(matches!(
            &parsed.blocks[1],
            Block::Aligned { blocks, .. }
                if matches!(blocks.as_slice(), [Block::Heading { level: 1, slug, .. }] if slug == "mymd")
        ));
        assert_eq!(parsed.heading_byte_offsets.get("mymd"), Some(&md.find("<h1").unwrap()));
        assert!(matches!(&parsed.blocks[2], Block::Heading { level: 2, .. }));
    }

    #[test]
    fn div_wrapper_around_markdown_groups_the_blocks_between() {
        let md = "Intro\n\n<div align=\"center\">\n\n![logo](logo.png)\n\n**Bold** text\n\n</div>\n\nAfter\n";
        let parsed = parse_markdown_with_offsets(md);
        assert_eq!(parsed.blocks.len(), 3, "{:#?}", parsed.blocks);
        assert_eq!(parsed.block_ranges.len(), 3);
        let Block::Aligned { align, dir, blocks } = &parsed.blocks[1] else {
            panic!("expected aligned wrapper: {:#?}", parsed.blocks[1]);
        };
        assert_eq!(*align, Alignment::Center);
        assert_eq!(*dir, None);
        assert_eq!(blocks.len(), 2);
        let start = md.find("<div").unwrap();
        let end = md.find("</div>").unwrap() + "</div>".len();
        assert!(parsed.block_ranges[1].start == start && parsed.block_ranges[1].end >= end);
        assert!(matches!(&parsed.blocks[2], Block::Paragraph(_)));
    }

    #[test]
    fn div_dir_rtl_wrapper_preserves_direction_without_align() {
        let md = "<div dir=\"rtl\">\n\nمرحبا بالعالم\n\n</div>\n";
        let parsed = parse_markdown_with_offsets(md);
        assert_eq!(parsed.blocks.len(), 1, "{:#?}", parsed.blocks);
        let Block::Aligned { align, dir, blocks } = &parsed.blocks[0] else {
            panic!("expected aligned wrapper with dir: {:#?}", parsed.blocks[0]);
        };
        assert_eq!(*align, Alignment::None);
        assert_eq!(*dir, Some(DirHint::Rtl));
        assert_eq!(blocks.len(), 1);
    }

    #[test]
    fn inline_html_in_a_paragraph_folds_into_formatting() {
        let blocks = parse_markdown("Press <kbd>Ctrl</kbd> + <b>K</b> <img src=\"k.png\" width=\"12\">\n");
        let Block::Paragraph(inlines) = &blocks[0] else {
            panic!("expected paragraph");
        };
        assert!(inlines.iter().any(|i| matches!(i, Inline::Code(c) if c == "Ctrl")));
        assert!(inlines.iter().any(|i| matches!(i, Inline::Strong(_))));
        assert!(inlines.iter().any(|i| matches!(i, Inline::HtmlImage(img) if img.width == Some(12))));
        assert!(!inlines.iter().any(|i| matches!(i, Inline::HtmlInline(_))));
    }
}
