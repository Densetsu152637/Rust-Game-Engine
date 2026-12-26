//! GPU meshes and textures shared by the built-in mesh path and features.

use crate::error::{Context, Result, ensure};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use wgpu::util::DeviceExt;

static NEXT_ID: AtomicU64 = AtomicU64::new(1);

fn next_id() -> u64 {
    NEXT_ID.fetch_add(1, Ordering::Relaxed)
}

/// The engine vertex: `engine::mesh`'s `EngineVertex` (48 bytes).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
pub struct EngineVertex {
    /// Position in mesh space.
    pub position: [f32; 3],
    /// Primary texture coordinates.
    pub uv: [f32; 2],
    /// Vertex colour, RGBA.
    pub color: [f32; 4],
    /// Zero when the mesh has no authored normals.
    pub normal: [f32; 3],
}

const ENGINE_ATTRIBUTES: [wgpu::VertexAttribute; 4] = wgpu::vertex_attr_array![
    0 => Float32x3,
    1 => Float32x2,
    2 => Float32x4,
    3 => Float32x3,
];

/// Vertex buffer layout of [`EngineVertex`] at buffer slot 0.
pub const ENGINE_VERTEX_LAYOUT: wgpu::VertexBufferLayout<'static> = wgpu::VertexBufferLayout {
    array_stride: std::mem::size_of::<EngineVertex>() as u64,
    step_mode: wgpu::VertexStepMode::Vertex,
    attributes: &ENGINE_ATTRIBUTES,
};

const UV2_ATTRIBUTES: [wgpu::VertexAttribute; 1] = wgpu::vertex_attr_array![4 => Float32x2];

/// Layout of the optional second UV stream at buffer slot 1 (`@location(4)`,
/// 8 bytes per vertex). Only the lightmapped built-in pipelines declare it;
/// every other pipeline ignores the buffer even when a mesh carries one.
pub const ENGINE_UV2_LAYOUT: wgpu::VertexBufferLayout<'static> = wgpu::VertexBufferLayout {
    array_stride: std::mem::size_of::<[f32; 2]>() as u64,
    step_mode: wgpu::VertexStepMode::Vertex,
    attributes: &UV2_ATTRIBUTES,
};

/// An uploaded triangle-list mesh. Cheap to share through `Arc`; its `id` is
/// unique for the process and keys instancing batches.
#[derive(Debug)]
pub struct GpuMesh {
    id: u64,
    pub(crate) motion: Option<(crate::motion_history::MotionKey, wgpu::Buffer)>,
    /// The vertex buffer (slot 0).
    pub vertex: wgpu::Buffer,
    /// Optional second UV set (one `[f32; 2]` per vertex) bound at slot 1 and
    /// read only by lightmapped draws.
    pub uv2: Option<wgpu::Buffer>,
    /// `u32` indices, for indexed meshes.
    pub index: Option<wgpu::Buffer>,
    /// Index count when indexed, else vertex count.
    pub count: u32,
    /// Bytes per vertex in the vertex buffer.
    pub vertex_stride: u64,
}

impl GpuMesh {
    /// Upload engine vertices and optional `u32` indices (a triangle list).
    ///
    /// # Errors
    ///
    /// See [`Self::from_bytes`].
    pub fn from_engine_vertices(
        device: &wgpu::Device,
        label: &str,
        vertices: &[EngineVertex],
        indices: &[u32],
    ) -> Result<Arc<Self>> {
        Self::from_bytes(
            device,
            label,
            bytemuck::cast_slice(vertices),
            std::mem::size_of::<EngineVertex>() as u64,
            indices,
        )
    }

    /// Upload engine vertices with a second UV set (`uv2` holds one finite pair
    /// per vertex) and optional `u32` indices (a triangle list).
    ///
    /// # Errors
    ///
    /// Returns [`Error::Invalid`](crate::Error::Invalid) if `uv2` does not match the
    /// vertex count or is not finite, and for the failures of [`Self::from_bytes`].
    pub fn from_engine_vertices_with_uv2(
        device: &wgpu::Device,
        label: &str,
        vertices: &[EngineVertex],
        uv2: &[[f32; 2]],
        indices: &[u32],
    ) -> Result<Arc<Self>> {
        ensure!(
            uv2.len() == vertices.len(),
            "second UV set has {} entries for {} vertices",
            uv2.len(),
            vertices.len()
        );
        ensure!(
            uv2.iter().flatten().all(|v| v.is_finite()),
            "second UV set must be finite"
        );
        let mut mesh = Self::from_bytes(
            device,
            label,
            bytemuck::cast_slice(vertices),
            std::mem::size_of::<EngineVertex>() as u64,
            indices,
        )?;
        let buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some(label),
            contents: bytemuck::cast_slice(uv2),
            usage: wgpu::BufferUsages::VERTEX,
        });
        Arc::get_mut(&mut mesh)
            .context("a freshly created mesh is uniquely owned")?
            .uv2 = Some(buffer);
        Ok(mesh)
    }

    /// Whether the mesh carries a second UV set (required by lightmapped draws).
    pub fn has_uv2(&self) -> bool {
        self.uv2.is_some()
    }

    /// Upload raw vertex bytes of any layout (`stride` bytes per vertex).
    ///
    /// # Errors
    ///
    /// Returns [`Error::Invalid`](crate::Error::Invalid) if `stride` is zero, the
    /// bytes are not a nonzero whole number of vertices, an index is out of range or
    /// the count is not a `u32` number of complete triangles.
    pub fn from_bytes(
        device: &wgpu::Device,
        label: &str,
        vertex_bytes: &[u8],
        stride: u64,
        indices: &[u32],
    ) -> Result<Arc<Self>> {
        ensure!(stride > 0, "vertex stride must be positive");
        ensure!(
            !vertex_bytes.is_empty() && (vertex_bytes.len() as u64).is_multiple_of(stride),
            "mesh vertex data must be a nonzero whole number of vertices"
        );
        let vertices = vertex_bytes.len() as u64 / stride;
        ensure!(
            indices.iter().all(|&i| u64::from(i) < vertices),
            "mesh index exceeds vertex count"
        );
        let count = if indices.is_empty() {
            vertices
        } else {
            indices.len() as u64
        };
        ensure!(
            count.is_multiple_of(3) && count <= u64::from(u32::MAX),
            "meshes are complete triangle lists"
        );
        let vertex = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some(label),
            contents: vertex_bytes,
            usage: wgpu::BufferUsages::VERTEX,
        });
        let index = (!indices.is_empty()).then(|| {
            device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some(label),
                contents: bytemuck::cast_slice(indices),
                usage: wgpu::BufferUsages::INDEX,
            })
        });
        Ok(Arc::new(Self {
            id: next_id(),
            motion: None,
            vertex,
            uv2: None,
            index,
            count: count as u32,
            vertex_stride: stride,
        }))
    }

    /// Opt into motion history for this draw, sharing the existing GPU buffers.
    /// For custom vertex shaders supply the final local-space positions in an
    /// engine vertex stream with the same vertex order. The motion pass uses the
    /// original indices. Keep the source buffers immutable until history expires.
    ///
    /// # Errors
    /// Rejects incompatible vertex layouts or counts.
    pub fn with_motion(
        &self,
        key: crate::motion_history::MotionKey,
        displaced: Option<&GpuMesh>,
    ) -> Result<Arc<Self>> {
        let pose = displaced.unwrap_or(self);
        ensure!(
            self.vertex_stride == ENGINE_VERTEX_LAYOUT.array_stride
                && pose.vertex_stride == self.vertex_stride
                && pose.vertex.size() == self.vertex.size(),
            "motion requires matching engine vertex streams"
        );
        Ok(Arc::new(Self {
            id: next_id(),
            motion: Some((key, pose.vertex.clone())),
            vertex: self.vertex.clone(),
            uv2: self.uv2.clone(),
            index: self.index.clone(),
            count: self.count,
            vertex_stride: self.vertex_stride,
        }))
    }

    /// Process-unique id of this mesh.
    pub fn id(&self) -> u64 {
        self.id
    }

    /// Bind slot 0 and, when present, the second UV set at slot 1. Only
    /// passes that own slot 1 (the built-in mesh path) may call this;
    /// [`GpuMesh::draw`] never touches slot 1, which instancing features use.
    pub fn bind_vertex_buffers(&self, pass: &mut wgpu::RenderPass<'_>) {
        pass.set_vertex_buffer(0, self.vertex.slice(..));
        self.bind_uv2(pass);
    }

    /// Bind the second UV set at slot 1 when the mesh has one.
    pub fn bind_uv2(&self, pass: &mut wgpu::RenderPass<'_>) {
        if let Some(uv2) = &self.uv2 {
            pass.set_vertex_buffer(1, uv2.slice(..));
        }
    }

    /// Bind the buffers at vertex slot 0 and draw `instances`.
    pub fn draw(&self, pass: &mut wgpu::RenderPass<'_>, instances: std::ops::Range<u32>) {
        self.draw_vertices(pass, instances, &self.vertex);
    }

    pub(crate) fn draw_vertices(
        &self,
        pass: &mut wgpu::RenderPass<'_>,
        instances: std::ops::Range<u32>,
        vertex: &wgpu::Buffer,
    ) {
        pass.set_vertex_buffer(0, vertex.slice(..));
        match &self.index {
            Some(index) => {
                pass.set_index_buffer(index.slice(..), wgpu::IndexFormat::Uint32);
                pass.draw_indexed(0..self.count, 0, instances);
            }
            None => pass.draw(0..self.count, instances),
        }
    }
}

/// A sampled RGBA8 texture with an sRGB view (colour) and a linear view
/// (data such as normal and metallic-roughness maps).
#[derive(Debug)]
pub struct GpuTexture {
    id: u64,
    /// The texture.
    pub texture: wgpu::Texture,
    /// `Rgba8UnormSrgb` view: colour sampling decodes sRGB.
    pub view: wgpu::TextureView,
    /// `Rgba8Unorm` view of the same texels: data sampling stays linear.
    pub linear_view: wgpu::TextureView,
    /// Width and height in pixels.
    pub size: [u32; 2],
}

/// Usages of every [`GpuTexture`]: sampled, written by uploads and copies,
/// and renderable (stream textures callers draw into).
pub const TEXTURE_USAGES: wgpu::TextureUsages = wgpu::TextureUsages::TEXTURE_BINDING
    .union(wgpu::TextureUsages::COPY_DST)
    .union(wgpu::TextureUsages::COPY_SRC)
    .union(wgpu::TextureUsages::RENDER_ATTACHMENT);

impl GpuTexture {
    /// An empty texture of `size` (contents undefined until written).
    ///
    /// # Errors
    ///
    /// Returns [`Error::Invalid`](crate::Error::Invalid) if `size` is zero or exceeds
    /// the device's texture limit.
    pub fn new(device: &wgpu::Device, label: &str, size: [u32; 2]) -> Result<Arc<Self>> {
        ensure!(size[0] > 0 && size[1] > 0, "texture size must be nonzero");
        let max = device.limits().max_texture_dimension_2d;
        ensure!(
            size[0] <= max && size[1] <= max,
            "texture exceeds the device limit of {max}"
        );
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some(label),
            size: wgpu::Extent3d {
                width: size[0],
                height: size[1],
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8UnormSrgb,
            usage: TEXTURE_USAGES,
            view_formats: &[wgpu::TextureFormat::Rgba8Unorm],
        });
        let view = texture.create_view(&Default::default());
        let linear_view = texture.create_view(&wgpu::TextureViewDescriptor {
            format: Some(wgpu::TextureFormat::Rgba8Unorm),
            ..Default::default()
        });
        Ok(Arc::new(Self {
            id: next_id(),
            texture,
            view,
            linear_view,
            size,
        }))
    }

    /// Upload tightly packed sRGB RGBA8 rows (top row first).
    ///
    /// # Errors
    ///
    /// Returns [`Error::Invalid`](crate::Error::Invalid) if `size` is zero or too
    /// large, or `pixels` is not exactly `width * height * 4` bytes.
    pub fn rgba8(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        label: &str,
        size: [u32; 2],
        pixels: &[u8],
    ) -> Result<Arc<Self>> {
        let texture = Self::new(device, label, size)?;
        texture.write(queue, pixels)?;
        Ok(texture)
    }

    /// Replace every texel with tightly packed RGBA8 rows.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Invalid`](crate::Error::Invalid) if `pixels` is not exactly
    /// `width * height * 4` bytes.
    pub fn write(&self, queue: &wgpu::Queue, pixels: &[u8]) -> Result<()> {
        let expected = self.size[0] as usize * self.size[1] as usize * 4;
        ensure!(
            pixels.len() == expected,
            "texture upload has {} bytes; {}x{} RGBA8 needs {expected}",
            pixels.len(),
            self.size[0],
            self.size[1]
        );
        self.write_rows(queue, 0, pixels)
    }

    /// Queue consecutive, tightly packed RGBA8 rows at the given vertical offset.
    ///
    /// # Errors
    ///
    /// Returns an error for empty, incomplete or out-of-range rows.
    pub fn write_rows(&self, queue: &wgpu::Queue, start: u32, pixels: &[u8]) -> Result<()> {
        let stride = self.texture.width() as usize * 4;
        let rows = pixels.len() / stride;
        ensure!(
            rows > 0
                && pixels.len().is_multiple_of(stride)
                && rows <= self.texture.height().saturating_sub(start) as usize,
            "invalid texture row range"
        );
        queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &self.texture,
                mip_level: 0,
                origin: wgpu::Origin3d {
                    x: 0,
                    y: start,
                    z: 0,
                },
                aspect: wgpu::TextureAspect::All,
            },
            pixels,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(self.texture.width() * 4),
                rows_per_image: Some(rows as u32),
            },
            wgpu::Extent3d {
                width: self.texture.width(),
                height: rows as u32,
                depth_or_array_layers: 1,
            },
        );
        Ok(())
    }

    /// Process-unique id of this texture.
    pub fn id(&self) -> u64 {
        self.id
    }
}
