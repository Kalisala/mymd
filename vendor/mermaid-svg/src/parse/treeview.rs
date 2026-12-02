//! TreeView diagram parser (`treeView-beta` / `treeView`).
//!
//! Supports both indentation-based hierarchies and pasted Unicode/ASCII
//! box-drawing trees (`├──`, `└──`, `│`, `┣━━`, `┗━━`, `┃`, `|--`, `\--`):
//!
//! ```text
//! treeView-beta
//! my-project/
//!   src/
//!     App.tsx :::highlight icon(logos:react) ## main component
//!     index.ts ## entry point
//!   README.md
//! ```

use super::ast::{TreeViewDiagram, TreeViewNode};
use super::style::parse_style_props;
use super::token::{find_unquoted, unquote_any};
use super::{strip_comment, ParseError};

/// Strip leading indentation and optional box-drawing tree guides from a line,
/// returning `(effective_column_depth, remaining_content)`.
///
/// Works seamlessly for:
/// - Pure space/tab indentation (`  src/` -> col 2)
/// - Unicode box-drawing (`├── src/` -> col 4, `│   └── a.ts` -> col 8)
/// - Heavy/double/rounded box-drawing (`┣━━`, `┗━━`, `┃`, `╠══`, `╚══`, `║`, `╭──`, `╰──`)
/// - ASCII tree guides (`|-- `, `+-- `, `\-- `, `` `-- ``, `|   `)
/// - Mixed root + box-drawing (`my-project/` at col 0 followed by `├── src/` at col 4)
fn strip_tree_prefix(line: &str) -> (usize, &str) {
    let mut cols = 0usize;
    let mut rest = line;

    loop {
        // Consume leading whitespace.
        let ws_bytes: usize = rest
            .chars()
            .take_while(|c| *c == ' ' || *c == '\t')
            .map(|c| {
                cols += if c == '\t' { 4 } else { 1 };
                c.len_utf8()
            })
            .sum();
        rest = &rest[ws_bytes..];

        // Unicode vertical guide bar (`│`, `┃`, `║`, `┆`, `┊`).
        if let Some(ch) = rest.chars().next() {
            if matches!(ch, '│' | '┃' | '║' | '┆' | '┊') {
                cols += 1;
                rest = &rest[ch.len_utf8()..];
                continue;
            }
            // Unicode branch connector (`├`, `└`, `┣`, `┗`, `╠`, `╚`, `╭`, `╰`)
            // followed by horizontal bars (`─`, `━`, `═`, `┄`, `┈`, `-`).
            if matches!(ch, '├' | '└' | '┣' | '┗' | '╠' | '╚' | '╭' | '╰') {
                cols += 1;
                rest = &rest[ch.len_utf8()..];
                let horiz_bytes: usize = rest
                    .chars()
                    .take_while(|c| matches!(c, '─' | '━' | '═' | '┄' | '┈' | '-'))
                    .map(|c| {
                        cols += 1;
                        c.len_utf8()
                    })
                    .sum();
                rest = &rest[horiz_bytes..];
                // Consume space(s) immediately following the connector so column
                // counts match nested lines (`├── ` == 4 cols == `│   `).
                let sp_bytes: usize = rest
                    .chars()
                    .take_while(|c| *c == ' ' || *c == '\t')
                    .map(|c| {
                        cols += if c == '\t' { 4 } else { 1 };
                        c.len_utf8()
                    })
                    .sum();
                rest = &rest[sp_bytes..];
                break;
            }
        }

        // ASCII vertical guide `|` followed by space(s) and another guide/branch.
        if let Some(after_bar) = rest.strip_prefix('|') {
            if after_bar.starts_with("--") {
                cols += 1;
                rest = after_bar;
                let dash_bytes = rest.bytes().take_while(|&b| b == b'-').count();
                cols += dash_bytes;
                rest = &rest[dash_bytes..];
                let sp_bytes = rest.bytes().take_while(|&b| b == b' ').count();
                cols += sp_bytes;
                rest = &rest[sp_bytes..];
                break;
            }
            let after_ws = after_bar.trim_start_matches([' ', '\t']);
            if starts_with_tree_guide(after_ws) {
                cols += 1;
                rest = after_bar;
                continue;
            }
        }

        // ASCII branch connectors: `+-- `, `\-- `, `` `-- ``.
        if let Some(after_ascii) = rest
            .strip_prefix("+--")
            .or_else(|| rest.strip_prefix("\\--"))
            .or_else(|| rest.strip_prefix("`--"))
        {
            cols += 3;
            let extra_dashes = after_ascii.bytes().take_while(|&b| b == b'-').count();
            cols += extra_dashes;
            let rest2 = &after_ascii[extra_dashes..];
            let sp_bytes = rest2.bytes().take_while(|&b| b == b' ').count();
            cols += sp_bytes;
            rest = &rest2[sp_bytes..];
            break;
        }

        break;
    }

    (cols, rest.trim())
}

fn starts_with_tree_guide(s: &str) -> bool {
    if let Some(ch) = s.chars().next() {
        if matches!(
            ch,
            '│' | '┃' | '║' | '┆' | '┊' | '├' | '└' | '┣' | '┗' | '╠' | '╚' | '╭' | '╰'
        ) {
            return true;
        }
    }
    s.starts_with("|--")
        || s.starts_with("+--")
        || s.starts_with("\\--")
        || s.starts_with("`--")
        || (s.starts_with('|')
            && s[1..].starts_with(|c: char| c == ' ' || c == '\t'))
}

/// Find an inline `##` description marker outside quotes, requiring start-of-string
/// or whitespace immediately before `##` so literals like `foo##bar` stay intact.
fn split_description(s: &str) -> (&str, Option<String>) {
    let mut offset = 0usize;
    while let Some(rel) = find_unquoted(&s[offset..], "##") {
        let pos = offset + rel;
        let boundary_ok = pos == 0
            || s[..pos]
                .chars()
                .next_back()
                .is_some_and(char::is_whitespace);
        if boundary_ok {
            let head = s[..pos].trim_end();
            let desc = s[pos + 2..].trim();
            let description = if desc.is_empty() {
                None
            } else {
                Some(desc.to_string())
            };
            return (head, description);
        }
        offset = pos + 2;
    }
    (s.trim(), None)
}

/// Extract the node label plus optional `icon(...)` and `:::className` modifiers
/// from the portion of a line before any `## description`.
fn parse_node_body(raw: &str) -> (String, Option<String>, Vec<String>) {
    let s = raw.trim();
    if s.is_empty() {
        return (String::new(), None, Vec::new());
    }

    let mut label_parts: Vec<String> = Vec::new();
    let mut icon: Option<String> = None;
    let mut classes: Vec<String> = Vec::new();

    // Case 1: Leading quoted label (`"Team Drive"/` or `"Quarterly Reports/"` or `"Q1.pdf"`).
    let rest = if s.starts_with('"') || s.starts_with('\'') {
        let quote = s.as_bytes()[0] as char;
        if let Some(end_rel) = find_closing_quote(&s[1..], quote) {
            let inner = &s[1..1 + end_rel];
            let mut after = &s[1 + end_rel + 1..];
            let mut lbl = inner.to_string();
            if let Some(after_slash) = after.strip_prefix('/') {
                if !lbl.ends_with('/') {
                    lbl.push('/');
                }
                after = after_slash;
            }
            label_parts.push(lbl);
            after.trim()
        } else {
            s
        }
    } else {
        s
    };

    // Scan remaining text for `icon(...)`, `:::className`, and (if no quoted label
    // was consumed yet) label text.
    let mut cur = rest;
    while !cur.is_empty() {
        cur = cur.trim_start();
        if cur.is_empty() {
            break;
        }

        // `icon(...)`
        if let Some(after_icon) = cur.strip_prefix("icon(") {
            if let Some(close) = after_icon.find(')') {
                let name = after_icon[..close].trim();
                if !name.is_empty() {
                    icon = Some(name.to_string());
                }
                cur = &after_icon[close + 1..];
                continue;
            }
        }

        // `:::className`
        if let Some(after_cls) = cur.strip_prefix(":::") {
            let end = after_cls
                .find(|c: char| c.is_whitespace() || c == ':')
                .unwrap_or(after_cls.len());
            let cls = after_cls[..end].trim();
            if !cls.is_empty() {
                classes.push(cls.to_string());
            }
            cur = &after_cls[end..];
            continue;
        }

        // Consume next chunk up to whitespace, `:::`, or `icon(`.
        let next_ws = cur.find(char::is_whitespace).unwrap_or(cur.len());
        let next_cls = cur.find(":::").unwrap_or(cur.len());
        let split_at = next_ws.min(next_cls);
        if split_at == 0 {
            // Shouldn't happen because `:::` and whitespace are handled above,
            // but guard against infinite loops.
            let ch_len = cur.chars().next().map_or(1, char::len_utf8);
            label_parts.push(cur[..ch_len].to_string());
            cur = &cur[ch_len..];
        } else {
            let token = &cur[..split_at];
            label_parts.push(unquote_any(token).to_string());
            cur = &cur[split_at..];
        }
    }

    let label = label_parts.join(" ").trim().to_string();
    (label, icon, classes)
}

fn find_closing_quote(s: &str, quote: char) -> Option<usize> {
    let mut escaped = false;
    for (idx, ch) in s.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        if ch == '\\' {
            escaped = true;
            continue;
        }
        if ch == quote {
            return Some(idx);
        }
    }
    None
}

pub(crate) fn parse(input: &str) -> Result<TreeViewDiagram, ParseError> {
    let mut header_seen = false;
    let mut diag = TreeViewDiagram::default();
    let mut stack: Vec<(usize, TreeViewNode)> = Vec::new();

    for (idx, raw_line) in input.lines().enumerate() {
        let line_no = idx + 1;
        let content = strip_comment(raw_line);
        let trimmed = content.trim();
        if trimmed.is_empty() {
            continue;
        }

        if !header_seen {
            let head = trimmed
                .split(|c: char| c.is_whitespace())
                .next()
                .unwrap_or("")
                .trim_end_matches(':');
            if !matches!(
                head,
                "treeView-beta" | "treeView" | "treeview-beta" | "treeview"
            ) {
                return Err(ParseError::header(
                    line_no,
                    "expected 'treeView-beta' header",
                ));
            }
            header_seen = true;
            continue;
        }

        // Optional `title ...` directive before any tree nodes.
        if diag.roots.is_empty() && stack.is_empty() {
            if let Some(rest) = trimmed.strip_prefix("title ") {
                let title = unquote_any(rest.trim());
                if !title.is_empty() {
                    diag.title = Some(title.to_string());
                }
                continue;
            }
        }

        // `classDef <name> <props>` style definition.
        if let Some(rest) = trimmed.strip_prefix("classDef ") {
            if let Some((name, props)) = rest.trim().split_once(char::is_whitespace) {
                diag.class_defs
                    .insert(name.trim().to_string(), parse_style_props(props));
            }
            continue;
        }

        let (indent, line_body) = strip_tree_prefix(content);
        if line_body.is_empty() {
            continue;
        }

        let (head, description) = split_description(line_body);
        let (label, icon, classes) = parse_node_body(head);
        if label.is_empty() {
            continue;
        }

        let is_dir = label.ends_with('/');
        let node = TreeViewNode {
            label,
            is_dir,
            description,
            icon,
            classes,
            children: Vec::new(),
        };

        while let Some((d, _)) = stack.last() {
            if *d >= indent {
                let (_, child) = stack.pop().unwrap();
                if let Some((_, parent)) = stack.last_mut() {
                    parent.children.push(child);
                } else {
                    diag.roots.push(child);
                }
            } else {
                break;
            }
        }

        stack.push((indent, node));
    }

    if !header_seen {
        return Err(ParseError::Empty);
    }

    while let Some((_, child)) = stack.pop() {
        if let Some((_, parent)) = stack.last_mut() {
            parent.children.push(child);
        } else {
            diag.roots.push(child);
        }
    }

    Ok(diag)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_indented_tree_with_directories_and_quotes() {
        let src = r#"treeView-beta
"Team Drive"/
  "Quarterly Reports"/
    "Q1 Review.pdf"
    "Q2 Review.pdf"
  "Brand Assets"/
    logo.svg
    "style guide.md"
  Meeting-Notes.txt
"#;
        let d = parse(src).expect("parse indented treeView");
        assert_eq!(d.roots.len(), 1);
        let root = &d.roots[0];
        assert_eq!(root.label, "Team Drive/");
        assert!(root.is_dir);
        assert_eq!(root.children.len(), 3);
        assert_eq!(root.children[0].label, "Quarterly Reports/");
        assert!(root.children[0].is_dir);
        assert_eq!(root.children[0].children.len(), 2);
        assert_eq!(root.children[0].children[0].label, "Q1 Review.pdf");
        assert!(!root.children[0].children[0].is_dir);
        assert_eq!(root.children[1].children[1].label, "style guide.md");
        assert_eq!(root.children[2].label, "Meeting-Notes.txt");
    }

    #[test]
    fn parses_box_drawing_tree_with_annotations_icons_and_highlights() {
        let src = r#"treeView-beta
├── src/
│   ├── App.tsx :::highlight icon(logos:react) ## main component layout
│   └── index.ts ## entry point
├── .env icon(none) ## environment variables
├── package.json
└── README.md
"#;
        let d = parse(src).expect("parse box-drawing treeView");
        assert_eq!(d.roots.len(), 4);
        assert_eq!(d.roots[0].label, "src/");
        assert!(d.roots[0].is_dir);
        assert_eq!(d.roots[0].children.len(), 2);

        let app = &d.roots[0].children[0];
        assert_eq!(app.label, "App.tsx");
        assert!(!app.is_dir);
        assert_eq!(app.classes, vec!["highlight"]);
        assert_eq!(app.icon.as_deref(), Some("logos:react"));
        assert_eq!(app.description.as_deref(), Some("main component layout"));

        let index = &d.roots[0].children[1];
        assert_eq!(index.label, "index.ts");
        assert_eq!(index.description.as_deref(), Some("entry point"));

        let env = &d.roots[1];
        assert_eq!(env.label, ".env");
        assert_eq!(env.icon.as_deref(), Some("none"));
        assert_eq!(env.description.as_deref(), Some("environment variables"));
    }

    #[test]
    fn parses_root_above_box_drawing_and_heavy_connectors() {
        let src = r#"treeView
my-app/
┣━━ src/
┃   ┗━━ main.rs
┗━━ Cargo.toml
"#;
        let d = parse(src).expect("parse heavy box-drawing");
        assert_eq!(d.roots.len(), 1);
        assert_eq!(d.roots[0].label, "my-app/");
        assert_eq!(d.roots[0].children.len(), 2);
        assert_eq!(d.roots[0].children[0].label, "src/");
        assert_eq!(d.roots[0].children[0].children[0].label, "main.rs");
        assert_eq!(d.roots[0].children[1].label, "Cargo.toml");
    }

    #[test]
    fn parses_classdef_title_and_attached_class_modifiers() {
        let src = r#"treeView-beta
  title Project Layout
  classDef hot fill:#fee2e2,stroke:#ef4444,color:#991b1b
  src/
    lib.rs:::hot ## core entry
"#;
        let d = parse(src).expect("parse classDef");
        assert_eq!(d.title.as_deref(), Some("Project Layout"));
        assert!(d.class_defs.contains_key("hot"));
        assert_eq!(d.roots.len(), 1);
        let lib = &d.roots[0].children[0];
        assert_eq!(lib.label, "lib.rs");
        assert_eq!(lib.classes, vec!["hot"]);
        assert_eq!(lib.description.as_deref(), Some("core entry"));
    }

    #[test]
    fn supports_ascii_tree_guides() {
        let src = r#"treeView-beta
root/
|-- a/
|   \-- b.txt
\-- c.txt
"#;
        let d = parse(src).expect("parse ascii tree");
        assert_eq!(d.roots.len(), 1);
        assert_eq!(d.roots[0].children.len(), 2);
        assert_eq!(d.roots[0].children[0].label, "a/");
        assert_eq!(d.roots[0].children[0].children[0].label, "b.txt");
        assert_eq!(d.roots[0].children[1].label, "c.txt");
    }
}
