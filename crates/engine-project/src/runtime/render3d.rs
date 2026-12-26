//! Scene frame extraction: the 3D camera, meshes, lights, post-processing and particles on top
//! of the 2D layer.
use super::cull::{self, Aabb, Culler};
use super::retained::Pass;
use super::*;
use crate::content::Texture;
use crate::rendering3d::*;
use glam::Mat4;
use std::sync::Arc;

mod fog_volumes;
mod lit2d;
mod status;

use lit2d::lighting2d_settings;

impl Runtime {
    /// Extract immutable scene snapshots. A 3D camera redirects mesh renderers to
    /// the depth-tested world pass; sprites and UI retain their 2D behavior.
    ///
    /// Only the mesh draws are kept between extractions ([`Self::extraction_delta`]).
    ///
    /// # Errors
    ///
    /// A `render.*` diagnostic for a missing or wrong-kind asset, a missing `Transform` or an
    /// exceeded frame limit, and the errors of the components that fail validation, of
    /// unreadable shader, graph or LUT files and of transforms that cannot be resolved.
    ///
    /// # Panics
    ///
    /// When the host removed a resource the runtime keeps in its world (see [`Runtime`]).
    pub fn extract_scene_frame(&self) -> Result<SceneRenderFrame> {
        let mut frame = self.extract_scene_2d()?;
        let world = self.app.world();
        let Some((entity, camera)) = active_camera3d(world) else {
            return Ok(frame);
        };
        camera.validate()?;
        let mut camera = camera.clone();
        camera.upscaler = effective_upscaler(world, &camera);
        camera.frame_generation = effective_frame_generation(world, &camera);
        frame.indirect = camera
            .lighting
            .indirect
            .as_ref()
            .map(|id| {
                self.content.indirect.get(id).cloned().ok_or_else(|| {
                    crate::Error::new(
                        "render.indirect.unknown",
                        format!("Unknown indirect asset {id}"),
                    )
                })
            })
            .transpose()?;
        frame.applied_origin = crate::world::coordinates::render_origin(world);
        frame.scene_time = self.elapsed;
        let camera_world = crate::world_transform(world, entity)?.matrix;
        let baked = self.active_scene().baked_lights.as_ref().filter(|baked| {
            camera.lighting.indirect.as_ref() == Some(&baked.asset)
                && frame
                    .indirect
                    .as_ref()
                    .is_some_and(|a| !a.lightmaps.is_empty())
        });
        let lights = extract_lights(world, baked)?;
        let culler = self.culler(world, entity, &camera, &camera_world, &lights);
        frame.camera3d = Some(CameraInstance3D {
            camera,
            world: camera_world,
        });
        let indirect = frame.indirect.clone();
        let pass = Pass {
            culler: culler.as_ref(),
            lit_2d: frame.lighting2d.is_some(),
            fragments_drawn: world
                .contains_resource::<crate::simulation::physics::FragmentRenderer>(),
            indirect: indirect.as_deref(),
            scratch: self.scratch.get(),
        };
        let stats = self.collect_meshes(&mut frame, &pass)?;
        self.stats.set(stats);
        frame.lights = lights;
        frame.fog_volumes = fog_volumes::extract(world)?;
        frame.post = self.extract_post(entity, true)?;
        frame.ray_tracing = self
            .app
            .world()
            .get::<crate::raytracing::RayTracing>(entity)
            .cloned();
        if let Some(rt) = &frame.ray_tracing {
            rt.validate()?;
        }
        weather::apply(&mut frame, weather::pulse(world, entity, self.elapsed))?;
        Ok(frame)
    }
    /// The sprite layer of [`Self::extract_scene_frame`] and nothing else: the 2D draws with
    /// their material and lit textures, without the 3D meshes, lights and post-processing.
    /// A presenter that keeps a history of past frames' sprites calls this for every tick
    /// and extracts the full scene frame once per presented frame.
    ///
    /// # Errors
    ///
    /// The errors of the 2D part of [`Self::extract_scene_frame`].
    ///
    /// # Panics
    ///
    /// When the host removed a resource the runtime keeps in its world (see [`Runtime`]).
    pub fn extract_scene_sprites(&self) -> Result<RenderFrame> {
        Ok(self.extract_scene_2d()?.sprites)
    }
    /// The 2D part of a scene frame: sprites and UI draws, the 2D materials and the 2D lighting.
    /// Under an active 3D camera the meshes the 3D pass draws are not part of it (they are
    /// never cloned, transformed or hashed for the 2D layer); meshes that stay 2D are.
    fn extract_scene_2d(&self) -> Result<SceneRenderFrame> {
        let world = self.app.world();
        let mut streams = Vec::new();
        let mut frame = SceneRenderFrame::from(if active_camera3d(world).is_some() {
            let lit_2d = lighting2d_settings(world).is_some();
            let fragments_drawn =
                world.contains_resource::<crate::simulation::physics::FragmentRenderer>();
            self.extract_frame_without(
                |entity| is_drawn_mesh(world, entity, lit_2d, fragments_drawn),
                &mut streams,
            )?
        } else {
            self.extract_frame_without(|_| false, &mut streams)?
        });
        frame.streams = streams;
        let draws = draw_positions(&frame);
        for entity in crate::walk::with::<MeshMaterial>(world) {
            #[allow(clippy::expect_used)]
            // Invariant: the walk yields only `MeshMaterial` entities.
            let material = entity
                .get::<MeshMaterial>()
                .expect("filtered to MeshMaterial");
            material.validate()?;
            let id = entity_key(&entity);
            let shader = self.material_shader(material)?;
            for prefix in ["sprite", "mesh"] {
                let draw_id = format!("{prefix}:{id}");
                if let Some(&position) = draws.get(draw_id.as_str()) {
                    if let Some(texture) = &material.texture {
                        frame.sprites.draws[position].texture =
                            Some(self.resolve_texture(texture, &mut frame.streams)?);
                    }
                    let mut material = material.clone();
                    material.unlit = true;
                    frame.materials2d.insert(
                        draw_id,
                        MaterialSnapshot {
                            material,
                            shader: shader.clone(),
                        },
                    );
                }
            }
        }
        frame.lighting2d = self.extract_lighting2d(&mut frame)?;
        Ok(frame)
    }
    /// The source of shader asset `id` (`lit_2d` selects the lit 2D compilation of a material
    /// graph), read or compiled by `load` the first time and kept for the runtime's life: the
    /// project's assets do not change under a running runtime, and the same source is needed
    /// for every extracted frame. A failed load is not kept. [`Self::reload_shader_asset`]
    /// drops a source so the next extraction loads it again.
    fn cached_shader(
        &self,
        id: &str,
        lit_2d: bool,
        load: impl FnOnce() -> Result<Arc<str>>,
    ) -> Result<Arc<str>> {
        let key = (id.to_owned(), lit_2d);
        if let Some(source) = self.shaders.borrow().get(&key) {
            return Ok(source.clone());
        }
        let source = load()?;
        self.shaders.borrow_mut().insert(key, source.clone());
        Ok(source)
    }
    /// Forget the cached source of `shader` or `graph` asset `id`, after the host changed its
    /// file: the next extraction reads or compiles it again.
    pub fn reload_shader_asset(&self, id: &str) {
        self.shader_epoch.set(self.shader_epoch.get() + 1);
        self.shaders
            .borrow_mut()
            .retain(|(cached, _), _| cached != id);
    }
    /// The active camera's `PostProcess`, the enabled volumes and the LUT
    /// files they reference (read bounded; the renderer validates them).
    fn extract_post(&self, camera: Entity, load_luts: bool) -> Result<crate::post::PostFrame> {
        use crate::post::{
            MAX_FRAME_LUTS, MAX_LUT_BYTES, PostFrame, PostProcess, PostProcessVolume,
        };
        let world = self.app.world();
        let mut frame = PostFrame {
            camera: world.get::<PostProcess>(camera).cloned(),
            ..Default::default()
        };
        if let Some(post) = &frame.camera {
            post.validate()?;
        }
        for entity in crate::walk::with::<PostProcessVolume>(world) {
            let Some(volume) = entity.get::<PostProcessVolume>().filter(|v| v.enabled) else {
                continue;
            };
            volume.validate()?;
            let id = entity
                .get::<AuthoredId>()
                .map(|id| id.id.clone())
                .unwrap_or_else(|| format!("entity:{}", entity.id().to_bits()));
            let matrix = if entity.get::<Transform>().is_some() {
                crate::world_transform(world, entity.id())?.matrix
            } else if volume.is_local() {
                return Err(Error::new(
                    "render.post.transform",
                    format!("{id}: a non-global PostProcessVolume requires Transform"),
                ));
            } else {
                [
                    [1.0, 0.0, 0.0, 0.0],
                    [0.0, 1.0, 0.0, 0.0],
                    [0.0, 0.0, 1.0, 0.0],
                    [0.0, 0.0, 0.0, 1.0],
                ]
            };
            frame.volumes.push(crate::post::VolumeInstance3D {
                id,
                volume: volume.clone(),
                world: matrix,
            });
        }
        frame.volumes.sort_by(|a, b| a.id.cmp(&b.id));
        let mut lut_ids: BTreeSet<&str> = BTreeSet::new();
        if let Some(post) = &frame.camera {
            lut_ids.extend(post.asset_refs());
        }
        for instance in &frame.volumes {
            lut_ids.extend(instance.volume.asset_refs());
        }
        if lut_ids.len() > MAX_FRAME_LUTS {
            return Err(Error::new(
                "render.post.lut.limit",
                format!("a frame references at most {MAX_FRAME_LUTS} grading LUTs"),
            ));
        }
        let mut luts = BTreeMap::new();
        for id in lut_ids.into_iter().filter(|_| load_luts) {
            let asset = self
                .project
                .require_asset(id, "lut")
                .map_err(|_| Error::new("render.lut.unknown", id))?;
            let bytes = crate::schema::read_bounded(
                &self.project.resolve_asset(&asset.id)?,
                MAX_LUT_BYTES,
            )?;
            let text = String::from_utf8(bytes)
                .map_err(|e| Error::new("render.lut.invalid", e.to_string()))?;
            luts.insert(id.to_owned(), Arc::<str>::from(text));
        }
        frame.luts = luts;
        Ok(frame)
    }
    /// A catalog texture, or the current frame of a `stream:<name>` texture
    /// stream (recorded once in `streams`).
    pub(super) fn resolve_texture(
        &self,
        id: &str,
        streams: &mut Vec<StreamFrame>,
    ) -> Result<Arc<Texture>> {
        if let Some(name) = id.strip_prefix(STREAM_TEXTURE_PREFIX) {
            let stream = self
                .app
                .world()
                .get_resource::<TextureStreams>()
                .and_then(|streams| streams.get(name))
                .ok_or_else(|| Error::new("render.texture_stream.unknown", name))?;
            if !streams.iter().any(|s| s.name == stream.name) {
                streams.push(stream.clone());
            }
            return Ok(stream.texture.clone());
        }
        self.content
            .textures
            .get(id)
            .cloned()
            .ok_or_else(|| Error::new("render.texture.unknown", id))
    }
    pub(super) fn material_shader(&self, material: &MeshMaterial) -> Result<Option<Arc<str>>> {
        material
            .shader
            .as_ref()
            .map(|id| {
                let asset = self
                    .project
                    .assets
                    .get(id)
                    .ok_or_else(|| Error::new("render.shader.unknown", id))?;
                match asset.kind.as_str() {
                    "shader" => self.cached_shader(id, false, || {
                        let bytes = crate::schema::read_bounded(
                            &self.project.resolve_asset(id)?,
                            16 * 1024 * 1024,
                        )?;
                        String::from_utf8(bytes)
                            .map(Arc::<str>::from)
                            .map_err(|e| Error::new("render.shader.invalid", e.to_string()))
                    }),
                    "graph" => self.cached_shader(id, false, || {
                        let document = crate::graphs::load_graph(&self.project, id)?;
                        if document.kind != engine_material_graph::KIND {
                            return Err(Error::new(
                                "render.shader.kind",
                                format!("{id}: graph kind must be material"),
                            ));
                        }
                        engine_material_graph::compile_material(&document)
                            .map(|compiled| Arc::<str>::from(compiled.source))
                            .map_err(|diagnostics| {
                                crate::graphs::into_error(diagnostics, &asset.path)
                            })
                    }),
                    _ => Err(Error::new("render.shader.kind", id)),
                }
            })
            .transpose()
    }
}

/// The first active camera in stable authored-ID order.
pub(super) fn active_camera3d(world: &World) -> Option<(Entity, &Camera3D)> {
    crate::walk::with::<Camera3D>(world)
        .filter_map(|entity| {
            entity
                .get::<Camera3D>()
                .filter(|camera| camera.active)
                .map(|camera| {
                    let key = entity
                        .get::<AuthoredId>()
                        .map(|id| id.id.clone())
                        .unwrap_or_else(|| entity.id().to_bits().to_string());
                    (key, entity.id(), camera)
                })
        })
        .min_by(|a, b| a.0.cmp(&b.0))
        .map(|(_, entity, camera)| (entity, camera))
}

/// The stable authored ID of an entity, or `entity:<bits>` for one without.
fn entity_key(entity: &EntityRef) -> String {
    entity
        .get::<AuthoredId>()
        .map(|id| id.id.clone())
        .unwrap_or_else(|| format!("entity:{}", entity.id().to_bits()))
}

/// Where each draw of the frame stands in `frame.sprites.draws`, by draw ID.
fn draw_positions(frame: &SceneRenderFrame) -> BTreeMap<String, usize> {
    let mut positions = BTreeMap::new();
    for (position, draw) in frame.sprites.draws.iter().enumerate() {
        positions.entry(draw.id.clone()).or_insert(position);
    }
    positions
}

impl Runtime {
    /// The culling of this frame, if it is culled: the frustum of the active camera and the
    /// shadow casters (see the `cull` module).
    fn culler(
        &self,
        world: &World,
        camera_entity: Entity,
        camera: &Camera3D,
        camera_world: &[[f32; 4]; 4],
        lights: &[crate::lights::LightInstance3D],
    ) -> Option<Culler> {
        // Ray tracing reaches geometry the camera does not see; an XR host draws the frame
        // from the eyes, not from the camera.
        let unsafe_to_cull = !self.frustum_culling.get()
            || world
                .get::<crate::raytracing::RayTracing>(camera_entity)
                .is_some()
            || world.contains_resource::<crate::xr::XrTracking>()
            || crate::walk::with::<crate::xr::XrSettings>(world).any(|entity| {
                entity
                    .get::<crate::xr::XrSettings>()
                    .is_some_and(|settings| settings.enabled)
            });
        Culler::new(
            camera,
            &Mat4::from_cols_array_2d(camera_world),
            lights,
            unsafe_to_cull,
        )
    }
    /// The local box of an entity's mesh, with the boxes of its authored `MeshLods` levels.
    /// `None` when any of them has no finite vertex (the entity is then not culled).
    pub(super) fn local_bounds(
        &self,
        bounds: &mut cull::MeshBounds,
        entity: &EntityRef,
        mesh: &Arc<Mesh>,
    ) -> Option<Aabb> {
        let mut local = bounds.of(mesh)?;
        if !entity.contains::<crate::GeometryOverride>()
            && let Some(lods) = entity.get::<MeshLods>()
        {
            for id in &lods.meshes {
                local = local.union(bounds.of(self.content.meshes.get(id)?)?);
            }
        }
        Some(local)
    }
}
/// Whether the 3D pass draws the mesh of `entity`; the meshes it does not draw, when it runs at
/// all, stay in the 2D layer or do not draw.
/// `lit_2d` tells whether the frame has 2D lighting: generated tilemap chunks whose owner is lit
/// draw through the 2D lit pass instead. With a fragment renderer installed a fractured
/// destructible draws only through its fragments (children carry their own `MeshRenderer` and
/// still draw); without one nothing draws the fragments, so the intact mesh stays visible.
pub(super) fn is_drawn_mesh(
    world: &World,
    entity: &EntityRef,
    lit_2d: bool,
    fragments_drawn: bool,
) -> bool {
    if !entity.contains::<MeshRenderer>() {
        return false;
    }
    if fragments_drawn && entity.contains::<crate::simulation::physics::Fractured>() {
        return false;
    }
    if !entity.contains::<Transform>() {
        return false;
    }
    let lit_chunk = entity
        .get::<crate::world::tilemap::TileChunkRender>()
        .is_some_and(|chunk| {
            world
                .get::<crate::lighting2d::SpriteLighting2D>(chunk.owner)
                .is_some_and(|lighting| lighting.enabled)
        });
    !(lit_chunk && lit_2d)
}

/// A native override wins over the camera's authored request.
fn effective_upscaler(world: &World, camera: &Camera3D) -> UpscalerSettings {
    world
        .get_resource::<UpscalerControl>()
        .and_then(|control| control.override_settings)
        .unwrap_or(camera.upscaler)
}

/// A valid native override wins over the camera's authored request.
fn effective_frame_generation(world: &World, camera: &Camera3D) -> FrameGenerationSettings {
    world
        .get_resource::<FrameGenerationControl>()
        .and_then(|control| control.override_settings)
        .filter(|settings| settings.validate().is_ok())
        .unwrap_or(camera.frame_generation)
}

/// Enabled light components in stable entity ID order, with validated
/// values and world transforms (identity for a directional light without
/// a Transform).
fn extract_lights(
    world: &World,
    baked: Option<&BakedLights>,
) -> Result<Vec<crate::lights::LightInstance3D>> {
    use crate::lights::{
        AreaLight, DirectionalLight, LightInstance3D, PointLight, SceneLight, SpotLight,
    };
    let mut lights = Vec::new();
    for entity in crate::walk::with_any!(world, DirectionalLight, PointLight, SpotLight, AreaLight)
    {
        let mut found = Vec::new();
        if let Some(light) = entity.get::<DirectionalLight>().filter(|l| l.enabled) {
            light.validate()?;
            found.push(SceneLight::Directional(light.clone()));
        }
        if let Some(light) = entity.get::<PointLight>().filter(|l| l.enabled) {
            light.validate()?;
            found.push(SceneLight::Point(light.clone()));
        }
        if let Some(light) = entity.get::<SpotLight>().filter(|l| l.enabled) {
            light.validate()?;
            found.push(SceneLight::Spot(light.clone()));
        }
        if let Some(light) = entity.get::<AreaLight>().filter(|l| l.enabled) {
            light.validate()?;
            found.push(SceneLight::Area(light.clone()));
        }
        if found.is_empty() {
            continue;
        }
        let id = entity
            .get::<AuthoredId>()
            .map(|id| id.id.clone())
            .unwrap_or_else(|| format!("entity:{}", entity.id().to_bits()));
        if let Some(kinds) = baked.and_then(|record| record.entities.get(&id))
            && entity
                .get::<LightmapStatic>()
                .is_some_and(|mark| mark.bake == LightBake::All)
        {
            found.retain(|light| {
                !kinds.contains(&match light {
                    SceneLight::Directional(_) => BakedLight::Directional,
                    SceneLight::Point(_) => BakedLight::Point,
                    SceneLight::Spot(_) => BakedLight::Spot,
                    SceneLight::Area(_) => BakedLight::Area,
                })
            });
            if found.is_empty() {
                continue;
            }
        }
        let directional_only = found
            .iter()
            .all(|light| matches!(light, SceneLight::Directional(_)));
        let matrix = if entity.get::<Transform>().is_some() {
            crate::world_transform(world, entity.id())?.matrix
        } else if directional_only {
            [
                [1.0, 0.0, 0.0, 0.0],
                [0.0, 1.0, 0.0, 0.0],
                [0.0, 0.0, 1.0, 0.0],
                [0.0, 0.0, 0.0, 1.0],
            ]
        } else {
            return Err(Error::new(
                "render.light.transform",
                format!("{id}: PointLight, SpotLight and AreaLight require Transform"),
            ));
        };
        for light in found {
            lights.push(LightInstance3D {
                id: id.clone(),
                light,
                world: matrix,
            });
        }
    }
    lights.sort_by(|a, b| a.id.cmp(&b.id));
    Ok(lights)
}

/// Validates one authored lightmap binding against its mesh and the camera's
/// indirect asset, so a bad binding is a named extraction error rather than a
/// renderer failure. `custom_shader` draws are rejected: only the built-in lit
/// shader samples lightmaps.
pub(super) fn check_lightmap<'a>(
    id: &str,
    binding: &'a MeshLightmap,
    mesh: &crate::content::Mesh,
    custom_shader: bool,
    indirect: Option<&crate::indirect::IndirectAsset>,
) -> Result<&'a MeshLightmap> {
    binding
        .validate()
        .map_err(|e| Error::new("render.lightmap.invalid", format!("{id}: {e}")))?;
    if custom_shader {
        return Err(Error::new(
            "render.lightmap.shader",
            format!(
                "{id}: lightmaps apply only to the built-in lit shader, not MeshMaterial.shader"
            ),
        ));
    }
    let asset = indirect.ok_or_else(|| {
        Error::new(
            "render.lightmap.indirect",
            format!("{id}: MeshLightmap needs Camera3D.lighting.indirect to name an asset with lightmaps"),
        )
    })?;
    if binding.lightmap >= asset.lightmaps.len() {
        return Err(Error::new(
            "render.lightmap.indirect",
            format!(
                "{id}: lightmap {} is missing; the indirect asset holds {}",
                binding.lightmap,
                asset.lightmaps.len()
            ),
        ));
    }
    if mesh.uv2.is_empty() {
        return Err(Error::new(
            "render.lightmap.uv2",
            format!("{id}: the mesh has no second UV set (UV2) to address a lightmap"),
        ));
    }
    Ok(binding)
}

impl Runtime {
    /// The particle input of the last completed scene tick: enabled
    /// `ParticleEmitter` components in stable ID order with their world
    /// transforms, the origin those are relative to and their textures. Cheap and independent of [`Self::extract_scene_frame`] so a
    /// host can feed the renderer once per tick (docs/rendering-particles.md).
    /// `tick` is zero and `dt` zero before the first tick.
    ///
    /// # Errors
    ///
    /// An emitter that fails validation, `render.particles.transform` for one without a
    /// `Transform`, `render.texture.unknown` for a texture that is not in the catalog, an unresolvable transform, or `render.particles.limit`.
    pub fn extract_particles(&self) -> Result<crate::particles::ParticleFrame> {
        use crate::particles::{
            MAX_PARTICLE_EMITTERS, MAX_TOTAL_EMITTER_CAPACITY, ParticleEmitter,
            ParticleEmitterInstance, ParticleFrame,
        };
        let world = self.app.world();
        let mut emitters = Vec::new();
        for entity in crate::walk::with::<ParticleEmitter>(world) {
            let Some(emitter) = entity.get::<ParticleEmitter>().filter(|e| e.enabled) else {
                continue;
            };
            emitter.validate()?;
            let id = entity
                .get::<AuthoredId>()
                .map(|id| id.id.clone())
                .unwrap_or_else(|| format!("entity:{}", entity.id().to_bits()));
            if entity.get::<Transform>().is_none() {
                return Err(Error::new(
                    "render.particles.transform",
                    format!("{id}: ParticleEmitter requires Transform"),
                ));
            }
            let texture = emitter
                .texture
                .as_ref()
                .map(|texture| {
                    self.content.textures.get(texture).cloned().ok_or_else(|| {
                        Error::new("render.texture.unknown", format!("{id}: {texture}"))
                    })
                })
                .transpose()?;
            emitters.push(ParticleEmitterInstance {
                texture,
                world: crate::world_transform(world, entity.id())?.matrix,
                emitter: emitter.clone(),
                id,
            });
        }
        emitters.sort_by(|a, b| a.id.cmp(&b.id));
        let total: u64 = emitters.iter().map(|e| u64::from(e.emitter.capacity)).sum();
        if emitters.len() > MAX_PARTICLE_EMITTERS || total > u64::from(MAX_TOTAL_EMITTER_CAPACITY) {
            return Err(Error::new(
                "render.particles.limit",
                format!(
                    "at most {MAX_PARTICLE_EMITTERS} enabled ParticleEmitters totalling \
                     {MAX_TOTAL_EMITTER_CAPACITY} particles; found {} totalling {total}",
                    emitters.len()
                ),
            ));
        }
        Ok(ParticleFrame {
            tick: self.ticks,
            dt: self.last_dt,
            origin: crate::world::coordinates::render_origin(world),
            emitters,
        })
    }
}
