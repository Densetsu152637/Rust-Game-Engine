//! Frame validation, run before any cache or GPU state changes.

use super::super::cache::address;
use super::super::vertex::VERTEX_STRIDE;
use super::super::{material2d, scene3d};
use super::SpriteRenderer;
use crate::CameraView;
use crate::error::{Context, Result, ensure};
use engine_project::content::{Mesh, Texture};
use engine_project::runtime::{Draw, DrawSpace, RenderFrame};
use engine_render::RenderBackend;
use std::collections::HashSet;
use std::sync::Arc;

impl<B: RenderBackend> SpriteRenderer<B> {
    /// Check a whole scene frame (limits, mesh/texture data, 3D materials and
    /// shaders, 2D materials) before any cache or GPU state changes.
    pub(crate) fn validate_scene(
        &self,
        frame: &engine_project::rendering3d::SceneRenderFrame,
        size: (u32, u32),
    ) -> Result<CameraView> {
        ensure!(
            frame.meshes.len() + frame.sprites.draws.len() <= self.limits.max_draws,
            "frame draw limit exceeded"
        );
        // Reuse sprite validation for the mesh/texture data and its bounded budgets.
        let proxies = engine_project::runtime::RenderFrame {
            camera: frame.sprites.camera.clone(),
            draws: frame
                .sprites
                .draws
                .iter()
                .cloned()
                .chain(frame.meshes.iter().map(|d| Draw {
                    id: d.id.clone(),
                    mesh: d.mesh.clone(),
                    texture: d.texture.clone(),
                    layer: 0,
                    space: DrawSpace::World,
                    clip: None,
                    state: Default::default(),
                    motion: None,
                    offset: [0.0; 3],
                }))
                // Authored LOD levels are validated and budgeted like base meshes.
                .chain(frame.mesh_options.iter().flat_map(|(id, options)| {
                    options
                        .levels
                        .iter()
                        .enumerate()
                        .map(move |(index, mesh)| Draw {
                            id: format!("lod:{id}:{index}"),
                            mesh: mesh.clone(),
                            texture: None,
                            layer: 0,
                            space: DrawSpace::World,
                            clip: None,
                            state: Default::default(),
                            motion: None,
                            offset: [0.0; 3],
                        })
                }))
                .collect(),
        };
        let camera = CameraView::new(&frame.sprites.camera, size.0, size.1)?;
        let extra: Vec<_> = frame
            .meshes
            .iter()
            .flat_map(|d| [&d.metallic_roughness_texture, &d.normal_texture])
            .flatten()
            .cloned()
            .chain(
                frame
                    .lighting2d
                    .iter()
                    .flat_map(|lit| lit.materials.values())
                    .flat_map(|m| [&m.metallic_roughness_texture, &m.normal_texture])
                    .flatten()
                    .cloned(),
            )
            .collect();
        self.validate(&proxies, &camera, &extra)?;
        scene3d::validate_meshes(frame)?;
        // Failed authoring edits must not create resources for earlier valid draws.
        for draw in &frame.sprites.draws {
            if let Some(material) = frame.materials2d.get(&draw.id) {
                material2d::validate(&draw.id, material)?;
            }
        }
        if let Some(lighting) = &frame.lighting2d {
            self.prepare_lighting(&frame.sprites, lighting)?;
            for (id, material) in &lighting.materials {
                material2d::Materials2d::validate_lit(id, material)?;
            }
        }
        Ok(camera)
    }

    pub(super) fn validate(
        &self,
        frame: &RenderFrame,
        camera: &CameraView,
        extra: &[std::sync::Arc<engine_project::content::Texture>],
    ) -> Result<()> {
        ensure!(
            frame.draws.len() <= self.limits.max_draws,
            "frame draw limit exceeded"
        );
        let max_dimension = self.device.capabilities().max_texture_dimension;
        let mut ids = HashSet::new();
        let mut meshes = HashSet::new();
        let mut mesh_bytes = 0usize;
        for draw in &frame.draws {
            ensure!(
                !draw.id.is_empty() && ids.insert(&draw.id),
                "empty or duplicate draw ID: {}",
                draw.id
            );
            camera.scissor(draw.clip)?;
            ensure!(
                draw.offset.iter().all(|x| x.is_finite())
                    && (draw.space == DrawSpace::World || draw.offset == [0.0; 3]),
                "draw offset must be finite and only moves world-space draws: {}",
                draw.id
            );
            let mesh = &draw.mesh;
            if meshes.insert(address(mesh)) {
                let bytes = mesh
                    .vertices
                    .len()
                    .checked_mul(VERTEX_STRIDE)
                    .and_then(|n| {
                        mesh.indices
                            .len()
                            .checked_mul(4)
                            .and_then(|i| n.checked_add(i))
                    })
                    .context("mesh byte size overflow")?;
                mesh_bytes = mesh_bytes
                    .checked_add(bytes)
                    .context("mesh byte total overflow")?;
                ensure!(
                    mesh_bytes <= self.limits.max_mesh_bytes,
                    "frame mesh byte limit exceeded"
                );
                ensure!(
                    mesh.vertices.len() <= u32::MAX as usize
                        && mesh.indices.len() <= u32::MAX as usize,
                    "mesh draw count overflow"
                );
                if !self.cache.has_current_mesh(mesh) {
                    check_mesh_data(mesh)?;
                }
            }
        }
        check_textures(
            frame
                .draws
                .iter()
                .filter_map(|d| d.texture.as_ref())
                .chain(extra.iter()),
            max_dimension,
            self.limits.max_texture_bytes,
        )
    }
}

/// Check the data of a mesh the cache does not hold yet.
fn check_mesh_data(mesh: &Mesh) -> Result<()> {
    ensure!(
        (mesh.normals.is_empty() || mesh.normals.len() == mesh.vertices.len())
            && mesh.normals.iter().flatten().all(|n| n.is_finite()),
        "invalid mesh normals"
    );
    ensure!(
        mesh.vertices.iter().all(|v| v
            .position
            .iter()
            .chain(v.uv.iter())
            .chain(v.color.iter())
            .all(|x| x.is_finite())),
        "mesh contains nonfinite vertex data"
    );
    ensure!(
        mesh.indices
            .iter()
            .all(|i| (*i as usize) < mesh.vertices.len()),
        "mesh index exceeds vertex count"
    );
    let count = if mesh.indices.is_empty() {
        mesh.vertices.len()
    } else {
        mesh.indices.len()
    };
    ensure!(count % 3 == 0, "mesh must contain complete triangles");
    Ok(())
}

/// Check each distinct texture's size and data against the device limit and
/// the frame's byte budget.
fn check_textures<'a>(
    frame_textures: impl Iterator<Item = &'a Arc<Texture>>,
    max_dimension: u32,
    max_bytes: usize,
) -> Result<()> {
    let mut textures = HashSet::new();
    let mut texture_bytes = 0usize;
    for texture in frame_textures {
        if textures.insert(address(texture)) {
            let expected = (texture.width as usize)
                .checked_mul(texture.height as usize)
                .and_then(|n| n.checked_mul(4))
                .context("texture size overflow")?;
            ensure!(
                texture.width > 0 && texture.height > 0 && expected == texture.pixels.len(),
                "invalid RGBA texture dimensions/data"
            );
            ensure!(
                texture.width <= max_dimension && texture.height <= max_dimension,
                "texture exceeds device limit"
            );
            texture_bytes = texture_bytes
                .checked_add(expected)
                .context("texture byte total overflow")?;
            ensure!(
                texture_bytes <= max_bytes,
                "frame texture byte limit exceeded"
            );
        }
    }
    Ok(())
}
