use std::collections::HashMap;

use pulldown_cmark::{
    Alignment as CmarkAlignment, BlockQuoteKind, CodeBlockKind, Event, HeadingLevel, Options,
    Parser, Tag, TagEnd,
};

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
    pub blocks: Vec<Block>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Inline {
    Text(String),
    Strong(Vec<Inline>),
    Emphasis(Vec<Inline>),
    Strikethrough(Vec<Inline>),
    Code(String),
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
    },
    HorizontalRule,
    FootnoteDefinition {
        label: String,
        blocks: Vec<Block>,
    },
    HtmlBlock(String),
}

#[derive(Debug, Clone, Default)]
pub(crate) struct ParsedDocument {
    pub blocks: Vec<Block>,
    pub block_ranges: Vec<std::ops::Range<usize>>,
    pub heading_byte_offsets: HashMap<String, usize>,
}

pub fn parse_markdown(markdown: &str) -> Vec<Block> {
    parse_markdown_with_offsets(markdown).blocks
}

pub(crate) fn parse_markdown_with_offsets(markdown: &str) -> ParsedDocument {
    let options = Options::ENABLE_TABLES
        | Options::ENABLE_FOOTNOTES
        | Options::ENABLE_STRIKETHROUGH
        | Options::ENABLE_TASKLISTS
        | Options::ENABLE_HEADING_ATTRIBUTES;

    let mut iter = Parser::new_ext(markdown, options).into_offset_iter();
    let mut state = ParserState {
        markdown,
        slug_counts: HashMap::new(),
        heading_byte_offsets: HashMap::new(),
    };
    let mut block_ranges = Vec::new();
    let blocks = state.parse_blocks(&mut iter, None, Some(&mut block_ranges));
    ParsedDocument {
        blocks,
        block_ranges,
        heading_byte_offsets: state.heading_byte_offsets,
    }
}

struct ParserState<'a> {
    markdown: &'a str,
    slug_counts: HashMap<String, usize>,
    heading_byte_offsets: HashMap<String, usize>,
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
        let mut loose_inlines = Vec::new();
        let mut loose_range: Option<std::ops::Range<usize>> = None;

        let flush_with_range = |inlines: &mut Vec<Inline>,
                                range: &mut Option<std::ops::Range<usize>>,
                                blocks: &mut Vec<Block>,
                                out_ranges: &mut Option<&mut Vec<std::ops::Range<usize>>>| {
            let before = blocks.len();
            flush_inlines(inlines, blocks);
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
                    blocks.push(Block::HtmlBlock(html));
                    if let Some(r_vec) = out_ranges.as_deref_mut() {
                        r_vec.push(range);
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
                    let (headers, rows) = self.parse_table(iter);
                    blocks.push(Block::Table {
                        alignments,
                        headers,
                        rows,
                    });
                    if let Some(r_vec) = out_ranges.as_deref_mut() {
                        r_vec.push(range);
                    }
                }
                Event::Start(Tag::FootnoteDefinition(label)) => {
                    flush_with_range(&mut loose_inlines, &mut loose_range, &mut blocks, &mut out_ranges);
                    let inner = self.parse_blocks(iter, Some(TagEnd::FootnoteDefinition), None);
                    blocks.push(Block::FootnoteDefinition {
                        label: label.into_string(),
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
        while let Some((event, _range)) = iter.next() {
            match event {
                Event::End(TagEnd::List(is_ordered)) if is_ordered == ordered => break,
                Event::Start(Tag::Item) => {
                    items.push(self.parse_single_list_item(iter));
                }
                _ => {}
            }
        }
        items
    }

    fn parse_single_list_item<'b, I>(&mut self, iter: &mut I) -> ListItem
    where
        I: Iterator<Item = (Event<'b>, std::ops::Range<usize>)>,
    {
        let mut blocks = Vec::new();
        let mut loose_inlines = Vec::new();
        let mut task_info: Option<(bool, usize)> = None;

        while let Some((event, range)) = iter.next() {
            match event {
                Event::End(TagEnd::Item) => {
                    flush_inlines(&mut loose_inlines, &mut blocks);
                    break;
                }
                Event::TaskListMarker(checked) => {
                    if task_info.is_none() {
                        task_info = Some((checked, self.task_marker_offset(range)));
                    }
                }
                Event::Start(Tag::Paragraph) => {
                    flush_inlines(&mut loose_inlines, &mut blocks);
                    let inlines = self.parse_inlines(iter, TagEnd::Paragraph, Some(&mut task_info));
                    blocks.push(Block::Paragraph(inlines));
                }
                Event::Start(Tag::Heading { level, id, .. }) => {
                    flush_inlines(&mut loose_inlines, &mut blocks);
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
                    flush_inlines(&mut loose_inlines, &mut blocks);
                    let inner = self.parse_blocks(iter, Some(TagEnd::BlockQuote(kind)), None);
                    blocks.push(build_blockquote_or_callout(
                        kind.map(CalloutKind::from),
                        inner,
                    ));
                }
                Event::Start(Tag::CodeBlock(kind)) => {
                    flush_inlines(&mut loose_inlines, &mut blocks);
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
                    flush_inlines(&mut loose_inlines, &mut blocks);
                    let html = self.parse_html_block(iter);
                    blocks.push(Block::HtmlBlock(html));
                }
                Event::Start(Tag::List(start)) => {
                    flush_inlines(&mut loose_inlines, &mut blocks);
                    let nested = self.parse_list_items(iter, start.is_some());
                    blocks.push(Block::List {
                        start,
                        items: nested,
                    });
                }
                Event::Start(Tag::Table(alignments)) => {
                    flush_inlines(&mut loose_inlines, &mut blocks);
                    let alignments = alignments.into_iter().map(Alignment::from).collect();
                    let (headers, rows) = self.parse_table(iter);
                    blocks.push(Block::Table {
                        alignments,
                        headers,
                        rows,
                    });
                }
                Event::Rule => {
                    flush_inlines(&mut loose_inlines, &mut blocks);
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

        flush_inlines(&mut loose_inlines, &mut blocks);
        ListItem {
            checked: task_info.map(|(c, _)| c),
            task_byte_offset: task_info.map(|(_, off)| off),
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

    fn parse_table<'b, I>(&mut self, iter: &mut I) -> (Vec<Vec<Inline>>, Vec<Vec<Vec<Inline>>>)
    where
        I: Iterator<Item = (Event<'b>, std::ops::Range<usize>)>,
    {
        let mut headers = Vec::new();
        let mut rows = Vec::new();

        while let Some((event, _range)) = iter.next() {
            match event {
                Event::End(TagEnd::Table) => break,
                Event::Start(Tag::TableHead) => {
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
                }
                _ => {}
            }
        }

        (headers, rows)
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
        let mut inlines = Vec::new();
        while let Some((event, range)) = iter.next() {
            if let Event::End(tag_end) = event
                && tag_end == stop_at
            {
                break;
            }
            self.push_inline_event(event, range, iter, &mut inlines, task_info.as_deref_mut());
        }
        inlines
    }

    fn push_inline_event<'b, I>(
        &mut self,
        event: Event<'b>,
        range: std::ops::Range<usize>,
        iter: &mut I,
        out: &mut Vec<Inline>,
        task_info: Option<&mut Option<(bool, usize)>>,
    ) where
        I: Iterator<Item = (Event<'b>, std::ops::Range<usize>)>,
    {
        match event {
            Event::Text(text) => push_text_merged(out, &text),
            Event::Code(code) => out.push(Inline::Code(code.into_string())),
            Event::SoftBreak => out.push(Inline::SoftBreak),
            Event::HardBreak => out.push(Inline::HardBreak),
            Event::FootnoteReference(label) => {
                out.push(Inline::FootnoteRef(label.into_string()));
            }
            Event::InlineHtml(html) | Event::Html(html) => {
                out.push(Inline::HtmlInline(html.into_string()));
            }
            Event::InlineMath(math) | Event::DisplayMath(math) => {
                out.push(Inline::Code(math.into_string()));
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
                out.push(Inline::Strong(children));
            }
            Event::Start(Tag::Emphasis) => {
                let children = self.parse_inlines(iter, TagEnd::Emphasis, None);
                out.push(Inline::Emphasis(children));
            }
            Event::Start(Tag::Strikethrough) => {
                let children = self.parse_inlines(iter, TagEnd::Strikethrough, None);
                out.push(Inline::Strikethrough(children));
            }
            Event::Start(Tag::Link {
                dest_url, title, ..
            }) => {
                let children = self.parse_inlines(iter, TagEnd::Link, None);
                out.push(Inline::Link {
                    url: dest_url.into_string(),
                    title: title.into_string(),
                    inlines: children,
                });
            }
            Event::Start(Tag::Image {
                dest_url, title, ..
            }) => {
                let children = self.parse_inlines(iter, TagEnd::Image, None);
                let alt = collect_plain_text(&children);
                out.push(Inline::Image {
                    url: dest_url.into_string(),
                    alt,
                    title: title.into_string(),
                });
            }
            Event::Start(other) => {
                let end = other.to_end();
                let children = self.parse_inlines(iter, end, None);
                out.extend(children);
            }
            Event::Rule | Event::End(_) => {}
        }
    }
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

fn flush_inlines(buf: &mut Vec<Inline>, blocks: &mut Vec<Block>) {
    if !buf.is_empty() {
        blocks.push(Block::Paragraph(std::mem::take(buf)));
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
            Inline::Text(s) | Inline::Code(s) => out.push_str(s),
            Inline::Strong(children)
            | Inline::Emphasis(children)
            | Inline::Strikethrough(children)
            | Inline::Link {
                inlines: children, ..
            } => out.push_str(&collect_plain_text(children)),
            Inline::Image { alt, .. } => out.push_str(alt),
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
}
