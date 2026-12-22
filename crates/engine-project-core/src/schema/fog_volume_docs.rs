//! Schema documentation of the `FogVolume` component
//! (`crate::rendering3d::FogVolume`).
use super::docs::ComponentDoc;
use serde_json::{Value, json};

fn shape() -> Value {
    let metres = || json!({"type": "number", "minimum": 0.01, "maximum": 100_000});
    json!({"oneOf": [
            {"type": "object", "properties": {"type": {"const": "box"},
                "size": {"type": "array", "items": metres(), "minItems": 3, "maxItems": 3,
                    "description": "Full extents in local metres."}},
                "required": ["type", "size"], "additionalProperties": false},
            {"type": "object", "properties": {"type": {"const": "sphere"}, "radius": metres()},
                "required": ["type", "radius"], "additionalProperties": false}],
        "default": {"type": "box", "size": [10.0, 10.0, 10.0]},
        "description": "Region filled with fog, centred on the entity; the Transform places, \
            turns and scales it."})
}

/// Documentation of `FogVolume`.
pub(super) fn fog_volume_doc() -> ComponentDoc {
    ComponentDoc {
        name: "FogVolume",
        description: "Extra fog inside a box or sphere at the entity's Transform. It adds to \
            Camera3D.fog and is lit like it (sun, ambient, and the other lights within 100 m of \
            the camera). Without Camera3D.fog the volumes are the only fog and use its default \
            lighting. It covers opaque and transparent meshes, the water surface, the sky and \
            screen-space reflections. At most 32 enabled volumes; \
            Camera3D.render_features.engine.fog=false turns them off for the camera. Requires \
            Transform. See docs/rendering-fog.md.",
        requires: &["Transform"],
        schema: json!({
            "type": "object",
            "properties": {
                "version": {"type": "integer", "const": 1, "default": 1,
                    "description": "Component schema version. Only 1 exists; may be omitted."},
                "enabled": {"type": "boolean", "default": true,
                    "description": "Disabled volumes are not extracted."},
                "shape": shape(),
                "density": {"type": "number", "minimum": 0, "maximum": 10, "default": 0.1,
                    "description": "Extinction at the centre in 1/m."},
                "albedo": {"type": "array", "items": {"type": "number", "minimum": 0,
                    "maximum": 1}, "minItems": 3, "maxItems": 3, "default": [0.8, 0.85, 0.9],
                    "description": "Scattering albedo (fog colour under white light) per channel."},
                "softness": {"type": "number", "minimum": 0, "maximum": 1, "default": 0.5,
                    "description": "Fade toward the surface: 0 is uniform with a hard edge, 1 \
                        falls to zero at the surface."}
            },
            "required": [],
            "additionalProperties": false
        }),
        example: json!({"shape": {"type": "box", "size": [12, 3, 12]}, "density": 0.2}),
    }
}
