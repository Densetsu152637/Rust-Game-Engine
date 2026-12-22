//! The loaded content of a project and the 2D extraction: sprites, 2D meshes, UI and world text.
use super::*;
use crate::rendering3d::{STREAM_TEXTURE_PREFIX, StreamFrame, TextureStreams};

#[derive(Default)]
pub(super) struct Content {
    pub(super) indirect: BTreeMap<String, Arc<crate::indirect::IndirectAsset>>,
    pub(super) textures: BTreeMap<String, Arc<Texture>>,
    pub(super) meshes: BTreeMap<String, Arc<Mesh>>,
    pub(super) fonts: BTreeMap<String, FontAtlas>,
    /// Shaping backend over `font_face` assets; `None` when the project has none.
    pub(super) text: Option<Arc<crate::ui_tree::EngineTextBackend>>,
    /// The project's `font_config` fallback chains, before per-locale fonts.
    pub(super) base_fallback: engine_text::FallbackConfig,
    /// Localization built from the project's `locale_config`, if it has one.
    pub(super) localization: Option<crate::localization::Localization>,
}
impl Content {
    pub(super) fn ui_text(&self) -> crate::ui_tree::SelectingTextBackend<'_> {
        crate::ui_tree::SelectingTextBackend::new(self.text.as_deref(), &self.fonts, &self.textures)
    }
    pub(super) fn load(project: &Project) -> Result<Self> {
        let mut content = Self {
            indirect: crate::indirect::load_indirect_assets(project)?,
            ..Self::default()
        };
        let mut faces = BTreeMap::new();
        let mut config = None;
        for asset in project.assets.values() {
            let path = project.resolve_asset(&asset.id)?;
            match asset.kind.as_str() {
                "texture" => {
                    content
                        .textures
                        .insert(asset.id.clone(), Arc::new(content::load_texture(&path)?));
                }
                "mesh" => {
                    content
                        .meshes
                        .insert(asset.id.clone(), Arc::new(content::load_mesh(&path)?));
                }
                "font" => {
                    content
                        .fonts
                        .insert(asset.id.clone(), content::load_font(&path)?);
                }
                "font_face" => {
                    faces.insert(asset.id.clone(), Arc::new(content::load_font_face(&path)?));
                }
                "font_config" => {
                    let loaded = content::load_font_config(&path)?;
                    if config.replace(loaded).is_some() {
                        return Err(Error::new(
                            "asset.font_config.duplicate",
                            "A project may declare at most one font_config asset",
                        ));
                    }
                }
                _ => {}
            }
        }
        if !faces.is_empty() || config.is_some() {
            let config = config.unwrap_or_default();
            config.validate_against(&faces.keys().cloned().collect())?;
            content.base_fallback = config.fallback_config();
            if !faces.is_empty() {
                content.text = Some(Arc::new(crate::ui_tree::EngineTextBackend::from_content(
                    &faces, &config,
                )?));
            }
        }
        content.localization = crate::localization::Localization::from_project(project)?;
        Ok(content)
    }
}

impl Runtime {
    /// The UI text backend: shaped `font_face` families first, bitmap fonts
    /// for every other font key.
    pub fn ui_text(&self) -> crate::ui_tree::SelectingTextBackend<'_> {
        self.content.ui_text()
    }
    fn push_world_text(&self, draws: &mut Vec<Draw>, text: crate::world_text::WorldTextDraw) {
        draws.push(Draw {
            mesh: self.cached_mesh(&text.id, text.mesh),
            id: text.id,
            texture: Some(text.texture),
            layer: text.layer,
            space: DrawSpace::World,
            clip: None,
            state: DrawState::default(),
            motion: Some(DrawMotion {
                position: text.position,
                pixel_snap: false,
            }),
            offset: [0.0; 3],
        });
    }
    /// State of the UI render features of `engine-ui-render`; see
    /// [`crate::ui_tree::UiRenderStatus`].
    pub fn ui_render_status(&self) -> Option<crate::ui_tree::UiRenderStatus> {
        self.app
            .world()
            .get_resource::<crate::ui_tree::UiGpuQueue>()
            .map(crate::ui_tree::UiGpuQueue::status)
    }
    /// The shaping text engine, when the project has `font_face` assets (to read
    /// its status, set the language or replace fallback chains).
    pub fn text_engine(&self) -> Option<&Arc<crate::ui_tree::EngineTextBackend>> {
        self.content.text.as_ref()
    }
    fn cached_mesh(&self, id: &str, mesh: Mesh) -> Arc<Mesh> {
        #[allow(clippy::expect_used)] // Invariant: a `Mesh` has only string keys, so it serializes.
        let hash = blake3::hash(&serde_json::to_vec(&mesh).expect("finite geometry"));
        let mut cache = self.geometry.borrow_mut();
        if let Some((previous, cached)) = cache.get(id)
            && *previous == hash
        {
            return cached.clone();
        }
        let mesh = Arc::new(mesh);
        cache.insert(id.into(), (hash, mesh.clone()));
        mesh
    }
    /// Number of scene transitions so far. A presenter blending two ticks must
    /// not blend across a change of this value.
    pub fn scene_revision(&self) -> u64 {
        self.scene_revision
    }
    /// The camera [`Self::extract_frame`] would use, without building draws.
    ///
    /// # Panics
    ///
    /// When the host removed a resource the runtime keeps in its world (see [`Runtime`]).
    pub fn extract_camera(&self) -> Camera2D {
        let mut camera = crate::walk::with::<Camera2D>(self.app.world())
            .find_map(|e| e.get::<Camera2D>().cloned())
            .unwrap_or_default();
        if let Some(position) = camera.follow.as_ref().and_then(|id| self.position(id)) {
            camera.center = [position[0], position[1]];
        }
        camera
    }
    /// The 2D frame: sprites, meshes, UI panels and world text in draw order. Hands the content
    /// of the GPU UI features to their queue when one is registered.
    ///
    /// A sprite of a texture stream carries the stream's current CPU texture and is absent while
    /// the stream does not exist. The texels of an external stream are only in
    /// [`Self::extract_scene_frame`], which also records the streams; here it is transparent.
    ///
    /// # Errors
    ///
    /// A `render.*` diagnostic for a missing texture, mesh or font, or the failure to resolve a
    /// transform or to build the geometry of a draw.
    ///
    /// # Panics
    ///
    /// When the host removed a resource the runtime keeps in its world (see [`Runtime`]).
    pub fn extract_frame(&self) -> Result<RenderFrame> {
        self.extract_frame_without(|_| false, &mut Vec::new())
    }
    /// [`Self::extract_frame`] without the mesh draw of every entity `skip_mesh` selects.
    /// The scene extraction passes the entities the 3D pass draws, so a mesh is never
    /// cloned, transformed and hashed for the 2D layer only to be dropped from it.
    /// Records each texture stream a sprite samples once in `streams`.
    pub(super) fn extract_frame_without(
        &self,
        skip_mesh: impl Fn(&EntityRef) -> bool,
        streams: &mut Vec<StreamFrame>,
    ) -> Result<RenderFrame> {
        let world = self.app.world();
        let camera = self.extract_camera();
        let mut draws = Vec::new();
        let fragments_drawn =
            world.contains_resource::<crate::simulation::physics::FragmentRenderer>();
        for entity in crate::walk::with_any!(world, SpriteRenderer, MeshRenderer) {
            let Some(_) = entity.get::<Transform>() else {
                continue;
            };
            let skipped_mesh = entity.contains::<MeshRenderer>() && skip_mesh(&entity);
            if skipped_mesh && !entity.contains::<SpriteRenderer>() {
                continue;
            }
            let transform = crate::world_transform(world, entity.id())?;
            let id = entity
                .get::<AuthoredId>()
                .map(|a| a.id.clone())
                .unwrap_or_else(|| format!("entity:{}", entity.id().to_bits()));
            if let Some(renderer) = entity.get::<SpriteRenderer>().filter(|s| s.visible)
                && let Some(texture) = self.sprite_texture(&renderer.texture, streams)?
            {
                draws.push(self.sprite_draw(&entity, renderer, texture, &transform, &id, &camera)?);
            }
            if let Some(renderer) = entity.get::<MeshRenderer>().filter(|_| {
                !skipped_mesh
                    && !(fragments_drawn
                        && entity.contains::<crate::simulation::physics::Fractured>())
            }) {
                draws.push(self.mesh_draw(&entity, renderer, &transform, &id)?);
            }
        }
        self.push_panel_draws(&mut draws)?;
        self.push_overlay_draws(&mut draws, camera.logical_size)?;
        draws.sort_by(|a, b| {
            (a.space == DrawSpace::Ui, a.layer, &a.id).cmp(&(
                b.space == DrawSpace::Ui,
                b.layer,
                &b.id,
            ))
        });
        let active: BTreeSet<_> = draws.iter().map(|d| d.id.clone()).collect();
        self.geometry
            .borrow_mut()
            .retain(|id, _| active.contains(id));
        Ok(RenderFrame { camera, draws })
    }
    /// The texture of a sprite; `None` while `id` names a texture stream that does not exist: a
    /// video stream is created by the first tick, after hosts present the first frame, and is
    /// removed with its player.
    fn sprite_texture(
        &self,
        id: &str,
        streams: &mut Vec<StreamFrame>,
    ) -> Result<Option<Arc<Texture>>> {
        if let Some(name) = id.strip_prefix(STREAM_TEXTURE_PREFIX)
            && self
                .app
                .world()
                .get_resource::<TextureStreams>()
                .is_none_or(|streams| streams.get(name).is_none())
        {
            return Ok(None);
        }
        self.resolve_texture(id, streams).map(Some)
    }
    /// The draw of a visible `SpriteRenderer` showing `texture`.
    fn sprite_draw(
        &self,
        entity: &EntityRef,
        renderer: &SpriteRenderer,
        texture: Arc<Texture>,
        transform: &crate::WorldTransform,
        id: &str,
        camera: &Camera2D,
    ) -> Result<Draw> {
        let frame = entity.get::<SpriteFrame>().map(|f| f.0).unwrap_or_else(|| {
            content::animation_frame(
                self.elapsed,
                renderer.frames_per_second,
                renderer.frames.len(),
                renderer.looping,
            )
        });
        let source = if renderer.frames.is_empty() {
            renderer
                .source
                .unwrap_or([0, 0, texture.width, texture.height])
        } else {
            renderer.frames[frame.min(renderer.frames.len() - 1)]
        };
        let motion = DrawMotion {
            position: transform.position(),
            pixel_snap: camera.pixel_snap,
        };
        let mut mesh = content::sprite_quad(
            [0.0; 3],
            renderer.size,
            renderer.pivot,
            source,
            &texture,
            renderer.tint,
        )?;
        let baked = motion.baked_position(camera.pixels_per_unit);
        for vertex in &mut mesh.vertices {
            vertex.position = transform.transform_point(vertex.position);
            for (axis, value) in baked.iter().enumerate() {
                vertex.position[axis] += value - motion.position[axis];
            }
        }
        let draw_id = format!("sprite:{id}");
        Ok(Draw {
            id: draw_id.clone(),
            mesh: self.cached_mesh(&draw_id, mesh),
            texture: Some(texture),
            layer: renderer.layer,
            space: DrawSpace::World,
            clip: None,
            state: DrawState::default(),
            motion: Some(motion),
            offset: [0.0; 3],
        })
    }
    /// The 2D draw of a `MeshRenderer`.
    fn mesh_draw(
        &self,
        entity: &EntityRef,
        renderer: &MeshRenderer,
        transform: &crate::WorldTransform,
        id: &str,
    ) -> Result<Draw> {
        let original = entity
            .get::<crate::GeometryOverride>()
            .map(|geometry| &geometry.0)
            .or_else(|| self.content.meshes.get(&renderer.mesh))
            .ok_or_else(|| Error::new("render.mesh.unknown", &renderer.mesh))?;
        let mut mesh = (**original).clone();
        for vertex in &mut mesh.vertices {
            vertex.position = transform.transform_point(vertex.position);
        }
        let texture = renderer
            .texture
            .as_ref()
            .map(|id| {
                self.content
                    .textures
                    .get(id)
                    .cloned()
                    .ok_or_else(|| Error::new("render.texture.unknown", id))
            })
            .transpose()?;
        let draw_id = format!("mesh:{id}");
        // Generated tilemap chunks draw through the 2D path: alpha blended, ordered by layer.
        let tile = entity.get::<crate::world::tilemap::TileChunkRender>();
        Ok(Draw {
            id: draw_id.clone(),
            mesh: self.cached_mesh(&draw_id, mesh),
            texture,
            layer: tile.map_or(0, |t| t.draw_layer),
            space: DrawSpace::World,
            clip: None,
            state: if tile.is_some() {
                DrawState::default()
            } else {
                DrawState {
                    blend: BlendMode::Opaque,
                    depth_test: true,
                    depth_write: true,
                }
            },
            motion: Some(DrawMotion {
                position: transform.position(),
                pixel_snap: false,
            }),
            offset: [0.0; 3],
        })
    }
    /// One text draw per UI panel of the [`UiModel`].
    fn push_panel_draws(&self, draws: &mut Vec<Draw>) -> Result<()> {
        let world = self.app.world();
        for panel in world.resource::<UiModel>().panels() {
            let o = &panel.options;
            let font = self
                .content
                .fonts
                .get(&o.font_asset)
                .ok_or_else(|| Error::new("render.font.unknown", &o.font_asset))?;
            let texture = self
                .content
                .textures
                .get(&font.texture)
                .ok_or_else(|| Error::new("render.texture.unknown", &font.texture))?
                .clone();
            let mut text = panel.lines.join("\n");
            for (index, choice) in o.choices.iter().enumerate() {
                text.push('\n');
                if index == panel.selected {
                    text.push_str("> ");
                } else {
                    text.push_str("  ");
                }
                text.push_str(choice);
            }
            let mesh = content::text_mesh(
                font,
                &texture,
                &text,
                [o.rect.x, o.rect.y - panel.scroll_offset],
                0.0,
                o.scale,
                o.color,
            )?;
            let id = format!("ui:{}", o.id);
            draws.push(Draw {
                id: id.clone(),
                mesh: self.cached_mesh(&id, mesh),
                texture: Some(texture),
                layer: o.layer,
                space: DrawSpace::Ui,
                clip: Some([
                    panel.clip.x,
                    panel.clip.y,
                    panel.clip.width,
                    panel.clip.height,
                ]),
                state: DrawState::default(),
                motion: None,
                offset: [0.0; 3],
            });
        }
        Ok(())
    }
    /// World text and the retained UI. The content the UI render features draw goes to their
    /// queue instead.
    fn push_overlay_draws(&self, draws: &mut Vec<Draw>, ui_size: [u32; 2]) -> Result<()> {
        let world = self.app.world();
        // Content the UI render features draw leaves the 2D path (the routing
        // rule is documented on `UiGpuQueue`).
        let queue = world.get_resource::<crate::ui_tree::UiGpuQueue>();
        let routing = queue
            .map(|q| {
                q.route(render3d::active_camera3d(world).map(|(_, camera)| &camera.render_features))
            })
            .unwrap_or_default();
        let mut world_items = vec![];
        if routing.world_ui {
            world_items = crate::world_text::extract_items(world, self.content.text.as_deref())?;
        } else {
            for text in crate::world_text::extract(world, self.content.text.as_deref())? {
                self.push_world_text(draws, text);
            }
        }
        let ui = crate::ui_tree::extract_world_routed(
            world,
            ui_size,
            &self.ui_text(),
            &self.content.textures,
            routing,
        )?;
        draws.extend(ui.draws);
        if let Some(queue) = queue.filter(|q| q.any_registered()) {
            world_items.extend(ui.panels);
            queue.publish(crate::ui_tree::UiGpuFrame {
                ui_size,
                sdf_text: ui.sdf_text,
                world: world_items,
                color_filter: world
                    .get_resource::<crate::accessibility::AccessibilityControl>()
                    .map(|c| c.settings.color_filter_settings())
                    .unwrap_or_default(),
            });
        }
        Ok(())
    }
}
