//! Transition rendering: the curved connector between two states, its label,
//! and clipping each end to the boundary of the shape it touches.

use crate::parse::StateKind;
use crate::svg::builder::{curve_basis_path, SvgBuilder};
use crate::svg::geometry::{clip_circle, clip_rect, clip_rhombus, polyline_midpoint_offset};
use crate::svg::theme::Theme;

use super::{StateEndClip, CHOICE_H, CHOICE_W, PSEUDO_R};

pub(super) fn draw_transition_path(
    svg: &mut SvgBuilder,
    pts: &[(f64, f64)],
    start: &StateEndClip,
    end: &StateEndClip,
    label_offset: f64,
    theme: &Theme,
) -> Option<(f64, f64)> {
    let flow_edge_stroke = &theme.flow_edge_stroke;
    let n = pts.len();
    if n < 2 {
        return None;
    }

    let first = clip_end(pts[1], start);
    let last = clip_end(pts[n - 2], end);

    let mut clipped = Vec::with_capacity(n);
    clipped.push(first);
    for p in &pts[1..n - 1] {
        clipped.push(*p);
    }
    clipped.push(last);

    let d = curve_basis_path(&clipped);
    svg.path(
        &d,
        &format!(
            "fill=\"none\" stroke=\"{flow_edge_stroke}\" stroke-width=\"1.5\" \
             marker-end=\"url(#state-arrow)\""
        ),
    );
    Some(polyline_midpoint_offset(&clipped, label_offset))
}

pub(super) fn transition_label_anchor(
    pts: &[(f64, f64)],
    start: &StateEndClip,
    end: &StateEndClip,
    label_offset: f64,
) -> Option<(f64, f64)> {
    let n = pts.len();
    if n < 2 {
        return None;
    }
    let first = clip_end(pts[1], start);
    let last = clip_end(pts[n - 2], end);
    let mut clipped = Vec::with_capacity(n);
    clipped.push(first);
    for p in &pts[1..n - 1] {
        clipped.push(*p);
    }
    clipped.push(last);
    Some(polyline_midpoint_offset(&clipped, label_offset))
}

fn clip_end(from: (f64, f64), clip: &StateEndClip) -> (f64, f64) {
    match clip.kind {
        Some(kind) => clip_to_state(from, clip.center, clip.size, kind),
        None => clip_rect(from, clip.center, clip.size),
    }
}

fn clip_to_state(
    from: (f64, f64),
    center: (f64, f64),
    size: (f64, f64),
    kind: StateKind,
) -> (f64, f64) {
    match kind {
        StateKind::Start | StateKind::End | StateKind::History { .. } => {
            clip_circle(from, center, PSEUDO_R)
        }
        StateKind::Choice => clip_rhombus(from, center, (CHOICE_W, CHOICE_H)),
        _ => clip_rect(from, center, size),
    }
}
