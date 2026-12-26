//! Native skinned mesh regions. Publish once after animation and before extraction.
//! Adjacent levels must share boundary topology, bind positions and joint weights.

use super::{MorphWeights, SkinBinding, invalid, mapped, skinning::MAX_VERTICES};
use crate::{
    GeometryOverride, Result,
    content::{Mesh, Vertex},
};
use bevy_ecs::prelude::*;
use engine_animation::skin_vertices;
use engine_project_core::rendering3d::MotionTopology;
use glam::{Mat4, Vec3};
use std::sync::Arc;

/// Bind-space streams for one region at one resolution.
#[derive(Default)]
pub struct Level {
    /// Local vertex positions.
    pub positions: Vec<Vec3>,
    /// Bind normals in vertex order.
    pub normals: Vec<Vec3>,
    /// Indices into the actor's shared palette.
    pub joints: Vec<[u16; 4]>,
    /// Four skin weights per vertex.
    pub weights: Vec<[f32; 4]>,
    /// UVs in the actor material.
    pub uv: Vec<[f32; 2]>,
    /// RGBA tint per vertex.
    pub colors: Vec<[f32; 4]>,
    /// Local triangle indices.
    pub indices: Vec<u32>,
}

impl Level {
    fn validate(&self) -> Result<()> {
        let count = self.positions.len();
        if !(1..=MAX_VERTICES).contains(&count)
            || self.normals.len() != count
            || self.joints.len() != count
            || self.weights.len() != count
            || self.uv.len() != count
            || self.colors.len() != count
            || self.indices.is_empty()
            || !self.indices.len().is_multiple_of(3)
            || self.indices.iter().any(|&i| i as usize >= count)
            || !self.uv.iter().flatten().all(|x| x.is_finite())
            || !self.colors.iter().flatten().all(|x| x.is_finite())
        {
            return Err(invalid("Invalid skinned region streams"));
        }
        Ok(())
    }

    fn append(&self, mesh: &mut Mesh, palette: &[Mat4]) -> Result<()> {
        let (positions, normals) = skin_vertices(
            &self.positions,
            &self.normals,
            &self.joints,
            &self.weights,
            palette,
        )
        .map_err(mapped)?;
        let base = mesh.vertices.len() as u32;
        mesh.indices.extend(self.indices.iter().map(|i| base + i));
        mesh.normals.extend(normals.iter().map(|n| n.to_array()));
        let vertices = positions.iter().enumerate().map(|(i, position)| Vertex {
            position: position.to_array(),
            uv: self.uv[i],
            color: self.colors[i],
        });
        mesh.vertices.extend(vertices);
        Ok(())
    }
}

/// A required coarse mesh and optional medium and fine meshes.
pub struct Region {
    /// Palette entry tracking this region's center.
    pub joint: usize,
    /// Bind-space focus for distance selection.
    pub center: Vec3,
    /// Distances to enter fine and medium respectively, in actor-local units.
    pub distances: [f32; 2],
    /// Always resident fallback.
    pub coarse: Level,
    /// Optional levels in increasing detail order.
    pub detail: [Option<Level>; 2],
}

impl Region {
    fn level(&self, index: usize) -> &Level {
        index
            .checked_sub(1)
            .and_then(|i| self.detail[i].as_ref())
            .unwrap_or(&self.coarse)
    }

    fn choose(&self, distance: Option<f32>, previous: usize) -> usize {
        let target = distance.map_or(2, |d| {
            let [near, middle] = self.distances;
            let inside = |limit: f32, rank| d <= limit * if previous >= rank { 1.15 } else { 1.0 };
            if inside(near, 2) {
                2
            } else {
                usize::from(inside(middle, 1))
            }
        });
        (0..target)
            .rev()
            .find(|&i| self.detail[i].is_some())
            .map_or(0, |i| i + 1)
    }
}

/// Geometry supplied to the camera and each unculled shadow pass.
#[derive(Debug, serde::Serialize)]
pub struct Counts {
    /// Selected detail per region, zero for coarse.
    pub levels: Vec<usize>,
    /// Number of vertices skinned this frame.
    pub deformed_vertices: usize,
    /// Triangle count before shadow culling, per pass.
    pub shadow_triangles: usize,
    /// Changed regions since the last successful publication.
    pub transitions: usize,
    /// Regions downgraded specifically to stay within the shared vertex budget.
    pub budget_fallbacks: usize,
}

#[derive(Component)]
struct Published;

pub(super) fn active_vertices(world: &World) -> usize {
    crate::walk::with_both::<Published, GeometryOverride>(world)
        .filter_map(|e| e.get::<GeometryOverride>().map(|m| m.0.vertices.len()))
        .sum()
}

/// One native actor with one mesh override. Keep this handle across frames.
pub struct RegionSkin {
    owner: Entity,
    regions: Vec<Region>,
    previous: Vec<usize>,
    output: Option<Arc<Mesh>>,
}

impl RegionSkin {
    /// Bind an immutable set of regions. The entity keeps its existing physics and material.
    ///
    /// # Errors
    /// Rejects missing geometry, malformed streams or invalid distance bands.
    pub fn new(owner: Entity, regions: Vec<Region>) -> Result<Self> {
        if regions.is_empty() || regions.len() > 4096 {
            return Err(invalid("Expected 1..4096 skin regions"));
        }
        for region in &regions {
            let [near, middle] = region.distances;
            let ordered = near > 0. && middle > near && middle.is_finite();
            if !region.center.is_finite() || !ordered {
                return Err(invalid("Invalid region focus or distances"));
            }
            region.coarse.validate()?;
            for detail in region.detail.iter().flatten() {
                detail.validate()?;
            }
        }
        Ok(Self {
            owner,
            regions,
            previous: Vec::new(),
            output: None,
        })
    }

    fn available(&self, world: &World) -> Result<usize> {
        let actor = world.get_entity(self.owner).map_err(mapped)?;
        if actor.contains::<SkinBinding>()
            || actor.contains::<MorphWeights>()
            || actor.get::<GeometryOverride>().is_some_and(|current| {
                self.output
                    .as_ref()
                    .is_none_or(|old| !Arc::ptr_eq(&current.0, old))
            })
        {
            return Err(invalid("GeometryOverride already has another writer"));
        }
        let mut available = MAX_VERTICES;
        for other in crate::walk::with_any!(world, SkinBinding, MorphWeights, Published) {
            if other.id() != self.owner
                && let Some(mesh) = other.get::<GeometryOverride>()
            {
                available = available.saturating_sub(mesh.0.vertices.len());
            }
        }
        Ok(available)
    }

    // Reserve a drawable level for every region before spending the surplus.
    // Authoring order sets priority when multiple upgrades compete for space.
    fn fit(&self, available: usize, levels: &mut [usize]) -> Result<usize> {
        let reserved = |region: &Region, target: usize| {
            region.detail[..target]
                .iter()
                .flatten()
                .map(|mesh| mesh.positions.len())
                .fold(region.coarse.positions.len(), usize::min)
        };
        let mut spare = available;
        for (region, &target) in self.regions.iter().zip(levels.iter()) {
            spare = spare
                .checked_sub(reserved(region, target))
                .ok_or_else(|| invalid("Runtime deformed vertex budget exceeded"))?;
        }
        let mut fallbacks = 0;
        for (region, level) in self.regions.iter().zip(levels) {
            spare += reserved(region, *level);
            if region.level(*level).positions.len() > spare {
                fallbacks += 1;
                *level = (1..*level)
                    .rev()
                    .find(|&i| {
                        region.detail[i - 1]
                            .as_ref()
                            .is_some_and(|mesh| mesh.positions.len() <= spare)
                    })
                    .unwrap_or(0);
            }
            spare -= region.level(*level).positions.len();
        }
        Ok(fallbacks)
    }

    /// Skin selected regions into a single geometry override. Pass an actor-local eye
    /// for adaptive detail or None for the finest available reference geometry.
    ///
    /// # Errors
    /// Rejects stale entities, competing writers, invalid palettes or exhausted deformation
    /// budgets. Failure retains the last published mesh and hysteresis state.
    pub fn publish(
        &mut self,
        world: &mut World,
        palette: &[Mat4],
        eye: Option<Vec3>,
    ) -> Result<Counts> {
        let available = self.available(world)?;
        if eye.is_some_and(|p| !p.is_finite()) || palette.len() > 4096 {
            return Err(invalid("Invalid camera or palette size"));
        }
        let mut levels = Vec::with_capacity(self.regions.len());
        for (i, region) in self.regions.iter().enumerate() {
            let joint = palette
                .get(region.joint)
                .ok_or_else(|| invalid("Region joint outside palette"))?;
            let distance = eye.map(|p| p.distance(joint.transform_point3(region.center)));
            let level = region.choose(distance, self.previous.get(i).copied().unwrap_or(0));
            levels.push(level);
        }
        let budget_fallbacks = self.fit(available, &mut levels)?;
        let mut vertices = 0;
        let mut indices = 0usize;
        for (region, &level) in self.regions.iter().zip(&levels) {
            let source = region.level(level);
            vertices += source.positions.len();
            indices = indices
                .checked_add(source.indices.len())
                .filter(|&n| n <= u32::MAX as usize)
                .ok_or_else(|| invalid("Region index count overflow"))?;
        }
        let mut mesh = Mesh {
            vertices: Vec::with_capacity(vertices),
            normals: Vec::with_capacity(vertices),
            indices: Vec::with_capacity(indices),
            uv2: Vec::new(),
        };
        for (region, &level) in self.regions.iter().zip(&levels) {
            region.level(level).append(&mut mesh, palette)?;
        }
        let output = Arc::new(mesh);
        world
            .entity_mut(self.owner)
            .insert((GeometryOverride(output.clone()), Published));
        self.output = Some(output);
        let transitions = self
            .previous
            .iter()
            .zip(&levels)
            .filter(|(old, new)| old != new)
            .count();
        if self.previous.is_empty() || transitions != 0 {
            world
                .entity_mut(self.owner)
                .insert(MotionTopology::default());
        }
        self.previous.clone_from(&levels);
        Ok(Counts {
            levels,
            deformed_vertices: vertices,
            shadow_triangles: indices / 3,
            transitions,
            budget_fallbacks,
        })
    }

    /// Restore the actor's asset geometry if this handle still owns its output.
    pub fn detach(self, world: &mut World) {
        if let Some(output) = self.output
            && let Some(current) = world.get::<GeometryOverride>(self.owner)
            && Arc::ptr_eq(&output, &current.0)
        {
            world
                .entity_mut(self.owner)
                .remove::<(GeometryOverride, Published, MotionTopology)>();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn level(vertices: usize) -> Level {
        Level {
            positions: vec![Vec3::ZERO; vertices],
            normals: vec![Vec3::Y; vertices],
            joints: vec![[0; 4]; vertices],
            weights: vec![[1., 0., 0., 0.]; vertices],
            uv: vec![[0.; 2]; vertices],
            colors: vec![[1.; 4]; vertices],
            indices: vec![0, 1, 2],
        }
    }

    #[test]
    fn motion_history_changes_on_equal_size_region_transition() {
        use engine_project_core::rendering3d::{MeshMotion, MotionSnapshot};

        let mut world = World::new();
        let owner = world.spawn(MeshMotion::default()).id();
        let region = Region {
            joint: 0,
            center: Vec3::ZERO,
            distances: [1., 2.],
            coarse: level(3),
            detail: [Some(level(3)), Some(level(3))],
        };
        let mut skin = RegionSkin::new(owner, vec![region]).unwrap();
        let mut publish = |eye| {
            skin.publish(&mut world, &[Mat4::IDENTITY], Some(eye))
                .unwrap();
            MotionSnapshot::extract(&world, owner, 0).unwrap().owner
        };
        let first = publish(Vec3::ZERO);
        assert_eq!(first, publish(Vec3::ZERO));
        assert_ne!(first, publish(Vec3::X * 10.));
    }

    #[test]
    fn medium_can_be_the_only_level_that_fits() {
        let region = Region {
            joint: 0,
            center: Vec3::ZERO,
            distances: [1., 2.],
            coarse: level(1000),
            detail: [Some(level(800)), Some(level(1200))],
        };
        let skin = RegionSkin::new(Entity::PLACEHOLDER, vec![region]).unwrap();
        let mut levels = [2];
        assert_eq!(skin.fit(900, &mut levels).unwrap(), 1);
        assert_eq!(levels, [1]);
        assert!(skin.fit(799, &mut [2]).is_err());
        assert!(skin.fit(900, &mut [0]).is_err());
    }
}
