//! Scene validation of the acoustic components and the baked `acoustics` asset document.
use super::components::{EMITTER, ENVIRONMENT, GEOMETRY, VOLUME};
use crate::{Error, Project, Result, Scene};
use engine_acoustics::{self as ac, AcousticWorldDocument};

/// Largest serialized baked document (design record section 7.6).
pub const MAX_BAKED_DOCUMENT_BYTES: usize = ac::MAX_DOCUMENT_BYTES;

/// Scene-level checks: at most one environment, and asset references of the
/// right kind (`audio` clips, `mesh` geometry, `acoustics` baked worlds).
///
/// # Errors
/// Returns an error when a component is invalid, a referenced asset is missing or of the wrong
/// kind, or a scene limit is exceeded.
pub fn validate_scene(project: &Project, scene: &Scene) -> Result<()> {
    let mut environments = 0;
    for entity in &scene.entities {
        for (name, value) in &entity.components.custom {
            let reference = |pointer: &str, kind: &str| -> Result<()> {
                match value.data.pointer(pointer).and_then(|v| v.as_str()) {
                    Some(id) => project.require_asset(id, kind).map(|_| ()),
                    None => Ok(()),
                }
            };
            match name.as_str() {
                ENVIRONMENT => {
                    environments += 1;
                    reference("/geometry/asset", "acoustics")?;
                }
                EMITTER => {
                    if value
                        .data
                        .get("clip")
                        .and_then(|v| v.as_str())
                        .is_some_and(|s| !s.is_empty())
                    {
                        reference("/clip", "audio")?;
                    }
                    reference("/graph", "graph")?;
                }
                GEOMETRY | VOLUME => reference("/mesh", "mesh")?,
                _ => {}
            }
        }
    }
    if environments > 1 {
        return Err(Error::new(
            "acoustics.environment.multiple",
            "At most one engine.AcousticEnvironment per scene",
        ));
    }
    Ok(())
}

/// Parse a baked `"acoustics"` asset and replay it through the builder under the
/// default limits (the BVH is rebuilt, never trusted). Errors name the asset.
///
/// # Errors
/// Returns `acoustics.document.invalid` when the document does not parse or validate.
pub fn validate_document(asset: &str, bytes: &[u8]) -> Result<AcousticWorldDocument> {
    let document: AcousticWorldDocument = serde_json::from_slice(bytes).map_err(|e| {
        Error::new(
            "acoustics.document.invalid",
            format!("Acoustics asset {asset} is not a world document: {e}"),
        )
    })?;
    document.build(ac::WorldLimits::default()).map_err(|e| {
        Error::new(
            e.code,
            format!("Acoustics asset {asset} does not build: {}", e.message),
        )
    })?;
    Ok(document)
}
