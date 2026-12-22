use super::*;

impl Project {
    /// Loads a project from its manifest and validates all of its declared content.
    ///
    /// # Errors
    ///
    /// The errors of [`Self::load_for_graph_authoring`] and of [`Self::validate`].
    ///
    /// # Panics
    ///
    /// The panics of [`Self::load_for_graph_authoring`] and of [`Self::validate`].
    pub fn load(manifest: impl AsRef<Path>) -> Result<Self> {
        let project = Self::load_for_graph_authoring(manifest)?;
        project.validate()?;
        Ok(project)
    }

    /// Loads bounded project context for graph inspection and repair. Asset validation
    /// is deferred so an invalid graph does not hide its own diagnostics. This
    /// context is for authoring tools only, never runtime or script execution.
    ///
    /// # Errors
    ///
    /// `project.file.io`, `project.file.too_large` or `project.document.malformed` when a file
    /// cannot be read or parsed; `project.schema.unsupported`, `project.invalid`, `project.asset.*`,
    /// `project.script.language`, `project.input.invalid` or `project.steam.invalid` when the
    /// manifest breaks a rule; `project.path.outside_root` for a bad path; and the errors of the startup scene, component schema and script
    /// function loaders.
    ///
    /// # Panics
    ///
    /// The panics of [`ComponentCatalog::new`](crate::ComponentCatalog::new).
    pub fn load_for_graph_authoring(manifest: impl AsRef<Path>) -> Result<Self> {
        let manifest = fs::canonicalize(manifest)?;
        let root = manifest
            .parent()
            .ok_or_else(|| Error::new("project.path.invalid", "Manifest has no parent"))?
            .to_owned();
        let raw: Manifest = serde_json::from_slice(&read_bounded(&manifest, 16 * 1024 * 1024)?)?;
        if raw.schema != 1 {
            return Err(Error::new(
                "project.schema.unsupported",
                "Only project schema 1 is supported",
            ));
        }
        if !identifier(&raw.name) || raw.assets.len() > 65536 {
            return Err(Error::new(
                "project.invalid",
                "Invalid project name or asset capacity exceeded",
            ));
        }
        let assets = index_assets(&root, raw.assets)?;
        let scene = load_scene(&root, &raw.startup_scene)?;
        let mut bindings = raw.input_bindings;
        for (action, key) in &raw.input_actions {
            bindings.entry(action.clone()).or_insert_with(|| {
                vec![if key.contains(':') {
                    key.clone()
                } else {
                    format!("Key:{key}")
                }]
            });
        }
        let validation = validate_bindings(&bindings, false);
        if !validation.errors.is_empty() {
            return Err(Error::new(
                "project.input.invalid",
                validation.errors.join("; "),
            ));
        }
        if let Some(steam) = &raw.steam {
            validate_steam(steam)?;
        }
        let rust_manifest = raw
            .rust
            .as_ref()
            .map(|r| r.manifest.clone())
            .unwrap_or_else(|| PathBuf::from("Cargo.toml"));
        if raw.rust.is_some() {
            confined_file(&root, &rust_manifest)?;
        }
        let project = Self {
            component_catalog: if let Some(path) = &raw.component_schemas {
                crate::catalog::ComponentCatalog::new(serde_json::from_slice(&read_bounded(
                    &confined_file(&root, path)?,
                    1024 * 1024,
                )?)?)?
            } else {
                crate::catalog::ComponentCatalog::new(Vec::new())?
            },
            script_functions: if let Some(path) = &raw.script_functions {
                crate::scripting::functions::parse_declarations(&read_bounded(
                    &confined_file(&root, path)?,
                    crate::scripting::functions::MAX_FUNCTIONS_BYTES,
                )?)?
            } else {
                Vec::new()
            },
            schema: 1,
            name: raw.name,
            root,
            manifest,
            startup_scene: raw.startup_scene,
            rust_manifest,
            assets,
            input_actions: raw.input_actions,
            input_bindings: bindings,
            scene,
            steam: raw.steam,
            threading: raw.threading,
            content_roots: Default::default(),
        };
        Ok(project)
    }
    /// The canonical path of the game's Cargo manifest.
    ///
    /// # Errors
    ///
    /// The errors of [`confined_file`], for example when the file does not exist.
    pub fn rust_manifest(&self) -> Result<PathBuf> {
        confined_file(&self.root, &self.rust_manifest)
    }
    /// The canonical path of the asset `id`, which may name a mounted root's asset as `@mount/id`.
    ///
    /// # Errors
    ///
    /// `project.asset.unknown` for an undeclared ID, the errors of [`confined_file`] for its path,
    /// or, for an `@` ID, the errors of the content roots.
    pub fn resolve_asset(&self, id: &str) -> Result<PathBuf> {
        // `@mount/id` names an asset of a mounted content root; project ids never start
        // with '@', so the project root cannot be shadowed.
        if id.starts_with('@') {
            return self.content_roots.resolve(id);
        }
        let asset = self
            .assets
            .get(id)
            .ok_or_else(|| Error::new("project.asset.unknown", format!("Unknown asset {id}")))?;
        confined_file(&self.root, &asset.path)
    }
    /// Like [`resolve_asset`](Self::resolve_asset) but only for assets whose declared kind is
    /// one of `kinds` (`project.asset.kind` for project ids, `content_root.kind` for mounted
    /// ones). Use it before handing a data-supplied id, which may be a mod's `@mount/id`, to a
    /// loader that does not check the kind.
    ///
    /// # Errors
    ///
    /// The errors of [`Self::resolve_asset`], and `project.asset.kind` or `content_root.kind`
    /// when the asset's kind is not in `kinds`.
    pub fn resolve_asset_kind(&self, id: &str, kinds: &[&str]) -> Result<PathBuf> {
        if id.starts_with('@') {
            return self.content_roots.resolve_kind(id, kinds);
        }
        let asset = self
            .assets
            .get(id)
            .ok_or_else(|| Error::new("project.asset.unknown", format!("Unknown asset {id}")))?;
        if !kinds.contains(&asset.kind.as_str()) {
            return Err(Error::new(
                "project.asset.kind",
                format!(
                    "Asset {id} is a {} asset; expected one of: {}",
                    asset.kind,
                    kinds.join(", ")
                ),
            ));
        }
        confined_file(&self.root, &asset.path)
    }
    /// The declaration of the project asset `id`, requiring the kind `kind`.
    ///
    /// # Errors
    ///
    /// `project.asset.unknown` for an undeclared ID and `project.asset.kind` for another kind.
    pub fn require_asset(&self, id: &str, kind: &str) -> Result<&Asset> {
        let asset = self
            .assets
            .get(id)
            .ok_or_else(|| Error::new("project.asset.unknown", format!("Unknown asset {id}")))?;
        if asset.kind != kind {
            return Err(Error::new(
                "project.asset.kind",
                format!("Asset {id} must be {kind}"),
            ));
        }
        Ok(asset)
    }
    /// Validates `scene` against this project: its structure, custom components, asset references
    /// and feature components.
    ///
    /// # Errors
    ///
    /// The errors of [`Scene::validate`] and [`Self::validate_feature_components`],
    /// `component.schema.invalid` for a custom component, `project.asset.unknown`,
    /// `project.asset.kind` or `project.asset.stream` for a bad reference, and the errors of a
    /// referenced material graph.
    ///
    /// # Panics
    ///
    /// The panics of [`Self::validate_feature_components`].
    pub fn validate_scene(&self, scene: &Scene) -> Result<()> {
        scene.validate()?;
        for entity in &scene.entities {
            self.component_catalog.validate_entity(scene, entity)?;
            let c = &entity.components;
            if let Some(camera) = &c.camera3d
                && let Some(indirect) = &camera.lighting.indirect
            {
                self.require_asset(indirect, "indirect")?;
            }
            for lut in c
                .post_process
                .iter()
                .flat_map(|p| p.asset_refs())
                .chain(c.post_process_volume.iter().flat_map(|v| v.asset_refs()))
            {
                self.require_asset(lut, "lut")?;
            }
            if let Some(material) = &c.material {
                if let Some(shader) = &material.shader {
                    if self
                        .assets
                        .get(shader)
                        .is_some_and(|asset| asset.kind == "graph")
                    {
                        let graph = crate::graphs::load_graph(self, shader)?;
                        if graph.kind != engine_material_graph::KIND {
                            return Err(Error::new(
                                "project.asset.kind",
                                format!("Asset {shader} must be shader or a material graph"),
                            ));
                        }
                    } else {
                        self.require_asset(shader, "shader")?;
                    }
                }
                if let Some(texture) = &material.texture {
                    self.validate_streamable_texture(texture)?;
                }
                for texture in [
                    &material.metallic_roughness_texture,
                    &material.normal_texture,
                ]
                .into_iter()
                .flatten()
                {
                    self.require_asset(texture, "texture")?;
                }
            }
            if let Some(s) = &c.script {
                self.require_asset(&s.asset, "script")?;
            }
            if let Some(m) = &c.mesh_renderer {
                self.require_asset(&m.mesh, "mesh")?;
                if let Some(t) = &m.texture {
                    self.require_asset(t, "texture")?;
                }
            }
            if let Some(lods) = &c.mesh_lods {
                for mesh in &lods.meshes {
                    self.require_asset(mesh, "mesh")?;
                }
            }
            if let Some(s) = &c.sprite_renderer {
                self.validate_streamable_texture(&s.texture)?;
            }
            if let Some(texture) = c.particle_emitter.as_ref().and_then(|p| p.texture.as_ref()) {
                self.require_asset(texture, "texture")?;
            }
        }
        self.validate_feature_components(scene)
    }
    /// Checks a texture field that takes a catalog texture or a `stream:<name>` texture stream.
    /// Streams are registered natively at runtime, so only the form of their name is checked.
    fn validate_streamable_texture(&self, texture: &str) -> Result<()> {
        match texture.strip_prefix(crate::rendering3d::STREAM_TEXTURE_PREFIX) {
            Some(name) if crate::rendering3d::valid_stream_name(name) => Ok(()),
            Some(_) => Err(Error::new(
                "project.asset.stream",
                format!("Invalid texture stream reference {texture}"),
            )),
            None => self.require_asset(texture, "texture").map(drop),
        }
    }
    /// Validates the feature components of `scene` that reference assets or carry semantic
    /// constraints beyond the JSON schema (acoustics and every world feature). Unlike
    /// [`Self::validate_scene`] it does not require parents to live in `scene`, so it also
    /// serves streamed cells, whose roots may parent to entities of the running world.
    ///
    /// # Errors
    ///
    /// The diagnostic of the first feature validator that rejects the scene.
    ///
    /// # Panics
    ///
    /// Only if a built-in script signature were invalid, a programming error.
    pub fn validate_feature_components(&self, scene: &Scene) -> Result<()> {
        crate::acoustics::document::validate_scene(self, scene)?;
        crate::networking::components::validate_scene(scene)?;
        crate::ai::document::validate_scene(self, scene)?;
        crate::world::coordinates::component::validate_scene(scene)?;
        crate::world::pcg::component::validate_scene(self, scene)?;
        crate::world::streaming::component::validate_scene(self, scene)?;
        crate::world::terrain::component::validate_scene(self, scene)?;
        crate::world::foliage::component::validate_scene(self, scene)?;
        crate::world::water::component::validate_scene(self, scene)?;
        crate::world::tilemap::validate::validate_scene(self, scene)?;
        crate::scripting::check::validate_scene(self, scene)?;
        Ok(())
    }
    /// Validate all declared scenes/content, not only the startup scene.
    ///
    /// # Errors
    ///
    /// The diagnostic of the first scene, asset or localization check that fails, including a file
    /// that cannot be read, is over its size limit or does not parse.
    ///
    /// # Panics
    ///
    /// The panics of [`Self::validate_scene`].
    pub fn validate(&self) -> Result<()> {
        self.validate_scene(&self.scene)?;
        crate::indirect::load_indirect_assets(self)?;
        for asset in self.assets.values() {
            let file = self.resolve_asset(&asset.id)?;
            match asset.kind.as_str() {
                "scene" | "prefab" => self.validate_scene(&load_scene(&self.root, &asset.path)?)?,
                "model" => {
                    crate::model_import::load_model(&file)?;
                }
                "animation" => {
                    crate::simulation::clip::load_clip(self, &asset.id)?;
                }
                "navigation" => {
                    crate::simulation::navmesh::load_navmesh(self, &asset.id)?;
                }
                "pcg" => {
                    crate::world::pcg::component::load_graph(self, &asset.id)?;
                }
                "partition" => {
                    let manifest =
                        crate::world::streaming::component::load_manifest(self, &asset.id)?;
                    for cell in &manifest.cells {
                        confined_file(&self.root, Path::new(&cell.file))?;
                        let scene = load_scene(&self.root, Path::new(&cell.file))?;
                        self.validate_feature_components(&scene)
                            .map_err(|e| e.with_context(&format!("cell {}", cell.file)))?;
                    }
                }
                "acoustics" => {
                    let bytes = read_bounded(
                        &file,
                        crate::acoustics::document::MAX_BAKED_DOCUMENT_BYTES as u64,
                    )?;
                    crate::acoustics::document::validate_document(&asset.id, &bytes)?;
                }
                "graph" => crate::graphs::validate_asset(self, &asset.id)?,
                "tileset" => {
                    crate::world::tilemap::assets::load_tileset(self, &asset.id)?;
                }
                "terrain" => {
                    crate::world::terrain::assets::load_terrain(self, &asset.id)?;
                }
                "foliage" => {
                    crate::world::foliage::assets::load_foliage(self, &asset.id)?;
                }
                "tilemap" => {
                    // A map is validated against the tileset of the entities that use it.
                    engine_tilemap::Tilemap::from_json(
                        &read_bounded(&file, 16 * 1024 * 1024)?,
                        None,
                    )
                    .map_err(|e| Error::new(e.code(), e.message()))?;
                }
                "gameplay" => {
                    crate::gameplay::component::load_definitions(self, &asset.id)?;
                }
                "mesh" => {
                    crate::content::load_mesh(&file)?;
                }
                "texture" => {
                    crate::content::load_texture(&file)?;
                }
                "font" => {
                    let font = crate::content::load_font(&file)?;
                    self.require_asset(&font.texture, "texture")?;
                    let texture =
                        crate::content::load_texture(&self.resolve_asset(&font.texture)?)?;
                    font.validate(texture.width, texture.height)?;
                }
                "font_face" => {
                    crate::content::load_font_face(&file)?;
                }
                "font_config" => {
                    let config = crate::content::load_font_config(&file)?;
                    let faces = self
                        .assets
                        .values()
                        .filter(|a| a.kind == "font_face")
                        .map(|a| a.id.clone())
                        .collect();
                    config.validate_against(&faces)?;
                }
                "string_table" => {
                    crate::localization::document::load_string_table(&file)?;
                }
                "caption_track" => {
                    crate::captions::track::load_caption_track(&file)?;
                }
                "script" => {
                    read_bounded(&file, 1024 * 1024)?;
                }
                "text_script" => {
                    crate::scripting::check::check_text_asset(self, &asset.id)?;
                }
                _ => {}
            }
        }
        crate::localization::document::validate_project(self)
    }
}

fn validate_steam(steam: &SteamManifest) -> Result<()> {
    let invalid = |message: String| Error::new("project.steam.invalid", message);
    if steam.app_id == 0 {
        return Err(invalid("steam.app_id must be non-zero".into()));
    }
    if steam.rich_presence.len() > 20 {
        return Err(invalid("steam.rich_presence allows at most 20 keys".into()));
    }
    for (key, value) in &steam.rich_presence {
        if key.is_empty() || key.len() > 64 || value.len() > 256 {
            return Err(invalid(format!(
                "steam.rich_presence key {key:?} must be 1-64 bytes with a value of at most 256 bytes"
            )));
        }
        if key.contains('\0') || value.contains('\0') {
            return Err(invalid(format!(
                "steam.rich_presence entry {key:?} contains a NUL byte"
            )));
        }
    }
    Ok(())
}

/// The manifest's assets by ID, with their IDs, kinds and confined paths checked.
fn index_assets(root: &Path, declared: Vec<Asset>) -> Result<BTreeMap<String, Asset>> {
    let mut assets = BTreeMap::new();
    let mut paths = BTreeSet::new();
    for asset in declared {
        if asset.id.starts_with('@') {
            return Err(Error::new(
                "project.asset.id.reserved",
                "Asset IDs starting with '@' are reserved for content roots",
            ));
        }
        if !identifier(&asset.id) || assets.contains_key(&asset.id) {
            return Err(Error::new(
                "project.asset.id.duplicate",
                "Invalid or duplicate asset ID",
            ));
        }
        if ![
            "script",
            "text_script",
            "mesh",
            "texture",
            "indirect",
            "font",
            "font_face",
            "font_config",
            "string_table",
            "caption_track",
            "locale_config",
            "audio",
            "video",
            "scene",
            "shader",
            "prefab",
            "model",
            "animation",
            "navigation",
            "acoustics",
            "pcg",
            "partition",
            "lut",
            "graph",
            "tileset",
            "tilemap",
            "terrain",
            "foliage",
            "gameplay",
        ]
        .contains(&asset.kind.as_str())
        {
            return Err(Error::new("project.asset.kind", "Unsupported asset kind"));
        }
        let file = confined_file(root, &asset.path)?;
        if !paths.insert(file.to_string_lossy().to_lowercase()) {
            return Err(Error::new(
                "project.asset.path.duplicate",
                "Asset paths must be unique",
            ));
        }
        if asset.kind == "script" && file.extension().and_then(|e| e.to_str()) != Some("rs") {
            return Err(Error::new(
                "project.script.language",
                "Native scripts must be Rust .rs sources",
            ));
        }
        if asset.kind == "text_script" && file.extension().and_then(|e| e.to_str()) != Some("rhai")
        {
            return Err(Error::new(
                "project.script.language",
                "Text scripts must be .rhai sources",
            ));
        }
        assets.insert(asset.id.clone(), asset);
    }
    Ok(assets)
}
