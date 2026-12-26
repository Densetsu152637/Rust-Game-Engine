//! Authored simulation: the runtime half from `engine-project-sim` and the authored half from
//! `engine-project-core`, by name, plus the scene runs of [`physics`] that need a `Runtime`.
pub mod physics;

pub use engine_project_sim::simulation::region_lod;
pub use engine_project_sim::simulation::skin_compute;
pub use engine_project_sim::simulation::{
    AnimationGraphPlayer, AnimationPlayer, BakeInput, BakeSettings, BodyMaterial, ClipDocument,
    ClipTrack, CombineRule, CompoundPart2D, CompoundPart3D, CrowdAgent, EvaluatedMorphWeights,
    Event, Formation, MorphPlayer, MorphWeights, Motion, NamedMaterial, NavLocation, NavMesh,
    NavMeshDocument, NavPath, NavigationAgent, NavigationObstacle, Obstacle, ObstacleShape,
    OffMeshLink, PhysicsBody2D, PhysicsBody3D, PhysicsSettings, QuerySettings, RotationChannel,
    Sampling, Shape, SimulationConfig, SkinBinding, VectorChannel, component_descriptors,
    imported_clip, imported_skeleton, install, load_clip, load_navmesh, load_navmesh_file,
    navigation_from_meshes, prepare, refresh_deformation, register_components,
    remap_animation_bindings, reset, skin_palette, step,
};
