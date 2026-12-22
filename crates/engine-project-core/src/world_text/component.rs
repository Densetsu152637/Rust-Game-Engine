//! The authored `engine.WorldText` component.
use crate::{
    ComponentDescriptor, Error, Result, content::FontAtlasMode, ui_tree::markup::validate_markup,
};
use bevy_ecs::prelude::Component;
use engine_text::TextAlign;
use serde::{Deserialize, Serialize};
use serde_json::json;

/// Component name of [`WorldText`].
pub const WORLD_TEXT_COMPONENT: &str = "engine.WorldText";
/// Longest `text` in bytes.
pub const MAX_WORLD_TEXT: usize = 4096;
/// Raster densities and pixel sizes stay within `engine-text`'s size limits.
const MIN_PIXELS: f32 = 1.0;
const MAX_PIXELS: f32 = 512.0;

/// Horizontal alignment inside the text box (`maxWidth`, or the widest line).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorldTextAlign {
    /// Left for left-to-right paragraphs, right for right-to-left ones.
    #[default]
    Start,
    /// Aligned to the end.
    End,
    /// Aligned left.
    Left,
    /// Aligned right.
    Right,
    /// Centred.
    Center,
}

impl WorldTextAlign {
    /// The `engine-text` alignment.
    #[doc(hidden)]
    pub fn engine(self) -> TextAlign {
        match self {
            Self::Start => TextAlign::Start,
            Self::End => TextAlign::End,
            Self::Left => TextAlign::Left,
            Self::Right => TextAlign::Right,
            Self::Center => TextAlign::Center,
        }
    }
}

/// Text placed in the world. Requires `Transform`; sized in world units.
#[derive(Component, Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields, rename_all = "camelCase")]
pub struct WorldText {
    /// Format version.
    pub version: u32,
    /// The text.
    pub text: String,
    /// Interpret `text` as rich-text markup (`[b]`, `[color=#f00]`, `[link=id]`, ...).
    pub markup: bool,
    /// Font family key: a `font_face` asset ID or `font_config` family; empty
    /// selects the configured default family.
    pub font: String,
    /// Height of one em in world units.
    pub size: f32,
    /// Straight-alpha RGBA in 0..=1 (markup may override per glyph).
    pub color: [f32; 4],
    /// Line alignment.
    pub align: WorldTextAlign,
    /// Wrap width in world units; absent never wraps.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_width: Option<f32>,
    /// Ignore the entity's rotation so the text stays upright on screen.
    pub billboard: bool,
    /// Raster density in pixels per world unit; `size * pixelsPerUnit` is the
    /// rasterised pixel size (1..=512).
    pub pixels_per_unit: f32,
    /// The point of the text box placed at the entity origin: `[0, 0]` top-left,
    /// `[0.5, 0.5]` centre, `[1, 1]` bottom-right.
    pub anchor: [f32; 2],
    /// Requested glyph atlas. `sdf` is drawn from an SDF atlas by the
    /// `ui.world` render feature in `Camera3D` scenes; otherwise (no feature,
    /// no 3D camera) it is served by a coverage atlas.
    pub atlas: FontAtlasMode,
    /// Draw layer.
    pub layer: i32,
    /// Whether the text is drawn.
    pub visible: bool,
}

impl Default for WorldText {
    fn default() -> Self {
        Self {
            version: 1,
            text: String::new(),
            markup: false,
            font: String::new(),
            size: 1.0,
            color: [1.0; 4],
            align: WorldTextAlign::Start,
            max_width: None,
            billboard: false,
            pixels_per_unit: 32.0,
            anchor: [0.5, 0.5],
            atlas: FontAtlasMode::Coverage,
            layer: 0,
            visible: true,
        }
    }
}

fn invalid(message: impl Into<String>) -> Error {
    Error::new("world_text.invalid", message)
}

impl WorldText {
    /// Checks the text and layout settings.
    ///
    /// # Errors
    /// Returns `world_text.invalid` when a field is invalid.
    pub fn validate(&self) -> Result<()> {
        if self.version != 1 {
            return Err(invalid("Unsupported WorldText version"));
        }
        if self.text.len() > MAX_WORLD_TEXT || self.font.len() > 128 {
            return Err(invalid("text is at most 4096 bytes and font at most 128"));
        }
        if !(self.size.is_finite() && (0.001..=1000.0).contains(&self.size)) {
            return Err(invalid("size must be within 0.001..=1000 world units"));
        }
        if !(self.pixels_per_unit.is_finite()
            && (MIN_PIXELS..=MAX_PIXELS).contains(&self.pixels_per_unit))
        {
            return Err(invalid("pixelsPerUnit must be within 1..=512"));
        }
        let pixels = self.size * self.pixels_per_unit;
        if !(MIN_PIXELS..=MAX_PIXELS).contains(&pixels) {
            return Err(invalid(
                "size * pixelsPerUnit (the rasterised pixel size) must be within 1..=512",
            ));
        }
        if self
            .color
            .iter()
            .any(|c| !(c.is_finite() && (0.0..=1.0).contains(c)))
            || self
                .anchor
                .iter()
                .any(|a| !(a.is_finite() && (0.0..=1.0).contains(a)))
        {
            return Err(invalid("color and anchor components must be within 0..=1"));
        }
        if self
            .max_width
            .is_some_and(|w| !(w.is_finite() && (0.001..=1.0e6).contains(&w)))
        {
            return Err(invalid("maxWidth must be within 0.001..=1000000"));
        }
        if self.markup {
            validate_markup(&self.text)?;
        }
        Ok(())
    }
}

/// Authoring metadata for MCP `component_set`, scene documents and the editor.
///
/// # Panics
/// Only if a built-in default value failed to serialize, a programming error.
#[allow(clippy::expect_used)] // Invariant: built-in default values always serialize.
pub fn descriptor() -> ComponentDescriptor {
    let unit = json!({"type":"number","minimum":0,"maximum":1});
    let array = |items: serde_json::Value, count: usize| json!({"type":"array","items":items,"minItems":count,"maxItems":count});
    ComponentDescriptor {
        name: WORLD_TEXT_COMPONENT.into(),
        version: 1,
        schema: json!({"type":"object","additionalProperties":false,"properties":{
            "version":{"type":"integer","enum":[1]},
            "text":{"type":"string","maxLength":MAX_WORLD_TEXT},
            "markup":{"type":"boolean"},
            "font":{"type":"string","maxLength":128},
            "size":{"type":"number","minimum":0.001,"maximum":1000},
            "color":array(unit.clone(), 4),
            "align":{"type":"string","enum":["start","end","left","right","center"]},
            "maxWidth":{"type":"number","minimum":0.001,"maximum":1.0e6},
            "billboard":{"type":"boolean"},
            "pixelsPerUnit":{"type":"number","minimum":1,"maximum":512},
            "anchor":array(unit, 2),
            "atlas":{"type":"string","enum":["coverage","sdf"]},
            "layer":{"type":"integer","minimum":i32::MIN,"maximum":i32::MAX},
            "visible":{"type":"boolean"}
        }}),
        defaults: serde_json::to_value(WorldText::default()).expect("defaults serialize"),
        requires: vec!["Transform".into()],
        entity_references: vec![],
        data_only: false,
    }
}
