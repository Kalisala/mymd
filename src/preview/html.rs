//! Converts the subset of raw HTML that README files commonly use into preview AST nodes,
//! so `<p align="center"><img …></p>` renders instead of showing up as source text.
//!
//! The subset: `p`, `div`, `center`, `section`, `h1`–`h6`, `hr`, `br`, `img`, `a`, `picture`,
//! text-level formatting tags (`b`, `strong`, `i`, `em`, `s`, `del`, `code`, `kbd`, `span`, …),
//! comments and character references. Anything else makes the converter give up, and the caller
//! keeps the block as raw HTML (shown as a code box), so unsupported markup never disappears.

use super::ast::{Alignment, Block, HtmlImage, Inline};
use crate::bidi::DirHint;

/// What a raw HTML block turned into.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum HtmlBlockForm {
    /// Converted content. Empty when the block held only comments or whitespace.
    Blocks(Vec<Block>),
    /// Only an opening wrapper tag such as `<div align="center">` or `<div dir="rtl">`: the
    /// Markdown blocks that follow belong inside it, up to the matching
    /// [`HtmlBlockForm::CloseWrapper`].
    OpenWrapper {
        tag: String,
        align: Alignment,
        dir: Option<DirHint>,
    },
    /// Only a closing wrapper tag such as `</div>`.
    CloseWrapper { tag: String },
    /// Outside the supported subset: keep the block as raw HTML.
    Raw,
}

/// Converts one raw HTML block. `slug_for` names each converted heading.
pub(crate) fn convert_html_block(
    html: &str,
    slug_for: &mut dyn FnMut(&[Inline]) -> String,
) -> HtmlBlockForm {
    let tokens = tokenize(html);

    let mut significant = tokens
        .iter()
        .filter(|t| !matches!(t, Token::Text(s) if is_blank(s)));
    if let (Some(only), None) = (significant.next(), significant.next()) {
        match only {
            Token::Open {
                name,
                attrs,
                self_closing: false,
            } if is_wrapper_tag(name) => {
                return HtmlBlockForm::OpenWrapper {
                    tag: name.clone(),
                    align: element_alignment(name, attrs),
                    dir: element_dir(attrs),
                };
            }
            Token::Close(name) if is_wrapper_tag(name) => {
                return HtmlBlockForm::CloseWrapper { tag: name.clone() };
            }
            _ => {}
        }
    }

    let tree = build_tree(tokens);
    let mut converter = Converter { slug_for };
    match converter.blocks(&tree) {
        Some(blocks) => HtmlBlockForm::Blocks(blocks),
        None => HtmlBlockForm::Raw,
    }
}

/// Folds inline HTML tags that Markdown split into separate [`Inline::HtmlInline`] pieces
/// (`<b>`, text, `</b>`) into nested inlines, and turns `<img>`/`<br>` into real nodes.
/// Tags outside the subset are left as they were.
pub(crate) fn fold_inline_html(inlines: Vec<Inline>) -> Vec<Inline> {
    if !contains_inline_html(&inlines) {
        return inlines;
    }

    struct Frame {
        name: String,
        attrs: Vec<(String, String)>,
        children: Vec<Inline>,
    }

    let mut root: Vec<Inline> = Vec::new();
    let mut frames: Vec<Frame> = Vec::new();

    fn current<'v>(root: &'v mut Vec<Inline>, frames: &'v mut [Frame]) -> &'v mut Vec<Inline> {
        match frames.last_mut() {
            Some(frame) => &mut frame.children,
            None => root,
        }
    }

    fn close_frame(frame: Frame, root: &mut Vec<Inline>, frames: &mut [Frame]) {
        let wrapped = wrap_inline(&frame.name, &frame.attrs, frame.children);
        current(root, frames).extend(wrapped);
    }

    for inline in inlines {
        let inline = match inline {
            Inline::Strong(c) => Inline::Strong(fold_inline_html(c)),
            Inline::Emphasis(c) => Inline::Emphasis(fold_inline_html(c)),
            Inline::Strikethrough(c) => Inline::Strikethrough(fold_inline_html(c)),
            Inline::Link {
                url,
                title,
                inlines,
            } => Inline::Link {
                url,
                title,
                inlines: fold_inline_html(inlines),
            },
            Inline::HtmlInline(raw) => {
                let tokens = tokenize(&raw);
                let all_known = tokens.iter().all(|t| match t {
                    Token::Open { name, .. } | Token::Close(name) => is_inline_tag(name),
                    Token::Text(_) => true,
                });
                if !all_known {
                    current(&mut root, &mut frames).push(Inline::HtmlInline(raw));
                    continue;
                }
                for token in tokens {
                    match token {
                        Token::Text(text) => {
                            push_text(current(&mut root, &mut frames), &text);
                        }
                        Token::Open {
                            name,
                            attrs,
                            self_closing,
                        } => {
                            if self_closing || is_void_tag(&name) {
                                let wrapped = wrap_inline(&name, &attrs, Vec::new());
                                current(&mut root, &mut frames).extend(wrapped);
                            } else {
                                frames.push(Frame {
                                    name,
                                    attrs,
                                    children: Vec::new(),
                                });
                            }
                        }
                        Token::Close(name) => {
                            if let Some(pos) = frames.iter().rposition(|f| f.name == name) {
                                while frames.len() > pos {
                                    let frame = frames.pop().expect("frame above pos");
                                    close_frame(frame, &mut root, &mut frames);
                                }
                            }
                        }
                    }
                }
                continue;
            }
            other => other,
        };
        current(&mut root, &mut frames).push(inline);
    }

    // Tags left open run to the end of the paragraph, as in a browser.
    while let Some(frame) = frames.pop() {
        close_frame(frame, &mut root, &mut frames);
    }
    root
}

fn contains_inline_html(inlines: &[Inline]) -> bool {
    inlines.iter().any(|inline| match inline {
        Inline::HtmlInline(_) => true,
        Inline::Strong(c) | Inline::Emphasis(c) | Inline::Strikethrough(c) => {
            contains_inline_html(c)
        }
        Inline::Link { inlines, .. } => contains_inline_html(inlines),
        _ => false,
    })
}

/// Wraps already-converted children in the inline node an element stands for.
fn wrap_inline(name: &str, attrs: &[(String, String)], children: Vec<Inline>) -> Vec<Inline> {
    match name {
        "img" => image_from_attrs(attrs)
            .map(|img| vec![Inline::HtmlImage(img)])
            .unwrap_or_default(),
        "br" => vec![Inline::HardBreak],
        "b" | "strong" => vec![Inline::Strong(children)],
        "i" | "em" | "cite" | "var" | "dfn" => vec![Inline::Emphasis(children)],
        "s" | "del" | "strike" => vec![Inline::Strikethrough(children)],
        "code" | "kbd" | "tt" | "samp" => {
            vec![Inline::Code(super::ast::collect_plain_text(&children))]
        }
        "a" => match attr(attrs, "href").filter(|h| !h.trim().is_empty()) {
            Some(href) => vec![Inline::Link {
                url: href.trim().to_owned(),
                title: attr(attrs, "title").unwrap_or_default().to_owned(),
                inlines: children,
            }],
            None => children,
        },
        "source" | "wbr" => Vec::new(),
        "bdo" => match element_dir(attrs) {
            Some(DirHint::Rtl) => wrap_bidi_controls(children, "\u{202E}", "\u{202C}"),
            Some(DirHint::Ltr) => wrap_bidi_controls(children, "\u{202D}", "\u{202C}"),
            _ => children,
        },
        "bdi" => match element_dir(attrs) {
            Some(DirHint::Rtl) => wrap_bidi_controls(children, "\u{2067}", "\u{2069}"),
            Some(DirHint::Ltr) => wrap_bidi_controls(children, "\u{2066}", "\u{2069}"),
            None | Some(DirHint::Auto) => wrap_bidi_controls(children, "\u{2068}", "\u{2069}"),
        },
        // Transparent wrappers: preserve explicit `dir` / `style="direction: …"` via Unicode
        // isolates so `bidi::push_visual_line_sections` resolves and strips them cleanly.
        _ => match element_dir(attrs) {
            Some(DirHint::Rtl) => wrap_bidi_controls(children, "\u{2067}", "\u{2069}"),
            Some(DirHint::Ltr) => wrap_bidi_controls(children, "\u{2066}", "\u{2069}"),
            Some(DirHint::Auto) => wrap_bidi_controls(children, "\u{2068}", "\u{2069}"),
            None => children,
        },
    }
}

fn wrap_bidi_controls(mut children: Vec<Inline>, open: &str, close: &str) -> Vec<Inline> {
    if children.is_empty() {
        return children;
    }
    if let Some(Inline::Text(first)) = children.first_mut() {
        first.insert_str(0, open);
    } else {
        children.insert(0, Inline::Text(open.to_owned()));
    }
    if let Some(Inline::Text(last)) = children.last_mut() {
        last.push_str(close);
    } else {
        children.push(Inline::Text(close.to_owned()));
    }
    children
}

// ---------------------------------------------------------------------------------------------
// Tokenizer
// ---------------------------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
enum Token {
    Open {
        name: String,
        attrs: Vec<(String, String)>,
        self_closing: bool,
    },
    Close(String),
    Text(String),
}

/// A forgiving tokenizer: comments, doctypes and processing instructions are dropped, and a
/// `<` that does not start a well-formed tag is kept as text.
fn tokenize(html: &str) -> Vec<Token> {
    let bytes = html.as_bytes();
    let mut out = Vec::new();
    let mut text_start = 0;
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] != b'<' {
            i += 1;
            continue;
        }
        let rest = &html[i..];
        let parsed: Option<(usize, Option<Token>)> = if rest.starts_with("<!--") {
            Some((rest.find("-->").map_or(rest.len(), |p| p + 3), None))
        } else if rest.starts_with("<!") || rest.starts_with("<?") {
            Some((rest.find('>').map_or(rest.len(), |p| p + 1), None))
        } else if rest.starts_with("</") {
            parse_close_tag(rest).map(|(len, name)| (len, Some(Token::Close(name))))
        } else {
            parse_open_tag(rest).map(|(len, tok)| (len, Some(tok)))
        };
        match parsed {
            Some((len, token)) => {
                if text_start < i {
                    out.push(Token::Text(decode_entities(&html[text_start..i])));
                }
                out.extend(token);
                i += len;
                text_start = i;
            }
            None => i += 1,
        }
    }
    if text_start < bytes.len() {
        out.push(Token::Text(decode_entities(&html[text_start..])));
    }
    out
}

fn parse_close_tag(rest: &str) -> Option<(usize, String)> {
    let b = rest.as_bytes();
    let mut i = 2;
    if !b.get(i)?.is_ascii_alphabetic() {
        return None;
    }
    while i < b.len() && (b[i].is_ascii_alphanumeric() || b[i] == b'-') {
        i += 1;
    }
    let name = rest[2..i].to_ascii_lowercase();
    let end = rest[i..].find('>')? + i;
    if !rest[i..end].trim().is_empty() {
        return None;
    }
    Some((end + 1, name))
}

fn parse_open_tag(rest: &str) -> Option<(usize, Token)> {
    let b = rest.as_bytes();
    let mut i = 1;
    if !b.get(i)?.is_ascii_alphabetic() {
        return None;
    }
    while i < b.len() && (b[i].is_ascii_alphanumeric() || b[i] == b'-') {
        i += 1;
    }
    let name = rest[1..i].to_ascii_lowercase();
    let mut attrs = Vec::new();
    loop {
        while i < b.len() && b[i].is_ascii_whitespace() {
            i += 1;
        }
        match *b.get(i)? {
            b'>' => {
                return Some((
                    i + 1,
                    Token::Open {
                        name,
                        attrs,
                        self_closing: false,
                    },
                ));
            }
            b'/' => {
                let mut j = i + 1;
                while j < b.len() && b[j].is_ascii_whitespace() {
                    j += 1;
                }
                if b.get(j) == Some(&b'>') {
                    return Some((
                        j + 1,
                        Token::Open {
                            name,
                            attrs,
                            self_closing: true,
                        },
                    ));
                }
                i += 1;
                continue;
            }
            _ => {}
        }
        let start = i;
        while i < b.len() && !b[i].is_ascii_whitespace() && !matches!(b[i], b'=' | b'>' | b'/') {
            i += 1;
        }
        if i == start {
            // A stray `=`: skip it.
            i += 1;
            continue;
        }
        let attr_name = rest[start..i].to_ascii_lowercase();
        while i < b.len() && b[i].is_ascii_whitespace() {
            i += 1;
        }
        let mut value = String::new();
        if b.get(i) == Some(&b'=') {
            i += 1;
            while i < b.len() && b[i].is_ascii_whitespace() {
                i += 1;
            }
            match *b.get(i)? {
                quote @ (b'"' | b'\'') => {
                    let value_start = i + 1;
                    let end = rest[value_start..].find(quote as char)? + value_start;
                    value = decode_entities(&rest[value_start..end]);
                    i = end + 1;
                }
                _ => {
                    let value_start = i;
                    while i < b.len() && !b[i].is_ascii_whitespace() && b[i] != b'>' {
                        i += 1;
                    }
                    value = decode_entities(&rest[value_start..i]);
                }
            }
        }
        attrs.push((attr_name, value));
    }
}

/// Decodes numeric character references and the named ones READMEs actually use.
/// Unknown references are left as written.
fn decode_entities(s: &str) -> String {
    if !s.contains('&') {
        return s.to_owned();
    }
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(amp) = rest.find('&') {
        out.push_str(&rest[..amp]);
        let after = &rest[amp + 1..];
        let decoded = after
            .find(';')
            .filter(|&semi| semi > 0 && semi <= 10)
            .and_then(|semi| decode_entity(&after[..semi]).map(|c| (c, semi)));
        match decoded {
            Some((ch, semi)) => {
                out.push(ch);
                rest = &after[semi + 1..];
            }
            None => {
                out.push('&');
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

fn decode_entity(name: &str) -> Option<char> {
    if let Some(num) = name.strip_prefix('#') {
        let code = match num.strip_prefix(['x', 'X']) {
            Some(hex) => u32::from_str_radix(hex, 16).ok()?,
            None => num.parse::<u32>().ok()?,
        };
        return char::from_u32(code).filter(|&c| c != '\0');
    }
    Some(match name {
        "amp" => '&',
        "lt" => '<',
        "gt" => '>',
        "quot" => '"',
        "apos" => '\'',
        "nbsp" => '\u{a0}',
        "copy" => '©',
        "reg" => '®',
        "trade" => '™',
        "mdash" => '—',
        "ndash" => '–',
        "hellip" => '…',
        "middot" => '·',
        "bull" => '•',
        "times" => '×',
        "larr" => '←',
        "rarr" => '→',
        "uarr" => '↑',
        "darr" => '↓',
        "hearts" => '♥',
        "check" => '✓',
        "laquo" => '«',
        "raquo" => '»',
        "deg" => '°',
        _ => return None,
    })
}

// ---------------------------------------------------------------------------------------------
// Tree
// ---------------------------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
enum Node {
    Element {
        name: String,
        attrs: Vec<(String, String)>,
        children: Vec<Node>,
    },
    Text(String),
}

/// Builds a tree, closing unclosed elements at the end and ignoring stray close tags.
fn build_tree(tokens: Vec<Token>) -> Vec<Node> {
    type Open = (String, Vec<(String, String)>, Vec<Node>);
    let mut stack: Vec<Open> = vec![(String::new(), Vec::new(), Vec::new())];

    fn close_top(stack: &mut Vec<Open>) {
        let (name, attrs, children) = stack.pop().expect("non-root element");
        stack
            .last_mut()
            .expect("root")
            .2
            .push(Node::Element {
                name,
                attrs,
                children,
            });
    }

    for token in tokens {
        match token {
            Token::Text(text) => stack.last_mut().expect("root").2.push(Node::Text(text)),
            Token::Open {
                name,
                attrs,
                self_closing,
            } => {
                if self_closing || is_void_tag(&name) {
                    stack.last_mut().expect("root").2.push(Node::Element {
                        name,
                        attrs,
                        children: Vec::new(),
                    });
                } else {
                    stack.push((name, attrs, Vec::new()));
                }
            }
            Token::Close(name) => {
                if let Some(pos) = stack.iter().skip(1).rposition(|(n, ..)| *n == name) {
                    while stack.len() > pos + 1 {
                        close_top(&mut stack);
                    }
                }
            }
        }
    }
    while stack.len() > 1 {
        close_top(&mut stack);
    }
    stack.pop().expect("root").2
}

// ---------------------------------------------------------------------------------------------
// Tree -> AST
// ---------------------------------------------------------------------------------------------

struct Converter<'s> {
    slug_for: &'s mut dyn FnMut(&[Inline]) -> String,
}

impl Converter<'_> {
    /// Block-level content. `None` when something outside the subset appears.
    fn blocks(&mut self, nodes: &[Node]) -> Option<Vec<Block>> {
        let mut out = Vec::new();
        let mut pending: Vec<Inline> = Vec::new();
        for node in nodes {
            if let Node::Element {
                name,
                attrs,
                children,
            } = node
                && is_block_tag(name)
            {
                flush_paragraph(&mut pending, &mut out);
                match name.as_str() {
                    "hr" => out.push(Block::HorizontalRule),
                    "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => {
                        let level = name.as_bytes()[1] - b'0';
                        let mut inlines = self.inlines(children)?;
                        normalize_whitespace(&mut inlines);
                        let slug = (self.slug_for)(&inlines);
                        let heading = Block::Heading {
                            level,
                            slug,
                            inlines,
                        };
                        push_aligned(
                            &mut out,
                            element_alignment(name, attrs),
                            element_dir(attrs),
                            vec![heading],
                        );
                    }
                    _ => {
                        let inner = self.blocks(children)?;
                        push_aligned(
                            &mut out,
                            element_alignment(name, attrs),
                            element_dir(attrs),
                            inner,
                        );
                    }
                }
            } else {
                self.inline_node(node, &mut pending)?;
            }
        }
        flush_paragraph(&mut pending, &mut out);
        Some(out)
    }

    fn inlines(&mut self, nodes: &[Node]) -> Option<Vec<Inline>> {
        let mut out = Vec::new();
        for node in nodes {
            self.inline_node(node, &mut out)?;
        }
        Some(out)
    }

    fn inline_node(&mut self, node: &Node, out: &mut Vec<Inline>) -> Option<()> {
        match node {
            Node::Text(text) => push_text(out, text),
            Node::Element {
                name,
                attrs,
                children,
            } => {
                if !is_inline_tag(name) {
                    return None;
                }
                let children = self.inlines(children)?;
                out.extend(wrap_inline(name, attrs, children));
            }
        }
        Some(())
    }
}

fn push_aligned(
    out: &mut Vec<Block>,
    align: Alignment,
    dir: Option<DirHint>,
    inner: Vec<Block>,
) {
    if inner.is_empty() {
        return;
    }
    if matches!(align, Alignment::Center | Alignment::Right) || dir.is_some() {
        out.push(Block::Aligned {
            align,
            dir,
            blocks: inner,
        });
    } else {
        out.extend(inner);
    }
}

fn flush_paragraph(pending: &mut Vec<Inline>, out: &mut Vec<Block>) {
    if pending.is_empty() {
        return;
    }
    let mut inlines = std::mem::take(pending);
    normalize_whitespace(&mut inlines);
    let has_content = inlines.iter().any(|i| !matches!(i, Inline::Text(t) if t.is_empty()));
    if has_content {
        out.push(Block::Paragraph(inlines));
    }
}

fn push_text(out: &mut Vec<Inline>, text: &str) {
    if text.is_empty() {
        return;
    }
    if let Some(Inline::Text(prev)) = out.last_mut() {
        prev.push_str(text);
    } else {
        out.push(Inline::Text(text.to_owned()));
    }
}

/// Collapses whitespace the way HTML does: runs become one space, and spaces at the start,
/// at the end and next to line breaks go away. `&nbsp;` is kept.
fn normalize_whitespace(inlines: &mut Vec<Inline>) {
    fn collapse(inlines: &mut [Inline], prev_space: &mut bool) {
        for inline in inlines {
            match inline {
                Inline::Text(text) => {
                    let mut out = String::with_capacity(text.len());
                    for ch in text.chars() {
                        if ch.is_whitespace() && ch != '\u{a0}' {
                            if !*prev_space {
                                out.push(' ');
                                *prev_space = true;
                            }
                        } else {
                            out.push(ch);
                            *prev_space = false;
                        }
                    }
                    *text = out;
                }
                Inline::Strong(c) | Inline::Emphasis(c) | Inline::Strikethrough(c) => {
                    collapse(c, prev_space);
                }
                Inline::Link { inlines, .. } => collapse(inlines, prev_space),
                Inline::HardBreak | Inline::SoftBreak => *prev_space = true,
                _ => *prev_space = false,
            }
        }
    }

    /// Trims trailing spaces from the end of `inlines`; true once real content is reached.
    fn trim_end(inlines: &mut [Inline]) -> bool {
        for inline in inlines.iter_mut().rev() {
            match inline {
                Inline::Text(text) => {
                    let trimmed_len = text.trim_end_matches(' ').len();
                    text.truncate(trimmed_len);
                    if !text.is_empty() {
                        return true;
                    }
                }
                Inline::Strong(c) | Inline::Emphasis(c) | Inline::Strikethrough(c) => {
                    if trim_end(c) {
                        return true;
                    }
                }
                Inline::Link { inlines, .. } => {
                    if trim_end(inlines) {
                        return true;
                    }
                }
                _ => return true,
            }
        }
        false
    }

    let mut prev_space = true;
    collapse(inlines, &mut prev_space);

    // Trim before every hard break, and at the very end.
    let mut start = 0;
    for idx in 0..=inlines.len() {
        if idx == inlines.len() || matches!(inlines[idx], Inline::HardBreak) {
            trim_end(&mut inlines[start..idx]);
            start = idx + 1;
        }
    }
    inlines.retain(|i| !matches!(i, Inline::Text(t) if t.is_empty()));
}

// ---------------------------------------------------------------------------------------------
// Element helpers
// ---------------------------------------------------------------------------------------------

fn attr<'a>(attrs: &'a [(String, String)], name: &str) -> Option<&'a str> {
    attrs
        .iter()
        .find(|(n, _)| n == name)
        .map(|(_, v)| v.as_str())
}

fn element_alignment(name: &str, attrs: &[(String, String)]) -> Alignment {
    if name == "center" {
        return Alignment::Center;
    }
    let from_style = attr(attrs, "style").and_then(|style| {
        style.split(';').find_map(|decl| {
            let (prop, value) = decl.split_once(':')?;
            prop.trim()
                .eq_ignore_ascii_case("text-align")
                .then(|| value.trim().to_ascii_lowercase())
        })
    });
    let value = attr(attrs, "align")
        .map(|v| v.trim().to_ascii_lowercase())
        .or(from_style);
    match value.as_deref() {
        Some("center") => Alignment::Center,
        Some("right") => Alignment::Right,
        Some("left") => Alignment::Left,
        _ => Alignment::None,
    }
}

fn element_dir(attrs: &[(String, String)]) -> Option<DirHint> {
    let from_attr = attr(attrs, "dir").and_then(|v| {
        match v.trim().to_ascii_lowercase().as_str() {
            "rtl" => Some(DirHint::Rtl),
            "ltr" => Some(DirHint::Ltr),
            "auto" => Some(DirHint::Auto),
            _ => None,
        }
    });
    if from_attr.is_some() {
        return from_attr;
    }
    attr(attrs, "style").and_then(|style| {
        style.split(';').find_map(|decl| {
            let (prop, value) = decl.split_once(':')?;
            if !prop.trim().eq_ignore_ascii_case("direction") {
                return None;
            }
            let token = value.trim().split_whitespace().next()?;
            match token.to_ascii_lowercase().as_str() {
                "rtl" => Some(DirHint::Rtl),
                "ltr" => Some(DirHint::Ltr),
                _ => None,
            }
        })
    })
}

fn image_from_attrs(attrs: &[(String, String)]) -> Option<HtmlImage> {
    let src = attr(attrs, "src")
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .or_else(|| {
            // `srcset="a.png 1x, b.png 2x"`: take the first candidate.
            attr(attrs, "srcset")?
                .split(',')
                .next()?
                .split_whitespace()
                .next()
                .map(str::to_owned)
        })?;
    Some(HtmlImage {
        url: src,
        alt: attr(attrs, "alt").unwrap_or_default().to_owned(),
        title: attr(attrs, "title").unwrap_or_default().to_owned(),
        width: attr(attrs, "width").and_then(parse_pixels),
        height: attr(attrs, "height").and_then(parse_pixels),
    })
}

/// `72`, `72px` or `72.5` → 72 or 73. Percentages and other units are ignored.
fn parse_pixels(value: &str) -> Option<u32> {
    let v = value.trim();
    let v = v.strip_suffix("px").unwrap_or(v).trim();
    let px = v.parse::<f32>().ok()?;
    (px.is_finite() && px > 0.0).then(|| px.round() as u32)
}

fn is_blank(s: &str) -> bool {
    s.chars().all(|c| c.is_whitespace() && c != '\u{a0}')
}

fn is_void_tag(name: &str) -> bool {
    matches!(
        name,
        "img"
            | "br"
            | "hr"
            | "source"
            | "wbr"
            | "meta"
            | "link"
            | "input"
            | "col"
            | "area"
            | "base"
            | "embed"
            | "param"
            | "track"
    )
}

fn is_wrapper_tag(name: &str) -> bool {
    matches!(name, "p" | "div" | "center" | "section")
}

fn is_block_tag(name: &str) -> bool {
    is_wrapper_tag(name) || matches!(name, "h1" | "h2" | "h3" | "h4" | "h5" | "h6" | "hr")
}

fn is_inline_tag(name: &str) -> bool {
    matches!(
        name,
        "img"
            | "br"
            | "b"
            | "strong"
            | "i"
            | "em"
            | "cite"
            | "var"
            | "dfn"
            | "s"
            | "del"
            | "strike"
            | "code"
            | "kbd"
            | "tt"
            | "samp"
            | "a"
            | "span"
            | "bdi"
            | "bdo"
            | "u"
            | "ins"
            | "mark"
            | "sub"
            | "sup"
            | "small"
            | "big"
            | "font"
            | "abbr"
            | "picture"
            | "source"
            | "wbr"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn convert(html: &str) -> HtmlBlockForm {
        let mut n = 0;
        convert_html_block(html, &mut |_| {
            n += 1;
            format!("h{n}")
        })
    }

    fn img(url: &str, alt: &str, width: Option<u32>, height: Option<u32>) -> Inline {
        Inline::HtmlImage(HtmlImage {
            url: url.to_owned(),
            alt: alt.to_owned(),
            title: String::new(),
            width,
            height,
        })
    }

    #[test]
    fn readme_header_converts_to_centered_blocks() {
        let form = convert(
            "<p align=\"center\">\n  <img src=\"assets/icon.svg\" width=\"72\" height=\"72\" alt=\"MyMD logo\">\n</p>\n",
        );
        assert_eq!(
            form,
            HtmlBlockForm::Blocks(vec![Block::Aligned {
                align: Alignment::Center,
                dir: None,
                blocks: vec![Block::Paragraph(vec![img(
                    "assets/icon.svg",
                    "MyMD logo",
                    Some(72),
                    Some(72)
                )])],
            }])
        );

        let heading = convert("<h1 align=\"center\">MyMD</h1>\n");
        assert_eq!(
            heading,
            HtmlBlockForm::Blocks(vec![Block::Aligned {
                align: Alignment::Center,
                dir: None,
                blocks: vec![Block::Heading {
                    level: 1,
                    slug: "h1".to_owned(),
                    inlines: vec![Inline::Text("MyMD".to_owned())],
                }],
            }])
        );
    }

    #[test]
    fn whitespace_collapses_and_code_tags_convert() {
        let form = convert(
            "<p align=\"center\">\n  A fast, pure-Rust viewer\nbuilt with <code>egui</code> / <code>eframe</code>.\n</p>",
        );
        let HtmlBlockForm::Blocks(blocks) = form else {
            panic!("expected blocks");
        };
        let Block::Aligned { blocks, .. } = &blocks[0] else {
            panic!("expected aligned");
        };
        assert_eq!(
            blocks[0],
            Block::Paragraph(vec![
                Inline::Text("A fast, pure-Rust viewer built with ".to_owned()),
                Inline::Code("egui".to_owned()),
                Inline::Text(" / ".to_owned()),
                Inline::Code("eframe".to_owned()),
                Inline::Text(".".to_owned()),
            ])
        );
    }

    #[test]
    fn badge_row_keeps_single_spaces_between_images() {
        let HtmlBlockForm::Blocks(blocks) = convert(
            "<p align=\"center\">\n  <img alt=\"Version\" src=\"https://img.shields.io/a\">\n  <a href=\"https://x.test\"><img alt=\"B\" src=\"https://img.shields.io/b\"></a>\n</p>",
        ) else {
            panic!("expected blocks");
        };
        let Block::Aligned { blocks, .. } = &blocks[0] else {
            panic!("expected aligned");
        };
        assert_eq!(
            blocks[0],
            Block::Paragraph(vec![
                img("https://img.shields.io/a", "Version", None, None),
                Inline::Text(" ".to_owned()),
                Inline::Link {
                    url: "https://x.test".to_owned(),
                    title: String::new(),
                    inlines: vec![img("https://img.shields.io/b", "B", None, None)],
                },
            ])
        );
    }

    #[test]
    fn comments_vanish_and_unsupported_tags_stay_raw() {
        assert_eq!(convert("<!-- hidden -->\n"), HtmlBlockForm::Blocks(Vec::new()));
        assert_eq!(convert("<table><tr><td>x</td></tr></table>"), HtmlBlockForm::Raw);
        assert_eq!(convert("<details><summary>x</summary></details>"), HtmlBlockForm::Raw);
    }

    #[test]
    fn lone_wrapper_tags_are_reported_for_markdown_wrapping() {
        assert_eq!(
            convert("<div align=\"center\">\n"),
            HtmlBlockForm::OpenWrapper {
                tag: "div".to_owned(),
                align: Alignment::Center,
                dir: None,
            }
        );
        assert_eq!(
            convert("<div dir=\"rtl\">\n"),
            HtmlBlockForm::OpenWrapper {
                tag: "div".to_owned(),
                align: Alignment::None,
                dir: Some(DirHint::Rtl),
            }
        );
        assert_eq!(
            convert("</div>\n"),
            HtmlBlockForm::CloseWrapper {
                tag: "div".to_owned(),
            }
        );
    }

    #[test]
    fn html_dir_attributes_inline_css_and_combined_align_dir_parse() {
        assert_eq!(
            convert("<p DIR=\"RTL\">مرحبا</p>"),
            HtmlBlockForm::Blocks(vec![Block::Aligned {
                align: Alignment::None,
                dir: Some(DirHint::Rtl),
                blocks: vec![Block::Paragraph(vec![Inline::Text("مرحبا".to_owned())])],
            }])
        );
        assert_eq!(
            convert("<p dir=\"ltr\">Hello</p>"),
            HtmlBlockForm::Blocks(vec![Block::Aligned {
                align: Alignment::None,
                dir: Some(DirHint::Ltr),
                blocks: vec![Block::Paragraph(vec![Inline::Text("Hello".to_owned())])],
            }])
        );
        assert_eq!(
            convert("<p dir=\"auto\">שלום</p>"),
            HtmlBlockForm::Blocks(vec![Block::Aligned {
                align: Alignment::None,
                dir: Some(DirHint::Auto),
                blocks: vec![Block::Paragraph(vec![Inline::Text("שלום".to_owned())])],
            }])
        );
        assert_eq!(
            convert("<div style=\"color: red; direction: rtl;\">مرحبا</div>"),
            HtmlBlockForm::Blocks(vec![Block::Aligned {
                align: Alignment::None,
                dir: Some(DirHint::Rtl),
                blocks: vec![Block::Paragraph(vec![Inline::Text("مرحبا".to_owned())])],
            }])
        );
        assert_eq!(
            convert("<h2 align=\"center\" dir=\"rtl\">عنوان</h2>"),
            HtmlBlockForm::Blocks(vec![Block::Aligned {
                align: Alignment::Center,
                dir: Some(DirHint::Rtl),
                blocks: vec![Block::Heading {
                    level: 2,
                    slug: "h1".to_owned(),
                    inlines: vec![Inline::Text("عنوان".to_owned())],
                }],
            }])
        );
    }

    #[test]
    fn inline_dir_span_bdi_and_bdo_wrap_with_bidi_controls() {
        let folded = fold_inline_html(vec![
            Inline::HtmlInline("<span dir=\"rtl\">".to_owned()),
            Inline::Text("مرحبا".to_owned()),
            Inline::HtmlInline("</span>".to_owned()),
            Inline::Text(" ".to_owned()),
            Inline::HtmlInline("<bdi>".to_owned()),
            Inline::Text("user".to_owned()),
            Inline::HtmlInline("</bdi>".to_owned()),
            Inline::Text(" ".to_owned()),
            Inline::HtmlInline("<bdo dir=\"ltr\">".to_owned()),
            Inline::Text("ABC".to_owned()),
            Inline::HtmlInline("</bdo>".to_owned()),
        ]);
        assert_eq!(
            folded,
            vec![
                Inline::Text("\u{2067}مرحبا\u{2069}".to_owned()),
                Inline::Text(" ".to_owned()),
                Inline::Text("\u{2068}user\u{2069}".to_owned()),
                Inline::Text(" ".to_owned()),
                Inline::Text("\u{202D}ABC\u{202C}".to_owned()),
            ]
        );
    }

    #[test]
    fn entities_and_attribute_quirks_decode() {
        assert_eq!(decode_entities("a &amp; b &#169; &#x2192; &bogus; &"), "a & b © → &bogus; &");
        let tokens = tokenize("<img src=a.png width=20px alt='it&apos;s' / >");
        assert_eq!(
            tokens,
            vec![Token::Open {
                name: "img".to_owned(),
                attrs: vec![
                    ("src".to_owned(), "a.png".to_owned()),
                    ("width".to_owned(), "20px".to_owned()),
                    ("alt".to_owned(), "it's".to_owned()),
                ],
                self_closing: true,
            }]
        );
        assert_eq!(tokenize("a < b"), vec![Token::Text("a < b".to_owned())]);
        assert_eq!(
            element_alignment("div", &[("style".to_owned(), "color:red; text-align: right".to_owned())]),
            Alignment::Right
        );
    }

    #[test]
    fn inline_html_pieces_fold_into_nested_inlines() {
        let folded = fold_inline_html(vec![
            Inline::Text("press ".to_owned()),
            Inline::HtmlInline("<kbd>".to_owned()),
            Inline::Text("Ctrl".to_owned()),
            Inline::HtmlInline("</kbd>".to_owned()),
            Inline::Text(" and ".to_owned()),
            Inline::HtmlInline("<b>".to_owned()),
            Inline::Text("go".to_owned()),
            Inline::HtmlInline("</b>".to_owned()),
            Inline::HtmlInline("<img src=\"x.png\" width=\"16\">".to_owned()),
            Inline::HtmlInline("<details>".to_owned()),
        ]);
        assert_eq!(
            folded,
            vec![
                Inline::Text("press ".to_owned()),
                Inline::Code("Ctrl".to_owned()),
                Inline::Text(" and ".to_owned()),
                Inline::Strong(vec![Inline::Text("go".to_owned())]),
                img("x.png", "", Some(16), None),
                Inline::HtmlInline("<details>".to_owned()),
            ]
        );
    }
}
