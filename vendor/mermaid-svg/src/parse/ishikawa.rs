//! Ishikawa (fishbone / cause-and-effect) diagram parser (`ishikawa-beta`).
//!
//! Indentation defines parent/child hierarchy:
//! - First indented node is the core effect ("fish head").
//! - Direct children of the effect are primary cause categories (alternating
//!   above/below the central spine).
//! - Deeper indented lines are sub-causes and nested sub-sub-causes.

use super::ast::{IshikawaDiagram, IshikawaNode};
use super::token::unquote_any;
use super::{strip_comment, ParseError};

fn measure_indent(line: &str) -> usize {
    let mut cols = 0usize;
    for ch in line.chars() {
        match ch {
            ' ' => cols += 1,
            '\t' => cols += 4,
            _ => break,
        }
    }
    cols
}

pub(crate) fn parse(input: &str) -> Result<IshikawaDiagram, ParseError> {
    let mut header_seen = false;
    let mut diag = IshikawaDiagram::default();
    let mut stack: Vec<(usize, IshikawaNode)> = Vec::new();
    let mut root: Option<IshikawaNode> = None;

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
            if head != "ishikawa-beta" && head != "ishikawa" {
                return Err(ParseError::header(
                    line_no,
                    "expected 'ishikawa-beta' header",
                ));
            }
            header_seen = true;
            continue;
        }

        // Optional `title ...` directive before the root effect node.
        if root.is_none() && stack.is_empty() {
            if let Some(rest) = trimmed.strip_prefix("title ") {
                let title = unquote_any(rest.trim());
                if !title.is_empty() {
                    diag.title = Some(title.to_string());
                }
                continue;
            }
        }

        let indent = measure_indent(content);
        let label = unquote_any(trimmed);
        if label.is_empty() {
            continue;
        }

        let node = IshikawaNode {
            label: label.to_string(),
            children: Vec::new(),
        };

        while let Some((d, _)) = stack.last() {
            if *d >= indent {
                let (_, child) = stack.pop().unwrap();
                if let Some((_, parent)) = stack.last_mut() {
                    parent.children.push(child);
                } else if let Some(r) = root.as_mut() {
                    r.children.push(child);
                } else {
                    root = Some(child);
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
        } else if let Some(r) = root.as_mut() {
            r.children.push(child);
        } else {
            root = Some(child);
        }
    }

    diag.root = root;
    Ok(diag)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_official_blurry_photo_example() {
        let src = r#"ishikawa-beta
    Blurry Photo
        Process
            Out of focus
            Shutter speed too slow
            Protective film not removed
            Beautification filter applied
        User
            Shaky hands
        Equipment
            LENS
                Inappropriate lens
                Damaged lens
                Dirty lens
            SENSOR
                Damaged sensor
                Dirty sensor
        Environment
            Subject moved too quickly
            Too dark
"#;
        let d = parse(src).expect("parse ishikawa");
        let root = d.root.expect("root effect");
        assert_eq!(root.label, "Blurry Photo");
        assert_eq!(root.children.len(), 4);
        assert_eq!(root.children[0].label, "Process");
        assert_eq!(root.children[0].children.len(), 4);
        assert_eq!(root.children[2].label, "Equipment");
        assert_eq!(root.children[2].children.len(), 2);
        assert_eq!(root.children[2].children[0].label, "LENS");
        assert_eq!(root.children[2].children[0].children.len(), 3);
        assert_eq!(root.children[2].children[1].label, "SENSOR");
        assert_eq!(root.children[2].children[1].children.len(), 2);
    }

    #[test]
    fn supports_plain_ishikawa_alias_comments_and_quotes() {
        let src = r#"ishikawa
    %% Root cause analysis
    "High Latency"
        Network
            "DNS lookup slow" %% comment
        Backend
            DB lock contention
"#;
        let d = parse(src).expect("parse alias");
        let root = d.root.expect("root");
        assert_eq!(root.label, "High Latency");
        assert_eq!(root.children.len(), 2);
        assert_eq!(root.children[0].children[0].label, "DNS lookup slow");
    }

    #[test]
    fn supports_empty_diagram_and_title() {
        let d = parse("ishikawa-beta\n  title Root Cause\n").expect("empty ok");
        assert_eq!(d.title.as_deref(), Some("Root Cause"));
        assert!(d.root.is_none());
    }
}
