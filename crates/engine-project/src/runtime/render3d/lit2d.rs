//! The 2D lit pass of a scene frame: the 2D lighting settings, lights and lit materials.
use super::*;

impl Runtime {
    pub(super) fn extract_lighting2d(
        &self,
        frame: &mut SceneRenderFrame,
    ) -> Result<Option<LightingFrame2D>> {
        use crate::lighting2d::SpriteLighting2D;
        let world = self.app.world();
        let Some(settings) = lighting2d_settings(world) else {
            return Ok(None);
        };
        settings.validate()?;
        let lights = collect_lights2d(world)?;
        let mut materials = BTreeMap::new();
        let draws = draw_positions(frame);
        // A lit entity is a sprite carrying the marker or a tile chunk whose owner carries it.
        for entity in crate::walk::with_any!(
            world,
            SpriteLighting2D,
            crate::world::tilemap::TileChunkRender
        ) {
            let owner = entity
                .get::<crate::world::tilemap::TileChunkRender>()
                .map(|chunk| chunk.owner)
                .unwrap_or(entity.id());
            if !world
                .get::<SpriteLighting2D>(owner)
                .is_some_and(|marker| marker.enabled)
            {
                continue;
            }
            let id = entity
                .get::<AuthoredId>()
                .map(|authored| authored.id.clone())
                .unwrap_or_else(|| format!("entity:{}", entity.id().to_bits()));
            let prefix = if entity.get::<SpriteRenderer>().is_some() {
                "sprite"
            } else if entity
                .get::<crate::world::tilemap::TileChunkRender>()
                .is_some()
            {
                "mesh"
            } else {
                continue;
            };
            let draw_id = format!("{prefix}:{id}");
            let Some(&position) = draws.get(draw_id.as_str()) else {
                continue;
            };
            let snapshot = self.lit_material(frame, &draw_id, position, owner)?;
            materials.insert(draw_id, snapshot);
        }
        for id in materials.keys() {
            frame.materials2d.remove(id);
        }
        Ok(Some(LightingFrame2D {
            lighting: crate::lighting2d::LightingSnapshot2D {
                ambient: settings.ambient,
                exposure: settings.exposure,
                lights,
            },
            materials,
        }))
    }
    /// The lit material of the draw at `position`, from the `MeshMaterial` of `owner`; its
    /// texture replaces the draw's.
    fn lit_material(
        &self,
        frame: &mut SceneRenderFrame,
        draw_id: &str,
        position: usize,
        owner: Entity,
    ) -> Result<LitMaterialSnapshot2D> {
        let world = self.app.world();
        let draw = &mut frame.sprites.draws[position];
        let material = world
            .get::<MeshMaterial>(owner)
            .cloned()
            .unwrap_or_default();
        material.validate()?;
        if let Some(id) = &material.texture {
            draw.texture = Some(self.resolve_texture(id, &mut frame.streams)?);
        }
        let resolve_data = |id: &Option<String>| -> Result<Option<Arc<Texture>>> {
            id.as_ref()
                .map(|id| {
                    self.content
                        .textures
                        .get(id)
                        .cloned()
                        .ok_or_else(|| Error::new("render.texture.unknown", id))
                })
                .transpose()
        };
        let mr = resolve_data(&material.metallic_roughness_texture)?;
        let normal = resolve_data(&material.normal_texture)?;
        if let Some(base) = &draw.texture {
            for atlas in [&mr, &normal].into_iter().flatten() {
                if (base.width, base.height) != (atlas.width, atlas.height) {
                    return Err(Error::new(
                        "render.light2d.atlas",
                        format!("{draw_id}: data atlas dimensions must match base atlas"),
                    ));
                }
            }
        }
        Ok(LitMaterialSnapshot2D {
            shader: self.material_shader_lit2d(&material)?,
            material,
            metallic_roughness_texture: mr,
            normal_texture: normal,
        })
    }
    fn material_shader_lit2d(&self, material: &MeshMaterial) -> Result<Option<Arc<str>>> {
        let Some(id) = &material.shader else {
            return Ok(None);
        };
        if let Some(asset) = self
            .project
            .assets
            .get(id)
            .filter(|asset| asset.kind == "graph")
        {
            return self
                .cached_shader(id, true, || {
                    let document = crate::graphs::load_graph(&self.project, id)?;
                    if document.kind != engine_material_graph::KIND {
                        return Err(Error::new(
                            "render.shader.kind",
                            format!("{id}: graph kind must be material"),
                        ));
                    }
                    engine_material_graph::compile_material_sprite_lit(&document)
                        .map(|compiled| Arc::<str>::from(compiled.source))
                        .map_err(|diagnostics| crate::graphs::into_error(diagnostics, &asset.path))
                })
                .map(Some);
        }
        self.material_shader(material)
    }
}

/// The enabled 2D lights in stable ID order.
fn collect_lights2d(world: &World) -> Result<Vec<crate::lighting2d::LightSnapshot2D>> {
    use crate::lighting2d::{Light2D, Light2DKind};
    let mut lights = Vec::new();
    for entity in crate::walk::with::<Light2D>(world) {
        let Some(light) = entity.get::<Light2D>().filter(|light| light.enabled) else {
            continue;
        };
        light.validate()?;
        let id = entity
            .get::<AuthoredId>()
            .map(|authored| authored.id.clone())
            .unwrap_or_else(|| format!("entity:{}", entity.id().to_bits()));
        let position = if entity.get::<Transform>().is_some() {
            crate::world_transform(world, entity.id())?.position()
        } else if light.kind == Light2DKind::Directional {
            [0.0; 3]
        } else {
            return Err(Error::new(
                "render.light2d.transform",
                format!("{id}: point light requires Transform"),
            ));
        };
        lights.push(crate::lighting2d::LightSnapshot2D {
            id,
            light: light.clone(),
            position,
        });
    }
    if lights.len() > 64 {
        return Err(Error::new(
            "render.light2d.limit",
            "at most 64 enabled 2D lights",
        ));
    }
    lights.sort_by(|a, b| a.id.cmp(&b.id));
    Ok(lights)
}

/// The settings of the 2D lighting of the scene, when the 2D camera enables it.
pub(super) fn lighting2d_settings(world: &World) -> Option<crate::lighting2d::Lighting2D> {
    crate::walk::with::<Camera2D>(world)
        .find_map(|entity| {
            entity.get::<Camera2D>().map(|_| {
                entity
                    .get::<crate::lighting2d::Lighting2D>()
                    .cloned()
                    .unwrap_or_default()
            })
        })
        .filter(|settings| settings.enabled)
}
