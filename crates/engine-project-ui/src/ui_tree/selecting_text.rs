//! The runtime's text backend: the shaping engine for `font_face` families, the bitmap
//! backend for every other font key.
use super::*;
use crate::content::{FontAtlas, Texture};
use std::{collections::BTreeMap, sync::Arc};

/// The runtime's backend: a font key that resolves to a `font_face` family
/// (see [`EngineTextBackend::resolves`]) uses the shaping engine, any other key
/// uses the bitmap font of that name. Without an engine every key is bitmap.
#[derive(Clone, Copy)]
pub struct SelectingTextBackend<'a> {
    /// The `engine-text` backend, if there is one.
    pub engine: Option<&'a EngineTextBackend>,
    /// The bitmap font backend.
    pub bitmap: BitmapTextBackend<'a>,
}

impl<'a> SelectingTextBackend<'a> {
    /// A backend over `engine` when present, with the bitmap fonts of `fonts` and `textures`.
    pub fn new(
        engine: Option<&'a EngineTextBackend>,
        fonts: &'a BTreeMap<String, FontAtlas>,
        textures: &'a BTreeMap<String, Arc<Texture>>,
    ) -> Self {
        Self {
            engine,
            bitmap: BitmapTextBackend::new(fonts, textures),
        }
    }

    /// Whether `font` is drawn by the shaping engine.
    pub fn uses_engine(&self, font: &str) -> bool {
        self.engine.is_some_and(|e| e.resolves(font))
    }

    fn pick(&self, font: &str) -> Option<&'a EngineTextBackend> {
        self.engine.filter(|e| e.resolves(font))
    }
}

impl UiTextBackend for SelectingTextBackend<'_> {
    fn measure(&self, request: &UiTextRequest<'_>) -> Result<UiTextMetrics> {
        match self.pick(request.font) {
            Some(engine) => engine.measure(request),
            None => self.bitmap.measure(request),
        }
    }
    fn layout(&self, request: &UiTextRequest<'_>) -> Result<UiTextLayout> {
        match self.pick(request.font) {
            Some(engine) => engine.layout(request),
            None => self.bitmap.layout(request),
        }
    }
    fn begin_frame(&self) {
        if let Some(engine) = self.engine {
            engine.begin_frame();
        }
    }
    fn set_sdf_output(&self, enabled: bool) {
        if let Some(engine) = self.engine {
            UiTextBackend::set_sdf_output(engine, enabled);
        }
    }
}
