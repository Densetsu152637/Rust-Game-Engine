//! Error type shared by every tilemap operation.

/// A tilemap or tileset failure. Each variant has a stable machine-readable [`code`]
/// (forwarded by `engine-project` and the MCP tools) and a human-readable [`message`]; the
/// `Display` form is `code: message`.
///
/// [`code`]: Error::code
/// [`message`]: Error::message
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    /// `tilemap.bounds`: a cell lies outside the map bounds, or map bounds are empty, over
    /// [`MAX_BOUNDS_EDGE`](crate::MAX_BOUNDS_EDGE) per edge or beyond +-1,000,000.
    #[error("tilemap.bounds: {0}")]
    Bounds(String),
    /// `tilemap.tile`: a tile id or orientation flags are out of range, or the id is not in
    /// the tileset.
    #[error("tilemap.tile: {0}")]
    Tile(String),
    /// `tilemap.capacity`: painting would create more than
    /// [`MAX_CHUNKS_PER_LAYER`](crate::MAX_CHUNKS_PER_LAYER) chunks in one layer.
    #[error("tilemap.capacity: {0}")]
    Capacity(String),
    /// `tilemap.fill`: a fill rectangle is empty, leaves the bounds or exceeds
    /// [`MAX_EDIT_CELLS`](crate::MAX_EDIT_CELLS), a flood-fill seed lies outside its limit, or
    /// a flood region exceeds [`MAX_EDIT_CELLS`](crate::MAX_EDIT_CELLS).
    #[error("tilemap.fill: {0}")]
    Fill(String),
    /// `tilemap.geometry`: geometry was requested for a non-positive texture or cell size.
    #[error("tilemap.geometry: {0}")]
    Geometry(String),
    /// `tilemap.layer`: a layer name is empty, too long or taken, the map already has
    /// [`MAX_LAYERS`](crate::MAX_LAYERS) layers, or a named layer does not exist.
    #[error("tilemap.layer: {0}")]
    Layer(String),
    /// `tilemap.invalid`: a map document breaks a format rule (version, limits, chunk shape,
    /// opacity, duplicate chunks) or exceeds 16 MiB.
    #[error("tilemap.invalid: {0}")]
    InvalidMap(String),
    /// `tilemap.malformed`: a map file is not valid JSON for the document format.
    #[error("tilemap.malformed: {0}")]
    MalformedMap(String),
    /// `tileset.invalid`: a tileset document breaks a format rule (version, names, sizes,
    /// limits, tile ids, collision shapes, properties) or exceeds 16 MiB.
    #[error("tileset.invalid: {0}")]
    InvalidTileset(String),
    /// `tileset.malformed`: a tileset file is not valid JSON for the document format.
    #[error("tileset.malformed: {0}")]
    MalformedTileset(String),
    /// `tileset.rule`: a rule tile has out-of-range fields or refers to a tile that is not
    /// concrete.
    #[error("tileset.rule: {0}")]
    InvalidRule(String),
    /// `tileset.texture`: an atlas rectangle does not fit the texture.
    #[error("tileset.texture: {0}")]
    Texture(String),
}

impl Error {
    /// Stable machine-readable code, such as `tilemap.bounds`.
    pub fn code(&self) -> &'static str {
        match self {
            Self::Bounds(_) => "tilemap.bounds",
            Self::Tile(_) => "tilemap.tile",
            Self::Capacity(_) => "tilemap.capacity",
            Self::Fill(_) => "tilemap.fill",
            Self::Geometry(_) => "tilemap.geometry",
            Self::Layer(_) => "tilemap.layer",
            Self::InvalidMap(_) => "tilemap.invalid",
            Self::MalformedMap(_) => "tilemap.malformed",
            Self::InvalidTileset(_) => "tileset.invalid",
            Self::MalformedTileset(_) => "tileset.malformed",
            Self::InvalidRule(_) => "tileset.rule",
            Self::Texture(_) => "tileset.texture",
        }
    }

    /// Description of the failure, without the code.
    pub fn message(&self) -> &str {
        match self {
            Self::Bounds(m)
            | Self::Tile(m)
            | Self::Capacity(m)
            | Self::Fill(m)
            | Self::Geometry(m)
            | Self::Layer(m)
            | Self::InvalidMap(m)
            | Self::MalformedMap(m)
            | Self::InvalidTileset(m)
            | Self::MalformedTileset(m)
            | Self::InvalidRule(m)
            | Self::Texture(m) => m,
        }
    }
}

/// Result alias for tilemap operations.
pub type Result<T> = std::result::Result<T, Error>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn display_is_code_then_message() {
        let error = Error::Fill("seed lies outside the fill limit".into());
        assert_eq!(error.code(), "tilemap.fill");
        assert_eq!(error.message(), "seed lies outside the fill limit");
        assert_eq!(
            error.to_string(),
            "tilemap.fill: seed lies outside the fill limit"
        );
    }
}
