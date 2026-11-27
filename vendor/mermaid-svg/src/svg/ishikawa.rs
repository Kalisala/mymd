//! Ishikawa (fishbone / cause-and-effect) SVG renderer (`ishikawa-beta`).
//!
//! Layout geometry:
//! - A horizontal central spine runs left-to-right from a subtle tail chevron
//!   into a curved fish-head effect container on the right.
//! - Primary cause categories alternate above and below the spine along
//!   parallel diagonal ribs leaning backward (~67° from horizontal), with a
//!   slight horizontal stagger between upper and lower ribs so opposing rib
//!   arrowheads never collide on the spine.
//! - Sub-causes branch horizontally to the left off each diagonal rib with
//!   subtle directional arrowheads; nested sub-causes (level 3+) expand
//!   recursively via clean bracketed sub-branches.
//! - Column spacing is computed from each column's exact upper/lower reaches so
//!   labels, twigs, and category headers never overlap.

use crate::parse::{IshikawaDiagram, IshikawaNode};

use super::builder::{fnum, split_label_lines, SvgBuilder};
use super::markup::strip_tags;
use super::metrics::{font_scale, text_width};
use super::theme::Theme;

const PAD: f64 = 28.0;
const TITLE_BAND: f64 = 36.0;
/// Horizontal-to-vertical slope of primary diagonal ribs (`dx / dy`).
const RIB_SLOPE: f64 = 0.42;
/// Horizontal offset of lower-rib spine anchors relative to their paired upper rib.
const RIB_STAGGER: f64 = 22.0;
const RIB_BASE_PAD: f64 = 20.0;
const RIB_TIP_PAD: f64 = 16.0;
const MIN_RIB_H: f64 = 74.0;
const TWIG_LEN: f64 = 20.0;
const SUB_STEM: f64 = 18.0;
const BRANCH_GAP: f64 = 16.0;
const ROW_GAP: f64 = 6.0;
const SUB_GAP: f64 = 4.0;
const COL_GAP: f64 = 30.0;
const HEAD_GAP: f64 = 34.0;
const HEAD_LEFT_PAD: f64 = 18.0;
const HEAD_RIGHT_PAD: f64 = 30.0;

struct MeasuredSubtree<'a> {
    node: &'a IshikawaNode,
    height: f64,
    width: f64,
    pill_w: f64,
    pill_h: f64,
    children: Vec<MeasuredSubtree<'a>>,
}

struct MeasuredCategory<'a> {
    node: &'a IshikawaNode,
    cat_w: f64,
    cat_h: f64,
    needed_rib_h: f64,
    children: Vec<MeasuredSubtree<'a>>,
}

fn label_dims(text: &str, base_char_w: f64, line_h: f64, font_size: f64) -> (f64, f64) {
    let lines = split_label_lines(text);
    let scale = font_scale(font_size);
    let widest = lines
        .iter()
        .map(|l| text_width(&strip_tags(l), base_char_w, font_size))
        .fold(0.0_f64, f64::max);
    let h = lines.len().max(1) as f64 * line_h * scale;
    (widest, h)
}

fn measure_subtree<'a>(node: &'a IshikawaNode, font_size: f64) -> MeasuredSubtree<'a> {
    let scale = font_scale(font_size);
    if node.children.is_empty() {
        let (lw, lh) = label_dims(&node.label, 7.0, 17.0, font_size);
        let height = (lh + 8.0 * scale).max(24.0 * scale);
        let width = TWIG_LEN + 6.0 + lw;
        MeasuredSubtree {
            node,
            height,
            width,
            pill_w: 0.0,
            pill_h: 0.0,
            children: Vec::new(),
        }
    } else {
        let children: Vec<MeasuredSubtree<'a>> = node
            .children
            .iter()
            .map(|c| measure_subtree(c, font_size))
            .collect();
        let (lw, lh) = label_dims(&node.label, 7.2, 16.5, font_size);
        let pill_w = lw + 16.0;
        let pill_h = (lh + 8.0 * scale).max(22.0 * scale);
        let children_h: f64 = children.iter().map(|c| c.height).sum::<f64>()
            + (children.len().saturating_sub(1) as f64) * SUB_GAP;
        let max_child_w = children.iter().map(|c| c.width).fold(0.0_f64, f64::max);
        let height = children_h.max(pill_h) + 6.0;
        let width = SUB_STEM + pill_w + BRANCH_GAP + max_child_w;
        MeasuredSubtree {
            node,
            height,
            width,
            pill_w,
            pill_h,
            children,
        }
    }
}

fn measure_category<'a>(node: &'a IshikawaNode, font_size: f64) -> MeasuredCategory<'a> {
    let scale = font_scale(font_size);
    let (lw, lh) = label_dims(&node.label, 7.8, 18.0, font_size);
    let cat_w = (lw + 28.0).max(84.0);
    let cat_h = (lh + 16.0 * scale).max(34.0 * scale);
    let children: Vec<MeasuredSubtree<'a>> = node
        .children
        .iter()
        .map(|c| measure_subtree(c, font_size))
        .collect();
    let children_h: f64 = children.iter().map(|c| c.height).sum::<f64>()
        + (children.len().saturating_sub(1) as f64) * ROW_GAP;
    let needed_rib_h = (children_h + RIB_BASE_PAD + RIB_TIP_PAD).max(MIN_RIB_H);
    MeasuredCategory {
        node,
        cat_w,
        cat_h,
        needed_rib_h,
        children,
    }
}

/// Compute horizontal `(left_reach, right_reach)` relative to `anchor_x` for a
/// category rib with vertical height `rib_h` and direction `side` (`-1` up, `+1` down).
fn category_reach(cat: &MeasuredCategory<'_>, rib_h: f64, side: f64) -> (f64, f64) {
    let tip_x_rel = -rib_h * RIB_SLOPE;
    let mut left_reach = (-tip_x_rel + cat.cat_w * 0.5).max(20.0);
    let right_reach = (tip_x_rel + cat.cat_w * 0.5).max(12.0);

    let children_h: f64 = cat.children.iter().map(|c| c.height).sum::<f64>()
        + (cat.children.len().saturating_sub(1) as f64) * ROW_GAP;
    let avail = (rib_h - RIB_BASE_PAD - RIB_TIP_PAD).max(0.0);
    let start_offset = (avail - children_h).max(0.0) * 0.5;

    let mut cursor = start_offset;
    for ch in &cat.children {
        let local_mid = cursor + ch.height * 0.5;
        // Distance `d` from the spine along the rib (source order always reads
        // top-to-bottom on screen for both upper and lower ribs).
        let d = if side < 0.0 {
            rib_h - RIB_TIP_PAD - local_mid
        } else {
            RIB_BASE_PAD + local_mid
        };
        let attach_x_rel = -d * RIB_SLOPE;
        left_reach = left_reach.max(-attach_x_rel + ch.width);
        cursor += ch.height + ROW_GAP;
    }

    (left_reach, right_reach)
}

fn draw_centered_text(
    svg: &mut SvgBuilder,
    cx: f64,
    cy: f64,
    line_h: f64,
    attrs: &str,
    label: &str,
    scale: f64,
) {
    let lines = split_label_lines(label);
    let step = line_h * scale;
    let total_h = (lines.len().saturating_sub(1) as f64) * step;
    let first_y = cy - total_h * 0.5 + 5.0 * scale;
    for (i, line) in lines.iter().enumerate() {
        svg.text(cx, first_y + i as f64 * step, attrs, line);
    }
}

fn draw_subtree(
    svg: &mut SvgBuilder,
    sub: &MeasuredSubtree<'_>,
    attach_x: f64,
    band_top: f64,
    theme: &Theme,
    point_into_parent: bool,
) {
    let mid_y = band_top + sub.height * 0.5;
    let edge = &theme.flow_edge_stroke;
    let fg = &theme.fg;
    let scale = font_scale(theme.font_size);

    if sub.children.is_empty() {
        let tip_x = attach_x - TWIG_LEN;
        if point_into_parent {
            svg.line(
                tip_x,
                mid_y,
                attach_x - 0.9,
                mid_y,
                &format!(
                    "stroke=\"{edge}\" stroke-width=\"1.25\" marker-end=\"url(#ishikawa-twig)\""
                ),
            );
        } else {
            svg.line(
                tip_x,
                mid_y,
                attach_x,
                mid_y,
                &format!("stroke=\"{edge}\" stroke-width=\"1.2\" stroke-linecap=\"round\""),
            );
        }
        svg.text(
            tip_x - 6.0,
            mid_y + 4.5 * scale,
            &format!("text-anchor=\"end\" fill=\"{fg}\" font-size=\"12.5\""),
            &sub.node.label,
        );
    } else {
        let pill_right = attach_x - SUB_STEM;
        let pill_left = pill_right - sub.pill_w;
        if point_into_parent {
            svg.line(
                pill_right,
                mid_y,
                attach_x - 0.9,
                mid_y,
                &format!(
                    "stroke=\"{edge}\" stroke-width=\"1.35\" marker-end=\"url(#ishikawa-twig)\""
                ),
            );
        } else {
            svg.line(
                pill_right,
                mid_y,
                attach_x,
                mid_y,
                &format!("stroke=\"{edge}\" stroke-width=\"1.3\" stroke-linecap=\"round\""),
            );
        }
        svg.rect(
            pill_left,
            mid_y - sub.pill_h * 0.5,
            sub.pill_w,
            sub.pill_h,
            &format!(
                "fill=\"{}\" stroke=\"{}\" stroke-width=\"1.1\" rx=\"4\"",
                theme.flow_cluster_fill, theme.flow_node_stroke
            ),
        );
        svg.text(
            pill_left + sub.pill_w * 0.5,
            mid_y + 4.5 * scale,
            &format!("text-anchor=\"middle\" fill=\"{fg}\" font-size=\"12.5\" font-weight=\"bold\""),
            &sub.node.label,
        );

        let branch_x = pill_left - BRANCH_GAP;
        svg.line(
            branch_x,
            mid_y,
            pill_left - 0.6,
            mid_y,
            &format!(
                "stroke=\"{edge}\" stroke-width=\"1.25\" marker-end=\"url(#ishikawa-twig)\""
            ),
        );

        let children_h: f64 = sub.children.iter().map(|c| c.height).sum::<f64>()
            + (sub.children.len().saturating_sub(1) as f64) * SUB_GAP;
        let mut child_y = band_top + (sub.height - children_h) * 0.5;
        let first_mid = child_y + sub.children[0].height * 0.5;
        let mut last_mid = first_mid;
        for ch in &sub.children {
            last_mid = child_y + ch.height * 0.5;
            draw_subtree(svg, ch, branch_x, child_y, theme, false);
            child_y += ch.height + SUB_GAP;
        }
        if sub.children.len() > 1 {
            svg.line(
                branch_x,
                first_mid,
                branch_x,
                last_mid,
                &format!("stroke=\"{edge}\" stroke-width=\"1.2\" stroke-linecap=\"round\""),
            );
        }
    }
}

pub(crate) fn render(d: &IshikawaDiagram, theme: &Theme) -> String {
    let Some(root) = &d.root else {
        let svg = SvgBuilder::new(220.0, 80.0).theme(theme);
        return svg.finish();
    };

    let scale = font_scale(theme.font_size);
    let title_h = if d.title.is_some() { TITLE_BAND } else { 0.0 };

    // Curved fish head (core effect container on the right of the spine).
    let (head_lw, head_lh) = label_dims(&root.label, 8.2, 20.0, theme.font_size);
    let head_w = (head_lw + HEAD_LEFT_PAD + HEAD_RIGHT_PAD).max(124.0);
    let head_h = (head_lh + 38.0 * scale).max(74.0 * scale);

    // Measure all primary cause categories and split into alternating upper/lower pairs.
    let measured: Vec<MeasuredCategory<'_>> = root
        .children
        .iter()
        .map(|c| measure_category(c, theme.font_size))
        .collect();

    let mut upper_rib_h = 0.0_f64;
    let mut upper_cat_h = 0.0_f64;
    let mut lower_rib_h = 0.0_f64;
    let mut lower_cat_h = 0.0_f64;
    for (idx, cat) in measured.iter().enumerate() {
        if idx % 2 == 0 {
            upper_rib_h = upper_rib_h.max(cat.needed_rib_h);
            upper_cat_h = upper_cat_h.max(cat.cat_h);
        } else {
            lower_rib_h = lower_rib_h.max(cat.needed_rib_h);
            lower_cat_h = lower_cat_h.max(cat.cat_h);
        }
    }

    let has_upper = !measured.is_empty();
    let has_lower = measured.len() >= 2;
    let upper_space = if has_upper {
        upper_rib_h + upper_cat_h + PAD
    } else {
        head_h * 0.5 + PAD
    };
    let lower_space = if has_lower {
        lower_rib_h + lower_cat_h + PAD
    } else {
        head_h * 0.5 + PAD
    };
    let spine_y = title_h + upper_space.max(head_h * 0.5 + PAD);
    let height = spine_y + lower_space.max(head_h * 0.5 + PAD);

    // Group categories into left-to-right columns. Each lower rib's spine anchor
    // is staggered slightly to the right (`RIB_STAGGER`) of its paired upper rib
    // so opposing arrowheads never collide tip-to-tip.
    let num_cols = measured.len().div_ceil(2);
    let mut col_anchors: Vec<f64> = Vec::with_capacity(num_cols);
    let mut prev_upper_right = 0.0_f64;
    let mut prev_lower_right = 0.0_f64;
    let mut max_right_extent = 0.0_f64;

    for col in 0..num_cols {
        let top = &measured[col * 2];
        let (ul, ur) = category_reach(top, upper_rib_h, -1.0);
        let lower_reach = measured
            .get(col * 2 + 1)
            .map(|bot| category_reach(bot, lower_rib_h, 1.0));

        let anchor_x = if col == 0 {
            let left_need = match lower_reach {
                Some((bl, _)) => ul.max(bl - RIB_STAGGER),
                None => ul,
            };
            PAD + 16.0 + left_need
        } else {
            let mut next = col_anchors[col - 1] + prev_upper_right + COL_GAP + ul;
            if let Some((bl, _)) = lower_reach {
                next = next.max(col_anchors[col - 1] + prev_lower_right + COL_GAP + bl);
            }
            // Keep adjacent spine arrowheads comfortably separated.
            next = next.max(col_anchors[col - 1] + RIB_STAGGER + 28.0);
            next
        };

        col_anchors.push(anchor_x);
        prev_upper_right = ur;
        max_right_extent = max_right_extent.max(anchor_x + ur.max(18.0));
        if let Some((_, br)) = lower_reach {
            prev_lower_right = br;
            max_right_extent =
                max_right_extent.max(anchor_x + RIB_STAGGER + br.max(18.0));
        } else {
            prev_lower_right = 0.0;
        }
    }

    let spine_start_x = if let Some(&first_anchor) = col_anchors.first() {
        let tail_len = ((first_anchor - PAD - 16.0) * 0.6).clamp(48.0, 112.0);
        (first_anchor - tail_len).max(PAD + 16.0)
    } else {
        PAD + 16.0
    };
    let head_left = if !col_anchors.is_empty() {
        max_right_extent + HEAD_GAP
    } else {
        spine_start_x + 80.0
    };
    let mut width = head_left + head_w + PAD;
    if let Some(t) = &d.title {
        let tw = text_width(t, 9.5, theme.font_size) + PAD * 2.0;
        width = width.max(tw);
    }

    let mut svg = SvgBuilder::new(width, height).theme(theme);
    let edge = &theme.flow_edge_stroke;
    let fg = &theme.fg;

    // Directional arrowheads: main spine into fish head, diagonal ribs into
    // spine, and horizontal twigs/collectors into ribs and sub-group pills.
    svg.defs_raw(&format!(
        "<marker id=\"ishikawa-head\" viewBox=\"0 0 10 10\" refX=\"9.5\" refY=\"5\" \
         markerUnits=\"userSpaceOnUse\" markerWidth=\"11\" markerHeight=\"11\" orient=\"auto\">\
         <path d=\"M0,1.2 L10,5 L0,8.8 L2.2,5 z\" fill=\"{edge}\"/></marker>\
         <marker id=\"ishikawa-rib\" viewBox=\"0 0 10 10\" refX=\"9.5\" refY=\"5\" \
         markerUnits=\"userSpaceOnUse\" markerWidth=\"9.5\" markerHeight=\"9.5\" orient=\"auto\">\
         <path d=\"M0,1.4 L10,5 L0,8.6 L2.2,5 z\" fill=\"{edge}\"/></marker>\
         <marker id=\"ishikawa-twig\" viewBox=\"0 0 10 10\" refX=\"9.5\" refY=\"5\" \
         markerUnits=\"userSpaceOnUse\" markerWidth=\"7\" markerHeight=\"7\" orient=\"auto\">\
         <path d=\"M0,1.6 L10,5 L0,8.4 L2.2,5 z\" fill=\"{edge}\"/></marker>"
    ));

    // Optional frontmatter/body title.
    if let Some(t) = &d.title {
        svg.text(
            width * 0.5,
            PAD + 8.0,
            &format!("text-anchor=\"middle\" fill=\"{fg}\" font-size=\"18\" font-weight=\"bold\""),
            t,
        );
    }

    // Subtle tail chevron at the left end of the central spine.
    svg.path(
        &format!(
            "M{} {} L{} {} L{} {}",
            fnum(spine_start_x - 10.0),
            fnum(spine_y - 10.0),
            fnum(spine_start_x),
            fnum(spine_y),
            fnum(spine_start_x - 10.0),
            fnum(spine_y + 10.0),
        ),
        &format!(
            "fill=\"none\" stroke=\"{edge}\" stroke-width=\"2.2\" \
             stroke-linecap=\"round\" stroke-linejoin=\"round\""
        ),
    );

    // Central horizontal spine running into the fish head.
    svg.line(
        spine_start_x,
        spine_y,
        head_left - 1.0,
        spine_y,
        &format!("stroke=\"{edge}\" stroke-width=\"2.4\" marker-end=\"url(#ishikawa-head)\""),
    );

    // Draw each primary category rib, its sub-causes, and its category header box.
    for (idx, cat) in measured.iter().enumerate() {
        let col = idx / 2;
        let is_upper = idx % 2 == 0;
        let side = if is_upper { -1.0 } else { 1.0 };
        let rib_h = if is_upper { upper_rib_h } else { lower_rib_h };
        let anchor_x = if is_upper {
            col_anchors[col]
        } else {
            col_anchors[col] + RIB_STAGGER
        };
        let tip_x = anchor_x - rib_h * RIB_SLOPE;
        let tip_y = spine_y + side * rib_h;

        // Primary diagonal rib pointing from the category header into the spine.
        let end_y = spine_y + side * 1.2;
        let end_x = anchor_x - 1.2 * RIB_SLOPE;
        svg.line(
            tip_x,
            tip_y,
            end_x,
            end_y,
            &format!(
                "stroke=\"{edge}\" stroke-width=\"1.8\" stroke-linecap=\"round\" \
                 marker-end=\"url(#ishikawa-rib)\""
            ),
        );

        // Sub-causes along the rib (source order reads top-to-bottom for both sides).
        let children_h: f64 = cat.children.iter().map(|c| c.height).sum::<f64>()
            + (cat.children.len().saturating_sub(1) as f64) * ROW_GAP;
        let avail = (rib_h - RIB_BASE_PAD - RIB_TIP_PAD).max(0.0);
        let start_offset = (avail - children_h).max(0.0) * 0.5;
        let mut cursor = start_offset;
        for ch in &cat.children {
            let local_mid = cursor + ch.height * 0.5;
            let (d, band_top) = if is_upper {
                let d_mid = rib_h - RIB_TIP_PAD - local_mid;
                let y_top = (spine_y - rib_h + RIB_TIP_PAD) + cursor;
                (d_mid, y_top)
            } else {
                let d_mid = RIB_BASE_PAD + local_mid;
                let y_top = spine_y + RIB_BASE_PAD + cursor;
                (d_mid, y_top)
            };
            let attach_x = anchor_x - d * RIB_SLOPE;
            draw_subtree(&mut svg, ch, attach_x, band_top, theme, true);
            cursor += ch.height + ROW_GAP;
        }

        // Category header box at the outer end of the rib.
        let box_x = tip_x - cat.cat_w * 0.5;
        let box_y = if is_upper {
            tip_y - cat.cat_h
        } else {
            tip_y
        };
        svg.rect(
            box_x,
            box_y,
            cat.cat_w,
            cat.cat_h,
            &format!(
                "fill=\"{}\" stroke=\"{}\" stroke-width=\"1.5\" rx=\"6\"",
                theme.flow_node_fill, theme.flow_node_stroke
            ),
        );
        draw_centered_text(
            &mut svg,
            tip_x,
            box_y + cat.cat_h * 0.5,
            18.0,
            &format!("text-anchor=\"middle\" fill=\"{fg}\" font-weight=\"bold\""),
            &cat.node.label,
            scale,
        );
    }

    // Curved fish head (core effect container on the right).
    let half_h = head_h * 0.5;
    let head_top = spine_y - half_h;
    let head_bot = spine_y + half_h;
    let head_right = head_left + head_w;
    let head_ctrl_x = head_left + head_w * 0.56;
    svg.path(
        &format!(
            "M{} {} C{} {}, {} {}, {} {} C{} {}, {} {}, {} {} Z",
            fnum(head_left),
            fnum(head_top),
            fnum(head_ctrl_x),
            fnum(head_top),
            fnum(head_right),
            fnum(spine_y - half_h * 0.52),
            fnum(head_right),
            fnum(spine_y),
            fnum(head_right),
            fnum(spine_y + half_h * 0.52),
            fnum(head_ctrl_x),
            fnum(head_bot),
            fnum(head_left),
            fnum(head_bot),
        ),
        &format!(
            "fill=\"{}\" stroke=\"{}\" stroke-width=\"2\" stroke-linejoin=\"round\"",
            theme.flow_node_fill, theme.flow_node_stroke
        ),
    );
    let head_text_cx = head_left + (head_w + HEAD_LEFT_PAD - HEAD_RIGHT_PAD) * 0.5;
    draw_centered_text(
        &mut svg,
        head_text_cx,
        spine_y,
        20.0,
        &format!("text-anchor=\"middle\" fill=\"{fg}\" font-size=\"15\" font-weight=\"bold\""),
        &root.label,
        scale,
    );

    svg.finish()
}

#[cfg(test)]
mod tests {
    use crate::parse::{parse, Diagram};
    use crate::svg::theme::Theme;

    use super::render;

    fn parse_ishikawa(s: &str) -> crate::parse::IshikawaDiagram {
        match parse(s).expect("parse ishikawa") {
            Diagram::Ishikawa(d) => d,
            _ => panic!("expected Ishikawa"),
        }
    }

    #[test]
    fn renders_official_blurry_photo_fishbone() {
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
        let svg = render(&parse_ishikawa(src), &Theme::default());
        assert!(svg.starts_with("<svg"));
        assert!(svg.ends_with("</svg>"));
        for label in [
            "Blurry Photo",
            "Process",
            "Beautification filter applied",
            "Out of focus",
            "User",
            "Equipment",
            "LENS",
            "Dirty lens",
            "SENSOR",
            "Environment",
            "Too dark",
        ] {
            assert!(svg.contains(label), "missing label '{label}'");
        }
        assert!(svg.contains("marker-end=\"url(#ishikawa-head)\""));
        assert!(svg.contains("marker-end=\"url(#ishikawa-rib)\""));
        assert!(svg.contains("marker-end=\"url(#ishikawa-twig)\""));
    }

    #[test]
    fn renders_empty_ishikawa_cleanly() {
        let svg = render(&parse_ishikawa("ishikawa-beta\n"), &Theme::default());
        assert!(svg.starts_with("<svg"));
        assert!(svg.ends_with("</svg>"));
    }

    #[test]
    fn renders_cjk_labels_and_dark_theme() {
        let src = "ishikawa-beta\n  品質異常\n    人員\n      訓練不足\n    設備\n      機台老化\n";
        let svg = render(&parse_ishikawa(src), &Theme::dark());
        assert!(svg.contains("品質異常"));
        assert!(svg.contains("訓練不足"));
        assert!(svg.contains("機台老化"));
    }
}
