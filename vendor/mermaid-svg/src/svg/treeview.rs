//! TreeView diagram SVG renderer (`treeView-beta` / `treeView`).
//!
//! Renders hierarchical directory/file trees with:
//! - Orthogonal tree connector lines with rounded elbows
//! - Bold styling for directories (labels ending with `/`)
//! - Optional built-in folder/file and semantic vector icons (`showIcons` / `icon(...)`)
//! - Highlight pills (`:::highlight` and custom `classDef` rules)
//! - Muted italicized inline descriptions (`## ...`)

use std::fmt::Write as _;

use crate::parse::ast::{TreeViewDiagram, TreeViewNode};

use super::builder::{fnum, SvgBuilder};
use super::color::readable_text_color;
use super::metrics::{font_scale, text_width};
use super::style::resolve_style;
use super::theme::Theme;

const OUTER_PAD: f64 = 20.0;
const TITLE_BAND: f64 = 34.0;
const ICON_GAP: f64 = 6.0;
const DESC_GAP: f64 = 12.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum IconKind {
    Folder,
    File,
    React,
    Code,
    Config,
    Lock,
    Database,
    Docker,
    Image,
}

fn resolve_icon(node: &TreeViewNode, show_icons: bool) -> Option<IconKind> {
    if let Some(raw) = node.icon.as_deref() {
        let lower = raw.trim().to_ascii_lowercase();
        if lower.is_empty() || lower == "none" {
            return None;
        }
        // Strip optional iconify pack prefix (e.g. `logos:react` -> `react`).
        let short = lower.rsplit_once(':').map_or(lower.as_str(), |(_, n)| n);
        return Some(match short {
            s if s.contains("folder") || s.contains("dir") => IconKind::Folder,
            s if s.contains("react") => IconKind::React,
            s if s.contains("docker") || s.contains("container") || s.contains("kube") => {
                IconKind::Docker
            }
            s if s.contains("lock") || s.contains("key") || s.contains("env") || s.contains("shield") => {
                IconKind::Lock
            }
            s if s.contains("db")
                || s.contains("data")
                || s.contains("sql")
                || s.contains("postgres")
                || s.contains("redis")
                || s.contains("mongo") =>
            {
                IconKind::Database
            }
            s if s.contains("json")
                || s.contains("toml")
                || s.contains("yaml")
                || s.contains("yml")
                || s.contains("config")
                || s.contains("gear")
                || s.contains("setting") =>
            {
                IconKind::Config
            }
            s if s.contains("img")
                || s.contains("image")
                || s.contains("svg")
                || s.contains("png")
                || s.contains("photo") =>
            {
                IconKind::Image
            }
            s if s.contains("code")
                || s.contains("ts")
                || s.contains("js")
                || s.contains("rust")
                || s.contains("python")
                || s.contains("go")
                || s.contains("html")
                || s.contains("css")
                || s.contains("vue")
                || s.contains("svelte") =>
            {
                IconKind::Code
            }
            _ => IconKind::File,
        });
    }

    if !show_icons {
        return None;
    }

    if node.is_dir || !node.children.is_empty() {
        Some(IconKind::Folder)
    } else {
        Some(IconKind::File)
    }
}

struct FlatRow<'a> {
    node: &'a TreeViewNode,
    depth: usize,
    child_indices: Vec<usize>,
}

fn flatten_nodes<'a>(nodes: &'a [TreeViewNode], depth: usize, out: &mut Vec<FlatRow<'a>>) -> Vec<usize> {
    let mut sibling_indices = Vec::with_capacity(nodes.len());
    for node in nodes {
        let my_idx = out.len();
        sibling_indices.push(my_idx);
        out.push(FlatRow {
            node,
            depth,
            child_indices: Vec::new(),
        });
        let children = flatten_nodes(&node.children, depth + 1, out);
        out[my_idx].child_indices = children;
    }
    sibling_indices
}

fn is_dark_bg(hex: &str) -> bool {
    readable_text_color(hex) == "#ffffff"
}

fn draw_icon(svg: &mut SvgBuilder, kind: IconKind, x: f64, cy: f64, size: f64, theme: &Theme) {
    let dark = is_dark_bg(&theme.bg);
    let top = cy - size * 0.5;
    let s = size / 16.0;
    let px = |vx: f64| fnum(x + vx * s);
    let py = |vy: f64| fnum(top + vy * s);
    let sw = fnum((1.25 * s).max(0.9));

    match kind {
        IconKind::Folder => {
            let fill = if dark { "#d9a036" } else { "#f59e0b" };
            let stroke = if dark { "#f0be5b" } else { "#b45309" };
            let d = format!(
                "M{} {} H{} L{} {} H{} Q{} {} {} {} V{} Q{} {} {} {} H{} Q{} {} {} {} Z",
                px(1.5),
                py(3.5),
                px(6.5),
                px(8.2),
                py(5.2),
                px(14.5),
                px(15.2),
                py(5.2),
                px(15.2),
                py(6.0),
                py(12.8),
                px(15.2),
                py(13.6),
                px(14.5),
                py(13.6),
                px(1.5),
                px(0.8),
                py(13.6),
                px(0.8),
                py(12.8),
            );
            svg.path(
                &d,
                &format!(
                    "fill=\"{fill}\" fill-opacity=\"0.85\" stroke=\"{stroke}\" stroke-width=\"{sw}\" stroke-linejoin=\"round\""
                ),
            );
        }
        IconKind::File => {
            let fill = &theme.actor_fill;
            let stroke = &theme.fg_muted;
            let d = format!(
                "M{} {} H{} L{} {} V{} H{} Z",
                px(3.0),
                py(1.5),
                px(9.8),
                px(13.2),
                py(4.9),
                py(14.5),
                px(3.0),
            );
            svg.path(
                &d,
                &format!(
                    "fill=\"{fill}\" fill-opacity=\"0.55\" stroke=\"{stroke}\" stroke-width=\"{sw}\" stroke-linejoin=\"round\""
                ),
            );
            let fold = format!(
                "M{} {} V{} H{}",
                px(9.6),
                py(1.6),
                py(5.0),
                px(13.1),
            );
            svg.path(
                &fold,
                &format!("fill=\"none\" stroke=\"{stroke}\" stroke-width=\"{sw}\" stroke-linejoin=\"round\""),
            );
        }
        IconKind::React => {
            let accent = if dark { "#61dafb" } else { "#0284c7" };
            let cx = x + 8.0 * s;
            let r_x = 6.4 * s;
            let r_y = 2.6 * s;
            for angle in [0.0, 60.0, 120.0] {
                let _ = write!(
                    svg.body,
                    "<ellipse cx=\"{}\" cy=\"{}\" rx=\"{}\" ry=\"{}\" transform=\"rotate({} {} {})\" fill=\"none\" stroke=\"{accent}\" stroke-width=\"{sw}\"/>",
                    fnum(cx),
                    fnum(cy),
                    fnum(r_x),
                    fnum(r_y),
                    fnum(angle),
                    fnum(cx),
                    fnum(cy),
                );
            }
            svg.circle(cx, cy, (1.4 * s).max(1.0), &format!("fill=\"{accent}\""));
        }
        IconKind::Code => {
            let accent = if dark { "#7dd3fc" } else { "#2563eb" };
            let d = format!(
                "M{} {} L{} {} L{} {} M{} {} L{} {} L{} {}",
                px(5.8),
                py(4.2),
                px(2.0),
                py(8.0),
                px(5.8),
                py(11.8),
                px(10.2),
                py(4.2),
                px(14.0),
                py(8.0),
                px(10.2),
                py(11.8),
            );
            svg.path(
                &d,
                &format!(
                    "fill=\"none\" stroke=\"{accent}\" stroke-width=\"{}\" stroke-linecap=\"round\" stroke-linejoin=\"round\"",
                    fnum((1.5 * s).max(1.1))
                ),
            );
        }
        IconKind::Config => {
            let accent = if dark { "#c4b5fd" } else { "#7c3aed" };
            svg.circle(
                x + 8.0 * s,
                cy,
                4.8 * s,
                &format!("fill=\"none\" stroke=\"{accent}\" stroke-width=\"{sw}\" stroke-dasharray=\"2.2,1.6\""),
            );
            svg.circle(
                x + 8.0 * s,
                cy,
                2.0 * s,
                &format!("fill=\"{accent}\""),
            );
        }
        IconKind::Lock => {
            let accent = if dark { "#fbbf24" } else { "#b45309" };
            let shackle = format!(
                "M{} {} V{} A{} {} 0 0 1 {} {} V{}",
                px(5.2),
                py(7.0),
                py(5.0),
                fnum(2.8 * s),
                fnum(2.8 * s),
                px(10.8),
                py(5.0),
                py(7.0),
            );
            svg.path(
                &shackle,
                &format!("fill=\"none\" stroke=\"{accent}\" stroke-width=\"{sw}\""),
            );
            svg.rect(
                x + 3.2 * s,
                top + 7.0 * s,
                9.6 * s,
                7.0 * s,
                &format!(
                    "rx=\"{}\" fill=\"{accent}\" fill-opacity=\"0.25\" stroke=\"{accent}\" stroke-width=\"{sw}\"",
                    fnum(1.8 * s)
                ),
            );
        }
        IconKind::Database => {
            let accent = if dark { "#34d399" } else { "#059669" };
            let cx = x + 8.0 * s;
            let rx = 5.2 * s;
            let ry = 2.0 * s;
            let body = format!(
                "M{} {} V{} A{} {} 0 0 0 {} {} V{}",
                px(2.8),
                py(4.0),
                py(12.2),
                fnum(rx),
                fnum(ry),
                px(13.2),
                py(12.2),
                py(4.0),
            );
            svg.path(
                &body,
                &format!("fill=\"{accent}\" fill-opacity=\"0.20\" stroke=\"{accent}\" stroke-width=\"{sw}\""),
            );
            let _ = write!(
                svg.body,
                "<ellipse cx=\"{}\" cy=\"{}\" rx=\"{}\" ry=\"{}\" fill=\"{accent}\" fill-opacity=\"0.35\" stroke=\"{accent}\" stroke-width=\"{sw}\"/>",
                fnum(cx),
                py(4.0),
                fnum(rx),
                fnum(ry),
            );
        }
        IconKind::Docker => {
            let accent = if dark { "#38bdf8" } else { "#0284c7" };
            svg.rect(
                x + 2.0 * s,
                top + 3.5 * s,
                12.0 * s,
                9.0 * s,
                &format!(
                    "rx=\"{}\" fill=\"{accent}\" fill-opacity=\"0.22\" stroke=\"{accent}\" stroke-width=\"{sw}\"",
                    fnum(2.0 * s)
                ),
            );
            svg.line(
                x + 2.0 * s,
                top + 8.0 * s,
                x + 14.0 * s,
                top + 8.0 * s,
                &format!("stroke=\"{accent}\" stroke-width=\"{sw}\""),
            );
            svg.line(
                x + 8.0 * s,
                top + 3.5 * s,
                x + 8.0 * s,
                top + 12.5 * s,
                &format!("stroke=\"{accent}\" stroke-width=\"{sw}\""),
            );
        }
        IconKind::Image => {
            let accent = if dark { "#f472b6" } else { "#db2777" };
            svg.rect(
                x + 2.0 * s,
                top + 2.8 * s,
                12.0 * s,
                10.4 * s,
                &format!(
                    "rx=\"{}\" fill=\"{accent}\" fill-opacity=\"0.16\" stroke=\"{accent}\" stroke-width=\"{sw}\"",
                    fnum(1.8 * s)
                ),
            );
            let peaks = format!(
                "M{} {} L{} {} L{} {} L{} {} L{} {}",
                px(3.2),
                py(11.6),
                px(6.4),
                py(7.6),
                px(8.8),
                py(10.0),
                px(11.0),
                py(8.0),
                px(12.8),
                py(11.6),
            );
            svg.path(
                &peaks,
                &format!("fill=\"none\" stroke=\"{accent}\" stroke-width=\"{sw}\" stroke-linejoin=\"round\""),
            );
        }
    }
}

pub(crate) fn render(d: &TreeViewDiagram, theme: &Theme) -> String {
    if d.roots.is_empty() {
        let width = d
            .title
            .as_deref()
            .map_or(220.0, |t| (text_width(t, 9.5, theme.font_size) + OUTER_PAD * 2.0).max(220.0));
        let height = if d.title.is_some() { 80.0 } else { 64.0 };
        let mut svg = SvgBuilder::new(width, height).theme(theme);
        if let Some(t) = &d.title {
            let title_fill = theme.title_color.as_deref().unwrap_or(&theme.fg);
            svg.text(
                width * 0.5,
                OUTER_PAD + 10.0,
                &format!("text-anchor=\"middle\" fill=\"{title_fill}\" font-size=\"17\" font-weight=\"bold\""),
                t,
            );
        }
        return svg.finish();
    }

    let font_size = d
        .config
        .label_font_size
        .unwrap_or(theme.font_size)
        .clamp(10.0, 28.0);
    let scale = font_scale(font_size);
    let desc_font_size = (font_size * 0.88).max(9.0);
    let pad_x = d.config.padding_x.unwrap_or(6.0);
    let pad_y = d.config.padding_y.unwrap_or(5.0);
    let row_indent = d.config.row_indent.unwrap_or(24.0 * scale).max(10.0);
    let line_thickness = d.config.line_thickness.unwrap_or(1.4).max(0.5);
    let icon_size = 14.5 * scale;
    let icon_gap = ICON_GAP * scale;
    let desc_gap = DESC_GAP * scale;
    let pill_pad_x = 5.0 * scale;
    let row_h = (font_size * 1.35 + pad_y * 2.0).max(font_size + 6.0);
    let title_h = if d.title.is_some() { TITLE_BAND } else { 0.0 };
    let content_top = OUTER_PAD + title_h;

    let mut rows: Vec<FlatRow<'_>> = Vec::new();
    let _ = flatten_nodes(&d.roots, 0, &mut rows);

    // Measure required canvas width across every row.
    let mut max_right = 180.0_f64;
    for row in &rows {
        let icon = resolve_icon(row.node, d.config.show_icons);
        let content_x = OUTER_PAD + row.depth as f64 * row_indent + pad_x;
        let icon_span = if icon.is_some() {
            icon_size + icon_gap
        } else {
            0.0
        };
        let char_w = if row.node.is_dir { 8.3 } else { 7.8 };
        let label_w = text_width(&row.node.label, char_w, font_size);
        let mut right = content_x + icon_span + label_w + pill_pad_x;
        if let Some(desc) = &row.node.description {
            right += desc_gap + text_width(desc, 7.2, desc_font_size);
        }
        max_right = max_right.max(right);
    }

    if let Some(t) = &d.title {
        max_right = max_right.max(text_width(t, 9.5, theme.font_size) + OUTER_PAD);
    }

    let width = max_right + OUTER_PAD;
    let height = content_top + rows.len() as f64 * row_h + OUTER_PAD;

    let mut svg = SvgBuilder::new(width, height).theme(theme);

    let default_fg = d.config.label_color.as_deref().unwrap_or(&theme.fg);
    let line_color = d
        .config
        .line_color
        .as_deref()
        .unwrap_or(&theme.flow_edge_stroke);

    if let Some(t) = &d.title {
        let title_fill = theme.title_color.as_deref().unwrap_or(default_fg);
        svg.text(
            width * 0.5,
            OUTER_PAD + 10.0,
            &format!(
                "text-anchor=\"middle\" fill=\"{title_fill}\" font-size=\"17\" font-weight=\"bold\""
            ),
            t,
        );
    }

    let row_cy = |idx: usize| content_top + idx as f64 * row_h + row_h * 0.5;
    let elbow_r = (3.5 * scale).min(row_indent * 0.35).min(row_h * 0.25);

    // 1. Draw tree connector lines underneath node labels and highlight pills.
    let line_attrs = format!(
        "fill=\"none\" stroke=\"{line_color}\" stroke-width=\"{}\" stroke-linecap=\"round\" stroke-linejoin=\"round\"",
        fnum(line_thickness)
    );
    for (parent_idx, row) in rows.iter().enumerate() {
        if row.child_indices.is_empty() {
            continue;
        }
        let parent_cy = row_cy(parent_idx);
        let start_y = parent_cy + font_size * 0.58;
        let trunk_x = OUTER_PAD + row.depth as f64 * row_indent + pad_x + (row_indent * 0.30).min(8.0 * scale);
        let child_target_x = OUTER_PAD + (row.depth + 1) as f64 * row_indent + pad_x - 4.0;
        let last_child_idx = *row.child_indices.last().unwrap();
        let last_cy = row_cy(last_child_idx);

        // Vertical trunk down to the last child's rounded elbow, then horizontal to last child.
        if child_target_x > trunk_x + elbow_r && last_cy > start_y + elbow_r {
            let path = format!(
                "M{} {} V{} Q{} {} {} {} H{}",
                fnum(trunk_x),
                fnum(start_y),
                fnum(last_cy - elbow_r),
                fnum(trunk_x),
                fnum(last_cy),
                fnum(trunk_x + elbow_r),
                fnum(last_cy),
                fnum(child_target_x),
            );
            svg.path(&path, &line_attrs);
        } else {
            let path = format!(
                "M{} {} V{} H{}",
                fnum(trunk_x),
                fnum(start_y),
                fnum(last_cy),
                fnum(child_target_x.max(trunk_x + 2.0)),
            );
            svg.path(&path, &line_attrs);
        }

        // Horizontal arms for every non-last child.
        for &child_idx in &row.child_indices[..row.child_indices.len().saturating_sub(1)] {
            let c_cy = row_cy(child_idx);
            svg.line(
                trunk_x,
                c_cy,
                child_target_x.max(trunk_x + 2.0),
                c_cy,
                &line_attrs,
            );
        }
    }

    // 2. Draw each row's optional highlight pill, icon, label, and inline description.
    let pill_h = (font_size * 1.48).min(row_h - 2.0).max(font_size + 4.0);
    for (row_idx, row) in rows.iter().enumerate() {
        let cy = row_cy(row_idx);
        let content_x = OUTER_PAD + row.depth as f64 * row_indent + pad_x;
        let icon = resolve_icon(row.node, d.config.show_icons);
        let icon_span = if icon.is_some() {
            icon_size + icon_gap
        } else {
            0.0
        };
        let char_w = if row.node.is_dir { 8.3 } else { 7.8 };
        let label_w = text_width(&row.node.label, char_w, font_size);

        let style = resolve_style(&d.class_defs, &row.node.classes, &Vec::new());
        let is_builtin_highlight = row
            .node
            .classes
            .iter()
            .any(|c| c.eq_ignore_ascii_case("highlight"))
            && style.fill.is_none()
            && style.stroke.is_none();

        let has_pill = is_builtin_highlight || style.fill.is_some() || style.stroke.is_some();
        let pill_fill = if is_builtin_highlight {
            Some(theme.note_fill.as_ref())
        } else {
            style.fill.as_deref()
        };

        if has_pill {
            let fill = pill_fill.unwrap_or("none");
            let stroke = if is_builtin_highlight {
                theme.note_stroke.as_ref()
            } else {
                style.stroke.as_deref().unwrap_or("none")
            };
            let sw = style.stroke_width.as_deref().unwrap_or("1");
            let mut attrs = format!(
                "rx=\"4\" ry=\"4\" fill=\"{fill}\" stroke=\"{stroke}\" stroke-width=\"{sw}\""
            );
            if let Some(op) = &style.opacity {
                let _ = write!(attrs, " opacity=\"{op}\"");
            }
            svg.rect(
                content_x - pill_pad_x,
                cy - pill_h * 0.5,
                icon_span + label_w + pill_pad_x * 2.0,
                pill_h,
                &attrs,
            );
        }

        if let Some(kind) = icon {
            draw_icon(&mut svg, kind, content_x, cy, icon_size, theme);
        }

        let label_x = content_x + icon_span;
        let label_fill = if let Some(c) = style.color.as_deref() {
            c
        } else if let Some(fill) = pill_fill.filter(|&f| f != "none") {
            readable_text_color(fill)
        } else {
            default_fg
        };

        let effective_fs = style
            .font_size
            .as_deref()
            .and_then(|s| s.parse::<f64>().ok())
            .unwrap_or(font_size);

        let mut text_attrs = format!(
            "dominant-baseline=\"central\" fill=\"{label_fill}\" font-size=\"{}\"",
            fnum(effective_fs)
        );
        if let Some(w) = &style.font_weight {
            let _ = write!(text_attrs, " font-weight=\"{w}\"");
        } else if row.node.is_dir {
            text_attrs.push_str(" font-weight=\"bold\"");
        }
        if let Some(st) = &style.font_style {
            let _ = write!(text_attrs, " font-style=\"{st}\"");
        }

        svg.text(label_x, cy, &text_attrs, &row.node.label);

        if let Some(desc) = &row.node.description {
            let desc_x = label_x
                + label_w
                + if has_pill { pill_pad_x } else { 0.0 }
                + desc_gap;
            svg.text(
                desc_x,
                cy,
                &format!(
                    "dominant-baseline=\"central\" fill=\"{}\" font-size=\"{}\" font-style=\"italic\"",
                    theme.fg_muted,
                    fnum(desc_font_size)
                ),
                desc,
            );
        }
    }

    svg.finish()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parse::{parse_with_meta, Diagram};

    fn parse_tv(s: &str) -> TreeViewDiagram {
        match parse_with_meta(s).expect("parse treeView").0 {
            Diagram::TreeView(d) => d,
            _ => panic!("expected TreeView"),
        }
    }

    #[test]
    fn renders_annotated_treeview_with_icons_highlight_and_descriptions() {
        let src = r#"---
config:
  treeView:
    showIcons: true
    rowIndent: 28
    lineThickness: 2
---
treeView-beta
├── src/
│   ├── App.tsx :::highlight icon(logos:react) ## main component
│   └── index.ts ## entry point
├── .env icon(none) ## environment variables
└── package.json
"#;
        let d = parse_tv(src);
        assert!(d.config.show_icons);
        assert_eq!(d.config.row_indent, Some(28.0));
        assert_eq!(d.config.line_thickness, Some(2.0));

        let svg = render(&d, &Theme::default());
        assert!(svg.starts_with("<svg"));
        assert!(svg.contains("src/"));
        assert!(svg.contains("font-weight=\"bold\""));
        assert!(svg.contains("App.tsx"));
        assert!(svg.contains("main component"));
        assert!(svg.contains("font-style=\"italic\""));
        assert!(svg.contains("stroke-width=\"2\""));
        // React icon draws ellipses; highlight draws a rounded pill rect.
        assert!(svg.contains("<ellipse"));
        assert!(svg.contains("rx=\"4\""));
    }

    #[test]
    fn renders_empty_and_cjk_treeview_cleanly() {
        let empty = render(&parse_tv("treeView-beta\n"), &Theme::default());
        assert!(empty.starts_with("<svg"));

        let cjk = render(
            &parse_tv("treeView-beta\n  專案目錄/\n    核心程式.rs ## 主要邏輯\n    說明文件.md\n"),
            &Theme::dark(),
        );
        assert!(cjk.contains("專案目錄/"));
        assert!(cjk.contains("主要邏輯"));
    }
}
