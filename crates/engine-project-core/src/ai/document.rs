//! Catalog descriptors and scene checks of every AI and gameplay component.
use super::{
    component::{descriptor, validate_behavior_trees},
    env_query::component as env_query,
    perception::component as perception,
    smart_object::component as smart_object,
    state_tree::component as state_tree,
};
use crate::{
    Error, Project, Result, Scene,
    gameplay::{component as gameplay, progression::component as progression},
};

/// Catalog descriptors of this module's components.
///
/// # Panics
/// Only if a built-in default value of a component descriptor failed to serialize, a programming
/// error.
pub fn descriptors() -> Vec<crate::ComponentDescriptor> {
    let mut all = vec![descriptor(), state_tree::descriptor()];
    all.extend(perception::descriptors());
    all.push(env_query::descriptor());
    all.push(smart_object::descriptor());
    all.push(gameplay::descriptor());
    all.extend(progression::descriptors());
    all
}

/// Scene-level checks of every AI component: see [`validate_behavior_trees`] and
/// [`state_tree::validate_scene`].
///
/// # Errors
/// Returns the error of the first invalid AI component or missing asset.
pub fn validate_scene(project: &Project, scene: &Scene) -> Result<()> {
    validate_behavior_trees(project, scene)?;
    state_tree::validate_scene(project, scene)?;
    perception::validate_scene(project, scene)?;
    gameplay::validate_scene(project, scene)?;
    validate_queries_and_objects(project, scene)
}

/// Query templates and smart objects: values within bounds, query names unique across
/// the scene, navmesh assets exist.
fn validate_queries_and_objects(project: &Project, scene: &Scene) -> Result<()> {
    let mut names = std::collections::BTreeSet::new();
    for entity in &scene.entities {
        let custom = &entity.components.custom;
        if let Some(value) = custom.get(env_query::ENVIRONMENT_QUERIES) {
            let queries: env_query::EnvironmentQueries =
                serde_json::from_value(value.data.clone())?;
            queries.check()?;
            for template in &queries.queries {
                if !names.insert(template.name.clone()) {
                    return Err(Error::new(
                        "env_query.duplicate",
                        format!("query name {:?} repeats across the scene", template.name),
                    ));
                }
                if let Some(navmesh) = &template.navmesh {
                    project.require_asset(navmesh, "navigation")?;
                }
            }
        }
        if let Some(value) = custom.get(smart_object::SMART_OBJECT) {
            let object: smart_object::SmartObject = serde_json::from_value(value.data.clone())?;
            object.check()?;
        }
    }
    Ok(())
}
