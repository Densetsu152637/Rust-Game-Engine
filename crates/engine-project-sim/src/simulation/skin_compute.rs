//! Optional skin deformation backend and reusable pose storage.

use super::*;
use crate::content::Mesh;
use std::sync::Arc;

/// Mesh from the previous successful deformation of the same binding.
#[derive(Component)]
pub struct PreviousSkin(pub Arc<Mesh>);

/// Four influences per vertex, after morph targets have been applied.
#[derive(Clone)]
pub struct SkinSource {
    /// Mesh-local positions.
    pub positions: Vec<Vec3>,
    /// Mesh-local normals.
    pub normals: Vec<Vec3>,
    /// Palette indices.
    pub joints: Vec<[u16; 4]>,
    /// Nonnegative blend weights.
    pub weights: Vec<[f32; 4]>,
}

/// Shared source geometry and a per-pose palette.
#[derive(Clone, Copy)]
pub struct SkinInput<'a> {
    /// Replace the Arc or use Arc::make_mut when changing geometry.
    pub source: &'a Arc<SkinSource>,
    /// Current mesh-local bone transforms.
    pub matrices: &'a [Mat4],
}

impl SkinInput<'_> {
    /// Evaluate on the reference CPU backend.
    ///
    /// # Errors
    /// Rejects invalid influences, transforms and numerical overflow.
    pub fn cpu(self) -> Result<(Vec<Vec3>, Vec<Vec3>)> {
        engine_animation::skin_vertices(
            &self.source.positions,
            &self.source.normals,
            &self.source.joints,
            &self.source.weights,
            self.matrices,
        )
        .map_err(mapped)
    }
}

/// Accelerated positions and normals in original vertex order.
pub struct SkinOutput {
    /// Mesh-local positions.
    pub positions: Vec<Vec3>,
    /// Unit or zero normals.
    pub normals: Vec<Vec3>,
    /// Compute pass duration if timestamp queries are available.
    pub gpu_ns: Option<u64>,
    /// Input bytes submitted for this pose.
    pub upload_bytes: u64,
}

/// Insert this resource to opt into a deformation backend.
/// Return `None` on unsupported input or device failure to use CPU skinning.
#[derive(Resource)]
pub struct SkinCompute(pub Box<dyn Fn(SkinInput<'_>) -> Option<SkinOutput> + Send + Sync>);

impl SkinCompute {
    pub(super) fn evaluate(&self, input: SkinInput<'_>) -> Result<(Vec<Vec3>, Vec<Vec3>)> {
        if let Some(output) = (self.0)(input)
            && output.positions.len() == input.source.positions.len()
            && output.normals.len() == input.source.normals.len()
            && output
                .positions
                .iter()
                .chain(&output.normals)
                .all(|v| v.is_finite())
        {
            return Ok((output.positions, output.normals));
        }
        input.cpu()
    }
}

/// Two-pose storage for a single immutable topology. Reset on every rebind.
#[derive(Default)]
pub struct PoseCache {
    current: Option<Arc<Mesh>>,
    previous: Option<Arc<Mesh>>,
}

impl PoseCache {
    /// Update positions and normals, creating topology only on a cache miss.
    /// Supply the same vertex order and mesh layout throughout this cache's life.
    ///
    /// # Errors
    /// Returns an error on a vertex count mismatch.
    pub fn update(
        &mut self,
        positions: &[Vec3],
        normals: &[Vec3],
        create: impl FnOnce() -> Mesh,
    ) -> Result<Arc<Mesh>> {
        let mut mesh = self
            .previous
            .take()
            .and_then(Arc::into_inner)
            .unwrap_or_else(create);
        if positions.len() != normals.len() || mesh.vertices.len() != positions.len() {
            return Err(invalid("Skin topology differs from pose"));
        }
        for (vertex, position) in mesh.vertices.iter_mut().zip(positions) {
            vertex.position = position.to_array();
        }
        mesh.normals.clear();
        mesh.normals.extend(normals.iter().map(|n| n.to_array()));
        let output = Arc::new(mesh);
        self.previous = self.current.replace(output.clone());
        Ok(output)
    }

    /// Previous pose, unavailable immediately after binding.
    pub fn previous(&self) -> Option<Arc<Mesh>> {
        self.previous.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::content::Vertex;

    #[test]
    fn failed_compute_runs_reference_and_rejects_invalid_weights() {
        let backend = SkinCompute(Box::new(|_| None));
        let mut source = Arc::new(SkinSource {
            positions: vec![Vec3::ZERO],
            normals: vec![Vec3::Y],
            joints: vec![[0; 4]],
            weights: vec![[1.; 4]],
        });
        let evaluate = |source: &Arc<SkinSource>| {
            backend.evaluate(SkinInput {
                source,
                matrices: &[Mat4::from_translation(Vec3::X)],
            })
        };
        let expected = (vec![Vec3::X], vec![Vec3::Y]);
        assert_eq!(evaluate(&source).unwrap(), expected);
        Arc::make_mut(&mut source).weights[0] = [0.; 4];
        assert!(evaluate(&source).is_err());
    }

    #[test]
    fn recycles_only_unshared_topology_and_preserves_history() {
        let mut cache = PoseCache::default();
        let mut allocations = 0;
        let mut advance = |cache: &mut PoseCache, position| {
            cache
                .update(&[position], &[Vec3::Z], || {
                    allocations += 1;
                    Mesh {
                        vertices: vec![Vertex {
                            position: [0.; 3],
                            uv: [0.5; 2],
                            color: [1.; 4],
                        }],
                        indices: vec![0; 3],
                        ..Mesh::default()
                    }
                })
                .unwrap()
        };
        let retained = advance(&mut cache, Vec3::X);
        assert!(cache.previous().is_none());
        advance(&mut cache, Vec3::Y);
        advance(&mut cache, Vec3::Z);
        advance(&mut cache, Vec3::ZERO);
        assert_eq!(allocations, 3);
        assert_eq!(retained.vertices[0].position, Vec3::X.to_array());
        let previous = cache.previous().unwrap();
        assert_eq!(previous.vertices[0].position, Vec3::Z.to_array());
        assert_eq!(previous.vertices[0].uv, [0.5; 2]);
        assert_eq!(previous.indices, [0; 3]);
    }
}
