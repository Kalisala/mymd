//! Flowchart renderer: maps the AST to a `crate::sugiyama::Graph`, runs layered
//! layout, then draws shapes, clipped polyline edges, and subgraph frames.

use std::collections::HashMap;

use crate::parse::{FlowDirection, FlowchartDiagram};
use crate::sugiyama::{layout_with, Graph, LayoutConfig, NodeId};

use super::builder::SvgBuilder;
use super::style::resolve_edge_style;
use super::theme::Theme;

mod edges;
mod nodes;
mod shapes;

use edges::*;
use nodes::*;

pub(super) const CHAR_W: f64 = 7.5;
pub(super) const LINE_H: f64 = 20.0;
pub(super) const PAD_X: f64 = 18.0;
pub(super) const PAD_Y: f64 = 12.0;
pub(super) const MIN_W: f64 = 60.0;
pub(super) const MIN_H: f64 = 40.0;
const CANVAS_PAD: f64 = 24.0;
pub(super) const SUBGRAPH_PAD: f64 = 16.0;
/// Vertical space reserved above the graph for a frontmatter title.
const TITLE_BAND: f64 = 34.0;

pub(crate) fn render(d: &FlowchartDiagram, theme: &Theme) -> String {
    if d.nodes.is_empty() {
        let mut svg = SvgBuilder::new(40.0, 40.0).theme(theme);
        define_markers(&mut svg, theme);
        return svg.finish();
    }

    let dir = d.direction;
    // Reserve a band at the top for a frontmatter title, if present.
    let title_h = if d.title.is_some() { TITLE_BAND } else { 0.0 };
    let node_sizes: Vec<(f64, f64)> = d
        .nodes
        .iter()
        .map(|n| node_size(n, theme.font_size))
        .collect();
    let id_to_u32: HashMap<String, NodeId> = d
        .nodes
        .iter()
        .enumerate()
        .map(|(i, n)| (n.id.clone(), i as NodeId))
        .collect();

    let nodes: Vec<NodeId> = (0..d.nodes.len() as NodeId).collect();
    let edges: Vec<(NodeId, NodeId)> = d
        .edges
        .iter()
        .filter_map(|e| Some((*id_to_u32.get(&e.from)?, *id_to_u32.get(&e.to)?)))
        .collect();
    let node_size_su: HashMap<NodeId, (f64, f64)> = d
        .nodes
        .iter()
        .enumerate()
        .map(|(i, _)| {
            let (w, h) = node_sizes[i];
            let s = match dir {
                FlowDirection::LeftRight | FlowDirection::RightLeft => (h, w),
                _ => (w, h),
            };
            (i as NodeId, s)
        })
        .collect();

    let g = Graph {
        nodes,
        edges,
        node_size: node_size_su,
    };

    // Expand rank/node gaps when edges carry labels so labels fit cleanly
    // between nodes rather than getting buried behind adjacent boxes.
    let mut cfg = LayoutConfig::default();
    let (max_lbl_w, max_lbl_h) = d
        .edges
        .iter()
        .filter_map(|e| e.label.as_deref())
        .map(|l| super::label::edge_label_size(l, theme.font_size))
        .fold((0.0_f64, 0.0_f64), |(mw, mh), (w, h)| (mw.max(w), mh.max(h)));
    if max_lbl_w > 0.0 {
        let horizontal = matches!(dir, FlowDirection::LeftRight | FlowDirection::RightLeft);
        if horizontal {
            cfg.layer_gap = (max_lbl_w + 56.0).clamp(80.0, 340.0);
            cfg.node_gap = (max_lbl_h + 36.0).clamp(40.0, 120.0);
        } else {
            cfg.layer_gap = (max_lbl_h + 52.0).clamp(80.0, 180.0);
            cfg.node_gap = (max_lbl_w * 0.55 + 24.0).clamp(40.0, 180.0);
        }
    }

    let layout = layout_with(&g, &cfg).unwrap_or_default();

    let raw_h = layout.height;
    let transform = move |(sx, sy): (f64, f64)| -> (f64, f64) {
        let (tx, ty) = match dir {
            FlowDirection::TopDown => (sx, sy),
            FlowDirection::BottomTop => (sx, raw_h - sy),
            FlowDirection::LeftRight => (sy, sx),
            FlowDirection::RightLeft => (raw_h - sy, sx),
        };
        (tx + CANVAS_PAD, ty + CANVAS_PAD + title_h)
    };

    // Screen-space node positions and edge polylines. Working in screen space
    // (rather than transforming lazily at draw time) lets a subgraph with a
    // local `direction` transpose just its own members in place.
    let mut pos: HashMap<NodeId, (f64, f64)> = (0..d.nodes.len() as NodeId)
        .map(|u| (u, transform(layout.node_pos[&u])))
        .collect();
    let mut edge_pts: HashMap<(NodeId, NodeId), Vec<(f64, f64)>> = layout
        .edge_points
        .iter()
        .map(|(k, v)| (*k, v.iter().map(|&p| transform(p)).collect()))
        .collect();

    apply_local_directions(d, dir, &id_to_u32, &mut pos, &mut edge_pts);

    // Widen the bow on opposite edge pairs (`A --> B` + `B --> A`) so curved
    // arrows and their (potentially multi-line) labels separate cleanly without
    // colliding with each other.
    let mut edge_label_dims: HashMap<(NodeId, NodeId), (f64, f64)> = HashMap::new();
    for fedge in &d.edges {
        if let (Some(&u), Some(&v), Some(lbl)) = (
            id_to_u32.get(&fedge.from),
            id_to_u32.get(&fedge.to),
            fedge.label.as_deref(),
        ) {
            let (lw, lh) = super::label::edge_label_size(lbl, theme.font_size);
            let entry = edge_label_dims.entry((u, v)).or_insert((0.0, 0.0));
            entry.0 = entry.0.max(lw);
            entry.1 = entry.1.max(lh);
        }
    }
    let pair_keys: Vec<(NodeId, NodeId)> = edge_pts.keys().copied().collect();
    for (u, v) in pair_keys {
        if u >= v || !edge_pts.contains_key(&(v, u)) {
            continue;
        }
        let (Some(&pu), Some(&pv)) = (pos.get(&u), pos.get(&v)) else {
            continue;
        };
        // Only reshape direct (adjacent/2-or-3-point) opposite pairs; multi-layer
        // dummy-routed paths already have their own channel.
        if edge_pts[&(u, v)].len() > 3 || edge_pts[&(v, u)].len() > 3 {
            continue;
        }
        let dx = pv.0 - pu.0;
        let dy = pv.1 - pu.1;
        let len = (dx * dx + dy * dy).sqrt();
        if len < 1e-6 {
            continue;
        }
        let (w1, h1) = edge_label_dims.get(&(u, v)).copied().unwrap_or((0.0, 0.0));
        let (w2, h2) = edge_label_dims.get(&(v, u)).copied().unwrap_or((0.0, 0.0));
        let is_horiz = dx.abs() >= dy.abs();
        let pair_cross = if is_horiz {
            (h1 + h2) * 0.5
        } else {
            (w1 + w2) * 0.5
        };
        let bow = if pair_cross > 0.0 {
            (pair_cross * 0.65 + 16.0).max(24.0)
        } else {
            16.0
        };
        // Unit perpendicular to u -> v (note: in SVG y-down, for left-to-right
        // dx > 0, dy = 0, (dy/len, -dx/len) = (0, -1) bows u->v UP and v->u DOWN).
        let (nx, ny) = (dy / len, -dx / len);
        // Place two interior waypoints across the clear gap between the two nodes
        // so the cubic B-spline forms a smooth arch and reaches the full bow height.
        let (su_w, su_h) = node_sizes[u as usize];
        let (sv_w, sv_h) = node_sizes[v as usize];
        let half_u = if is_horiz { su_w * 0.5 } else { su_h * 0.5 };
        let half_v = if is_horiz { sv_w * 0.5 } else { sv_h * 0.5 };
        let t0 = ((half_u + 24.0) / len).clamp(0.18, 0.42);
        let t1 = (1.0 - (half_v + 24.0) / len).clamp(0.58, 0.82);

        let a1 = (pu.0 + dx * t0 + nx * bow, pu.1 + dy * t0 + ny * bow);
        let a2 = (pu.0 + dx * t1 + nx * bow, pu.1 + dy * t1 + ny * bow);
        let b1 = (pu.0 + dx * t1 - nx * bow, pu.1 + dy * t1 - ny * bow);
        let b2 = (pu.0 + dx * t0 - nx * bow, pu.1 + dy * t0 - ny * bow);

        edge_pts.insert((u, v), vec![pu, a1, a2, pv]);
        edge_pts.insert((v, u), vec![pv, b1, b2, pu]);
    }

    let boxes = compute_subgraph_boxes(d, &id_to_u32, &pos, &node_sizes);

    // Pre-compute edge polylines and edge-label boxes so we can run collision
    // avoidance and include label bounds in the final canvas extent.
    struct PendingFlowLabel<'a> {
        x: f64,
        y: f64,
        w: f64,
        h: f64,
        text: &'a str,
    }
    let mut pending_labels: Vec<PendingFlowLabel<'_>> = Vec::new();
    for (ei, fedge) in d.edges.iter().enumerate() {
        if fedge.line == crate::parse::EdgeLine::Invisible {
            continue;
        }
        let Some(label) = fedge.label.as_deref() else {
            continue;
        };
        let (Some(start), Some(end)) = (
            endpoint_clip(&fedge.from, &id_to_u32, &d.nodes, &node_sizes, &pos, &boxes),
            endpoint_clip(&fedge.to, &id_to_u32, &d.nodes, &node_sizes, &pos, &boxes),
        ) else {
            continue;
        };
        let curve = fedge
            .curve
            .or_else(|| d.edge_interpolate.get(&ei).copied())
            .or(d.default_interpolate)
            .or(d.config_curve)
            .unwrap_or_default();
        let pts: Vec<(f64, f64)> = match (id_to_u32.get(&fedge.from), id_to_u32.get(&fedge.to)) {
            (Some(&u), Some(&v)) => match edge_pts.get(&(u, v)) {
                Some(p) if p.len() >= 2 => p.clone(),
                _ => vec![start.center, end.center],
            },
            _ => vec![start.center, end.center],
        };
        let clipped = clip_edge_polyline(&pts, &start, &end);
        let (lx, ly) = edge_label_anchor(&clipped, curve, &start, &end, dir);
        let (lw, lh) = super::label::edge_label_size(label, theme.font_size);
        pending_labels.push(PendingFlowLabel {
            x: lx,
            y: ly,
            w: lw,
            h: lh,
            text: label,
        });
    }

    // Deterministic label-vs-label and label-vs-node overlap avoidance.
    let node_boxes: Vec<(f64, f64, f64, f64)> = pos
        .iter()
        .map(|(&u, &(x, y))| {
            let (w, h) = node_sizes[u as usize];
            (x, y, w / 2.0, h / 2.0)
        })
        .collect();
    for _iter in 0..24 {
        let mut moved = false;
        for i in 0..pending_labels.len() {
            for j in (i + 1)..pending_labels.len() {
                let dx = pending_labels[j].x - pending_labels[i].x;
                let dy = pending_labels[j].y - pending_labels[i].y;
                let req_x = (pending_labels[i].w + pending_labels[j].w) / 2.0 + 8.0;
                let req_y = (pending_labels[i].h + pending_labels[j].h) / 2.0 + 6.0;
                let ox = req_x - dx.abs();
                let oy = req_y - dy.abs();
                if ox > 0.0 && oy > 0.0 {
                    moved = true;
                    if oy <= ox {
                        let sign = if dy >= 0.0 { 1.0 } else { -1.0 };
                        pending_labels[i].y -= sign * oy * 0.5;
                        pending_labels[j].y += sign * oy * 0.5;
                    } else {
                        let sign = if dx >= 0.0 { 1.0 } else { -1.0 };
                        pending_labels[i].x -= sign * ox * 0.5;
                        pending_labels[j].x += sign * ox * 0.5;
                    }
                }
            }
        }
        for lbl in &mut pending_labels {
            let lhw = lbl.w / 2.0;
            let lhh = lbl.h / 2.0;
            for &(nx, ny, nhw, nhh) in &node_boxes {
                let dx = lbl.x - nx;
                let dy = lbl.y - ny;
                let ox = (lhw + nhw + 6.0) - dx.abs();
                let oy = (lhh + nhh + 5.0) - dy.abs();
                if ox > 0.0 && oy > 0.0 {
                    moved = true;
                    if oy <= ox {
                        lbl.y += if dy >= 0.0 { oy } else { -oy };
                    } else {
                        lbl.x += if dx >= 0.0 { ox } else { -ox };
                    }
                }
            }
        }
        if !moved {
            break;
        }
    }

    // Canvas: expand the global extent to include any locally moved nodes,
    // routed edge channels (e.g. outer back-edges), subgraph frames, and
    // resolved edge-label boxes so nothing is clipped by the viewport.
    let mut min_x = f64::INFINITY;
    let mut min_y = f64::INFINITY;
    let mut max_x = 0.0_f64;
    let mut max_y = 0.0_f64;
    for (u, &(x, y)) in &pos {
        let (w, h) = node_sizes[*u as usize];
        min_x = min_x.min(x - w / 2.0);
        min_y = min_y.min(y - h / 2.0);
        max_x = max_x.max(x + w / 2.0);
        max_y = max_y.max(y + h / 2.0);
    }
    for pts in edge_pts.values() {
        for &(x, y) in pts {
            min_x = min_x.min(x - 10.0);
            min_y = min_y.min(y - 10.0);
            max_x = max_x.max(x + 10.0);
            max_y = max_y.max(y + 10.0);
        }
    }
    for &(bx0, by0, bx1, by1) in boxes.values() {
        min_x = min_x.min(bx0 - SUBGRAPH_PAD);
        min_y = min_y.min(by0 - SUBGRAPH_PAD);
        max_x = max_x.max(bx1 + SUBGRAPH_PAD);
        max_y = max_y.max(by1 + SUBGRAPH_PAD);
    }
    for lbl in &pending_labels {
        min_x = min_x.min(lbl.x - lbl.w / 2.0);
        min_y = min_y.min(lbl.y - lbl.h / 2.0);
        max_x = max_x.max(lbl.x + lbl.w / 2.0);
        max_y = max_y.max(lbl.y + lbl.h / 2.0);
    }
    let shift_x = if min_x.is_finite() {
        (CANVAS_PAD - min_x).max(0.0)
    } else {
        0.0
    };
    let shift_y = if min_y.is_finite() {
        (CANVAS_PAD + title_h - min_y).max(0.0)
    } else {
        0.0
    };
    if shift_x != 0.0 || shift_y != 0.0 {
        for p in pos.values_mut() {
            p.0 += shift_x;
            p.1 += shift_y;
        }
        for pts in edge_pts.values_mut() {
            for p in pts.iter_mut() {
                p.0 += shift_x;
                p.1 += shift_y;
            }
        }
        for lbl in &mut pending_labels {
            lbl.x += shift_x;
            lbl.y += shift_y;
        }
        max_x += shift_x;
        max_y += shift_y;
    }
    let boxes = if shift_x != 0.0 || shift_y != 0.0 {
        compute_subgraph_boxes(d, &id_to_u32, &pos, &node_sizes)
    } else {
        boxes
    };
    let mut width = max_x + CANVAS_PAD;
    let height = max_y + CANVAS_PAD;

    // A long title can be wider than the graph itself; grow the canvas to fit.
    if let Some(t) = &d.title {
        let title_w =
            crate::svg::metrics::text_width(t, CHAR_W + 2.0, theme.font_size) + CANVAS_PAD * 2.0;
        width = width.max(title_w);
    }

    let mut svg = SvgBuilder::new(width, height).theme(theme);
    define_markers(&mut svg, theme);

    if let Some(t) = &d.title {
        let fg = &theme.fg;
        svg.text(
            width / 2.0,
            CANVAS_PAD + 6.0,
            &format!("text-anchor=\"middle\" fill=\"{fg}\" font-size=\"18\" font-weight=\"bold\""),
            t,
        );
    }

    // Subgraph frames (drawn first so they sit under nodes/edges).
    draw_subgraph_frames(&mut svg, d, &boxes, theme);

    // Edge paths.
    for (ei, fedge) in d.edges.iter().enumerate() {
        let edge_style = resolve_edge_style(&d.link_style_default, d.edge_styles.get(&ei));
        // Curve precedence: per-edge `@{ curve }`, then `linkStyle N interpolate`,
        // then `linkStyle default interpolate`, then the `config.flowchart.curve`
        // diagram default, else the default basis.
        let curve = fedge
            .curve
            .or_else(|| d.edge_interpolate.get(&ei).copied())
            .or(d.default_interpolate)
            .or(d.config_curve)
            .unwrap_or_default();
        let (Some(start), Some(end)) = (
            endpoint_clip(&fedge.from, &id_to_u32, &d.nodes, &node_sizes, &pos, &boxes),
            endpoint_clip(&fedge.to, &id_to_u32, &d.nodes, &node_sizes, &pos, &boxes),
        ) else {
            continue;
        };
        // Real node→node edges keep their routed polyline; an endpoint that is
        // a subgraph cluster has no layout route, so draw a straight connector
        // clipped to the cluster box.
        let pts: Vec<(f64, f64)> = match (id_to_u32.get(&fedge.from), id_to_u32.get(&fedge.to)) {
            (Some(&u), Some(&v)) => match edge_pts.get(&(u, v)) {
                Some(p) if p.len() >= 2 => p.clone(),
                _ => vec![start.center, end.center],
            },
            _ => vec![start.center, end.center],
        };
        draw_edge_path(
            &mut svg,
            &pts,
            fedge,
            curve,
            dir,
            &edge_style,
            &start,
            &end,
            theme,
        );
    }

    // Subgraph titles sit above edge curves so incoming arrows break cleanly
    // behind the title text rather than striking through it.
    draw_subgraph_labels(&mut svg, d, &boxes, theme);

    // Nodes.
    for (i, node) in d.nodes.iter().enumerate() {
        let center = pos[&(i as NodeId)];
        let size = node_sizes[i];
        draw_node(&mut svg, center, size, node, &d.class_defs, theme);
    }

    // Edge labels last so they stay crisp above curves and never get hidden
    // behind node boxes.
    for lbl in &pending_labels {
        super::label::draw_edge_label(&mut svg, (lbl.x, lbl.y), lbl.text, theme);
    }

    svg.finish()
}

#[cfg(test)]
mod tests;
