//! Extraction of the physics render data into the render world.
//!
//! The render features read the *extracted* world (`FeatureContext::world`), which only holds
//! components registered with `EngineApp::extract_component`. The physics render data lives in
//! simulation-world resources (`PhysicsRenderData`, the destruction state, the physics service
//! behind the debug view), so [`extract_physics_render`] copies what the features need into a
//! [`PhysicsRenderExtract`] resource of the render world during the `Extract` stage.
//! [`install_physics_extraction`] adds it to an `EngineApp`.

use crate::config::{PhysicsRenderConfig, PhysicsRenderToggles};
use crate::error::Result;
use bevy_ecs::prelude::*;
use engine_core::{EngineApp, ExtractionSet, RenderWorld, Stage};
use engine_project::Transform;
use engine_project::simulation::physics::{
    DebugSegment, Fractured, FragmentRender, FragmentRenderer, PhysicsRenderData, debug_view,
    deformable_debug_segments, fragment_mesh, fragments,
};
use glam::{Mat4, Quat, Vec3};
use std::sync::Arc;

/// Whether the debug segments are available this frame.
#[non_exhaustive]
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum DebugState {
    /// `debug_view` produced segments.
    On,
    /// No segments, with the engine's reason (for example `engine.PhysicsSettings.debug` is
    /// off or there is no physics service).
    #[default]
    Off,
    /// Extraction was disabled by [`PhysicsRenderConfig::enabled`].
    Disabled,
}

/// One live destruction fragment to draw.
#[derive(Clone, Debug)]
pub struct FragmentDraw {
    /// The `Fractured` entity the fragment came from.
    pub owner: Entity,
    /// The fragment entity.
    pub fragment: Entity,
    /// The fragment's world matrix.
    pub world_from_local: Mat4,
    /// The fragment's render mesh.
    pub mesh: Arc<FragmentRender>,
}

/// Per-category content revisions. A feature re-uploads its buffers only when its own
/// category changed, so animated debug lines or fragments do not force the (large) deformable
/// buffers to re-upload every frame.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ExtractRevisions {
    /// Cloth revision.
    pub cloth: u64,
    /// Soft-body revision.
    pub soft_bodies: u64,
    /// Fluid revision.
    pub fluid: u64,
    /// Fragment revision.
    pub fragments: u64,
    /// Debug-segment revision.
    pub debug: u64,
}
impl ExtractRevisions {
    /// Sum of the categories: changes whenever any category changed.
    pub fn total(&self) -> u64 {
        self.cloth + self.soft_bodies + self.fluid + self.fragments + self.debug
    }
}

/// Physics render data copied into the render world.
#[derive(Resource, Clone, Debug, Default)]
pub struct PhysicsRenderExtract {
    /// Changes whenever any content changed ([`ExtractRevisions::total`]).
    pub revision: u64,
    /// Per-category revisions; each feature compares its own.
    pub revisions: ExtractRevisions,
    /// Cloth, soft-body and fluid render data of the enabled features.
    pub data: PhysicsRenderData,
    /// Debug-view and deformable debug segments, at most `max_debug_segments`.
    pub debug: Vec<DebugSegment>,
    /// More segments existed than `max_debug_segments`.
    pub debug_truncated: bool,
    /// Whether `debug` was produced.
    pub debug_state: DebugState,
    /// Why `debug` is empty when `debug_state` is not `On`.
    pub debug_reason: Option<String>,
    /// Live fragments, at most `max_fragments`.
    pub fragments: Vec<FragmentDraw>,
    /// More fragments existed than `max_fragments`.
    pub fragments_truncated: bool,
    /// `Fractured` entities (the simulation world's ids) whose intact mesh should not draw.
    pub fractured: Vec<Entity>,
}

/// Builds the extract from the simulation world. `previous` is the last extract; unchanged
/// physics data is moved from it instead of cloned again.
pub fn build_extract(
    world: &mut World,
    config: &PhysicsRenderConfig,
    previous: Option<PhysicsRenderExtract>,
) -> PhysicsRenderExtract {
    let mut previous = previous;
    let enabled = config.enabled;
    let mut out = PhysicsRenderExtract::default();
    // What the previous extract held, read before its data may be moved into the new one.
    let held = HeldData::of(previous.as_ref());
    let data_changed = extract_data(world, enabled, previous.as_mut(), &mut out);
    if enabled.debug_lines {
        extract_debug(world, config.max_debug_segments, &mut out);
    } else {
        out.debug_state = DebugState::Disabled;
    }
    if enabled.fragments {
        extract_fragments(world, config.max_fragments, &mut out);
    }
    bump_revisions(previous.as_ref(), held, data_changed, &mut out);
    out
}

/// Which data categories an extract held.
#[derive(Clone, Copy)]
struct HeldData {
    cloth: bool,
    soft: bool,
    fluid: bool,
}
impl HeldData {
    fn of(extract: Option<&PhysicsRenderExtract>) -> Self {
        Self {
            cloth: extract.is_some_and(|p| !p.data.cloths.is_empty()),
            soft: extract.is_some_and(|p| !p.data.soft_bodies.is_empty()),
            fluid: extract.is_some_and(|p| !p.data.fluids.is_empty()),
        }
    }
}

/// Copies (or moves from `previous`) the enabled deformable and fluid data into `out`;
/// `true` when the simulation's data changed since `previous`.
fn extract_data(
    world: &World,
    enabled: PhysicsRenderToggles,
    previous: Option<&mut PhysicsRenderExtract>,
    out: &mut PhysicsRenderExtract,
) -> bool {
    if !(enabled.cloth || enabled.soft_bodies || enabled.fluid) {
        return false;
    }
    let Some(source) = world.get_resource::<PhysicsRenderData>() else {
        return previous.is_some_and(|p| p.data.frame != 0);
    };
    let mut changed = false;
    if let Some(last) = previous.filter(|p| p.data.frame == source.frame && p.data.frame != 0) {
        out.data = std::mem::take(&mut last.data);
    } else {
        out.data = source.clone();
        changed = true;
    }
    if !enabled.cloth {
        out.data.cloths.clear();
    }
    if !enabled.soft_bodies {
        out.data.soft_bodies.clear();
    }
    if !enabled.fluid {
        out.data.fluids.clear();
    }
    changed
}

/// Fills the debug segments, at most `max_segments`, and their state.
fn extract_debug(world: &mut World, max_segments: usize, out: &mut PhysicsRenderExtract) {
    match debug_view(world) {
        Ok(view) => {
            let mut lines = view.lines(max_segments);
            let mut truncated = lines.truncated;
            let room = max_segments - lines.segments.len();
            match deformable_debug_segments(world, room) {
                Ok(extra) => {
                    truncated |= extra.truncated;
                    lines.segments.extend(extra.segments);
                }
                Err(error) => out.debug_reason = Some(error.to_string()),
            }
            out.debug = lines.segments;
            out.debug_truncated = truncated;
            out.debug_state = DebugState::On;
        }
        Err(error) => {
            out.debug_state = DebugState::Off;
            out.debug_reason = Some(error.to_string());
        }
    }
}

/// Fills the fractured owners and at most `max_fragments` of their fragments.
fn extract_fragments(world: &mut World, max_fragments: usize, out: &mut PhysicsRenderExtract) {
    let owners: Vec<Entity> = world
        .query_filtered::<Entity, With<Fractured>>()
        .iter(world)
        .collect();
    out.fractured = owners.clone();
    'owners: for owner in owners {
        for info in fragments(world, owner) {
            if out.fragments.len() >= max_fragments {
                out.fragments_truncated = true;
                break 'owners;
            }
            let (Some(mesh), Some(transform)) = (
                fragment_mesh(world, info.entity),
                world.get::<Transform>(info.entity),
            ) else {
                continue;
            };
            out.fragments.push(FragmentDraw {
                owner,
                fragment: info.entity,
                world_from_local: transform_matrix(transform),
                mesh,
            });
        }
    }
}

/// Advances the revision of every category that changed since `previous`.
fn bump_revisions(
    previous: Option<&PhysicsRenderExtract>,
    held: HeldData,
    data_changed: bool,
    out: &mut PhysicsRenderExtract,
) {
    let base = previous.map(|p| p.revisions).unwrap_or_default();
    let first = previous.is_none();
    let bump = |revision: u64, changed: bool| revision + u64::from(changed || first);
    // Data categories re-upload when the simulation refreshed them and they hold (or held)
    // something.
    out.revisions.cloth = bump(
        base.cloth,
        data_changed && (held.cloth || !out.data.cloths.is_empty()),
    );
    out.revisions.soft_bodies = bump(
        base.soft_bodies,
        data_changed && (held.soft || !out.data.soft_bodies.is_empty()),
    );
    out.revisions.fluid = bump(
        base.fluid,
        data_changed && (held.fluid || !out.data.fluids.is_empty()),
    );
    // Debug lines animate whenever they exist; a frame that drops them changes the buffer once.
    let had_debug = previous.is_some_and(|p| !p.debug.is_empty());
    out.revisions.debug = bump(base.debug, !out.debug.is_empty() || had_debug);
    let fragments_same = previous.is_some_and(|p| same_fragments(&p.fragments, &out.fragments));
    out.revisions.fragments = bump(base.fragments, !fragments_same);
    out.revision = out.revisions.total();
}

/// Whether two fragment lists draw identically (same entities, transforms and shared meshes).
fn same_fragments(a: &[FragmentDraw], b: &[FragmentDraw]) -> bool {
    a.len() == b.len()
        && a.iter().zip(b).all(|(x, y)| {
            x.fragment == y.fragment
                && x.world_from_local == y.world_from_local
                && Arc::ptr_eq(&x.mesh, &y.mesh)
        })
}

/// World matrix of an authored transform.
pub fn transform_matrix(transform: &Transform) -> Mat4 {
    Mat4::from_scale_rotation_translation(
        Vec3::from(transform.scale),
        Quat::from_array(transform.rotation).normalize(),
        Vec3::from(transform.position),
    )
}

/// The `Extract`-stage system: reads [`PhysicsRenderConfig`] (defaults when absent) and stores
/// the extract in the render world.
///
/// # Panics
///
/// When `world` has no `RenderWorld` resource (every `EngineApp` has one).
pub fn extract_physics_render(world: &mut World) {
    let config = world
        .get_resource::<PhysicsRenderConfig>()
        .cloned()
        .unwrap_or_default();
    let previous = world
        .resource_mut::<RenderWorld>()
        .world_mut()
        .remove_resource::<PhysicsRenderExtract>();
    sync_fragment_renderer(world, &config);
    let extract = build_extract(world, &config, previous);
    world
        .resource_mut::<RenderWorld>()
        .world_mut()
        .insert_resource(extract);
}

/// Keeps the [`FragmentRenderer`] marker in step with whether fragment drawing is enabled, so
/// scene extraction hides a fractured entity's intact mesh only while fragments are drawn.
fn sync_fragment_renderer(world: &mut World, config: &PhysicsRenderConfig) {
    let present = world.contains_resource::<FragmentRenderer>();
    if config.enabled.fragments && !present {
        world.insert_resource(FragmentRenderer);
    } else if !config.enabled.fragments && present {
        world.remove_resource::<FragmentRenderer>();
    }
}

/// Validates `config`, inserts it as a resource of the simulation world and schedules
/// [`extract_physics_render`] in the `Extract` stage. Call once while configuring the app.
///
/// When fragment drawing is enabled this also inserts the [`FragmentRenderer`] marker, which
/// makes scene extraction hide the intact mesh of a `Fractured` entity (the fragments draw
/// instead). Hosts that do not install the extraction keep the intact mesh visible.
///
/// # Errors
///
/// [`Error::InvalidConfig`](crate::Error::InvalidConfig) when `config` is out of range;
/// the app is left unchanged.
pub fn install_physics_extraction(app: &mut EngineApp, config: PhysicsRenderConfig) -> Result<()> {
    config.validate()?;
    sync_fragment_renderer(app.world_mut(), &config);
    app.world_mut().insert_resource(config);
    app.schedule_mut(Stage::Extract).add_systems(
        extract_physics_render
            .after(ExtractionSet::Cleanup)
            .ambiguous_with_all(),
    );
    Ok(())
}
