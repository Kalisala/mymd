//! Radial tree layout with dynamic ring sizing and deterministic AABB
//! collision relaxation so sibling/cousin nodes never overlap each other or
//! the central root circle.

use crate::parse::MindmapNode;

use crate::svg::metrics::{text_width, BASE_FONT_SIZE};

use super::{Laid, ICON_GAP, ICON_SIZE, NODE_H, NODE_PAD_X, TEXT_PX};

/// Label font size (px) at `depth`, scaling `base` down for deeper rings so the
/// root and first ring read largest — upstream sizes node type by depth.
fn depth_font(base: f64, depth: usize) -> f64 {
    base * match depth {
        0 => 1.12,
        1 => 1.0,
        2 => 0.92,
        _ => 0.86,
    }
}

/// Leaves in a subtree (a leaf counts as one) — the angular weight of a node.
fn leaves(n: &MindmapNode) -> usize {
    if n.children.is_empty() {
        1
    } else {
        n.children.iter().map(leaves).sum()
    }
}

fn node_size(n: &MindmapNode, font_size: f64) -> (f64, f64) {
    let icon_w = if n.icon.is_some() {
        ICON_SIZE + ICON_GAP
    } else {
        0.0
    };
    let scale = font_size / BASE_FONT_SIZE;
    let tw = text_width(&n.text, TEXT_PX + 0.5, font_size);
    let w = (tw + NODE_PAD_X * 2.0 + icon_w).max(52.0 * scale);
    (w, NODE_H * scale)
}

/// Build the laid-out subtree for `n`, sizing each ring from actual node bounds
/// and then running a deterministic overlap-relaxation pass so no two node
/// boxes collide.
pub(super) fn build(
    n: &MindmapNode,
    depth: usize,
    section: i32,
    a0: f64,
    a1: f64,
    base_font: f64,
) -> Laid {
    let root_font = depth_font(base_font, 0);
    let root_r = (text_width(&n.text, TEXT_PX + 0.6, root_font) / 2.0 + NODE_PAD_X + 10.0)
        .max(36.0);
    let mut laid = build_inner(n, depth, section, a0, a1, base_font, root_r, 0.0);
    if depth == 0 {
        resolve_overlaps(&mut laid);
    }
    laid
}

#[allow(clippy::too_many_arguments)]
fn build_inner(
    n: &MindmapNode,
    depth: usize,
    section: i32,
    a0: f64,
    a1: f64,
    base_font: f64,
    root_r: f64,
    parent_r: f64,
) -> Laid {
    let angle = (a0 + a1) / 2.0;
    let font = depth_font(base_font, depth);
    let (w, h) = node_size(n, font);
    let half_radial = (w * 0.5 * angle.cos().abs()).hypot(h * 0.5 * angle.sin().abs());

    let r = if depth == 0 {
        0.0
    } else if depth == 1 {
        root_r + half_radial + 58.0
    } else {
        parent_r + half_radial + 95.0
    };
    let (x, y) = (r * angle.cos(), r * angle.sin());

    let (c0, c1) = if depth == 0 {
        (a0, a1)
    } else {
        // Strictly stay inside the parent's assigned angular sector so sibling
        // subtrees never cross spokes into neighboring branches.
        let half = (a1 - a0) * 0.5 * 0.80;
        (angle - half, angle + half)
    };
    let total = leaves(n).max(1) as f64;
    let mut cursor = c0;
    let mut children = Vec::with_capacity(n.children.len());
    let child_count = n.children.len();
    for (i, c) in n.children.iter().enumerate() {
        let span = (c1 - c0) * (leaves(c) as f64) / total;
        let child_section = if depth == 0 { i as i32 } else { section };
        // Mild radial stagger for dense sibling fans so outer leaves separate
        // radially inside their own angular sector without spilling sideways.
        let stagger = if depth >= 1 && child_count >= 3 {
            let mid = (child_count as f64 - 1.0) / 2.0;
            let norm = (i as f64 - mid).abs() / mid.max(1.0);
            (1.0 - norm) * 28.0
        } else {
            0.0
        };
        children.push(build_inner(
            c,
            depth + 1,
            child_section,
            cursor,
            cursor + span,
            base_font,
            root_r,
            r + half_radial * 0.65 + stagger,
        ));
        cursor += span;
    }

    Laid {
        node: n.clone(),
        x,
        y,
        w,
        h,
        r: if depth == 0 { root_r } else { 0.0 },
        font,
        depth,
        section,
        children,
    }
}

struct FlatNode {
    x: f64,
    y: f64,
    hw: f64,
    hh: f64,
    depth: usize,
    parent: Option<usize>,
    circle_r: f64,
}

fn collect_flat(laid: &Laid, parent: Option<usize>, out: &mut Vec<FlatNode>) {
    let idx = out.len();
    let (hw, hh) = if laid.depth == 0 {
        (laid.r, laid.r)
    } else {
        (laid.w / 2.0, laid.h / 2.0)
    };
    out.push(FlatNode {
        x: laid.x,
        y: laid.y,
        hw,
        hh,
        depth: laid.depth,
        parent,
        circle_r: laid.r,
    });
    for c in &laid.children {
        collect_flat(c, Some(idx), out);
    }
}

fn write_back_flat(laid: &mut Laid, flat: &[FlatNode], cursor: &mut usize) {
    let idx = *cursor;
    *cursor += 1;
    laid.x = flat[idx].x;
    laid.y = flat[idx].y;
    for c in &mut laid.children {
        write_back_flat(c, flat, cursor);
    }
}

/// Deterministic iterative AABB + root-circle overlap relaxation.
fn resolve_overlaps(root: &mut Laid) {
    let mut flat = Vec::new();
    collect_flat(root, None, &mut flat);
    if flat.len() <= 1 {
        return;
    }
    let root_r = flat[0].circle_r;
    const PAD_X: f64 = 16.0;
    const PAD_Y: f64 = 14.0;
    const ROOT_PAD: f64 = 22.0;

    for _iter in 0..90 {
        let mut any_overlap = false;

        // 1. Keep every non-root node strictly outside the central root circle.
        for i in 1..flat.len() {
            let nx = flat[i].x;
            let ny = flat[i].y;
            let hw = flat[i].hw;
            let hh = flat[i].hh;
            // Closest point on node rect to root center (0, 0).
            let cx = 0.0_f64.clamp(nx - hw, nx + hw);
            let cy = 0.0_f64.clamp(ny - hh, ny + hh);
            let dist = cx.hypot(cy);
            let min_dist = root_r + ROOT_PAD;
            if dist < min_dist {
                any_overlap = true;
                let dir_len = nx.hypot(ny).max(1e-3);
                let push = min_dist - dist + 2.0;
                flat[i].x += (nx / dir_len) * push;
                flat[i].y += (ny / dir_len) * push;
            }
        }

        // 2. Push apart any overlapping pair of non-root node rectangles.
        for i in 1..flat.len() {
            for j in (i + 1)..flat.len() {
                let dx = flat[j].x - flat[i].x;
                let dy = flat[j].y - flat[i].y;
                let req_x = flat[i].hw + flat[j].hw + PAD_X;
                let req_y = flat[i].hh + flat[j].hh + PAD_Y;
                let ox = req_x - dx.abs();
                let oy = req_y - dy.abs();
                if ox > 0.0 && oy > 0.0 {
                    any_overlap = true;
                    // Deeper nodes yield more than shallower branch hubs so
                    // level-1 hubs stay close to their angular positions.
                    let (wi, wj) = if flat[i].depth < flat[j].depth {
                        (0.25, 0.75)
                    } else if flat[i].depth > flat[j].depth {
                        (0.75, 0.25)
                    } else {
                        (0.5, 0.5)
                    };
                    if oy <= ox * 1.35 {
                        let sign = if dy >= 0.0 { 1.0 } else { -1.0 };
                        flat[i].y -= sign * oy * wi;
                        flat[j].y += sign * oy * wj;
                    } else {
                        let sign = if dx >= 0.0 { 1.0 } else { -1.0 };
                        flat[i].x -= sign * ox * wi;
                        flat[j].x += sign * ox * wj;
                    }
                }
            }
        }

        // 3. Keep leaves radially outside their parent so spokes point outward.
        for i in 1..flat.len() {
            let Some(p) = flat[i].parent else { continue };
            if p == 0 {
                continue;
            }
            let pr = flat[p].x.hypot(flat[p].y);
            let cr = flat[i].x.hypot(flat[i].y);
            let min_r = pr + 36.0;
            if cr < min_r && cr > 1e-3 {
                let scale = min_r / cr;
                flat[i].x *= scale;
                flat[i].y *= scale;
                any_overlap = true;
            }
        }

        if !any_overlap {
            break;
        }
    }

    let mut cursor = 0;
    write_back_flat(root, &flat, &mut cursor);
}

pub(super) fn shift(laid: &mut Laid, dx: f64, dy: f64) {
    laid.x += dx;
    laid.y += dy;
    for c in &mut laid.children {
        shift(c, dx, dy);
    }
}

pub(super) fn bounds(laid: &Laid) -> (f64, f64, f64, f64) {
    let (hw, hh) = if laid.depth == 0 {
        (laid.r, laid.r)
    } else {
        (laid.w / 2.0, laid.h / 2.0)
    };
    let mut min_x = laid.x - hw;
    let mut max_x = laid.x + hw;
    let mut min_y = laid.y - hh;
    let mut max_y = laid.y + hh;
    for c in &laid.children {
        let (a, b, cc, dd) = bounds(c);
        min_x = min_x.min(a);
        min_y = min_y.min(b);
        max_x = max_x.max(cc);
        max_y = max_y.max(dd);
    }
    (min_x, min_y, max_x, max_y)
}
