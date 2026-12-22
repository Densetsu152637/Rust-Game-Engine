//! World extraction: ECS entities to a plain [`Collected`] description, then to an
//! `engine_acoustics::AcousticWorld`. The two steps are split so extraction is
//! deterministic and testable without the world builder.
//!
//! Sources of geometry (design record section 5.2):
//! - `MeshRenderer` (or `engine.AcousticGeometry.mesh`) meshes with their world
//!   transform become instances. World units are acoustic metres.
//! - With a `proxy2d` environment, non-trigger `Collider2D`, non-sensor
//!   `engine.PhysicsBody2D` (hull, trimesh and compound shapes contribute polygons or parts;
//!   cylinder and heightfield add a named warning) and `space: "proxy2d"` volumes become 2D footprints
//!   for the proxy synthesizer, and 3D meshes are not used.
//! - `engine.AcousticVolume` solids and rooms with `space: "world"`.
//! - Opt-in, non-sensor `engine.PhysicsBody3D` boxes without mesh geometry become
//!   masked acoustic instances with body-local geometry and current world pose.
use super::components::*;
use crate::{
    Error, Result, WorldTransform,
    content::{Mesh, Vertex},
    runtime::AuthoredId,
};
use bevy_ecs::prelude::*;
use engine_acoustics as ac;
use glam::Mat4;
use serde::Serialize;
use std::{collections::BTreeMap, sync::Arc};

mod build;
mod footprints;

pub use build::{BakeInclude, WorldBuild, build_world, to_document};
use footprints::{footprint_limits, footprint_of, planar};

/// Resolves a catalog `mesh` asset ID to loaded geometry.
pub type MeshLookup<'a> = dyn Fn(&str) -> Option<Arc<Mesh>> + 'a;

fn invalid(message: impl Into<String>) -> Error {
    Error::new("acoustics.world.invalid", message)
}
pub(super) fn from_engine(error: ac::AcousticsError) -> Error {
    Error::new(error.code, error.message)
}
fn entity_key(entity: &EntityRef) -> String {
    entity.get::<AuthoredId>().map_or_else(
        || format!("entity:{}", entity.id().to_bits()),
        |a| a.id.clone(),
    )
}

/// One mesh or physics box placed in the world.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct InstanceSpec {
    /// Authored ID of the entity.
    pub key: String,
    /// Mesh asset ID (acoustic override or render mesh).
    pub mesh: String,
    /// Index into [`Collected::materials`].
    pub material: usize,
    /// Row-major 3x4, the layout of `engine_acoustics::Affine3`.
    pub transform: [f32; 12],
    /// Whether the pose follows the entity without a rebuild.
    pub mobility: Mobility,
    /// Instance mask of the propagation rays.
    pub mask: u8,
}
/// Outline of a 2D footprint in world XY.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub enum FootprintShape {
    /// A rotated rectangle.
    Rect {
        /// Centre of the rectangle.
        center: [f32; 2],
        /// Half its width and height.
        half_extents: [f32; 2],
        /// Counter-clockwise rotation in radians.
        rotation: f32,
    },
    /// A circle.
    Circle {
        /// Centre of the circle.
        center: [f32; 2],
        /// Its radius.
        radius: f32,
    },
    /// A capsule along its local Y axis.
    Capsule {
        /// Centre of the capsule.
        center: [f32; 2],
        /// Half the length of the straight part.
        half_height: f32,
        /// Radius of the round ends.
        radius: f32,
        /// Counter-clockwise rotation in radians.
        rotation: f32,
    },
    /// Convex polygon in world XY; the proxy synthesizer fixes its winding.
    Polygon {
        /// The corners.
        points: Vec<[f32; 2]>,
    },
}
/// A 2D collider, body or volume that the proxy synthesizer extrudes.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct FootprintSpec {
    /// Authored ID of the entity.
    pub key: String,
    /// Outline in world XY.
    pub shape: FootprintShape,
    /// Index into [`Collected::materials`].
    pub material: usize,
    /// Whether a physics body can move it; the built world keeps it static between rebuilds.
    pub mobility: Mobility,
}
/// Shape of an authored volume.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub enum VolumeGeometry {
    /// A box around the entity's origin.
    Box {
        /// Half its size on each local axis.
        half_extents: [f32; 3],
    },
    /// The mesh asset with this ID.
    Mesh(String),
}
/// One `engine.AcousticVolume` in world space.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct VolumeSpec {
    /// Authored ID of the entity.
    pub key: String,
    /// Box or mesh.
    pub geometry: VolumeGeometry,
    /// Solid or room.
    pub kind: VolumeKind,
    /// One bit per open face of a room.
    pub open_mask: u8,
    /// Index into [`Collected::materials`].
    pub material: usize,
    /// Row-major 3x4, as in [`InstanceSpec::transform`].
    pub transform: [f32; 12],
    /// Whether the pose follows the entity without a rebuild.
    pub mobility: Mobility,
}
/// The 2D proxy of the environment, with its materials as indices into
/// [`Collected::materials`].
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct ProxySpec {
    /// The authored settings.
    pub settings: Proxy2D,
    /// Material of footprints without their own.
    pub material: usize,
    /// Material of the floor.
    pub floor_material: usize,
    /// Material of the ceiling.
    pub ceiling_material: usize,
    /// Material of the enclosing side walls.
    pub side_material: usize,
}

/// Everything the world builder needs, in deterministic (authored-ID) order.
#[derive(Clone, Debug)]
pub struct Collected {
    /// The enabled environment.
    pub environment: AcousticEnvironment,
    /// Every distinct material, which the other parts name by index.
    pub materials: Vec<AcousticMaterialSpec>,
    /// Meshes and physics boxes; empty with a 2D proxy.
    pub instances: Vec<InstanceSpec>,
    /// 2D footprints; empty without a 2D proxy.
    pub footprints: Vec<FootprintSpec>,
    /// World-space volumes; empty with a 2D proxy.
    pub volumes: Vec<VolumeSpec>,
    /// The 2D proxy, when the environment has one.
    pub proxy: Option<ProxySpec>,
    /// The geometry of every mesh that an instance or volume names.
    pub meshes: BTreeMap<String, Arc<Mesh>>,
    /// Non-fatal findings (ignored components, unused sources).
    pub warnings: Vec<String>,
}

/// The single environment of the world, if any, enabled or not.
///
/// # Errors
///
/// `acoustics.environment.multiple` when more than one entity has one.
pub fn find_environment(world: &World) -> Result<Option<(Entity, AcousticEnvironment)>> {
    let mut found: Option<(Entity, AcousticEnvironment)> = None;
    for entity in crate::walk::with::<AcousticEnvironment>(world) {
        if let Some(env) = entity.get::<AcousticEnvironment>() {
            if found.is_some() {
                return Err(Error::new(
                    "acoustics.environment.multiple",
                    "At most one engine.AcousticEnvironment per scene",
                ));
            }
            found = Some((entity.id(), env.clone()));
        }
    }
    Ok(found)
}

struct Materials(Vec<AcousticMaterialSpec>);
impl Materials {
    fn index(&mut self, spec: AcousticMaterialSpec) -> usize {
        self.0.iter().position(|m| *m == spec).unwrap_or_else(|| {
            self.0.push(spec);
            self.0.len() - 1
        })
    }
    fn preset(&mut self, preset: Preset) -> usize {
        self.index(AcousticMaterialSpec {
            preset,
            ..Default::default()
        })
    }
}

fn affine(matrix: &WorldTransform) -> [f32; 12] {
    let c = matrix.matrix;
    [
        c[0][0], c[1][0], c[2][0], c[3][0], c[0][1], c[1][1], c[2][1], c[3][1], c[0][2], c[1][2],
        c[2][2], c[3][2],
    ]
}
fn mesh_geometry(
    id: &str,
    lookup: &MeshLookup,
    cache: &mut BTreeMap<String, Arc<Mesh>>,
) -> Result<()> {
    if cache.contains_key(id) {
        return Ok(());
    }
    let mesh = lookup(id).ok_or_else(|| invalid(format!("Unknown acoustic mesh asset {id}")))?;
    if mesh.indices.len() % 3 != 0
        || mesh
            .indices
            .iter()
            .any(|i| *i as usize >= mesh.vertices.len())
    {
        return Err(invalid(format!(
            "Mesh {id} needs triangle indices within its vertex range"
        )));
    }
    cache.insert(id.to_owned(), mesh);
    Ok(())
}
/// A deterministic, outward-facing twelve-triangle box in body-local coordinates.
fn physics_box_mesh(half_extents: [f32; 3]) -> Mesh {
    let [x, y, z] = half_extents;
    let positions = [
        [-x, -y, -z],
        [x, -y, -z],
        [x, y, -z],
        [-x, y, -z],
        [-x, -y, z],
        [x, -y, z],
        [x, y, z],
        [-x, y, z],
    ];
    let vertices = positions
        .into_iter()
        .map(|position| Vertex {
            position,
            uv: [0.; 2],
            color: [1.; 4],
        })
        .collect();
    Mesh {
        normals: vec![],
        uv2: Vec::new(),
        vertices,
        indices: vec![
            0, 2, 1, 0, 3, 2, 4, 5, 6, 4, 6, 7, 0, 1, 5, 0, 5, 4, 3, 7, 6, 3, 6, 2, 0, 4, 7, 0, 7,
            3, 1, 2, 6, 1, 6, 5,
        ],
    }
}
fn physics_box_key(half_extents: [f32; 3]) -> String {
    format!(
        "\0physics3d/box/{:08x}/{:08x}/{:08x}",
        half_extents[0].to_bits(),
        half_extents[1].to_bits(),
        half_extents[2].to_bits(),
    )
}
/// One transformed entity, as [`collect`] visits it.
struct Visited<'a, 'w> {
    key: &'a str,
    entity: &'a EntityRef<'w>,
    matrix: WorldTransform,
    /// Index of the entity's own material, if it authors one.
    material: Option<usize>,
}

/// The description under construction in [`collect`].
struct Collector<'a> {
    environment: &'a AcousticEnvironment,
    lookup: &'a MeshLookup<'a>,
    materials: Materials,
    default_material: usize,
    skipped_meshes: usize,
    out: Collected,
}
impl Collector<'_> {
    fn visit(&mut self, key: &str, entity: &EntityRef, matrix: WorldTransform) -> Result<()> {
        let material = entity
            .get::<AcousticMaterialSpec>()
            .cloned()
            .map(|spec| self.materials.index(spec));
        let visited = Visited {
            key,
            entity,
            matrix,
            material,
        };
        let environment = self.environment;
        if let Some(volume) = entity.get::<AcousticVolume>() {
            self.volume(&visited, volume)
        } else if let Some(proxy) = &environment.proxy2d {
            self.footprints(&visited, proxy);
            Ok(())
        } else {
            self.instance(&visited)
        }
    }

    /// An `engine.AcousticVolume`: a footprint, a world volume or a warning, by its space.
    fn volume(&mut self, visited: &Visited, volume: &AcousticVolume) -> Result<()> {
        let key = visited.key;
        match (volume.space, &self.environment.proxy2d) {
            (Space::Proxy2d, Some(proxy)) => {
                let m = Mat4::from_cols_array_2d(&visited.matrix.matrix);
                let (rotation, sx, sy) = planar(&m);
                let p = m.w_axis;
                self.out.footprints.push(FootprintSpec {
                    key: key.to_owned(),
                    shape: FootprintShape::Rect {
                        center: [p.x, p.y],
                        half_extents: [volume.half_extents[0] * sx, volume.half_extents[1] * sy],
                        rotation,
                    },
                    material: visited
                        .material
                        .unwrap_or_else(|| self.materials.preset(proxy.material)),
                    mobility: Mobility::Static,
                });
            }
            (Space::World, None) => {
                self.out.volumes.push(VolumeSpec {
                    key: key.to_owned(),
                    geometry: match (&volume.mesh, volume.shape) {
                        (Some(id), VolumeShape::Mesh) => {
                            mesh_geometry(id, self.lookup, &mut self.out.meshes)?;
                            VolumeGeometry::Mesh(id.clone())
                        }
                        _ => VolumeGeometry::Box {
                            half_extents: volume.half_extents,
                        },
                    },
                    kind: volume.kind,
                    open_mask: volume.open_mask(),
                    material: visited.material.unwrap_or(self.default_material),
                    transform: affine(&visited.matrix),
                    mobility: volume.mobility,
                });
            }
            (Space::Proxy2d, None) => self.out.warnings.push(format!(
                "{key}: proxy2d volume ignored because the environment has no proxy2d"
            )),
            (Space::World, Some(_)) => self.out.warnings.push(format!(
                "{key}: world-space volume ignored because the environment uses proxy2d"
            )),
        }
        Ok(())
    }

    /// The 2D collider or body footprints of an entity in a `proxy2d` environment.
    fn footprints(&mut self, visited: &Visited, proxy: &Proxy2D) {
        for (shape, mobility) in footprint_of(
            visited.key,
            visited.entity,
            &visited.matrix,
            proxy,
            &mut self.out.warnings,
        ) {
            self.out.footprints.push(FootprintSpec {
                key: visited.key.to_owned(),
                shape,
                material: visited
                    .material
                    .unwrap_or_else(|| self.materials.preset(proxy.material)),
                mobility,
            });
        }
        if visited.entity.contains::<crate::MeshRenderer>() {
            self.skipped_meshes += 1;
        }
    }

    /// The mesh of an entity, or else its physics box, as an instance.
    fn instance(&mut self, visited: &Visited) -> Result<()> {
        let geometry = visited.entity.get::<AcousticGeometry>();
        let mode = geometry.map_or(GeometryMode::Static, |g| g.mode);
        let renderer_mesh = visited
            .entity
            .get::<crate::MeshRenderer>()
            .filter(|_| self.environment.geometry.render_meshes)
            .map(|m| m.mesh.as_str());
        let override_mesh = geometry.and_then(|g| g.mesh.as_deref());
        if mode == GeometryMode::Exclude {
            return Ok(());
        }
        if let Some(mesh) = override_mesh.or(renderer_mesh) {
            mesh_geometry(mesh, self.lookup, &mut self.out.meshes)?;
            let mobility = if mode == GeometryMode::Dynamic {
                Mobility::Dynamic
            } else {
                Mobility::Static
            };
            self.push_instance(visited, geometry, mesh.to_owned(), mobility);
        } else if self.environment.geometry.physics_bodies {
            self.physics_box(visited, geometry);
        }
        Ok(())
    }

    /// The box collider of a non-sensor `engine.PhysicsBody3D`; other shapes add a warning.
    fn physics_box(&mut self, visited: &Visited, geometry: Option<&AcousticGeometry>) {
        let key = visited.key;
        let Some(body) = visited.entity.get::<crate::simulation::PhysicsBody3D>() else {
            return;
        };
        if body.material.sensor {
            return;
        }
        if body.shape != crate::simulation::Shape::Box {
            self.out.warnings.push(format!(
                "{key}: PhysicsBody3D {:?} has no acoustic collider proxy (only box is supported)",
                body.shape
            ));
            return;
        }
        let half_extents = body.half_extents;
        if !half_extents.iter().all(|v| v.is_finite() && *v > 0.0) {
            self.out
                .warnings
                .push(format!("{key}: invalid PhysicsBody3D box omitted"));
            return;
        }
        let mesh = physics_box_key(half_extents);
        self.out
            .meshes
            .entry(mesh.clone())
            .or_insert_with(|| Arc::new(physics_box_mesh(half_extents)));
        let mobility = if body.motion == crate::simulation::Motion::Fixed {
            Mobility::Static
        } else {
            Mobility::Dynamic
        };
        self.push_instance(visited, geometry, mesh, mobility);
    }

    fn push_instance(
        &mut self,
        visited: &Visited,
        geometry: Option<&AcousticGeometry>,
        mesh: String,
        mobility: Mobility,
    ) {
        self.out.instances.push(InstanceSpec {
            key: visited.key.to_owned(),
            mesh,
            material: visited.material.unwrap_or(self.default_material),
            transform: affine(&visited.matrix),
            mobility,
            mask: geometry.map_or(self.environment.geometry.mask, |g| g.mask),
        });
    }

    /// Adds the closing warnings, applies the footprint limit and hands the materials over.
    fn finish(self) -> Collected {
        let Self {
            environment,
            materials,
            skipped_meshes,
            mut out,
            ..
        } = self;
        if environment.proxy2d.is_some() && skipped_meshes > 0 {
            out.warnings.push(format!(
                "{skipped_meshes} MeshRenderer entities ignored because the environment uses proxy2d"
            ));
        }
        let cap = footprint_limits().1;
        if out.footprints.len() > cap {
            let ignored = out.footprints.len() - cap;
            out.footprints.truncate(cap);
            out.warnings.push(format!(
                "{ignored} proxy2d footprints beyond the limit of {cap} were ignored"
            ));
        }
        out.materials = materials.0;
        out
    }
}

/// Collect the acoustic scene description, or `None` without an enabled
/// environment. Errors are coded `acoustics.*` and never produce a partial world.
///
/// # Errors
///
/// `acoustics.environment.multiple` for a second environment, and `acoustics.world.invalid` for a
/// mesh that `lookup` does not know, or one with a partial triangle or an index out of range.
pub fn collect(world: &World, lookup: &MeshLookup) -> Result<Option<Collected>> {
    let Some((_, environment)) = find_environment(world)? else {
        return Ok(None);
    };
    if !environment.enabled {
        return Ok(None);
    }
    let mut materials = Materials(vec![]);
    let default_material = materials.preset(environment.geometry.default_material);
    let proxy = environment.proxy2d.as_ref().map(|settings| ProxySpec {
        settings: settings.clone(),
        material: materials.preset(settings.material),
        floor_material: materials.preset(settings.floor_material),
        ceiling_material: materials.preset(settings.ceiling_material),
        side_material: materials.preset(settings.side_material),
    });
    let mut collector = Collector {
        environment: &environment,
        lookup,
        materials,
        default_material,
        skipped_meshes: 0,
        out: Collected {
            environment: environment.clone(),
            materials: vec![],
            instances: vec![],
            footprints: vec![],
            volumes: vec![],
            proxy,
            meshes: BTreeMap::new(),
            warnings: vec![],
        },
    };
    let mut entities: Vec<_> = crate::walk::with::<WorldTransform>(world)
        .filter_map(|e| Some((entity_key(&e), *e.get::<WorldTransform>()?, e)))
        .collect();
    entities.sort_by(|a, b| a.0.cmp(&b.0));
    for (key, matrix, entity) in &entities {
        collector.visit(key, entity, *matrix)?;
    }
    Ok(Some(collector.finish()))
}

/// JSON bytes of a part of the description, for [`Collected::signature`].
#[allow(clippy::expect_used)] // Invariant: the description has no maps or fallible serializers.
fn json(value: &impl Serialize) -> Vec<u8> {
    serde_json::to_vec(value).expect("the description serializes")
}
fn put(hasher: &mut blake3::Hasher, text: &str) {
    hasher.update(&(text.len() as u64).to_le_bytes());
    hasher.update(text.as_bytes());
}
fn put_floats(hasher: &mut blake3::Hasher, values: &[f32]) {
    for value in values {
        hasher.update(&value.to_bits().to_le_bytes());
    }
}
impl Collected {
    /// Hash of everything that needs a world rebuild when it changes. Poses of
    /// dynamic instances and volumes are excluded (they use `update_dynamic`),
    /// but their membership and mesh are included, so spawning or removing a
    /// dynamic entity rebuilds. 2D footprints are always rebuild-tracked,
    /// because the proxy synthesizer does not expose per-footprint handles.
    pub fn signature(&self) -> blake3::Hash {
        let mut h = blake3::Hasher::new();
        h.update(&json(&(&self.materials, &self.proxy)));
        put(
            &mut h,
            self.environment.geometry.asset.as_deref().unwrap_or(""),
        );
        for i in &self.instances {
            put(&mut h, &i.key);
            put(&mut h, &i.mesh);
            h.update(&[i.mask, i.mobility as u8]);
            h.update(&(i.material as u64).to_le_bytes());
            if i.mobility == Mobility::Static {
                put_floats(&mut h, &i.transform);
            }
        }
        h.update(b"footprints");
        for f in &self.footprints {
            put(&mut h, &f.key);
            h.update(&(f.material as u64).to_le_bytes());
            h.update(&json(&f.shape));
        }
        h.update(b"volumes");
        for v in &self.volumes {
            put(&mut h, &v.key);
            h.update(&json(&(&v.geometry, v.kind, v.open_mask, v.material)));
            if v.mobility == Mobility::Static {
                put_floats(&mut h, &v.transform);
            }
        }
        h.finalize()
    }
    /// Current poses of dynamic instances and volumes, keyed by authored ID.
    pub fn dynamic_transforms(&self) -> BTreeMap<String, [f32; 12]> {
        let instances = self
            .instances
            .iter()
            .filter(|i| i.mobility == Mobility::Dynamic)
            .map(|i| (i.key.clone(), i.transform));
        let volumes = self
            .volumes
            .iter()
            .filter(|v| v.mobility == Mobility::Dynamic)
            .map(|v| (v.key.clone(), v.transform));
        instances.chain(volumes).collect()
    }
}
