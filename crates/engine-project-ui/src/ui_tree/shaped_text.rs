//! [`EngineTextBackend`]: the shaping [`UiTextBackend`] over `engine-text`
//! (TrueType/OpenType faces, fallback chains, bidirectional text, rich-text
//! markup, caret geometry and glyph atlases).
//!
//! Font selection: `UiStyle::font` names a logical family, which is the asset
//! ID of a `font_face` asset unless a `font_config` asset groups several files
//! under one family. A key that resolves here is drawn by this backend; any
//! other key falls through to the bitmap fonts (see [`SelectingTextBackend`]).
//!
//! Atlas pages are CPU `Arc<Texture>` snapshots. A page's snapshot is
//! re-published only when the atlas reports it dirty, so the renderer (which
//! keys uploads on `Arc` identity) uploads a page once per change, not per frame.
#![deny(clippy::too_many_lines)]
use super::gpu::UiGpuQueue;
use super::markup::text_error;
use super::*;
use crate::content::{
    DEFAULT_FONT_SIZE, FONT_SIZE_RANGE, FontAtlasMode, FontConfig, FontFace, FontFamilySettings,
};
use cache::{Laid, Pages, RequestCache};
use engine_text::{AtlasConfig, FallbackConfig, FontLibrary};
use shape::Shaped;
use std::{
    collections::BTreeMap,
    sync::{
        Arc, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicBool, AtomicU64},
    },
};

mod cache;
mod place;
mod shape;
mod status;

pub(crate) use place::PlacedText;
pub use status::{SdfPathStatus, TextRenderState, TextRenderStatus, UiTextStats};

/// Longest text one request may carry (matches the bitmap backend).
const MAX_REQUEST_BYTES: usize = 65_536;

#[derive(Clone, Debug)]
struct Family {
    name: String,
    size: f32,
    atlas: FontAtlasMode,
}

struct Inner {
    library: FontLibrary,
    /// Exact-size coverage pages (crisp screen text).
    coverage: Pages,
    /// Signed-distance pages, created when SDF text is first laid out.
    sdf: Option<Pages>,
    language: Option<String>,
    shaped: RequestCache<Arc<Shaped>>,
    laid: RequestCache<Arc<Laid>>,
    uploads: u64,
}

impl Inner {
    fn clear_caches(&mut self) {
        self.shaped.clear();
        self.laid.clear();
    }

    fn pages(&self, sdf: bool) -> &Pages {
        match (&self.sdf, sdf) {
            (Some(pages), true) => pages,
            _ => &self.coverage,
        }
    }
}

/// Shaping text backend over `engine-text`.
pub struct EngineTextBackend {
    families: BTreeMap<String, Family>,
    default_family: Option<String>,
    sdf_requests: AtomicU64,
    sdf_gpu_layouts: AtomicU64,
    /// Screen layouts of SDF families return SDF pages (set by the draw
    /// extraction that hands them to `ui.sdf_text`).
    sdf_output: AtomicBool,
    /// The UI GPU queue, once attached by the runtime (status only).
    gpu: Mutex<Option<UiGpuQueue>>,
    inner: Mutex<Inner>,
}

impl std::fmt::Debug for EngineTextBackend {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EngineTextBackend")
            .field("families", &self.families.keys().collect::<Vec<_>>())
            .finish_non_exhaustive()
    }
}

fn normalize(name: &str) -> String {
    name.trim().to_lowercase()
}

fn rect(r: engine_text::Rect) -> Rect {
    Rect {
        x: r.x,
        y: r.y,
        width: r.width,
        height: r.height,
    }
}

impl EngineTextBackend {
    /// An empty backend; add fonts with [`Self::register_font`].
    ///
    /// # Errors
    ///
    /// `atlas` is not a valid atlas configuration.
    pub fn new(atlas: AtlasConfig) -> Result<Self> {
        Ok(Self {
            families: BTreeMap::new(),
            default_family: None,
            sdf_requests: AtomicU64::new(0),
            sdf_gpu_layouts: AtomicU64::new(0),
            sdf_output: AtomicBool::new(false),
            gpu: Mutex::new(None),
            inner: Mutex::new(Inner {
                library: FontLibrary::new(),
                coverage: Pages::new(atlas)?,
                sdf: None,
                language: None,
                shaped: RequestCache::new(),
                laid: RequestCache::new(),
                uploads: 0,
            }),
        })
    }

    /// Build from loaded `font_face` assets (asset ID to face) and the optional
    /// `font_config`.
    ///
    /// # Errors
    ///
    /// A face cannot be registered or the fallback configuration is rejected.
    pub fn from_content(
        faces: &BTreeMap<String, Arc<FontFace>>,
        config: &FontConfig,
    ) -> Result<Self> {
        let mut backend = Self::new(AtlasConfig::default())?;
        for (asset, face) in faces {
            let family = config.family_of(asset);
            let settings = config.family_settings(family);
            backend.register_font(
                face.bytes.clone(),
                family,
                FontFamilySettings {
                    size: Some(settings.size.unwrap_or(config.default_size)),
                    atlas: settings.atlas,
                },
            )?;
        }
        backend.set_fallback(config.fallback_config())?;
        if let Some(family) = &config.default_family {
            backend.set_default_family(Some(family));
        }
        Ok(backend)
    }

    /// Register a TTF/OTF/TTC file under the logical `family`. Several files may
    /// share a family (regular, bold, italic); the first registration fixes the
    /// family's settings.
    ///
    /// # Errors
    ///
    /// `text.input.size_out_of_range` for a family size outside 1..=512, or a `text.font.*`
    /// code when the font data is rejected.
    pub fn register_font(
        &mut self,
        bytes: impl Into<Arc<[u8]>>,
        family: &str,
        settings: FontFamilySettings,
    ) -> Result<()> {
        let size = settings.size.unwrap_or(DEFAULT_FONT_SIZE);
        if !(size.is_finite() && FONT_SIZE_RANGE.contains(&size)) {
            return Err(Error::new(
                "text.input.size_out_of_range",
                "Font family size must be within 1..=512 pixels",
            ));
        }
        self.lock()
            .library
            .load_font_as(bytes, family)
            .map_err(text_error)?;
        self.families
            .entry(normalize(family))
            .or_insert_with(|| Family {
                name: family.trim().to_owned(),
                size,
                atlas: settings.atlas,
            });
        Ok(())
    }

    /// Family used by nodes with an empty `style.font`.
    pub fn set_default_family(&mut self, family: Option<&str>) {
        self.default_family = family.map(normalize);
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Replace the fallback chains (the localization hook: per-language and
    /// per-script lists). Cached layouts are discarded.
    ///
    /// # Errors
    ///
    /// `text.font.fallback_limit` when the configuration has too many entries.
    pub fn set_fallback(&self, fallback: FallbackConfig) -> Result<()> {
        let mut inner = self.lock();
        inner.library.set_fallback(fallback).map_err(text_error)?;
        inner.clear_caches();
        Ok(())
    }

    /// The fallback font configuration.
    pub fn fallback(&self) -> FallbackConfig {
        self.lock().library.fallback().clone()
    }

    /// BCP 47 language of the text: selects shaping features and per-language
    /// fallback fonts. Cached layouts are discarded.
    pub fn set_language(&self, language: Option<&str>) {
        let mut inner = self.lock();
        inner.language = language.map(str::to_owned);
        inner.clear_caches();
    }

    /// Whether `font` (a `style.font` key) is drawn by this backend.
    pub fn resolves(&self, font: &str) -> bool {
        self.family(font).is_some()
    }

    /// Logical family names in registration-normalised form.
    pub fn families(&self) -> Vec<String> {
        self.families.values().map(|f| f.name.clone()).collect()
    }

    fn family(&self, font: &str) -> Option<&Family> {
        let key = if font.is_empty() {
            self.default_family.as_deref()?.to_owned()
        } else {
            normalize(font)
        };
        self.families.get(&key)
    }

    /// Cache and upload counters.
    pub fn stats(&self) -> UiTextStats {
        let inner = self.lock();
        let sdf = inner.sdf.as_ref();
        UiTextStats {
            texture_uploads: inner.uploads,
            atlas_pages: inner.coverage.atlas.pages().len()
                + sdf.map_or(0, |p| p.atlas.pages().len()),
            cached_glyphs: inner.coverage.atlas.cached_glyphs()
                + sdf.map_or(0, |p| p.atlas.cached_glyphs()),
            evictions: inner.coverage.atlas.evictions() + sdf.map_or(0, |p| p.atlas.evictions()),
            cached_layouts: inner.shaped.len(),
            families: self.families.len(),
            faces: inner.library.face_count(),
        }
    }

    /// Pixel size a request is drawn at.
    pub fn pixel_size(&self, font: &str, scale: f32) -> Option<f32> {
        self.family(font).map(|f| clamp_px(f.size * scale))
    }

    /// Whether `font` was configured for the SDF seam.
    pub fn wants_sdf(&self, font: &str) -> bool {
        self.family(font)
            .is_some_and(|f| f.atlas == FontAtlasMode::Sdf)
    }

    /// Must be called once per rendered frame before drawing: ages the glyph
    /// atlas so unused pages can be recycled.
    pub fn begin_frame(&self) {
        let mut inner = self.lock();
        inner.coverage.atlas.begin_frame();
        if let Some(sdf) = &mut inner.sdf {
            sdf.atlas.begin_frame();
        }
    }
}

/// Pixel size within what the text engine accepts. UI and text scale
/// multiply the family size and can leave the range; clamping keeps measuring
/// and drawing working at the nearest legal size.
fn clamp_px(px: f32) -> f32 {
    px.clamp(*FONT_SIZE_RANGE.start(), *FONT_SIZE_RANGE.end())
}
