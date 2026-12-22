//! Line breaking, paragraph direction, embedding levels and visual reordering.

use std::ops::Range;

use unicode_bidi::{BidiInfo, Level};

use super::BaseDirection;
use crate::shape::{Cluster, ClusterKind};

pub(super) const EPSILON: f32 = 1e-3;

/// One line as a range of logical clusters, before positioning.
pub(super) struct LineBuild {
    pub(super) clusters: Range<usize>,
    pub(super) hard_break: bool,
    pub(super) ellipsis: Option<Cluster>,
}

/// Resolved bidi levels and paragraph directions of one text.
pub(super) struct Paragraphs {
    /// Embedding level of every byte.
    pub(super) levels: Vec<u8>,
    ranges: Vec<(Range<usize>, bool)>,
    fallback_rtl: bool,
}

impl Paragraphs {
    pub(super) fn resolve(text: &str, direction: BaseDirection) -> Self {
        let default_level = match direction {
            BaseDirection::Auto => None,
            BaseDirection::Ltr => Some(Level::ltr()),
            BaseDirection::Rtl => Some(Level::rtl()),
        };
        let bidi = BidiInfo::new(text, default_level);
        let levels: Vec<u8> = bidi.levels.iter().map(|l| l.number()).collect();
        let ranges: Vec<(Range<usize>, bool)> = bidi
            .paragraphs
            .iter()
            .map(|p| (p.range.clone(), p.level.is_rtl()))
            .collect();
        let fallback_rtl = ranges
            .last()
            .map(|p| p.1)
            .unwrap_or(direction == BaseDirection::Rtl);
        Self {
            levels,
            ranges,
            fallback_rtl,
        }
    }

    /// Direction of the paragraph `line` belongs to.
    pub(super) fn line_rtl(&self, clusters: &[Cluster], line: &LineBuild) -> bool {
        let at = clusters
            .get(line.clusters.start)
            .map(|c| c.range.start)
            .or_else(|| {
                line.clusters
                    .start
                    .checked_sub(1)
                    .map(|i| clusters[i].range.end)
            });
        at.and_then(|at| self.ranges.iter().find(|(r, _)| r.contains(&at)))
            .map(|p| p.1)
            .unwrap_or(self.fallback_rtl)
    }
}

/// `true` at every byte index where UAX #14 allows a line break.
pub(super) fn break_opportunities(text: &str) -> Vec<bool> {
    let mut allowed = vec![false; text.len() + 1];
    for (index, opportunity) in unicode_linebreak::linebreaks(text) {
        if opportunity == unicode_linebreak::BreakOpportunity::Allowed {
            allowed[index] = true;
        }
    }
    allowed
}

/// Byte where a line's content ends; for an empty line, where the previous line ended.
pub(super) fn line_end_byte(line: &LineBuild, clusters: &[Cluster]) -> usize {
    match line.clusters.clone().last() {
        Some(last) => clusters[last].range.end,
        None => line
            .clusters
            .start
            .checked_sub(1)
            .map(|i| clusters[i].range.end)
            .unwrap_or(0),
    }
}

/// Embedding levels for one line after UAX #9 rule L1: trailing whitespace, newlines and the
/// ellipsis, and every tab, take the paragraph level.
pub(super) fn line_levels(indices: &[usize], clusters: &[Cluster], rtl: bool) -> Vec<u8> {
    let para_level = u8::from(rtl);
    let mut levels: Vec<u8> = indices.iter().map(|&i| clusters[i].level).collect();
    for (k, &i) in indices.iter().enumerate().rev() {
        match clusters[i].kind {
            ClusterKind::Whitespace | ClusterKind::Newline | ClusterKind::Ellipsis => {
                levels[k] = para_level
            }
            _ => break,
        }
    }
    for (k, &i) in indices.iter().enumerate() {
        if clusters[i].kind == ClusterKind::Tab {
            levels[k] = para_level;
        }
    }
    levels
}

/// Largest ascent, descent, gap and font size among a line's clusters; an empty line uses
/// the preceding (newline) cluster, or `None` for the very first empty line.
pub(super) fn line_vertical(
    members: &[usize],
    clusters: &[Cluster],
    previous: Option<&Cluster>,
) -> Option<(f32, f32, f32, f32)> {
    if members.is_empty() {
        return previous.map(|c| (c.ascent, c.descent, c.gap, c.size));
    }
    Some(members.iter().map(|&i| &clusters[i]).fold(
        (0.0_f32, 0.0_f32, 0.0_f32, 0.0_f32),
        |(a, d, g, s), c| {
            (
                a.max(c.ascent),
                d.max(c.descent),
                g.max(c.gap),
                s.max(c.size),
            )
        },
    ))
}

/// Greedy UAX #14 line filling. Whitespace hangs; a word longer than the width breaks at a
/// cluster (grapheme) boundary.
pub(super) fn break_lines(
    clusters: &[Cluster],
    allowed: &[bool],
    max_width: Option<f32>,
) -> Vec<LineBuild> {
    let mut lines = Vec::new();
    let mut start = 0;
    let mut width = 0.0_f32;
    let mut i = 0;
    while i < clusters.len() {
        let c = &clusters[i];
        if c.kind == ClusterKind::Newline {
            lines.push(LineBuild {
                clusters: start..i + 1,
                hard_break: true,
                ellipsis: None,
            });
            start = i + 1;
            width = 0.0;
            i += 1;
            continue;
        }
        if let Some(max) = max_width
            && c.kind != ClusterKind::Whitespace
            && i > start
            && width + c.advance > max + EPSILON
        {
            let brk = (start + 1..=i)
                .rev()
                .find(|&k| {
                    allowed
                        .get(clusters[k].range.start)
                        .copied()
                        .unwrap_or(false)
                })
                .unwrap_or(i);
            lines.push(LineBuild {
                clusters: start..brk,
                hard_break: false,
                ellipsis: None,
            });
            start = brk;
            width = clusters[brk..i].iter().map(|c| c.advance).sum();
            continue;
        }
        width += c.advance;
        i += 1;
    }
    lines.push(LineBuild {
        clusters: start..clusters.len(),
        hard_break: false,
        ellipsis: None,
    });
    lines
}

/// UAX #9 L2: reverse every maximal run at or above each level, from the highest level down
/// to the lowest odd level.
pub(super) fn reorder_visual(indices: &[usize], levels: &[u8]) -> Vec<usize> {
    let mut order: Vec<usize> = indices.to_vec();
    let mut levels = levels.to_vec();
    let Some(&max) = levels.iter().max() else {
        return order;
    };
    let min_odd = levels
        .iter()
        .copied()
        .filter(|l| l % 2 == 1)
        .min()
        .unwrap_or(max + 1);
    let mut level = max;
    while level >= min_odd && level > 0 {
        let mut k = 0;
        while k < order.len() {
            if levels[k] >= level {
                let run_start = k;
                while k < order.len() && levels[k] >= level {
                    k += 1;
                }
                order[run_start..k].reverse();
                levels[run_start..k].reverse();
            } else {
                k += 1;
            }
        }
        level -= 1;
    }
    order
}
