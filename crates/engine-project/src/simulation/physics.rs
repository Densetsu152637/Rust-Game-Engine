//! The physics service of `engine-project-sim`, re-exported by name, and the headless scene
//! runs for tools. [`query_scene`] and [`debug_scene`] load a project's scene into a headless
//! [`Runtime`], advance it a bounded number of ticks and answer from the resulting physics
//! state. No native scripts are registered, so a scene whose behaviour needs game code reports
//! the error the runtime raises for it.
use crate::{InputSnapshot, Project, Result, Runtime};
use engine_project_core::simulation::errors::invalid;
use engine_project_sim::simulation::physics::summarize;
use serde_json::{Value, json};

pub use engine_project_sim::simulation::physics::{
    AntiRollSettings, AutostepSettings, AxisKind, AxisSetting, BodyKinds, BodyMaterial, BodyState,
    BoneJoint, BoneReadout, BoneShape, BrokenJoint, CastKind, CharacterController2D,
    CharacterController3D, CharacterReadout, Cloth, ClothAttachment, ClothEdge, ClothRender,
    ClothSource, CombineRule, CompoundPart2D, CompoundPart3D, CurveSettings, DebrisFragment,
    DebrisSettings, DebugSegment, DebugSegments, DebugViewOptions, Destructible3D,
    DestructibleMesh, DestructibleStatus, DifferentialKind, DifferentialSettings, Dimension,
    EmitterShape, EngineSettings, FIXED_TIMESTEP_RANGE, FluidEmitter, FluidRegion, FluidRender,
    FluidVolume, FracturePattern, FractureReport, Fractured, FragmentInfo, FragmentRender,
    FragmentRenderer, GearMode, GearboxSettings, HitReaction, Hits, InputMapping, Interpolation,
    JointKind, JointMotor, JointReadout, JointStatus, MAX_BONES, MAX_CLOTHS, MAX_DISABLED_PAIRS,
    MAX_FIXED_SUBSTEPS, MAX_FLUID_CAPACITY, MAX_FLUID_VOLUMES, MAX_MATERIALS, MAX_QUERY_LIMIT,
    MAX_SOFT_BODIES, Motion, NamedMaterial, OverlapHit, PhysicsBody2D, PhysicsBody3D,
    PhysicsDebugView, PhysicsJoint2D, PhysicsJoint3D, PhysicsRenderData, PhysicsSettings, PointHit,
    PressureStatus, QueryFilter, QueryPose, QueryRequest, QueryShape, Ragdoll, RagdollBone,
    RagdollMode, RagdollStatus, RayHit, RaycastHit, RecyclePolicy, RegionShape, SensorFilter,
    Shape, ShapeHit, ShapeSweep, SoftBody, SoftBodyRender, SoftBodySource, SteeringSettings,
    StepStatus, ThresholdMode, TyreSettings, Vehicle3D, VehicleReadout, WheelReadout,
    WheelSettings, add_debug_contributor_2d, add_debug_contributor_3d, add_joint_2d, add_joint_3d,
    add_ragdoll, apply_angular_impulse, apply_impulse, body_entity, body_id, body_state,
    broken_joints, character_impulse, character_jump, character_state, clear_joint_motor,
    contains_point, debris_count, debug_view, debug_view_with, deformable_debug_segments,
    destructible_status, fracture_now, fragment_mesh, fragments, interpolation_alpha, joint_state,
    joint_status, layer_mask, overlap, physics_worlds, pressure_status, preview_fracture,
    project_point, ragdoll_blend_out, ragdoll_bone_impulse, ragdoll_bone_state,
    ragdoll_from_hierarchy, ragdoll_hit, ragdoll_joint_state, ragdoll_set_blend, ragdoll_set_mode,
    ragdoll_set_strength, ragdoll_status, ray_cast, ray_cast_all, raycast_2d, raycast_3d,
    remove_joint, run_query, set_body_pose, set_character_velocity, set_fracture_threshold,
    set_joint_break_limits, set_joint_motor, set_vehicle_controls, shape_cast, shape_cast_all,
    step_status, vehicle_set_gear, vehicle_shift_down, vehicle_shift_up, vehicle_state,
    vehicle_wheel_pose, vehicle_wheels,
};

/// Ticks a tool may advance before querying.
pub const MAX_QUERY_TICKS: u32 = 3600;

/// Starts the project's scene headless and advances it `ticks` times of `dt` seconds.
fn simulate(project: Project, ticks: u32, dt: f32) -> Result<(Runtime, tempfile::TempDir)> {
    if ticks > MAX_QUERY_TICKS {
        return Err(invalid("ticks must be 0..=3600"));
    }
    if !dt.is_finite() || !(0.0001..=0.1).contains(&dt) {
        return Err(invalid("dt must be 0.0001..=0.1 seconds"));
    }
    let mut runtime = Runtime::new(project)?;
    // Keep persistence away from the real user data directory.
    let data = tempfile::tempdir()?;
    runtime.set_user_data_root(data.path().to_owned())?;
    runtime.start()?;
    for _ in 0..ticks {
        runtime.tick(dt, InputSnapshot::default())?;
    }
    Ok((runtime, data))
}
/// Loads `project`'s active scene, advances `ticks` ticks of `dt`, then answers `request`.
///
/// # Errors
///
/// `simulation.invalid` for more than [`MAX_QUERY_TICKS`] ticks or a `dt` outside 0.0001..=0.1, an I/O error for the
/// temporary user data directory, the errors of [`Runtime::new`], [`Runtime::start`],
/// [`Runtime::tick`] and [`Runtime::stop`], and those of [`run_query`].
pub fn query_scene(project: Project, ticks: u32, dt: f32, request: &QueryRequest) -> Result<Value> {
    let (mut runtime, _data) = simulate(project, ticks, dt)?;
    let result = run_query(runtime.app().world(), request);
    let stopped = runtime.stop();
    let mut value = result?;
    stopped?;
    value["ticks"] = json!(ticks);
    Ok(value)
}
/// Loads `project`'s active scene, advances `ticks` ticks of `dt`, then summarises its
/// physics debug view: totals, state counts, up to `options.max_items` colliders, contacts
/// and anchors, and the size of the full line list.
///
/// # Errors
///
/// `simulation.invalid` for more than [`MAX_QUERY_TICKS`] ticks or a `dt` outside 0.0001..=0.1, an I/O error for the
/// temporary user data directory, the errors of [`Runtime::new`], [`Runtime::start`],
/// [`Runtime::tick`] and [`Runtime::stop`], and the errors of the
/// physics debug view, for example without physics services.
pub fn debug_scene(
    project: Project,
    ticks: u32,
    dt: f32,
    options: &DebugViewOptions,
) -> Result<Value> {
    let (mut runtime, _data) = simulate(project, ticks, dt)?;
    let result = summarize(runtime.app().world(), options);
    let stopped = runtime.stop();
    let mut value = result?;
    stopped?;
    value["ticks"] = json!(ticks);
    Ok(value)
}
