//! Flowchart edge routing, endpoint clipping, drawing, and marker defs, plus
//! per-subgraph local-direction transposition.

use std::collections::{HashMap, HashSet};

use crate::parse::{
    EdgeCurve, EdgeHead, EdgeLine, FlowDirection, FlowEdge, FlowNode, FlowchartDiagram, NodeShape,
};
use crate::sugiyama::NodeId;

use crate::svg::builder::{curve_basis_path, curve_linear_path, curve_step_path, SvgBuilder};
use crate::svg::geometry::{clip_circle, clip_rect, clip_rhombus, polyline_midpoint};
use crate::svg::style::ResolvedStyle;
use crate::svg::theme::Theme;

/// Clip target for one end of an edge: the shape boundary a connector stops at.
pub(super) struct EndClip {
    pub(super) center: (f64, f64),
    size: (f64, f64),
    /// `None` marks a subgraph cluster box (clipped as a rectangle).
    shape: Option<NodeShape>,
}

/// Resolve an edge endpoint id to its clip target — a node boundary if it names
/// a node, otherwise the bounding box of the subgraph it names.
pub(super) fn endpoint_clip(
    id: &str,
    id_to_u32: &HashMap<String, NodeId>,
    nodes: &[FlowNode],
    node_sizes: &[(f64, f64)],
    pos: &HashMap<NodeId, (f64, f64)>,
    boxes: &HashMap<String, (f64, f64, f64, f64)>,
) -> Option<EndClip> {
    if let Some(&u) = id_to_u32.get(id) {
        return Some(EndClip {
            center: pos[&u],
            size: node_sizes[u as usize],
            shape: Some(nodes[u as usize].shape),
        });
    }
    let &(x0, y0, x1, y1) = boxes.get(id)?;
    Some(EndClip {
        center: ((x0 + x1) / 2.0, (y0 + y1) / 2.0),
        size: (x1 - x0, y1 - y0),
        shape: None,
    })
}

fn is_horizontal(d: FlowDirection) -> bool {
    matches!(d, FlowDirection::LeftRight | FlowDirection::RightLeft)
}

/// Apply each subgraph's local `direction` by transposing its members (and
/// their internal edges) in place about the cluster centre. Only clusters whose
/// flow axis differs from the diagram's are affected — a TD chain inside a
/// `direction LR` subgraph becomes a horizontal row, matching upstream.
pub(super) fn apply_local_directions(
    d: &FlowchartDiagram,
    global_dir: FlowDirection,
    id_to_u32: &HashMap<String, NodeId>,
    pos: &mut HashMap<NodeId, (f64, f64)>,
    edge_pts: &mut HashMap<(NodeId, NodeId), Vec<(f64, f64)>>,
) {
    let mut moved: HashSet<NodeId> = HashSet::new();
    for sub in &d.subgraphs {
        let Some(local) = sub.direction else { continue };
        if is_horizontal(local) == is_horizontal(global_dir) {
            continue;
        }
        let members: Vec<NodeId> = sub
            .node_ids
            .iter()
            .filter_map(|id| id_to_u32.get(id).copied())
            .filter(|u| !moved.contains(u))
            .collect();
        if members.len() < 2 {
            continue;
        }
        let (mut min_x, mut min_y, mut max_x, mut max_y) = (
            f64::INFINITY,
            f64::INFINITY,
            f64::NEG_INFINITY,
            f64::NEG_INFINITY,
        );
        for &u in &members {
            let (x, y) = pos[&u];
            min_x = min_x.min(x);
            min_y = min_y.min(y);
            max_x = max_x.max(x);
            max_y = max_y.max(y);
        }
        let (cx, cy) = ((min_x + max_x) / 2.0, (min_y + max_y) / 2.0);
        let transpose = |(x, y): (f64, f64)| (cx + (y - cy), cy + (x - cx));

        let member_set: HashSet<NodeId> = members.iter().copied().collect();
        for &u in &members {
            let p = transpose(pos[&u]);
            pos.insert(u, p);
            moved.insert(u);
        }
        for (&(a, b), pts) in edge_pts.iter_mut() {
            let (a_in, b_in) = (member_set.contains(&a), member_set.contains(&b));
            if a_in && b_in {
                for p in pts.iter_mut() {
                    *p = transpose(*p);
                }
            } else if a_in || b_in {
                *pts = vec![pos[&a], pos[&b]];
            }
        }
    }
}

// ---- edge drawing ----------------------------------------------------------

/// Compute the clipped polyline for an edge and its visual label anchor point.
pub(super) fn clip_edge_polyline(
    pts: &[(f64, f64)],
    start: &EndClip,
    end: &EndClip,
) -> Vec<(f64, f64)> {
    let n = pts.len();
    let first = clip_end(pts[1], start);
    let last = clip_end(pts[n - 2], end);

    let mut clipped: Vec<(f64, f64)> = Vec::with_capacity(n);
    clipped.push(first);
    for p in &pts[1..n - 1] {
        clipped.push(*p);
    }
    clipped.push(last);
    clipped
}

/// Visual midpoint of a clipped edge polyline, accounting for cubic B-spline
/// pull on 3-point basis curves so the edge label sits directly on the curve.
pub(super) fn edge_label_anchor(
    clipped: &[(f64, f64)],
    curve: EdgeCurve,
    start: &EndClip,
    end: &EndClip,
    dir: FlowDirection,
) -> (f64, f64) {
    if !matches!(curve, EdgeCurve::Linear | EdgeCurve::Step) {
        if clipped.len() == 3 {
            let (x0, y0) = clipped[0];
            let (x1, y1) = clipped[1];
            let (x2, y2) = clipped[2];
            return ((x0 + 4.0 * x1 + x2) / 6.0, (y0 + 4.0 * y1 + y2) / 6.0);
        }
        if clipped.len() == 2 {
            let ctrl = basis_control_points(clipped, start, end, dir);
            return polyline_midpoint(&ctrl);
        }
    }
    polyline_midpoint(clipped)
}

#[allow(clippy::too_many_arguments)]
pub(super) fn draw_edge_path(
    svg: &mut SvgBuilder,
    pts: &[(f64, f64)],
    edge: &FlowEdge,
    curve: EdgeCurve,
    dir: FlowDirection,
    style_override: &ResolvedStyle,
    start: &EndClip,
    end: &EndClip,
    theme: &Theme,
) {
    // Invisible links (`~~~`) only shape the layout; they draw nothing.
    if edge.line == EdgeLine::Invisible {
        return;
    }
    let clipped = clip_edge_polyline(pts, start, end);

    let d = match curve {
        EdgeCurve::Linear => curve_linear_path(&clipped),
        EdgeCurve::Step => curve_step_path(&clipped),
        _ => curve_basis_path(&basis_control_points(&clipped, start, end, dir)),
    };

    // linkStyle overrides layer over the kind-based defaults.
    let stroke = style_override
        .stroke
        .as_deref()
        .unwrap_or(&theme.flow_edge_stroke);
    let default_w = match edge.line {
        EdgeLine::Thick => "3",
        _ => "1.5",
    };
    let width = style_override.stroke_width.as_deref().unwrap_or(default_w);
    // An animated edge needs a dash pattern to flow; keep any explicit/dotted
    // dash, otherwise fall back to a plain `8 8`.
    let dash_val = match (&style_override.stroke_dasharray, edge.line) {
        (Some(da), _) => Some(da.clone()),
        (None, EdgeLine::Dotted) => Some("2 4".to_string()),
        _ => None,
    };
    let dash_val = if edge.animate {
        dash_val.or_else(|| Some("8 8".to_string()))
    } else {
        dash_val
    };
    let dash = dash_val
        .as_ref()
        .map(|d| format!(" stroke-dasharray=\"{d}\""))
        .unwrap_or_default();
    let marker = marker_attr(edge_marker(edge.tail), edge_marker(edge.head));
    let attrs =
        format!("fill=\"none\" stroke=\"{stroke}\" stroke-width=\"{width}\"{dash} {marker}");
    if edge.animate {
        // SMIL animation on stroke-dashoffset: works in browsers without JS.
        // The offset sweeps one full dash period so the flow loops seamlessly.
        let period = dash_period(dash_val.as_deref().unwrap_or("8 8"));
        let anim = format!(
            "<animate attributeName=\"stroke-dashoffset\" values=\"{};0\" \
             dur=\"0.6s\" repeatCount=\"indefinite\"/>",
            crate::svg::builder::fnum(period)
        );
        svg.raw(&format!("<path d=\"{d}\" {attrs}>{anim}</path>"));
    } else {
        svg.path(&d, &attrs);
    }
}

/// Outward unit normal at a clipped node boundary point so basis curves leave
/// and enter node borders perpendicularly (keeping arrowheads aimed cleanly
/// into the box rather than skimming sideways along a top/bottom border).
fn endpoint_outward_normal(
    pt: (f64, f64),
    clip: &EndClip,
    dir: FlowDirection,
    is_start: bool,
    (dx, dy): (f64, f64),
) -> (f64, f64) {
    let is_rect_like = !matches!(
        clip.shape,
        Some(
            NodeShape::Circle
                | NodeShape::DoubleCircle
                | NodeShape::FilledCircle
                | NodeShape::CrossedCircle
                | NodeShape::Rhombus
        )
    );
    if is_rect_like {
        let hw = clip.size.0 * 0.5;
        let hh = clip.size.1 * 0.5;
        const EPS: f64 = 0.75;
        let on_top = (pt.1 - (clip.center.1 - hh)).abs() <= EPS;
        let on_bot = (pt.1 - (clip.center.1 + hh)).abs() <= EPS;
        let on_left = (pt.0 - (clip.center.0 - hw)).abs() <= EPS;
        let on_right = (pt.0 - (clip.center.0 + hw)).abs() <= EPS;
        let vert = on_top || on_bot;
        let horiz = on_left || on_right;
        if vert && !horiz {
            return (0.0, if on_top { -1.0 } else { 1.0 });
        }
        if horiz && !vert {
            return (if on_left { -1.0 } else { 1.0 }, 0.0);
        }
        if vert && horiz {
            if is_horizontal(dir) {
                return (if on_left { -1.0 } else { 1.0 }, 0.0);
            }
            return (0.0, if on_top { -1.0 } else { 1.0 });
        }
    }
    if is_horizontal(dir) {
        let s = if is_start { dx.signum() } else { -dx.signum() };
        (if s == 0.0 { 1.0 } else { s }, 0.0)
    } else {
        let s = if is_start { dy.signum() } else { -dy.signum() };
        (0.0, if s == 0.0 { 1.0 } else { s })
    }
}

/// Upstream Mermaid renders every edge through `curveBasis`, so even a
/// short edge between two offset nodes leaves and re-enters along the flow axis
/// as a gentle S rather than a straight diagonal. A routed edge already carries
/// interior waypoints; a bare two-point edge does not, so synthesize two control
/// points aligned with each endpoint's outward face normal (falling back to the
/// diagram's flow axis on circles/diamonds). Endpoints that share a column
/// (or row) stay collinear and the basis curve draws straight — matching a plain
/// vertical/horizontal link.
fn basis_control_points<'a>(
    pts: &'a [(f64, f64)],
    start: &EndClip,
    end: &EndClip,
    dir: FlowDirection,
) -> std::borrow::Cow<'a, [(f64, f64)]> {
    use std::borrow::Cow;
    if pts.len() != 2 {
        return Cow::Borrowed(pts);
    }
    // Below this cross-axis offset the endpoints are effectively aligned; a
    // straight line is faithful (and keeps `curveBasis` from emitting béziers).
    const ALIGNED_EPS: f64 = 2.0;
    let (ax, ay) = pts[0];
    let (bx, by) = pts[1];
    let (dx, dy) = (bx - ax, by - ay);
    if dx.abs() < ALIGNED_EPS || dy.abs() < ALIGNED_EPS {
        return Cow::Borrowed(pts);
    }

    let n0 = endpoint_outward_normal(pts[0], start, dir, true, (dx, dy));
    let n1 = endpoint_outward_normal(pts[1], end, dir, false, (dx, dy));
    let same_axis = (n0.0 != 0.0 && n1.0 != 0.0) || (n0.1 != 0.0 && n1.1 != 0.0);
    let (d0, d1) = if same_axis {
        if n0.0 != 0.0 {
            let d = dx.abs() * 0.42;
            (d, d)
        } else {
            let d = dy.abs() * 0.42;
            (d, d)
        }
    } else {
        let d0 = if n0.0 != 0.0 {
            dx.abs() * 0.5
        } else {
            dy.abs() * 0.5
        };
        let d1 = if n1.0 != 0.0 {
            dx.abs() * 0.5
        } else {
            dy.abs() * 0.5
        };
        (d0, d1)
    };
    let c0 = (ax + n0.0 * d0, ay + n0.1 * d0);
    let c1 = (bx + n1.0 * d1, by + n1.1 * d1);
    Cow::Owned(vec![(ax, ay), c0, c1, (bx, by)])
}

/// Sum the numeric lengths in a `stroke-dasharray` value (e.g. `"8 8"` → 16) to
/// get the offset the animation must travel for one seamless loop.
fn dash_period(dash: &str) -> f64 {
    let sum: f64 = dash
        .split([' ', ','])
        .filter_map(|t| t.trim().parse::<f64>().ok())
        .sum();
    if sum > 0.0 {
        sum
    } else {
        16.0
    }
}

fn edge_marker(head: EdgeHead) -> Option<&'static str> {
    match head {
        EdgeHead::None => None,
        EdgeHead::Arrow => Some("arrow-filled"),
        EdgeHead::Circle => Some("arrow-circle"),
        EdgeHead::Cross => Some("arrow-cross"),
    }
}

fn marker_attr(start: Option<&str>, end: Option<&str>) -> String {
    // The markers use `orient="auto-start-reverse"`, so the same id flips to
    // point outward when referenced as `marker-start` (the cross is symmetric).
    let mut attrs = Vec::new();
    if let Some(id) = start {
        attrs.push(format!("marker-start=\"url(#{id})\""));
    }
    if let Some(id) = end {
        attrs.push(format!("marker-end=\"url(#{id})\""));
    }
    attrs.join(" ")
}

// ---- shape clipping --------------------------------------------------------

fn clip_end(from: (f64, f64), clip: &EndClip) -> (f64, f64) {
    match clip.shape {
        Some(shape) => clip_to_node(from, clip.center, clip.size, shape),
        None => clip_rect(from, clip.center, clip.size),
    }
}

fn clip_to_node(
    from: (f64, f64),
    center: (f64, f64),
    size: (f64, f64),
    shape: NodeShape,
) -> (f64, f64) {
    match shape {
        NodeShape::Circle
        | NodeShape::DoubleCircle
        | NodeShape::FilledCircle
        | NodeShape::CrossedCircle => clip_circle(from, center, size.0.max(size.1) / 2.0),
        NodeShape::Rhombus => clip_rhombus(from, center, size),
        // Every other v11 geometry falls back to the rectangle-boundary clip.
        _ => clip_rect(from, center, size),
    }
}

// ---- markers ---------------------------------------------------------------

pub(super) fn define_markers(svg: &mut SvgBuilder, theme: &Theme) {
    let flow_edge_stroke = &theme.flow_edge_stroke;
    // Crisp Mermaid-proportioned arrowhead whose tip sits directly on the node
    // boundary (`refX="9.5"`) in user space so it stays consistent across thin
    // and thick edges and is never blunted by the node fill drawn above it.
    svg.defs_raw(&format!(
        "<marker id=\"arrow-filled\" viewBox=\"0 0 10 10\" refX=\"9.5\" refY=\"5\" \
         markerUnits=\"userSpaceOnUse\" markerWidth=\"10\" markerHeight=\"10\" \
         orient=\"auto-start-reverse\">\
         <path d=\"M0,1 L10,5 L0,9 L2.2,5 z\" fill=\"{flow_edge_stroke}\"/></marker>"
    ));
    svg.defs_raw(&format!(
        "<marker id=\"arrow-circle\" viewBox=\"0 0 12 12\" refX=\"10\" refY=\"6\" \
         markerWidth=\"12\" markerHeight=\"12\" orient=\"auto-start-reverse\">\
         <circle cx=\"6\" cy=\"6\" r=\"5\" fill=\"#fff\" stroke=\"{flow_edge_stroke}\" stroke-width=\"1.5\"/></marker>"
    ));
    svg.defs_raw(&format!(
        "<marker id=\"arrow-cross\" viewBox=\"0 0 10 10\" refX=\"5\" refY=\"5\" \
         markerWidth=\"10\" markerHeight=\"10\" orient=\"auto\">\
         <path d=\"M1 1 L9 9 M9 1 L1 9\" stroke=\"{flow_edge_stroke}\" stroke-width=\"1.5\"/></marker>"
    ));
}
