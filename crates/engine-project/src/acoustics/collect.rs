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

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct InstanceSpec {
    pub key: String,
    /// Mesh asset ID (acoustic override or render mesh).
    pub mesh: String,
    /// Index into [`Collected::materials`].
    pub material: usize,
    /// Row-major 3x4, the layout of `engine_acoustics::Affine3`.
    pub transform: [f32; 12],
    pub mobility: Mobility,
    pub mask: u8,
}
#[derive(Clone, Debug, PartialEq, Serialize)]
pub enum FootprintShape {
    Rect {
        center: [f32; 2],
        half_extents: [f32; 2],
        rotation: f32,
    },
    Circle {
        center: [f32; 2],
        radius: f32,
    },
    Capsule {
        center: [f32; 2],
        half_height: f32,
        radius: f32,
        rotation: f32,
    },
    /// Convex polygon in world XY; the proxy synthesizer fixes its winding.
    Polygon {
        points: Vec<[f32; 2]>,
    },
}
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct FootprintSpec {
    pub key: String,
    pub shape: FootprintShape,
    pub material: usize,
    pub mobility: Mobility,
}
#[derive(Clone, Debug, PartialEq, Serialize)]
pub enum VolumeGeometry {
    Box { half_extents: [f32; 3] },
    Mesh(String),
}
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct VolumeSpec {
    pub key: String,
    pub geometry: VolumeGeometry,
    pub kind: VolumeKind,
    pub open_mask: u8,
    pub material: usize,
    pub transform: [f32; 12],
    pub mobility: Mobility,
}
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct ProxySpec {
    pub settings: Proxy2D,
    pub material: usize,
    pub floor_material: usize,
    pub ceiling_material: usize,
    pub side_material: usize,
}

/// Everything the world builder needs, in deterministic (authored-ID) order.
#[derive(Clone, Debug)]
pub struct Collected {
    pub environment: AcousticEnvironment,
    pub materials: Vec<AcousticMaterialSpec>,
    pub instances: Vec<InstanceSpec>,
    pub footprints: Vec<FootprintSpec>,
    pub volumes: Vec<VolumeSpec>,
    pub proxy: Option<ProxySpec>,
    pub meshes: BTreeMap<String, Arc<Mesh>>,
    /// Non-fatal findings (ignored components, unused sources).
    pub warnings: Vec<String>,
}

/// The single environment of the world, if any.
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
/// Collect the acoustic scene description, or `None` without an enabled
/// environment. Errors are coded `acoustics.*` and never produce a partial world.
pub fn collect(world: &World, lookup: &MeshLookup) -> Result<Option<Collected>> {
    let Some((_, environment)) = find_environment(world)? else {
        return Ok(None);
    };
    if !environment.enabled {
        return Ok(None);
    }
    let mut materials = Materials(vec![]);
    let default_material = materials.preset(environment.geometry.default_material);
    let proxy_active = environment.proxy2d.is_some();
    let mut out = Collected {
        environment: environment.clone(),
        materials: vec![],
        instances: vec![],
        footprints: vec![],
        volumes: vec![],
        proxy: None,
        meshes: BTreeMap::new(),
        warnings: vec![],
    };
    if let Some(settings) = &environment.proxy2d {
        out.proxy = Some(ProxySpec {
            settings: settings.clone(),
            material: materials.preset(settings.material),
            floor_material: materials.preset(settings.floor_material),
            ceiling_material: materials.preset(settings.ceiling_material),
            side_material: materials.preset(settings.side_material),
        });
    }
    let mut entities: Vec<_> = crate::walk::with::<WorldTransform>(world)
        .filter(|e| e.contains::<WorldTransform>())
        .map(|e| (entity_key(&e), e))
        .collect();
    entities.sort_by(|a, b| a.0.cmp(&b.0));
    let mut skipped_meshes = 0usize;
    for (key, entity) in &entities {
        let matrix = entity
            .get::<WorldTransform>()
            .copied()
            .expect("filtered on WorldTransform");
        let material = entity
            .get::<AcousticMaterialSpec>()
            .cloned()
            .map(|spec| materials.index(spec));
        let geometry = entity.get::<AcousticGeometry>();
        if let Some(volume) = entity.get::<AcousticVolume>() {
            let material = material.unwrap_or(default_material);
            match (volume.space, &environment.proxy2d) {
                (Space::Proxy2d, Some(proxy)) => {
                    let m = Mat4::from_cols_array_2d(&matrix.matrix);
                    let (rotation, sx, sy) = planar(&m);
                    let p = m.w_axis;
                    out.footprints.push(FootprintSpec {
                        key: key.clone(),
                        shape: FootprintShape::Rect {
                            center: [p.x, p.y],
                            half_extents: [
                                volume.half_extents[0] * sx,
                                volume.half_extents[1] * sy,
                            ],
                            rotation,
                        },
                        material: if entity.contains::<AcousticMaterialSpec>() {
                            material
                        } else {
                            materials.preset(proxy.material)
                        },
                        mobility: Mobility::Static,
                    });
                }
                (Space::World, None) => {
                    out.volumes.push(VolumeSpec {
                        key: key.clone(),
                        geometry: match (&volume.mesh, volume.shape) {
                            (Some(id), VolumeShape::Mesh) => {
                                mesh_geometry(id, lookup, &mut out.meshes)?;
                                VolumeGeometry::Mesh(id.clone())
                            }
                            _ => VolumeGeometry::Box {
                                half_extents: volume.half_extents,
                            },
                        },
                        kind: volume.kind,
                        open_mask: volume.open_mask(),
                        material,
                        transform: affine(&matrix),
                        mobility: volume.mobility,
                    });
                }
                (Space::Proxy2d, None) => out.warnings.push(format!(
                    "{key}: proxy2d volume ignored because the environment has no proxy2d"
                )),
                (Space::World, Some(_)) => out.warnings.push(format!(
                    "{key}: world-space volume ignored because the environment uses proxy2d"
                )),
            }
            continue;
        }
        if let Some(proxy) = &environment.proxy2d {
            for (shape, mobility) in footprint_of(key, entity, &matrix, proxy, &mut out.warnings) {
                out.footprints.push(FootprintSpec {
                    key: key.clone(),
                    shape,
                    material: material.unwrap_or_else(|| materials.preset(proxy.material)),
                    mobility,
                });
            }
            if entity.contains::<crate::MeshRenderer>() {
                skipped_meshes += 1;
            }
            continue;
        }
        let mode = geometry.map_or(GeometryMode::Static, |g| g.mode);
        let renderer_mesh = entity
            .get::<crate::MeshRenderer>()
            .filter(|_| environment.geometry.render_meshes)
            .map(|m| m.mesh.as_str());
        let override_mesh = geometry.and_then(|g| g.mesh.as_deref());
        if mode == GeometryMode::Exclude {
            continue;
        }
        if let Some(mesh) = override_mesh.or(renderer_mesh) {
            mesh_geometry(mesh, lookup, &mut out.meshes)?;
            out.instances.push(InstanceSpec {
                key: key.clone(),
                mesh: mesh.to_owned(),
                material: material.unwrap_or(default_material),
                transform: affine(&matrix),
                mobility: if mode == GeometryMode::Dynamic {
                    Mobility::Dynamic
                } else {
                    Mobility::Static
                },
                mask: geometry.map_or(environment.geometry.mask, |g| g.mask),
            });
            continue;
        }
        if !environment.geometry.physics_bodies {
            continue;
        }
        let Some(body) = entity.get::<crate::simulation::PhysicsBody3D>() else {
            continue;
        };
        if body.material.sensor {
            continue;
        }
        if body.shape != crate::simulation::Shape::Box {
            out.warnings.push(format!(
                "{key}: PhysicsBody3D {:?} has no acoustic collider proxy (only box is supported)",
                body.shape
            ));
            continue;
        }
        let half_extents = body.half_extents;
        if !half_extents.iter().all(|v| v.is_finite() && *v > 0.0) {
            out.warnings
                .push(format!("{key}: invalid PhysicsBody3D box omitted"));
            continue;
        }
        let mesh = physics_box_key(half_extents);
        out.meshes
            .entry(mesh.clone())
            .or_insert_with(|| Arc::new(physics_box_mesh(half_extents)));
        out.instances.push(InstanceSpec {
            key: key.clone(),
            mesh,
            material: material.unwrap_or(default_material),
            transform: affine(&matrix),
            mobility: if body.motion == crate::simulation::Motion::Fixed {
                Mobility::Static
            } else {
                Mobility::Dynamic
            },
            mask: geometry.map_or(environment.geometry.mask, |g| g.mask),
        });
    }
    if proxy_active && skipped_meshes > 0 {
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
    Ok(Some(out))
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
        h.update(&serde_json::to_vec(&(&self.materials, &self.proxy)).expect("finite settings"));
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
            h.update(&serde_json::to_vec(&f.shape).expect("finite shape"));
        }
        h.update(b"volumes");
        for v in &self.volumes {
            put(&mut h, &v.key);
            h.update(
                &serde_json::to_vec(&(&v.geometry, v.kind, v.open_mask, v.material))
                    .expect("finite volume"),
            );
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
