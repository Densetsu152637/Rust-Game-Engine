//! Glyph quads of shaped text from the coverage or SDF atlas, and the
//! [`UiTextBackend`] implementation that returns them.
use super::{
    EngineTextBackend, Inner,
    cache::{Key, Laid, Pages},
    rect,
    shape::Shaped,
};
use crate::{
    Result,
    content::{FontAtlasMode, Texture},
    ui_tree::{
        UiGlyphQuad, UiTextBackend, UiTextLayout, UiTextMetrics, UiTextRequest, markup::text_error,
    },
};
use engine_text::{AtlasConfig, GlyphQuad, TextAlign, build_quads};
use glam::Vec2;
use std::sync::{Arc, atomic::Ordering};

/// Shaped text placed in layout pixels (y down), for callers that transform it
/// themselves (world-space text).
pub(crate) struct PlacedText {
    /// Glyph quads in layout pixels.
    pub quads: Vec<GlyphQuad>,
    /// Current atlas page snapshots; `GlyphQuad::page` indexes them.
    pub pages: Vec<Arc<Texture>>,
    /// `pages` are SDF pages (distance in alpha).
    pub sdf: bool,
    /// Union of the visible line boxes.
    pub bounds: engine_text::Rect,
}

impl EngineTextBackend {
    /// Shape (cached) and rasterise (cached) a request into the coverage
    /// atlas, or into the SDF atlas when `sdf`: the shaped layout, its atlas
    /// quads and the current page snapshots.
    pub(super) fn place(
        &self,
        inner: &mut Inner,
        request: &UiTextRequest<'_>,
        align: TextAlign,
        sdf: bool,
    ) -> Result<(Arc<Shaped>, Arc<Laid>)> {
        let (shaped_key, shaped) = self.shape(inner, request, align)?;
        let key = Key { sdf, ..shaped_key };
        if let Some(laid) = inner.laid.get(&key)
            && inner.pages(sdf).is_current(&laid)
        {
            return Ok((shaped, laid));
        }
        let built;
        {
            // `build_quads` needs the library and the atlas at once.
            let Inner {
                library,
                coverage,
                sdf: sdf_pages,
                uploads,
                ..
            } = &mut *inner;
            let pages = if sdf {
                match sdf_pages {
                    Some(pages) => pages,
                    None => sdf_pages.insert(Pages::new(AtlasConfig::sdf())?),
                }
            } else {
                coverage
            };
            built = build_quads(&shaped.layout, library, &mut pages.atlas, Vec2::ZERO);
            *uploads += pages.sync();
        }
        let quads = built.map_err(text_error)?;
        let mut pages: Vec<(u32, u64)> = vec![];
        for quad in &quads {
            if !pages.iter().any(|(p, _)| *p == quad.page)
                && let Some(page) = inner.pages(sdf).atlas.pages().get(quad.page as usize)
            {
                pages.push((quad.page, page.generation()));
            }
        }
        let laid = Arc::new(Laid { quads, pages });
        inner.laid.insert(key, laid.clone());
        Ok((shaped, laid))
    }

    /// Lay out `request` with `align` and return quads in layout pixels, for
    /// callers that place the text themselves (world-space text). The font
    /// size is `request.scale` times the family's pixel size. With `sdf` the
    /// quads and pages come from the SDF atlas.
    pub(crate) fn place_text(
        &self,
        request: &UiTextRequest<'_>,
        align: TextAlign,
        sdf: bool,
    ) -> Result<PlacedText> {
        let mut inner = self.lock();
        let (shaped, laid) = self.place(&mut inner, request, align, sdf)?;
        if sdf {
            self.sdf_gpu_layouts.fetch_add(1, Ordering::Relaxed);
        }
        Ok(PlacedText {
            quads: laid.quads.clone(),
            pages: inner.pages(sdf).textures(),
            sdf,
            bounds: shaped.layout.bounds,
        })
    }
}

impl UiTextBackend for EngineTextBackend {
    fn measure(&self, request: &UiTextRequest<'_>) -> Result<UiTextMetrics> {
        let mut inner = self.lock();
        Ok(self.shape(&mut inner, request, TextAlign::Start)?.1.metrics)
    }

    fn layout(&self, request: &UiTextRequest<'_>) -> Result<UiTextLayout> {
        let mut inner = self.lock();
        let sdf = self.sdf_output.load(Ordering::Relaxed)
            && self
                .family(request.font)
                .is_some_and(|f| f.atlas == FontAtlasMode::Sdf);
        let (shaped, laid) = self.place(&mut inner, request, TextAlign::Start, sdf)?;
        if sdf {
            self.sdf_gpu_layouts.fetch_add(1, Ordering::Relaxed);
        }
        let glyphs = laid
            .quads
            .iter()
            .map(|q| UiGlyphQuad {
                rect: rect(q.rect),
                uv: [q.uv.u0, q.uv.v0, q.uv.u1, q.uv.v1],
                color: if q.color == shaped.base {
                    shaped.base_color
                } else {
                    q.color.to_f32()
                },
                page: q.page,
            })
            .collect();
        Ok(UiTextLayout {
            metrics: shaped.metrics,
            glyphs,
            pages: inner.pages(sdf).textures(),
            sdf,
            carets: shaped.carets.clone(),
            links: shaped.links.clone(),
            images: shaped.images.clone(),
            geometry: Some(shaped.geometry.clone()),
        })
    }

    fn begin_frame(&self) {
        EngineTextBackend::begin_frame(self);
    }

    fn set_sdf_output(&self, enabled: bool) {
        self.sdf_output.store(enabled, Ordering::Relaxed);
    }
}
