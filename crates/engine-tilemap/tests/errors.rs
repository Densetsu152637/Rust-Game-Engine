//! Pins every `Error` variant to an input that reaches its code path, together with the
//! stable code it reports.
use engine_tilemap::geometry::chunk_geometry;
use engine_tilemap::*;

fn plain_tile(id: TileId) -> TileDef {
    TileDef {
        id,
        name: String::new(),
        source: [0, 0, 16, 16],
        collision: CollisionKind::Full,
        properties: Default::default(),
    }
}

fn document() -> TilesetDocument {
    let mut doc = TilesetDocument::new("errors", "atlas", [16, 16]);
    doc.tiles = vec![plain_tile(1)];
    doc
}

fn map() -> Tilemap {
    Tilemap::new(CellRect::new([0, 0], [32, 32])).unwrap()
}

#[test]
fn cell_outside_the_bounds_is_bounds() {
    let mut map = map();
    let layer = map.layer_mut("ground").unwrap();
    let error = layer.set([40, 0], 1, 0, None).unwrap_err();
    assert!(matches!(error, Error::Bounds(_)), "{error}");
    assert_eq!(error.code(), "tilemap.bounds");
    // Empty map bounds are rejected the same way.
    let empty = Tilemap::new(CellRect::new([0, 0], [0, 8])).err().unwrap();
    assert!(matches!(empty, Error::Bounds(_)), "{empty}");
    // A corner at i32::MIN is out of range; its magnitude must not overflow the check.
    let extreme = Tilemap::new(CellRect::new([i32::MIN, 0], [i32::MIN + 8, 8]))
        .err()
        .unwrap();
    assert!(matches!(extreme, Error::Bounds(_)), "{extreme}");
}

#[test]
fn tile_id_out_of_range_or_unknown_is_tile() {
    let mut map = map();
    let layer = map.layer_mut("ground").unwrap();
    let error = layer.set([0, 0], MAX_TILE_ID + 1, 0, None).unwrap_err();
    assert!(matches!(error, Error::Tile(_)), "{error}");
    assert_eq!(error.code(), "tilemap.tile");
    let tileset = Tileset::from_document(document()).unwrap();
    let unknown = layer.set([0, 0], 2, 0, Some(&tileset)).unwrap_err();
    assert!(matches!(unknown, Error::Tile(_)), "{unknown}");
}

#[test]
fn chunk_cap_is_capacity() {
    let mut map = Tilemap::new(CellRect::new([0, 0], [65_536, 1_024])).unwrap();
    let layer = map.layer_mut("ground").unwrap();
    // One cell per chunk; chunk number MAX_CHUNKS_PER_LAYER (0-based) is one too many.
    let columns = 65_536 / CHUNK_SIZE;
    let mut error = None;
    for index in 0..=MAX_CHUNKS_PER_LAYER as i32 {
        let cell = [index % columns * CHUNK_SIZE, index / columns * CHUNK_SIZE];
        if let Err(e) = layer.set(cell, 1, 0, None) {
            error = Some((index, e));
            break;
        }
    }
    let (index, error) = error.expect("the chunk cap is reached");
    assert_eq!(index, MAX_CHUNKS_PER_LAYER as i32);
    assert!(matches!(error, Error::Capacity(_)), "{error}");
    assert_eq!(error.code(), "tilemap.capacity");
}

#[test]
fn empty_fill_rectangle_is_fill_not_capacity() {
    let mut map = map();
    let layer = map.layer_mut("ground").unwrap();
    let error = layer
        .fill_rect(CellRect::new([4, 4], [4, 8]), 1, 0, None)
        .unwrap_err();
    assert!(matches!(error, Error::Fill(_)), "{error}");
    assert_eq!(error.code(), "tilemap.fill");
    let seed = layer
        .flood_fill([10, 10], 1, 0, Some(CellRect::new([0, 0], [4, 4])), None)
        .unwrap_err();
    assert!(matches!(seed, Error::Fill(_)), "{seed}");
}

#[test]
fn zero_texture_size_is_geometry() {
    let map = map();
    let tileset = Tileset::from_document(document()).unwrap();
    let layer = map.layer("ground").unwrap();
    let error = chunk_geometry(layer, [0, 0], &tileset, [1.0, 1.0], [0, 16]).unwrap_err();
    assert!(matches!(error, Error::Geometry(_)), "{error}");
    assert_eq!(error.code(), "tilemap.geometry");
}

#[test]
fn empty_or_taken_layer_name_is_layer() {
    let mut map = map();
    let empty = map.add_layer("").err().unwrap();
    assert!(matches!(empty, Error::Layer(_)), "{empty}");
    assert_eq!(empty.code(), "tilemap.layer");
    let taken = map.add_layer("ground").err().unwrap();
    assert!(matches!(taken, Error::Layer(_)), "{taken}");
}

#[test]
fn unsupported_map_version_is_invalid_map() {
    let doc = TilemapDocument {
        version: 2,
        ..TilemapDocument::default()
    };
    let error = Tilemap::from_document(&doc, None).err().unwrap();
    assert!(matches!(error, Error::InvalidMap(_)), "{error}");
    assert_eq!(error.code(), "tilemap.invalid");
}

#[test]
fn map_json_syntax_error_is_malformed_map() {
    let error = Tilemap::from_json(b"{ not json", None).err().unwrap();
    assert!(matches!(error, Error::MalformedMap(_)), "{error}");
    assert_eq!(error.code(), "tilemap.malformed");
}

#[test]
fn unsupported_tileset_version_is_invalid_tileset() {
    let doc = TilesetDocument {
        version: 2,
        ..document()
    };
    let error = Tileset::from_document(doc).unwrap_err();
    assert!(matches!(error, Error::InvalidTileset(_)), "{error}");
    assert_eq!(error.code(), "tileset.invalid");
    // An empty texture id is invalid input, not a capacity problem.
    let doc = TilesetDocument {
        texture: String::new(),
        ..document()
    };
    let empty = Tileset::from_document(doc).unwrap_err();
    assert!(matches!(empty, Error::InvalidTileset(_)), "{empty}");
}

#[test]
fn tileset_json_syntax_error_is_malformed_tileset() {
    let error = Tileset::from_json(b"[1, 2").unwrap_err();
    assert!(matches!(error, Error::MalformedTileset(_)), "{error}");
    assert_eq!(error.code(), "tileset.malformed");
}

#[test]
fn rule_tile_with_non_concrete_default_is_invalid_rule() {
    let mut doc = document();
    doc.rule_tiles = vec![RuleTile::new(100, "rule", 99)];
    let error = Tileset::from_document(doc).unwrap_err();
    assert!(matches!(error, Error::InvalidRule(_)), "{error}");
    assert_eq!(error.code(), "tileset.rule");
}

#[test]
fn atlas_rectangle_past_the_texture_is_texture() {
    let tileset = Tileset::from_document(document()).unwrap();
    let error = tileset.validate_texture(8, 8).unwrap_err();
    assert!(matches!(error, Error::Texture(_)), "{error}");
    assert_eq!(error.code(), "tileset.texture");
    assert!(tileset.validate_texture(16, 16).is_ok());
}
