//! Visual placement of the broken lines: carets, glyphs, images, decorations, links and
//! line metrics.

use super::lines::{LineBuild, Paragraphs, line_levels, line_vertical, reorder_visual};
use super::{
    CaretCluster, CaretLine, Decoration, InlineImageRect, LayoutOptions, LineHeight, LineMetrics,
    LinkRegion, PositionedGlyph, TextAlign, TextLayout,
};
use crate::shape::{Cluster, ClusterKind, ResolvedStyle, ShapedGlyph};
use crate::{Rect, RichText};

/// Everything positioning reads besides the lines and clusters.
pub(super) struct Source<'a> {
    pub(super) paragraphs: &'a Paragraphs,
    pub(super) styles: &'a [ResolvedStyle],
    pub(super) rich: &'a RichText,
    pub(super) options: &'a LayoutOptions,
    pub(super) glyphs: &'a [ShapedGlyph],
    /// Ascent, descent, gap and font size of an empty first line.
    pub(super) empty_line: (f32, f32, f32, f32),
}

struct PlacedLine {
    visual: Vec<usize>,
    visible: f32,
    visible_left: f32,
    rtl: bool,
}

/// Where one line's clusters sit: unaligned x per cluster plus the line's shift and box.
struct RunGeometry<'a> {
    x: &'a [f32],
    shift: f32,
    top: f32,
    height: f32,
    baseline: f32,
    ascent: f32,
    descent: f32,
    line: usize,
}

/// Orders each line visually, aligns it and appends its geometry to `out`.
pub(super) fn position(
    out: &mut TextLayout,
    source: &Source<'_>,
    mut lines: Vec<LineBuild>,
    mut clusters: Vec<Cluster>,
) {
    // Visual order and unaligned x of every cluster (each cluster is on one line).
    let mut placed = Vec::with_capacity(lines.len());
    let mut cluster_x: Vec<f32> = vec![0.0; clusters.len()];
    for line in &mut lines {
        let rtl = source.paragraphs.line_rtl(&clusters, line);
        placed.push(order_line(line, rtl, &mut clusters, &mut cluster_x));
    }
    let box_width = source
        .options
        .max_width
        .unwrap_or_else(|| placed.iter().map(|p| p.visible).fold(0.0_f32, f32::max));

    let mut top = 0.0_f32;
    let mut bounds: Option<Rect> = None;
    for (line_index, (line, place)) in lines.iter().zip(&placed).enumerate() {
        let previous = line.clusters.start.checked_sub(1).map(|i| &clusters[i]);
        let vertical =
            line_vertical(&place.visual, &clusters, previous).unwrap_or(source.empty_line);
        let (ascent, descent, gap, max_size) = vertical;
        let height = match source.options.line_height {
            LineHeight::Normal => ascent + descent + gap,
            LineHeight::Relative(f) => f * max_size,
            LineHeight::Absolute(px) => px,
        };
        let geometry = RunGeometry {
            x: &cluster_x,
            shift: aligned_left(source.options.align, place, box_width) - place.visible_left,
            top,
            height,
            baseline: top + (height - (ascent + descent)) * 0.5 + ascent,
            ascent,
            descent,
            line: line_index,
        };
        emit_carets(out, &clusters, line, place, &geometry);
        emit_glyphs(out, source, &clusters, place, &geometry);
        emit_runs(out, &place.visual, &clusters, source.styles, &geometry);
        let line_box = emit_line(out, &clusters, line, place, &geometry);
        bounds = Some(match bounds {
            Some(b) => b.union(&line_box),
            None => line_box,
        });
        top += height;
    }
    out.bounds = bounds.unwrap_or_default();
}

/// Reorders one line visually, appending its ellipsis, and records each cluster's unaligned x.
fn order_line(
    line: &mut LineBuild,
    rtl: bool,
    clusters: &mut Vec<Cluster>,
    cluster_x: &mut Vec<f32>,
) -> PlacedLine {
    let mut indices: Vec<usize> = line.clusters.clone().collect();
    if let Some(ellipsis) = line.ellipsis.take() {
        clusters.push(ellipsis);
        cluster_x.push(0.0);
        indices.push(clusters.len() - 1);
    }
    let visual = reorder_visual(&indices, &line_levels(&indices, clusters, rtl));
    let mut x = 0.0;
    for &i in &visual {
        cluster_x[i] = x;
        x += clusters[i].advance;
    }
    let hanging: f32 = indices
        .iter()
        .rev()
        .take_while(|&&i| {
            matches!(
                clusters[i].kind,
                ClusterKind::Whitespace | ClusterKind::Newline
            )
        })
        .map(|&i| clusters[i].advance)
        .sum();
    PlacedLine {
        visual,
        visible: x - hanging,
        visible_left: if rtl { hanging } else { 0.0 },
        rtl,
    }
}

/// Left edge of a line's visible content inside the box.
fn aligned_left(align: TextAlign, place: &PlacedLine, box_width: f32) -> f32 {
    match (align, place.rtl) {
        (TextAlign::Left, _) | (TextAlign::Start, false) | (TextAlign::End, true) => 0.0,
        (TextAlign::Right, _) | (TextAlign::Start, true) | (TextAlign::End, false) => {
            box_width - place.visible
        }
        (TextAlign::Center, _) => (box_width - place.visible) * 0.5,
    }
}

/// Caret geometry: logical clusters of the line (the ellipsis is not a caret stop).
fn emit_carets(
    out: &mut TextLayout,
    clusters: &[Cluster],
    line: &LineBuild,
    place: &PlacedLine,
    geometry: &RunGeometry<'_>,
) {
    let caret_start = out.carets.len();
    for i in line.clusters.clone() {
        let c = &clusters[i];
        let x0 = geometry.x[i] + geometry.shift;
        out.carets.push(CaretCluster {
            range: c.range.clone(),
            x0,
            x1: x0 + c.advance,
            rtl: c.level % 2 == 1,
            kind: c.kind,
        });
    }
    let visual_carets = place
        .visual
        .iter()
        .filter(|&&i| line.clusters.contains(&i))
        .map(|&i| caret_start + (i - line.clusters.start))
        .collect();
    out.caret_lines.push(CaretLine {
        clusters: caret_start..out.carets.len(),
        visual: visual_carets,
    });
}

/// Positioned glyphs and inline images, in visual order.
fn emit_glyphs(
    out: &mut TextLayout,
    source: &Source<'_>,
    clusters: &[Cluster],
    place: &PlacedLine,
    geometry: &RunGeometry<'_>,
) {
    for &i in &place.visual {
        let c = &clusters[i];
        let s = &source.styles[c.style];
        let mut pen = geometry.x[i] + geometry.shift;
        for g in &source.glyphs[c.glyphs.clone()] {
            out.glyphs.push(PositionedGlyph {
                face: c.face.face,
                glyph_id: g.glyph_id,
                x: pen + g.x_offset,
                y: geometry.baseline + g.y_offset,
                size: c.size,
                color: s.color,
                span: s.span,
                cluster: c.range.clone(),
                synthesis: c.face.synthesis,
                line: geometry.line,
            });
            pen += g.x_advance;
        }
        if c.kind == ClusterKind::Image
            && let Some(span) = s.span
            && let Some(image) = &source.rich.spans[span].style.image
        {
            out.images.push(InlineImageRect {
                key: image.key.clone(),
                span,
                range: c.range.clone(),
                rect: Rect::new(
                    geometry.x[i] + geometry.shift,
                    geometry.baseline - c.ascent,
                    c.advance,
                    c.ascent,
                ),
                line: geometry.line,
            });
        }
    }
}

/// Appends the line's metrics and returns its visible box.
fn emit_line(
    out: &mut TextLayout,
    clusters: &[Cluster],
    line: &LineBuild,
    place: &PlacedLine,
    geometry: &RunGeometry<'_>,
) -> Rect {
    let line_range = match (line.clusters.is_empty(), line.clusters.clone().last()) {
        (false, Some(last)) => clusters[line.clusters.start].range.start..clusters[last].range.end,
        _ => {
            let previous = line.clusters.start.checked_sub(1).map(|i| &clusters[i]);
            let at = previous.map(|c| c.range.end).unwrap_or(0);
            at..at
        }
    };
    let left = place.visible_left + geometry.shift;
    out.lines.push(LineMetrics {
        range: line_range,
        top: geometry.top,
        height: geometry.height,
        baseline: geometry.baseline,
        ascent: geometry.ascent,
        descent: geometry.descent,
        left,
        width: place.visible,
        rtl: place.rtl,
        hard_break: line.hard_break,
        ellipsized: place
            .visual
            .iter()
            .any(|&i| clusters[i].kind == ClusterKind::Ellipsis),
    });
    Rect::new(left, geometry.top, place.visible, geometry.height)
}

/// Emits underline decorations and link regions for consecutive visual clusters that share
/// a span (a span split by bidi reordering yields several regions).
fn emit_runs(
    out: &mut TextLayout,
    members: &[usize],
    clusters: &[Cluster],
    styles: &[shape::ResolvedStyle],
    geometry: &RunGeometry<'_>,
) {
    let mut k = 0;
    while k < members.len() {
        let first = &clusters[members[k]];
        let style = &styles[first.style];
        let is_ellipsis = first.kind == ClusterKind::Ellipsis;
        let mut j = k + 1;
        while j < members.len()
            && clusters[members[j]].style == first.style
            && (clusters[members[j]].kind == ClusterKind::Ellipsis) == is_ellipsis
        {
            j += 1;
        }
        let run = &members[k..j];
        let last = &clusters[run[run.len() - 1]];
        let x0 = geometry.x[run[0]] + geometry.shift;
        let x1 = geometry.x[run[run.len() - 1]] + geometry.shift + last.advance;
        if style.underline && x1 > x0 {
            let offset = run
                .iter()
                .map(|&i| clusters[i].underline_offset)
                .fold(f32::MIN, f32::max);
            let thickness = run
                .iter()
                .map(|&i| clusters[i].underline_thickness)
                .fold(0.0, f32::max);
            out.decorations.push(Decoration {
                rect: Rect::new(x0, geometry.baseline + offset, x1 - x0, thickness),
                color: style.color,
                line: geometry.line,
            });
        }
        if let Some(id) = &style.link
            && x1 > x0
            && !is_ellipsis
        {
            let start = run
                .iter()
                .map(|&i| clusters[i].range.start)
                .min()
                .unwrap_or(0);
            let end = run
                .iter()
                .map(|&i| clusters[i].range.end)
                .max()
                .unwrap_or(0);
            out.links.push(LinkRegion {
                id: id.clone(),
                range: start..end,
                rect: Rect::new(x0, geometry.top, x1 - x0, geometry.height),
                line: geometry.line,
            });
        }
        k = j;
    }
}
