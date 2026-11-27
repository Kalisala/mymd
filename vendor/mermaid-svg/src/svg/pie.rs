//! Pie chart renderer.

use std::fmt::Write as _;

use crate::parse::PieDiagram;

use super::builder::{fnum, SvgBuilder};
use super::theme::Theme;

/// Slice radius. Upstream sizes the pie as `min(w,h)/2 - 40` on a 450² canvas
/// (`185`), so the pie fills most of its box rather than floating in whitespace.
const RADIUS: f64 = 185.0;
/// Margin between the pie and the canvas edge (upstream's `- 40`).
const PAD: f64 = 40.0;
/// Vertical band reserved above the pie for the title.
const TITLE_GAP: f64 = 40.0;
/// Title font size (upstream `pieTitleTextSize` 25px, regular weight).
const TITLE_SIZE: f64 = 25.0;
/// Slice/outer-circle stroke width (upstream `pieStrokeWidth` 2px).
const SLICE_STROKE_W: f64 = 2.0;
const LEGEND_ROW: f64 = 22.0;
const SWATCH: f64 = 14.0;
const LEGEND_LABEL_MAX: usize = 24;
/// Gap between the pie and a top/bottom legend block.
const LEGEND_GAP: f64 = 12.0;

/// Where the legend sits relative to the pie (`config.pie.legendPosition`).
#[derive(Clone, Copy, PartialEq)]
enum LegendPos {
    Right,
    Left,
    Top,
    Bottom,
}

impl LegendPos {
    fn parse(s: Option<&str>) -> Self {
        match s.map(str::trim).map(str::to_ascii_lowercase).as_deref() {
            Some("left") => LegendPos::Left,
            Some("top") => LegendPos::Top,
            Some("bottom") => LegendPos::Bottom,
            _ => LegendPos::Right,
        }
    }
}

pub(crate) fn render(p: &PieDiagram, theme: &Theme) -> String {
    let fg = &theme.fg;
    let fg_muted = &theme.fg_muted;
    let title_color = theme.title();
    let pie_stroke = theme.pie_stroke();
    // `pieOpacity` emits a `fill-opacity` attribute only when set, so the
    // default render stays byte-identical.
    let opacity_attr = match &theme.pie_opacity {
        Some(o) => format!(" fill-opacity=\"{o}\""),
        None => String::new(),
    };
    let pie_color = |i| theme.pie_color(i);

    let total: f64 = p.entries.iter().map(|e| e.value.max(0.0)).sum();

    // Keep all positive slices in both the chart and the legend (matching
    // Mermaid.js, which still shows sub-1% slices like 0.5% in the legend and
    // only suppresses cramped percentage text on very narrow slices).
    let shown: Vec<(usize, &crate::parse::PieEntry)> = p
        .entries
        .iter()
        .enumerate()
        .filter(|(_, e)| total <= 0.0 || e.value > 0.0)
        .collect();

    // Config knobs (upstream defaults: textPosition 0.75, donutHole 0, right).
    let text_pos = p.text_position.unwrap_or(0.75);
    let inner_r = RADIUS * p.donut_hole.unwrap_or(0.0).clamp(0.0, 0.95);
    let legend_pos = LegendPos::parse(p.legend_position.as_deref());

    let legend_w = if shown.is_empty() {
        0.0
    } else {
        let longest = shown
            .iter()
            .map(|(_, e)| label_len(&legend_text(e, total, p.show_data)))
            .max()
            .unwrap_or(0);
        // ~7 px per char for sans-serif 14px at the legend size, + swatch + padding
        (longest.min(LEGEND_LABEL_MAX) as f64) * 8.0 + SWATCH + 16.0
    };
    let legend_h = shown.len() as f64 * LEGEND_ROW;

    let title_h = if p.title.is_some() { TITLE_GAP } else { 0.0 };

    // Lay out the pie centre, canvas size, and legend origin per legend position.
    let (width, height, cx, cy, legend_x, legend_top) = match legend_pos {
        LegendPos::Right => {
            let cy = PAD + title_h + RADIUS;
            (
                PAD * 2.0 + RADIUS * 2.0 + legend_w,
                PAD * 2.0 + title_h + RADIUS * 2.0,
                PAD + RADIUS,
                cy,
                PAD + RADIUS * 2.0 + 8.0,
                cy - legend_h / 2.0,
            )
        }
        LegendPos::Left => {
            let cy = PAD + title_h + RADIUS;
            (
                PAD * 2.0 + RADIUS * 2.0 + legend_w,
                PAD * 2.0 + title_h + RADIUS * 2.0,
                PAD + legend_w + RADIUS,
                cy,
                PAD,
                cy - legend_h / 2.0,
            )
        }
        LegendPos::Bottom => {
            let width = PAD * 2.0 + (RADIUS * 2.0).max(legend_w);
            (
                width,
                PAD * 2.0 + title_h + RADIUS * 2.0 + LEGEND_GAP + legend_h,
                width / 2.0,
                PAD + title_h + RADIUS,
                (width - legend_w) / 2.0,
                PAD + title_h + RADIUS * 2.0 + LEGEND_GAP,
            )
        }
        LegendPos::Top => {
            let width = PAD * 2.0 + (RADIUS * 2.0).max(legend_w);
            (
                width,
                PAD * 2.0 + title_h + RADIUS * 2.0 + LEGEND_GAP + legend_h,
                width / 2.0,
                PAD + title_h + legend_h + LEGEND_GAP + RADIUS,
                (width - legend_w) / 2.0,
                PAD + title_h,
            )
        }
    };

    let mut svg = SvgBuilder::new(width, height).theme(theme);

    if let Some(t) = &p.title {
        svg.text(
            width / 2.0,
            PAD + 6.0,
            &format!(
                "text-anchor=\"middle\" fill=\"{title_color}\" font-size=\"{}\"",
                fnum(TITLE_SIZE)
            ),
            t,
        );
    }

    if total <= 0.0 || shown.is_empty() {
        // Empty pie: just draw the outline so the diagram is identifiable.
        svg.circle(
            cx,
            cy,
            RADIUS,
            &format!("fill=\"none\" stroke=\"{fg_muted}\" stroke-width=\"1\""),
        );
        return svg.finish();
    }

    // Collect outside callouts for very narrow slivers (< 2.5%) so they render
    // cleanly above the outer ring without colliding with the slice seam.
    struct OutsideCallout {
        rim_x: f64,
        rim_y: f64,
        tip_x: f64,
        tip_y: f64,
        lbl_x: f64,
        lbl_y: f64,
        anchor: &'static str,
        text: String,
    }
    let mut callouts: Vec<OutsideCallout> = Vec::new();

    // Sweep segments starting at angle = -π/2 (top, like most pie charts).
    let mut angle = -std::f64::consts::FRAC_PI_2;
    for &(i, e) in &shown {
        let frac = e.value.max(0.0) / total;
        if frac <= 0.0 {
            continue;
        }
        let sweep = frac * std::f64::consts::TAU;
        let end = angle + sweep;
        let large = if sweep > std::f64::consts::PI { 1 } else { 0 };

        // Full-circle case: SVG arc can't draw a 360° arc with one path; split.
        let segs: Vec<(f64, f64)> = if frac >= 0.9999 {
            vec![
                (angle, angle + std::f64::consts::PI),
                (angle + std::f64::consts::PI, end),
            ]
        } else {
            vec![(angle, end)]
        };

        for (a1, a2) in segs {
            svg.path(
                &slice_path(cx, cy, RADIUS, inner_r, a1, a2, large),
                &format!(
                    "fill=\"{c}\"{opacity_attr} stroke=\"{pie_stroke}\" stroke-width=\"{w}\" stroke-linejoin=\"round\"",
                    c = pie_color(i),
                    w = fnum(SLICE_STROKE_W)
                ),
            );
        }

        let mid = angle + sweep / 2.0;
        let pct_label = format_pie_percent(frac * 100.0);
        if frac >= 0.025 {
            // Draw percentage centered on each slice at `textPosition`·radius.
            let lr = RADIUS * text_pos;
            svg.text(
                cx + lr * mid.cos(),
                cy + lr * mid.sin() + 4.5,
                &format!("text-anchor=\"middle\" fill=\"{fg}\" font-size=\"13\""),
                &pct_label,
            );
        } else {
            // Very narrow sliver: place the percentage cleanly outside the rim
            // with a short radial leader tick so it stays readable and never
            // collides with adjacent slice borders.
            let cos_m = mid.cos();
            let sin_m = mid.sin();
            let rim_x = cx + RADIUS * cos_m;
            let rim_y = cy + RADIUS * sin_m;
            let tip_x = cx + (RADIUS + 9.0) * cos_m;
            let tip_y = cy + (RADIUS + 9.0) * sin_m;
            let (lbl_x, lbl_y, anchor) = if cos_m.abs() < 0.35 {
                let dy = if sin_m < 0.0 { -4.0 } else { 12.0 };
                (tip_x, tip_y + dy, "middle")
            } else if cos_m > 0.0 {
                (tip_x + 4.0, tip_y + 4.0, "start")
            } else {
                (tip_x - 4.0, tip_y + 4.0, "end")
            };
            callouts.push(OutsideCallout {
                rim_x,
                rim_y,
                tip_x,
                tip_y,
                lbl_x,
                lbl_y,
                anchor,
                text: pct_label,
            });
        }

        angle = end;
    }

    // Upstream draws a dedicated `pieOuterCircle` (black, 2px, fill none) so the
    // circumference reads as a clean ring on top of the slice edges.
    svg.circle(
        cx,
        cy,
        RADIUS,
        &format!(
            "fill=\"none\" stroke=\"{pie_stroke}\" stroke-width=\"{w}\"",
            w = fnum(SLICE_STROKE_W)
        ),
    );

    // Draw outside callouts for narrow slivers above the outer ring.
    for c in &callouts {
        svg.line(
            c.rim_x,
            c.rim_y,
            c.tip_x,
            c.tip_y,
            &format!("stroke=\"{fg_muted}\" stroke-width=\"1\""),
        );
        svg.text(
            c.lbl_x,
            c.lbl_y,
            &format!("text-anchor=\"{}\" fill=\"{fg}\" font-size=\"12\"", c.anchor),
            &c.text,
        );
    }

    // Legend
    for (row, &(i, e)) in shown.iter().enumerate() {
        let y = legend_top + row as f64 * LEGEND_ROW;
        // Upstream strokes the legend swatch with its own fill color, so it has
        // no visible border (unlike the black-outlined slices).
        svg.rect(
            legend_x,
            y,
            SWATCH,
            SWATCH,
            &format!("fill=\"{c}\"", c = pie_color(i)),
        );
        let label = legend_text(e, total, p.show_data);
        let label = truncate(&label, LEGEND_LABEL_MAX);
        svg.text(
            legend_x + SWATCH + 6.0,
            y + SWATCH - 2.0,
            &format!("fill=\"{fg}\" font-size=\"13\""),
            &label,
        );
    }

    svg.finish()
}

/// Build the SVG path for one slice between angles `a1`..`a2`. A zero inner
/// radius draws a full wedge (center → arc → center); a positive `ir` draws an
/// annular sector (outer arc, in, inner arc back), i.e. a donut slice.
fn slice_path(cx: f64, cy: f64, r: f64, ir: f64, a1: f64, a2: f64, large: u8) -> String {
    let (ox1, oy1) = (cx + r * a1.cos(), cy + r * a1.sin());
    let (ox2, oy2) = (cx + r * a2.cos(), cy + r * a2.sin());
    let mut d = String::new();
    if ir <= 0.0 {
        let _ = write!(
            d,
            "M{cx} {cy}L{ox1} {oy1}A{r} {r} 0 {large} 1 {ox2} {oy2}Z",
            cx = fnum(cx),
            cy = fnum(cy),
            ox1 = fnum(ox1),
            oy1 = fnum(oy1),
            r = fnum(r),
            large = large,
            ox2 = fnum(ox2),
            oy2 = fnum(oy2),
        );
    } else {
        let (ix1, iy1) = (cx + ir * a1.cos(), cy + ir * a1.sin());
        let (ix2, iy2) = (cx + ir * a2.cos(), cy + ir * a2.sin());
        let _ = write!(
            d,
            "M{ox1} {oy1}A{r} {r} 0 {large} 1 {ox2} {oy2}L{ix2} {iy2}A{ir} {ir} 0 {large} 0 {ix1} {iy1}Z",
            ox1 = fnum(ox1),
            oy1 = fnum(oy1),
            r = fnum(r),
            large = large,
            ox2 = fnum(ox2),
            oy2 = fnum(oy2),
            ix2 = fnum(ix2),
            iy2 = fnum(iy2),
            ir = fnum(ir),
            ix1 = fnum(ix1),
            iy1 = fnum(iy1),
        );
    }
    d
}

/// Legend entry text. Upstream keeps legend entries to the bare label; the
/// value is appended only under `showData` (`label [value]`). Percentages live
/// on the slices, not the legend.
fn legend_text(e: &crate::parse::PieEntry, _total: f64, show_data: bool) -> String {
    if show_data {
        format!("{} [{}]", e.label, fnum(e.value))
    } else {
        e.label.clone()
    }
}

/// Format a pie percentage cleanly: whole percentages stay integers (`60%`, `18%`),
/// while fractional percentages (such as `59.5%`, `7.5%`, `0.5%`) keep one decimal
/// place so slices match `showData` values and sum accurately to 100%.
fn format_pie_percent(pct: f64) -> String {
    let rounded_1 = (pct * 10.0).round() / 10.0;
    if (rounded_1 - rounded_1.round()).abs() < 1e-6 {
        format!("{}%", rounded_1.round() as i64)
    } else {
        format!("{rounded_1:.1}%")
    }
}

fn label_len(s: &str) -> usize {
    s.chars().count()
}

fn truncate(s: &str, n: usize) -> String {
    let chars: Vec<char> = s.chars().collect();
    if chars.len() <= n {
        s.to_string()
    } else {
        let mut out: String = chars[..n.saturating_sub(1)].iter().collect();
        out.push('…');
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parse::PieEntry;

    fn pie(entries: Vec<(&str, f64)>) -> PieDiagram {
        PieDiagram {
            title: Some("test".into()),
            show_data: false,
            entries: entries
                .into_iter()
                .map(|(l, v)| PieEntry {
                    label: l.into(),
                    value: v,
                })
                .collect(),
            ..Default::default()
        }
    }

    #[test]
    fn produces_svg_envelope() {
        let svg = render(&pie(vec![("A", 1.0), ("B", 1.0)]), &Theme::default());
        assert!(svg.starts_with("<svg"));
        assert!(svg.ends_with("</svg>"));
    }

    #[test]
    fn contains_one_path_per_segment() {
        let svg = render(
            &pie(vec![("A", 1.0), ("B", 1.0), ("C", 1.0)]),
            &Theme::default(),
        );
        assert_eq!(svg.matches("<path").count(), 3);
    }

    #[test]
    fn contains_title_and_legend_labels() {
        let svg = render(
            &pie(vec![("Chrome", 60.0), ("Firefox", 40.0)]),
            &Theme::default(),
        );
        assert!(svg.contains("test"));
        assert!(svg.contains("Chrome"));
        assert!(svg.contains("Firefox"));
        // percentage rendered in legend
        assert!(svg.contains("60%"));
    }

    #[test]
    fn percentage_on_slices_not_legend() {
        // Upstream draws the percentage on each slice; legend stays bare labels.
        let svg = render(
            &pie(vec![("Chrome", 60.0), ("Firefox", 40.0)]),
            &Theme::default(),
        );
        assert!(svg.contains("60%"), "slice percentage rendered");
        assert!(svg.contains("40%"));
        assert!(svg.contains(">Chrome</text>"), "legend label bare");
        assert!(!svg.contains("Chrome (60%)"), "no percentage in legend");
    }

    #[test]
    fn show_data_appends_value_to_legend() {
        let mut p = pie(vec![("Chrome", 60.0), ("Firefox", 40.0)]);
        p.show_data = true;
        let svg = render(&p, &Theme::default());
        assert!(svg.contains("Chrome [60]"), "value shown with showData");
    }

    #[test]
    fn handles_full_circle() {
        // Single segment = 100%: must split into two arcs internally.
        let svg = render(&pie(vec![("All", 1.0)]), &Theme::default());
        // Two path segments for full circle.
        assert_eq!(svg.matches("<path").count(), 2);
    }

    #[test]
    fn keeps_sub_one_percent_slices_in_legend_and_pie() {
        // C is ~0.5% of the total (< 1%) → still drawn as a slice and shown in
        // the legend, with a clean outside callout label and round center join.
        let svg = render(
            &pie(vec![("A", 100.0), ("B", 99.5), ("C", 1.0)]),
            &Theme::default(),
        );
        assert_eq!(svg.matches("<path").count(), 3, "tiny slice retained");
        assert!(svg.contains("stroke-linejoin=\"round\""), "no acute miter spike");
        assert!(svg.contains(">A</text>"));
        assert!(svg.contains(">B</text>"));
        assert!(svg.contains(">C</text>"), "tiny slice present in legend");
        assert!(svg.contains(">0.5%</text>"), "outside callout percentage rendered");
        assert!(svg.contains("<line "), "outside callout leader tick rendered");
    }

    #[test]
    fn fractional_percentages_preserve_precision_and_sum_accurately() {
        let svg = render(
            &pie(vec![
                ("Asia", 59.5),
                ("Africa", 18.0),
                ("Europe", 9.0),
                ("North America", 7.5),
                ("South America", 5.5),
                ("Oceania", 0.5),
            ]),
            &Theme::default(),
        );
        for expected in ["59.5%", "18%", "9%", "7.5%", "5.5%", "0.5%"] {
            assert!(
                svg.contains(&format!(">{expected}</text>")),
                "expected {expected} in pie chart"
            );
        }
    }

    #[test]
    fn donut_hole_cuts_annular_slices() {
        let mut p = pie(vec![("A", 1.0), ("B", 1.0)]);
        p.donut_hole = Some(0.5);
        let svg = render(&p, &Theme::default());
        // Annular sectors use two arcs per slice (no `M<cx> <cy>L` wedge apex).
        assert!(svg.contains("A185 185"), "outer arc present");
        assert!(svg.contains("A92.5 92.5"), "inner (hole) arc present");
    }

    #[test]
    fn text_position_moves_slice_labels() {
        let mut near = pie(vec![("A", 1.0)]);
        near.text_position = Some(0.2);
        let mut far = pie(vec![("A", 1.0)]);
        far.text_position = Some(0.9);
        // A single 100%-slice puts its label straight up from the centre; a
        // larger textPosition pushes it further from the centre (smaller y).
        let near_svg = render(&near, &Theme::default());
        let far_svg = render(&far, &Theme::default());
        assert_ne!(near_svg, far_svg, "textPosition changes label placement");
    }

    #[test]
    fn legend_position_bottom_changes_layout() {
        let base = render(&pie(vec![("A", 1.0), ("B", 1.0)]), &Theme::default());
        let mut p = pie(vec![("A", 1.0), ("B", 1.0)]);
        p.legend_position = Some("bottom".into());
        let bottom = render(&p, &Theme::default());
        assert_ne!(base, bottom, "bottom legend produces a different layout");
    }

    #[test]
    fn default_config_is_full_wedge() {
        // No config → full wedges from the centre (donutHole 0, textPosition
        // 0.75, right legend). Centre = (PAD + RADIUS, PAD + TITLE_GAP + RADIUS).
        let svg = render(&pie(vec![("A", 1.0), ("B", 1.0)]), &Theme::default());
        assert!(svg.contains("M225 265L"), "full wedge apex at the centre");
        assert!(!svg.contains("A92.5 92.5"), "no donut hole by default");
    }

    #[test]
    fn slices_and_circumference_are_black_outlined() {
        // Upstream outlines slice edges and the circumference in black at 2px.
        let svg = render(&pie(vec![("A", 60.0), ("B", 40.0)]), &Theme::default());
        assert!(
            svg.contains("stroke=\"black\" stroke-width=\"2\""),
            "black 2px slice stroke"
        );
        // Dedicated outer circle for the circumference (fill none).
        assert!(
            svg.contains("<circle") && svg.contains("fill=\"none\" stroke=\"black\""),
            "black outer circle present"
        );
    }

    #[test]
    fn title_is_large_regular_weight() {
        // Upstream renders the title at 25px in regular weight, not small/bold.
        let svg = render(&pie(vec![("A", 1.0), ("B", 1.0)]), &Theme::default());
        assert!(svg.contains("font-size=\"25\""), "25px title");
        assert!(!svg.contains("font-weight=\"bold\""), "title not bold");
    }

    #[test]
    fn handles_empty() {
        let svg = render(&PieDiagram::default(), &Theme::default());
        assert!(svg.starts_with("<svg"));
        // No segments, just outline circle
        assert!(svg.contains("<circle"));
    }
}
