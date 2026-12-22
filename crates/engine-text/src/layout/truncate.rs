//! `max_lines` truncation and the ellipsis.

use super::lines::{EPSILON, LineBuild, Paragraphs, line_end_byte};
use super::{Overflow, TextStyle};
use crate::font::FaceMatch;
use crate::shape::{self, Cluster, ClusterKind, ResolvedStyle, ShapedGlyph};
use crate::{FontLibrary, TextError};

/// Everything truncation reads besides the lines and clusters.
pub(super) struct Truncation<'a> {
    pub(super) library: &'a FontLibrary,
    pub(super) paragraphs: &'a Paragraphs,
    pub(super) styles: &'a [ResolvedStyle],
    pub(super) base: &'a TextStyle,
    pub(super) overflow: Overflow,
    pub(super) max_width: Option<f32>,
}

/// Face, size and metrics the ellipsis takes from the text it follows.
#[derive(Clone, Copy)]
struct Anchor {
    face: FaceMatch,
    size: f32,
    style: usize,
    ascent: f32,
    descent: f32,
    gap: f32,
    underline_offset: f32,
    underline_thickness: f32,
}

/// Drops the lines past `max_lines` and, for [`Overflow::Ellipsis`], ends the last kept line
/// with an ellipsis. Returns the byte where the laid-out text ends.
pub(super) fn truncate_lines(
    truncation: &Truncation<'_>,
    lines: &mut Vec<LineBuild>,
    max_lines: usize,
    clusters: &[Cluster],
    glyphs: &mut Vec<ShapedGlyph>,
) -> Result<usize, TextError> {
    lines.truncate(max_lines);
    let last = lines.len() - 1;
    let line = &mut lines[last];
    if line.clusters.end > line.clusters.start
        && clusters[line.clusters.end - 1].kind == ClusterKind::Newline
    {
        line.clusters.end -= 1;
    }
    line.hard_break = false;
    if truncation.overflow == Overflow::Ellipsis {
        apply_ellipsis(truncation, line, clusters, glyphs)?;
    }
    Ok(line_end_byte(line, clusters))
}

fn anchor(
    truncation: &Truncation<'_>,
    line: &LineBuild,
    clusters: &[Cluster],
) -> Result<Anchor, TextError> {
    let found = line
        .clusters
        .clone()
        .rev()
        .map(|i| &clusters[i])
        .find(|c| matches!(c.kind, ClusterKind::Text | ClusterKind::Whitespace));
    if let Some(c) = found {
        return Ok(Anchor {
            face: c.face,
            size: c.size,
            style: c.style,
            ascent: c.ascent,
            descent: c.descent,
            gap: c.gap,
            underline_offset: c.underline_offset,
            underline_thickness: c.underline_thickness,
        });
    }
    let style = truncation.styles.len() - 1;
    let face = shape::primary_face(truncation.library, &truncation.styles[style])?;
    let size = truncation.base.size;
    let m = truncation
        .library
        .face_metrics(face.face)
        .ok_or(TextError::NoFonts)?
        .scaled(size);
    Ok(Anchor {
        face,
        size,
        style,
        ascent: m.ascent,
        descent: m.descent,
        gap: m.line_gap,
        underline_offset: m.underline_offset,
        underline_thickness: m.underline_thickness,
    })
}

/// Removes clusters from the end of `line` until it and the ellipsis fit, then any trailing
/// whitespace.
fn trim_to_fit(
    line: &mut LineBuild,
    clusters: &[Cluster],
    ellipsis_width: f32,
    max_width: Option<f32>,
) {
    // visible[k]: width of the first k clusters without trailing whitespace (one pass).
    let start = line.clusters.start;
    let mut visible = vec![0.0_f32; line.clusters.len() + 1];
    let mut total = 0.0;
    for (k, c) in clusters[line.clusters.clone()].iter().enumerate() {
        total += c.advance;
        visible[k + 1] = if matches!(c.kind, ClusterKind::Whitespace | ClusterKind::Newline) {
            visible[k]
        } else {
            total
        };
    }
    if let Some(max) = max_width {
        while line.clusters.end > start
            && visible[line.clusters.end - start] + ellipsis_width > max + EPSILON
        {
            line.clusters.end -= 1;
        }
    }
    while line.clusters.end > line.clusters.start
        && matches!(
            clusters[line.clusters.end - 1].kind,
            ClusterKind::Whitespace | ClusterKind::Newline
        )
    {
        line.clusters.end -= 1;
    }
}

fn apply_ellipsis(
    truncation: &Truncation<'_>,
    line: &mut LineBuild,
    clusters: &[Cluster],
    glyphs: &mut Vec<ShapedGlyph>,
) -> Result<(), TextError> {
    let para_rtl = truncation.paragraphs.line_rtl(clusters, line);
    let library = truncation.library;
    let anchor = anchor(truncation, line, clusters)?;
    let ellipsis_text = if library.face_covers(anchor.face.face, '\u{2026}') {
        "\u{2026}"
    } else {
        "..."
    };
    let shaped = shape::shape_simple(library, anchor.face, anchor.size, ellipsis_text, para_rtl)?;
    let ellipsis_width: f32 = shaped.iter().map(|g| g.x_advance).sum();
    trim_to_fit(line, clusters, ellipsis_width, truncation.max_width);
    let cut = line
        .clusters
        .clone()
        .last()
        .map(|i| clusters[i].range.end)
        .or_else(|| clusters.get(line.clusters.start).map(|c| c.range.start))
        .unwrap_or(0);
    let glyph_start = glyphs.len();
    glyphs.extend(shaped);
    line.ellipsis = Some(Cluster {
        range: cut..cut,
        glyphs: glyph_start..glyphs.len(),
        advance: ellipsis_width,
        level: u8::from(para_rtl),
        style: anchor.style,
        face: anchor.face,
        size: anchor.size,
        kind: ClusterKind::Ellipsis,
        ascent: anchor.ascent,
        descent: anchor.descent,
        gap: anchor.gap,
        underline_offset: anchor.underline_offset,
        underline_thickness: anchor.underline_thickness,
    });
    Ok(())
}
