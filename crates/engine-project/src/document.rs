//! Scene authoring: edit operations, and a document with undo history and revision checks.
use crate::{Error, Result, schema::*};
use std::path::Path;

/// One edit of a scene, as [`SceneDocument::apply`] takes it. Serialized with its name in `op`.
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum EditOperation {
    /// Write a built-in component (`Transform`) or a custom one, whose name has a dot
    /// (`engine.AudioEmitter`).
    SetComponent {
        /// ID of the entity.
        entity_id: String,
        /// Name of the component.
        component: String,
        /// The serialized component.
        value: serde_json::Value,
        /// Merge the top-level fields into an existing component instead of replacing it.
        #[serde(default)]
        merge: bool,
    },
    /// Remove a component; removing one the entity lacks does nothing.
    RemoveComponent {
        /// ID of the entity.
        entity_id: String,
        /// Name of a built-in or catalog component.
        component: String,
    },
    /// Give an entity another parent.
    Reparent {
        /// ID of the entity.
        entity_id: String,
        /// ID of the new parent; `None` makes it a root.
        parent: Option<String>,
    },
    /// Append the entities of a prefab asset.
    InstantiatePrefab {
        /// ID of the `prefab` asset.
        asset: String,
        /// Prefix of the new entity IDs, 1 to 128 bytes.
        prefix: String,
        /// ID of the parent of the prefab's roots.
        parent: Option<String>,
    },
    /// Apply several operations as one edit, all or none.
    Batch {
        /// At most 1024 operations, in order; nesting is limited to 16 levels.
        operations: Vec<EditOperation>,
    },
    /// Set the local position of an entity that has a `Transform`.
    SetPosition {
        /// ID of the entity.
        entity_id: String,
        /// The new local position.
        position: [f32; 3],
    },
    /// Attach a native script, replacing the previous one.
    SetScript {
        /// ID of the entity.
        entity_id: String,
        /// ID of the `script` asset; `None` removes the script.
        asset: Option<String>,
    },
    /// Set or remove the mesh renderer.
    SetMeshRenderer {
        /// ID of the entity.
        entity_id: String,
        /// The new renderer; `None` removes it.
        value: Option<MeshRenderer>,
    },
    /// Append a new entity. Its ID must not already exist in the scene.
    CreateEntity {
        /// The new entity.
        entity: SceneEntity,
    },
    /// Replace the entity whose ID equals `entity.id` wholesale.
    ReplaceEntity {
        /// The replacement.
        entity: SceneEntity,
    },
    /// Remove an entity. Scene validation rejects dangling references to it.
    DeleteEntity {
        /// ID of the entity.
        entity_id: String,
    },
}

fn unknown_entity(id: &str) -> Error {
    Error::new("scene.entity.unknown", format!("Unknown entity {id}"))
}
fn entity_mut<'a>(scene: &'a mut Scene, id: &str) -> Result<&'a mut SceneEntity> {
    scene
        .entities
        .iter_mut()
        .find(|e| e.id == id)
        .ok_or_else(|| unknown_entity(id))
}
/// Write `component` of `entity`, merging the top-level fields when `merge` is set.
fn set_component(
    entity: &mut SceneEntity,
    component: &str,
    value: serde_json::Value,
    merge: bool,
) -> Result<()> {
    let mut components = serde_json::to_value(&entity.components)?;
    let custom = component.contains('.');
    if custom && !components["custom"].is_object() {
        components["custom"] = serde_json::json!({});
    }
    let slot = if custom {
        &mut components["custom"][component]
    } else {
        &mut components[component]
    };
    *slot = if merge {
        match (slot.as_object(), value.as_object()) {
            (Some(existing), Some(patch)) => {
                let mut merged = existing.clone();
                merged.extend(patch.clone());
                serde_json::Value::Object(merged)
            }
            _ => value,
        }
    } else {
        value
    };
    entity.components = serde_json::from_value(components)?;
    Ok(())
}
fn remove_component(
    project: &Project,
    candidate: &mut Scene,
    entity_id: &str,
    component: &str,
) -> Result<()> {
    if !COMPONENT_NAMES.contains(&component) && !project.component_catalog.0.contains_key(component)
    {
        return Err(Error::new("scene.component.unknown", "Unknown component"));
    }
    let entity = entity_mut(candidate, entity_id)?;
    if component.contains('.') {
        entity.components.custom.remove(component);
    } else {
        let mut value = serde_json::to_value(&entity.components)?;
        value
            .as_object_mut()
            .ok_or_else(|| Error::new("scene.component.invalid", "Expected component object"))?
            .remove(component);
        entity.components = serde_json::from_value(value)?;
    }
    Ok(())
}
/// Append the entities of the prefab `asset`, with prefixed IDs, under `parent`.
fn instantiate_prefab(
    project: &Project,
    candidate: &mut Scene,
    asset: &str,
    prefix: &str,
    parent: Option<&str>,
) -> Result<()> {
    if prefix.is_empty() || prefix.len() > 128 {
        return Err(Error::new(
            "scene.prefab.prefix",
            "Prefab requires a bounded nonempty ID prefix",
        ));
    }
    let asset = project.require_asset(asset, "prefab")?;
    let prefab = load_scene(&project.root, &asset.path)?;
    if candidate
        .entities
        .len()
        .saturating_add(prefab.entities.len())
        > 65536
    {
        return Err(Error::new(
            "scene.prefab.limit",
            "Prefab would exceed scene capacity",
        ));
    }
    candidate
        .entities
        .extend(prefab_entities(project, prefab.entities, prefix, parent));
    Ok(())
}
/// A scene under edit, with its project and undo history.
///
/// Authoring history is separate from live ECS state. Revision checks reject stale edits.
pub struct SceneDocument {
    project: Project,
    scene: Scene,
    revision: String,
    saved_revision: String,
    undo: Vec<Scene>,
    redo: Vec<Scene>,
    playing: bool,
}
impl SceneDocument {
    /// Load the project at `manifest` and open its startup scene.
    ///
    /// # Errors
    ///
    /// The errors of [`Project::load`].
    ///
    /// # Panics
    ///
    /// The panics of [`Project::load`].
    pub fn load(manifest: impl AsRef<Path>) -> Result<Self> {
        Ok(Self::new(Project::load(manifest)?))
    }
    /// A clean document over the scene in `project`.
    #[must_use]
    pub fn new(project: Project) -> Self {
        let scene = project.scene.clone();
        let revision = scene.revision();
        Self {
            project,
            scene,
            revision: revision.clone(),
            saved_revision: revision,
            undo: vec![],
            redo: vec![],
            playing: false,
        }
    }
    /// A document over an arbitrary scene of `project`, not only its startup
    /// scene. The scene's `source` decides where [`Self::save`] writes.
    #[must_use]
    pub fn for_scene(project: &Project, scene: Scene) -> Self {
        let mut project = project.clone();
        project.scene = scene;
        Self::new(project)
    }
    /// The project, with the scene as it was opened or last saved.
    pub fn project(&self) -> &Project {
        &self.project
    }
    /// The scene with every edit so far.
    pub fn snapshot(&self) -> &Scene {
        &self.scene
    }
    /// Revision of [`Self::snapshot`]; the edit methods take it as `expected`.
    pub fn revision(&self) -> &str {
        &self.revision
    }
    /// Whether the scene differs from the one last saved.
    pub fn is_dirty(&self) -> bool {
        self.revision != self.saved_revision
    }
    /// Whether [`Self::begin_play`] ran without [`Self::end_play`] since.
    pub fn is_playing(&self) -> bool {
        self.playing
    }
    fn check(&self, expected: &str) -> Result<()> {
        if self.revision != expected {
            Err(Error::new(
                "scene.revision.conflict",
                "Scene changed since the supplied revision",
            ))
        } else {
            Ok(())
        }
    }
    /// Apply `operation` and return the new revision. The previous scene goes on the undo history
    /// (at most 1024 steps) and the redo history is cleared.
    ///
    /// # Errors
    ///
    /// `scene.revision.conflict` when `expected` is not the current revision, the error of the
    /// operation (`scene.*`, `project.*` or a JSON error), and those of
    /// [`Project::validate_scene`] for the result. The document is unchanged on error.
    ///
    /// # Panics
    ///
    /// The panics of [`Project::validate_scene`].
    pub fn apply(&mut self, operation: EditOperation, expected: &str) -> Result<String> {
        self.check(expected)?;
        let mut candidate = self.scene.clone();
        Self::apply_candidate(&self.project, &mut candidate, operation, 0, &mut 1024)?;
        self.project.validate_scene(&candidate)?;
        self.undo
            .push(std::mem::replace(&mut self.scene, candidate));
        if self.undo.len() > 1024 {
            self.undo.remove(0);
        }
        self.redo.clear();
        self.revision = self.scene.revision();
        Ok(self.revision.clone())
    }
    fn apply_candidate(
        project: &Project,
        candidate: &mut Scene,
        operation: EditOperation,
        depth: usize,
        remaining: &mut usize,
    ) -> Result<()> {
        if *remaining == 0 {
            return Err(Error::new(
                "scene.batch.limit",
                "Total batch exceeds 1024 operations",
            ));
        }
        *remaining -= 1;
        if depth > 16 {
            return Err(Error::new("scene.batch.limit", "Batch nesting exceeds 16"));
        }
        match operation {
            EditOperation::Batch { operations } => {
                if operations.len() > 1024 {
                    return Err(Error::new(
                        "scene.batch.limit",
                        "At most 1024 edits per batch",
                    ));
                }
                for operation in operations {
                    Self::apply_candidate(project, candidate, operation, depth + 1, remaining)?;
                }
            }
            EditOperation::SetComponent {
                entity_id,
                component,
                value,
                merge,
            } => set_component(entity_mut(candidate, &entity_id)?, &component, value, merge)?,
            EditOperation::RemoveComponent {
                entity_id,
                component,
            } => remove_component(project, candidate, &entity_id, &component)?,
            EditOperation::Reparent { entity_id, parent } => {
                entity_mut(candidate, &entity_id)?.parent = parent;
            }
            EditOperation::InstantiatePrefab {
                asset,
                prefix,
                parent,
            } => instantiate_prefab(project, candidate, &asset, &prefix, parent.as_deref())?,
            EditOperation::SetPosition {
                entity_id,
                position,
            } => {
                let transform = entity_mut(candidate, &entity_id)?
                    .components
                    .transform
                    .as_mut()
                    .ok_or_else(|| {
                        Error::new("scene.transform.missing", "Entity has no Transform")
                    })?;
                transform.position = position;
            }
            EditOperation::SetScript { entity_id, asset } => {
                entity_mut(candidate, &entity_id)?.components.script =
                    asset.map(|asset| Script { version: 1, asset });
            }
            EditOperation::SetMeshRenderer { entity_id, value } => {
                entity_mut(candidate, &entity_id)?.components.mesh_renderer = value;
            }
            EditOperation::CreateEntity { entity } => {
                if candidate.entities.iter().any(|e| e.id == entity.id) {
                    return Err(Error::new(
                        "scene.entity.id.duplicate",
                        format!("Entity {} already exists", entity.id),
                    ));
                }
                candidate.entities.push(entity);
            }
            EditOperation::ReplaceEntity { entity } => {
                let id = entity.id.clone();
                *entity_mut(candidate, &id)? = entity;
            }
            EditOperation::DeleteEntity { entity_id } => {
                let index = candidate
                    .entities
                    .iter()
                    .position(|e| e.id == entity_id)
                    .ok_or_else(|| unknown_entity(&entity_id))?;
                candidate.entities.remove(index);
            }
        }
        Ok(())
    }
    /// Take back the last edit and return the new revision.
    ///
    /// # Errors
    ///
    /// `scene.revision.conflict` when `expected` is not the current revision, and
    /// `scene.undo.empty`.
    pub fn undo(&mut self, expected: &str) -> Result<String> {
        self.check(expected)?;
        let previous = self
            .undo
            .pop()
            .ok_or_else(|| Error::new("scene.undo.empty", "Nothing to undo"))?;
        self.redo.push(std::mem::replace(&mut self.scene, previous));
        self.revision = self.scene.revision();
        Ok(self.revision.clone())
    }
    /// Apply the last undone edit again and return the new revision.
    ///
    /// # Errors
    ///
    /// `scene.revision.conflict` when `expected` is not the current revision, and
    /// `scene.redo.empty`.
    pub fn redo(&mut self, expected: &str) -> Result<String> {
        self.check(expected)?;
        let next = self
            .redo
            .pop()
            .ok_or_else(|| Error::new("scene.redo.empty", "Nothing to redo"))?;
        self.undo.push(std::mem::replace(&mut self.scene, next));
        self.revision = self.scene.revision();
        Ok(self.revision.clone())
    }
    /// Write the scene to its `source` file, atomically, and return its revision.
    ///
    /// # Errors
    ///
    /// `scene.revision.conflict` when `expected` is not the current revision; the errors of
    /// [`Project::validate_scene`]; those of [`confined_file`], for example when the file does not
    /// exist; and `persistence.*` or an I/O error when it cannot be replaced.
    ///
    /// # Panics
    ///
    /// The panics of [`Project::validate_scene`].
    pub fn save(&mut self, expected: &str) -> Result<String> {
        self.check(expected)?;
        self.project.validate_scene(&self.scene)?;
        let destination = confined_file(&self.project.root, &self.scene.source)?;
        let bytes = serde_json::to_vec_pretty(&self.scene)?;
        // The replacement goes through a temporary file, which Unix creates with
        // mode 0600; remember the scene's own mode and put it back afterwards.
        #[cfg(unix)]
        let original_permissions = std::fs::metadata(&destination)
            .ok()
            .map(|m| m.permissions());
        crate::persistence::atomic_replace(&destination, &bytes, None)?;
        #[cfg(unix)]
        if let Some(permissions) = original_permissions {
            // Best effort: the scene is already saved atomically.
            let _ = std::fs::set_permissions(&destination, permissions);
        }
        self.saved_revision = self.revision.clone();
        self.project.scene = self.scene.clone();
        Ok(self.revision.clone())
    }
    /// Load the project again from its manifest and open its startup scene, without history.
    ///
    /// # Errors
    ///
    /// `scene.play.active` during play, `scene.unsaved` when the document is dirty and
    /// `discard_unsaved` is false, and the errors of [`Project::load`].
    ///
    /// # Panics
    ///
    /// The panics of [`Project::load`].
    pub fn reload(&mut self, discard_unsaved: bool) -> Result<()> {
        if self.playing {
            return Err(Error::new(
                "scene.play.active",
                "Stop play before reloading",
            ));
        }
        if self.is_dirty() && !discard_unsaved {
            return Err(Error::new(
                "scene.unsaved",
                "Reload would discard unsaved work",
            ));
        }
        let project = Project::load(&self.project.manifest)?;
        *self = Self::new(project);
        Ok(())
    }
    /// Start play and return the project with the edited scene, for a `Runtime`.
    ///
    /// # Errors
    ///
    /// `scene.revision.conflict` when `expected` is not the current revision,
    /// `scene.play.active` during play, and the errors of [`Project::validate_scene`].
    ///
    /// # Panics
    ///
    /// The panics of [`Project::validate_scene`].
    pub fn begin_play(&mut self, expected: &str) -> Result<Project> {
        self.check(expected)?;
        if self.playing {
            return Err(Error::new("scene.play.active", "Play is already active"));
        }
        self.project.validate_scene(&self.scene)?;
        let mut play = self.project.clone();
        play.scene = self.scene.clone();
        self.playing = true;
        Ok(play)
    }
    /// End play; the document is as it was before.
    pub fn end_play(&mut self) {
        self.playing = false;
    }
}
