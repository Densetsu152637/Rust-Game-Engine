//! The versioned, validated map document and its conversion to and from [`Tilemap`].
use super::{
    CHUNK_CELLS, CHUNK_SIZE, CellRect, MAX_CHUNKS_PER_LAYER, MAX_LAYERS, TILEMAP_VERSION, Tilemap,
};
use crate::error::{Error, Result};
use crate::tileset::{MAX_TILE_ID, Tileset};
use serde::{Deserialize, Serialize};

impl Tilemap {
    /// Serializable form.
    pub fn to_document(&self) -> TilemapDocument {
        TilemapDocument {
            version: TILEMAP_VERSION,
            bounds: self.bounds,
            layers: self
                .layers
                .iter()
                .map(|l| LayerDocument {
                    name: l.name.clone(),
                    z_order: l.z_order,
                    visible: l.visible,
                    opacity: l.opacity,
                    chunks: l
                        .chunks
                        .iter()
                        .map(|(key, chunk)| ChunkDocument {
                            x: key[0],
                            y: key[1],
                            tiles: chunk
                                .cells
                                .iter()
                                .map(|c| c.tile | (u32::from(c.flags) << 24))
                                .collect(),
                        })
                        .collect(),
                })
                .collect(),
        }
    }
    /// Validates `doc`; with a tileset, rule tiles resolve immediately and unknown tile ids are
    /// rejected.
    ///
    /// # Errors
    ///
    /// [`Error::InvalidMap`] for a broken format rule, plus the errors of [`Tilemap::new`]
    /// (bounds), [`Tilemap::add_layer`] (layer names) and painting ([`Error::Bounds`],
    /// [`Error::Tile`], [`Error::Capacity`]) for the cells it loads.
    pub fn from_document(doc: &TilemapDocument, tileset: Option<&Tileset>) -> Result<Self> {
        let bad = |m: &str| Error::InvalidMap(m.to_string());
        if doc.version != TILEMAP_VERSION {
            return Err(bad("unsupported tilemap version"));
        }
        if doc.layers.len() > MAX_LAYERS {
            return Err(bad("too many layers"));
        }
        let mut map = Self::new(doc.bounds)?;
        map.layers.clear();
        for layer_doc in &doc.layers {
            if !(0.0..=1.0).contains(&layer_doc.opacity) {
                return Err(bad("opacity must be within 0..=1"));
            }
            let layer = map.add_layer(&layer_doc.name)?;
            layer.z_order = layer_doc.z_order;
            layer.visible = layer_doc.visible;
            layer.opacity = layer_doc.opacity;
            if layer_doc.chunks.len() > MAX_CHUNKS_PER_LAYER {
                return Err(bad("too many chunks"));
            }
            for chunk in &layer_doc.chunks {
                if chunk.tiles.len() != CHUNK_CELLS {
                    return Err(bad("each chunk needs exactly 256 tiles"));
                }
                for (i, packed) in chunk.tiles.iter().enumerate() {
                    let tile = packed & MAX_TILE_ID;
                    let flags = (packed >> 24) as u8;
                    if tile == 0 {
                        if *packed != 0 {
                            return Err(bad("empty cells must be zero"));
                        }
                        continue;
                    }
                    let i = i as i32;
                    let cell = [
                        chunk
                            .x
                            .checked_mul(CHUNK_SIZE)
                            .ok_or_else(|| bad("chunk overflow"))?
                            + i % CHUNK_SIZE,
                        chunk
                            .y
                            .checked_mul(CHUNK_SIZE)
                            .ok_or_else(|| bad("chunk overflow"))?
                            + i / CHUNK_SIZE,
                    ];
                    layer.check(cell, tile, flags)?;
                    layer.check_known(tile, tileset)?;
                    if layer.get(cell).tile != 0 {
                        return Err(bad("duplicate chunk"));
                    }
                    layer.write(cell, tile, flags)?;
                }
            }
            layer.refresh_all(tileset);
        }
        Ok(map)
    }
    /// Parses and validates a map JSON file (at most 16 MiB).
    ///
    /// # Errors
    ///
    /// [`Error::InvalidMap`] for an oversized file, [`Error::MalformedMap`] for JSON that does
    /// not match the format, and the errors of [`Tilemap::from_document`].
    pub fn from_json(bytes: &[u8], tileset: Option<&Tileset>) -> Result<Self> {
        if bytes.len() > 16 * 1024 * 1024 {
            return Err(Error::InvalidMap("document exceeds 16 MiB".into()));
        }
        let doc: TilemapDocument =
            serde_json::from_slice(bytes).map_err(|e| Error::MalformedMap(e.to_string()))?;
        Self::from_document(&doc, tileset)
    }
    /// Pretty JSON for the document.
    ///
    /// # Panics
    ///
    /// Never in practice: a map document is plain data, which always serializes.
    pub fn to_json(&self) -> String {
        #[allow(clippy::expect_used)] // Invariant: plain data always serializes.
        serde_json::to_string_pretty(&self.to_document()).expect("tilemap documents serialize")
    }
}

fn yes() -> bool {
    true
}
fn one() -> f32 {
    1.0
}
/// Serialized layer.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LayerDocument {
    /// Unique layer name.
    pub name: String,
    /// Draw order.
    #[serde(default)]
    pub z_order: i32,
    /// Visibility.
    #[serde(default = "yes")]
    pub visible: bool,
    /// Opacity `0..=1`.
    #[serde(default = "one")]
    pub opacity: f32,
    /// Non-empty chunks.
    #[serde(default)]
    pub chunks: Vec<ChunkDocument>,
}
/// Serialized chunk: 256 packed entries (`tile | flags << 24`), row-major from the bottom-left.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChunkDocument {
    /// Chunk x.
    pub x: i32,
    /// Chunk y.
    pub y: i32,
    /// Packed cells.
    pub tiles: Vec<u32>,
}
/// Serialized tile map (`version` 1).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TilemapDocument {
    /// Format version; must be 1.
    pub version: u32,
    /// Cell bounds.
    #[serde(default)]
    pub bounds: CellRect,
    /// Layers in creation order.
    pub layers: Vec<LayerDocument>,
}
impl Default for TilemapDocument {
    /// The document of `Tilemap::new(CellRect::default())`: default bounds and one empty
    /// `ground` layer.
    fn default() -> Self {
        Self {
            version: TILEMAP_VERSION,
            bounds: CellRect::default(),
            layers: vec![LayerDocument {
                name: "ground".into(),
                z_order: 0,
                visible: true,
                opacity: 1.0,
                chunks: Vec::new(),
            }],
        }
    }
}
