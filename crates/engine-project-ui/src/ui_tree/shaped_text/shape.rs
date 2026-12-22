//! Shaping one request: validation, layout and the atlas-independent geometry
//! (metrics, caret stops, links, inline images and hit testing).
use super::{
    EngineTextBackend, Family, Inner, MAX_REQUEST_BYTES, cache::Key, clamp_px, normalize, rect,
};
use crate::{
    Error, Result,
    ui::Rect,
    ui_tree::{
        UiCaretStop, UiInlineImage, UiLinkRegion, UiTextGeometry, UiTextKind, UiTextMetrics,
        UiTextRequest,
        markup::{parse, text_error},
    },
};
use engine_text::{CaretMove, Color, FontStyle, LayoutOptions, TextAlign, TextLayout, TextStyle};
use glam::Vec2;
use std::sync::Arc;

/// Shaped text: everything that does not depend on the atlas.
pub(super) struct Shaped {
    pub(super) layout: Arc<TextLayout>,
    pub(super) metrics: UiTextMetrics,
    pub(super) carets: Vec<UiCaretStop>,
    pub(super) links: Vec<UiLinkRegion>,
    pub(super) images: Vec<UiInlineImage>,
    pub(super) geometry: Arc<LayoutGeometry>,
    pub(super) base: Color,
    pub(super) base_color: [f32; 4],
}

fn byte(channel: f32) -> u8 {
    (channel.clamp(0.0, 1.0) * 255.0).round() as u8
}

impl Shaped {
    /// Derive the metrics, carets, links and inline images of a new layout.
    /// Markup gets no caret stops.
    fn new(
        layout: TextLayout,
        line_height: f32,
        markup: bool,
        base: Color,
        base_color: [f32; 4],
    ) -> Self {
        let empty = layout.text().is_empty();
        let metrics = UiTextMetrics {
            width: layout.lines.iter().map(|l| l.width).fold(0.0, f32::max),
            height: if empty {
                0.0
            } else {
                layout.lines.iter().map(|l| l.height).sum()
            },
            line_height,
            lines: if empty { 0 } else { layout.lines.len() as u32 },
            min_width: min_content(&layout),
        };
        let carets = if markup {
            vec![]
        } else {
            caret_stops(&layout, line_height)
        };
        let links = layout
            .links
            .iter()
            .map(|l| UiLinkRegion {
                id: l.id.clone(),
                rect: rect(l.rect),
            })
            .collect();
        let images = layout
            .images
            .iter()
            .map(|i| UiInlineImage {
                key: i.key.clone(),
                rect: rect(i.rect),
            })
            .collect();
        let layout = Arc::new(layout);
        Self {
            geometry: Arc::new(LayoutGeometry(layout.clone())),
            layout,
            metrics,
            carets,
            links,
            images,
            base,
            base_color,
        }
    }
}

impl EngineTextBackend {
    pub(super) fn shape(
        &self,
        inner: &mut Inner,
        request: &UiTextRequest<'_>,
        align: TextAlign,
    ) -> Result<(Key, Arc<Shaped>)> {
        let (family, px, key) = self.request_key(request, align)?;
        if let Some(hit) = inner.shaped.get(&key) {
            return Ok((key, hit));
        }
        let rich = parse(request.text, key.markup)?;
        let base = Color::rgba(
            byte(request.color[0]),
            byte(request.color[1]),
            byte(request.color[2]),
            byte(request.color[3]),
        );
        let style = TextStyle {
            color: base,
            ..TextStyle::new(family.name.clone(), px)
        };
        let options = LayoutOptions {
            max_width: request.max_width.map(|w| w.max(0.0)),
            align,
            language: inner.language.clone(),
            ..LayoutOptions::default()
        };
        let layout = inner
            .library
            .layout(&rich, &style, &options)
            .map_err(text_error)?;
        let line_height = first_line_height(inner, &layout, &family.name, px);
        let shaped = Arc::new(Shaped::new(
            layout,
            line_height,
            key.markup,
            base,
            request.color,
        ));
        inner.shaped.insert(key.clone(), shaped.clone());
        Ok((key, shaped))
    }

    /// Check a request and resolve its family, pixel size and shaping cache key.
    fn request_key(
        &self,
        request: &UiTextRequest<'_>,
        align: TextAlign,
    ) -> Result<(&Family, f32, Key)> {
        if request.text.len() > MAX_REQUEST_BYTES
            || !request.scale.is_finite()
            || request.scale <= 0.0
            || request.max_width.is_some_and(|w| !w.is_finite())
        {
            return Err(Error::new(
                "ui.text.invalid",
                "Invalid text geometry parameters",
            ));
        }
        let family = self
            .family(request.font)
            .ok_or_else(|| Error::new("render.font.unknown", request.font))?;
        let px = clamp_px(family.size * request.scale);
        let markup = request.kind == UiTextKind::Markup;
        let key = Key {
            sdf: false,
            text: request.text.to_owned(),
            markup,
            family: normalize(&family.name),
            px: px.to_bits(),
            color: request.color.map(f32::to_bits),
            width: request.max_width.map(f32::to_bits),
            align: align as u8,
        };
        Ok((family, px, key))
    }
}

/// Height of the first laid-out line, or of the family's face metrics when the
/// layout has none.
fn first_line_height(inner: &Inner, layout: &TextLayout, family: &str, px: f32) -> f32 {
    layout
        .lines
        .first()
        .map(|l| l.height)
        .filter(|h| *h > 0.0)
        .unwrap_or_else(|| {
            inner
                .library
                .match_face(family, 400, FontStyle::Normal)
                .and_then(|m| inner.library.face_metrics(m.face))
                .map(|m| m.scaled(px))
                .map_or(px, |m| m.ascent + m.descent + m.line_gap)
        })
}

/// Caret stops at every grapheme boundary of plain text.
fn caret_stops(layout: &TextLayout, line_height: f32) -> Vec<UiCaretStop> {
    let end = layout.laid_out_end();
    let mut stops = Vec::new();
    let mut index = 0;
    loop {
        let r = layout.caret_rect(index);
        stops.push(UiCaretStop {
            index: index as u32,
            x: r.x,
            y: r.y,
            height: if r.height > 0.0 {
                r.height
            } else {
                line_height
            },
        });
        let next = layout.move_caret(index, CaretMove::NextGrapheme);
        if next <= index || next > end {
            break;
        }
        index = next;
    }
    stops
}

/// Widest unbreakable run: segments between UAX #14 opportunities, measured
/// along the line they sit on (a segment that wrapped is breakable, so skipped).
fn min_content(layout: &TextLayout) -> f32 {
    let end = layout.laid_out_end();
    let text = &layout.text()[..end];
    let mut widest = 0.0_f32;
    let mut start = 0;
    for (index, _) in unicode_linebreak::linebreaks(text) {
        let segment = text[start..index].trim_end();
        if !segment.is_empty() {
            let last = start + segment.len();
            if layout.line_of(start) == layout.line_of(last) {
                let (a, b) = (layout.caret_rect(start).x, layout.caret_rect(last).x);
                widest = widest.max((b - a).abs());
            }
        }
        start = index;
    }
    widest
}

#[derive(Debug)]
pub(super) struct LayoutGeometry(Arc<TextLayout>);

impl UiTextGeometry for LayoutGeometry {
    fn caret_rect(&self, index: usize) -> Rect {
        rect(self.0.caret_rect(index))
    }
    fn selection_rects(&self, start: usize, end: usize) -> Vec<Rect> {
        self.0
            .selection_rects(start..end)
            .into_iter()
            .map(rect)
            .collect()
    }
    fn hit_test(&self, point: [f32; 2]) -> usize {
        self.0.hit_test(Vec2::new(point[0], point[1]))
    }
    fn move_vertical(&self, index: usize, down: bool) -> usize {
        let movement = if down {
            CaretMove::LineDown { x: None }
        } else {
            CaretMove::LineUp { x: None }
        };
        self.0.move_caret(index, movement)
    }
}
