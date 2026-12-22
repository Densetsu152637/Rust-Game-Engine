//! Arc-pointer keyed caches of uploaded meshes and textures.
//!
//! CPU assets are immutable `Arc` snapshots: retaining the same `Arc` means
//! unchanged; publish a new `Arc` for edits. Each entry retains its `Arc` so the
//! address cannot be reused by a different asset while the entry lives. Entries
//! absent from a frame are retired through [`RenderDevice::destroy`], which
//! defers the backend release across frames in flight.

use super::vertex::mesh_resource;
use crate::error::Result;
use engine_project::{
    content::{Mesh, Texture},
    rendering3d::{StreamFrame, TextureStreamMode},
    runtime::Draw,
};
use engine_render::{
    MeshHandle, RenderBackend, RenderDevice, ResourceId, Texture2D, TextureHandle,
};
use std::{
    collections::{HashMap, HashSet, hash_map::Entry},
    sync::Arc,
};

/// Identity of an `Arc` allocation.
pub(crate) fn address<T>(value: &Arc<T>) -> usize {
    Arc::as_ptr(value) as usize
}

struct CachedMesh {
    source: Arc<Mesh>,
    /// `None` for an empty mesh: nothing is uploaded and its draws are skipped.
    handle: Option<MeshHandle>,
}

struct CachedTexture {
    source: Arc<Texture>,
    handle: TextureHandle,
}

/// What [`ResourceCache::sync`] uploaded this frame.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct UploadCounts {
    /// Meshes uploaded.
    pub meshes: usize,
    /// Textures uploaded.
    pub textures: usize,
}

#[derive(Default)]
pub(crate) struct ResourceCache {
    meshes: HashMap<usize, CachedMesh>,
    textures: HashMap<usize, CachedTexture>,
    /// Address of the `Arc` each CPU-upload stream was last drawn with, by stream name.
    streams: HashMap<String, usize>,
}

impl ResourceCache {
    /// Whether `mesh` is already uploaded from this exact `Arc`.
    pub fn has_current_mesh(&self, mesh: &Arc<Mesh>) -> bool {
        self.meshes
            .get(&address(mesh))
            .is_some_and(|cached| Arc::ptr_eq(&cached.source, mesh))
    }

    /// Number of cached meshes.
    pub fn mesh_count(&self) -> usize {
        self.meshes.len()
    }

    /// Number of cached textures.
    pub fn texture_count(&self) -> usize {
        self.textures.len()
    }

    /// Handle of the uploaded mesh; `None` when it is empty or not cached.
    pub fn mesh_handle(&self, mesh: &Arc<Mesh>) -> Option<MeshHandle> {
        self.meshes.get(&address(mesh))?.handle
    }

    /// Handle of the uploaded texture; `None` when it is not cached.
    pub fn texture_handle(&self, texture: &Arc<Texture>) -> Option<TextureHandle> {
        Some(self.textures.get(&address(texture))?.handle)
    }

    /// Write the new frame of each CPU-upload stream that `draws` sample into the GPU texture
    /// that held its previous frame, so playback does not create a texture per frame. A stream
    /// drawn for the first time, resized, or whose previous frame is still drawn is left to
    /// [`Self::sync_with_textures`], which must follow with the same `draws` and `extra`.
    ///
    /// # Errors
    ///
    /// Returns an error if a frame is invalid or the device fails to write it.
    pub fn update_streams<B: RenderBackend>(
        &mut self,
        device: &mut RenderDevice<B>,
        draws: &[Draw],
        extra: &[Arc<Texture>],
        streams: &[StreamFrame],
    ) -> Result<()> {
        let previous = std::mem::take(&mut self.streams);
        if streams.is_empty() {
            return Ok(());
        }
        let live: HashSet<usize> = draws
            .iter()
            .filter_map(|d| d.texture.as_ref())
            .chain(extra)
            .map(address)
            .collect();
        for stream in streams {
            let key = address(&stream.texture);
            if stream.mode != TextureStreamMode::CpuUpload || !live.contains(&key) {
                continue;
            }
            self.streams.insert(stream.name.clone(), key);
            let Some(old) = previous.get(&stream.name).filter(|old| !live.contains(old)) else {
                continue;
            };
            let texture = &stream.texture;
            let reusable = self
                .textures
                .get(old)
                .filter(|c| (c.source.width, c.source.height) == (texture.width, texture.height))
                .map(|cached| cached.handle);
            if let Some(handle) = reusable
                && !self.textures.contains_key(&key)
            {
                device.update_texture(
                    handle,
                    &Texture2D::new(texture.width, texture.height, texture.pixels.clone())?,
                )?;
                self.textures.remove(old);
                self.textures.insert(
                    key,
                    CachedTexture {
                        source: texture.clone(),
                        handle,
                    },
                );
            }
        }
        Ok(())
    }

    /// Upload draw and data textures, then retire resources no longer referenced.
    ///
    /// # Errors
    ///
    /// Returns an error if a mesh or texture is invalid, or the device fails to create or
    /// destroy a resource.
    pub fn sync_with_textures<B: RenderBackend>(
        &mut self,
        device: &mut RenderDevice<B>,
        draws: &[Draw],
        extra: &[Arc<Texture>],
    ) -> Result<UploadCounts> {
        let mut counts = UploadCounts::default();
        let mut live_meshes = HashSet::new();
        let mut live_textures = HashSet::new();
        for draw in draws {
            let key = address(&draw.mesh);
            live_meshes.insert(key);
            if let Entry::Vacant(slot) = self.meshes.entry(key) {
                let handle = if draw.mesh.vertices.is_empty() && draw.mesh.indices.is_empty() {
                    None
                } else {
                    Some(device.create_mesh(&mesh_resource(&draw.mesh)?)?)
                };
                slot.insert(CachedMesh {
                    source: draw.mesh.clone(),
                    handle,
                });
                counts.meshes += 1;
            }
        }
        for texture in draws
            .iter()
            .filter_map(|d| d.texture.as_ref())
            .chain(extra.iter())
        {
            let key = address(texture);
            live_textures.insert(key);
            if let Entry::Vacant(slot) = self.textures.entry(key) {
                let handle = device.create_texture(&Texture2D::new(
                    texture.width,
                    texture.height,
                    texture.pixels.clone(),
                )?)?;
                slot.insert(CachedTexture {
                    source: texture.clone(),
                    handle,
                });
                counts.textures += 1;
            }
        }
        let mut retired: Vec<ResourceId> = Vec::new();
        self.meshes.retain(|key, cached| {
            let keep = live_meshes.contains(key);
            if !keep && let Some(handle) = cached.handle {
                retired.push(handle.into());
            }
            keep
        });
        self.textures.retain(|key, cached| {
            let keep = live_textures.contains(key);
            if !keep {
                retired.push(cached.handle.into());
            }
            keep
        });
        for id in retired {
            device.destroy(id)?;
        }
        Ok(counts)
    }

    /// Retire everything (the device is about to be torn down or replaced).
    ///
    /// # Errors
    ///
    /// Returns an error if the device fails to destroy a resource.
    pub fn clear<B: RenderBackend>(&mut self, device: &mut RenderDevice<B>) -> Result<()> {
        for (_, cached) in self.meshes.drain() {
            if let Some(handle) = cached.handle {
                device.destroy(handle)?;
            }
        }
        for (_, cached) in self.textures.drain() {
            device.destroy(cached.handle)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use engine_project::content::Vertex;
    use engine_project::runtime::{DrawSpace, DrawState};
    use engine_render::DeviceConfig;
    use engine_render::headless::RecordingBackend;

    fn device() -> RenderDevice<RecordingBackend> {
        RenderDevice::new(RecordingBackend::new(), DeviceConfig::default()).unwrap()
    }

    fn triangle() -> Arc<Mesh> {
        let vertex = Vertex {
            position: [0.0; 3],
            uv: [0.0; 2],
            color: [1.0; 4],
        };
        Arc::new(Mesh {
            uv2: vec![],
            normals: vec![],
            vertices: vec![vertex; 3],
            indices: vec![],
        })
    }

    fn texture() -> Arc<Texture> {
        Arc::new(Texture {
            width: 1,
            height: 1,
            pixels: vec![255; 4],
        })
    }

    fn draw(id: &str, mesh: &Arc<Mesh>, texture: Option<&Arc<Texture>>) -> Draw {
        Draw {
            id: id.into(),
            mesh: mesh.clone(),
            texture: texture.cloned(),
            layer: 0,
            space: DrawSpace::World,
            clip: None,
            state: DrawState::default(),
            motion: None,
            offset: [0.0; 3],
        }
    }

    #[test]
    fn same_arc_is_uploaded_once_and_new_arcs_upload_again() {
        let mut device = device();
        let mut cache = ResourceCache::default();
        let (mesh, atlas) = (triangle(), texture());
        let draws = [draw("a", &mesh, Some(&atlas))];
        let first = cache.sync_with_textures(&mut device, &draws, &[]).unwrap();
        assert_eq!(
            first,
            UploadCounts {
                meshes: 1,
                textures: 1
            }
        );
        let again = cache.sync_with_textures(&mut device, &draws, &[]).unwrap();
        assert_eq!(again, UploadCounts::default());
        assert!(cache.has_current_mesh(&mesh));
        // An equal but distinct snapshot is a different asset.
        let edited = Arc::new((*mesh).clone());
        assert!(!cache.has_current_mesh(&edited));
        let republished = cache
            .sync_with_textures(&mut device, &[draw("a", &edited, Some(&atlas))], &[])
            .unwrap();
        assert_eq!(
            republished,
            UploadCounts {
                meshes: 1,
                textures: 0
            }
        );
        assert_eq!(
            cache.mesh_count(),
            1,
            "the unreferenced snapshot was evicted"
        );
    }

    #[test]
    fn absent_resources_are_retired_through_the_device() {
        let mut device = device();
        let mut cache = ResourceCache::default();
        let (mesh, atlas) = (triangle(), texture());
        cache
            .sync_with_textures(&mut device, &[draw("a", &mesh, Some(&atlas))], &[])
            .unwrap();
        assert_eq!(device.counts().meshes, 1);
        assert_eq!(device.counts().textures, 1);
        cache.sync_with_textures(&mut device, &[], &[]).unwrap();
        assert_eq!((cache.mesh_count(), cache.texture_count()), (0, 0));
        let counts = device.counts();
        assert_eq!((counts.meshes, counts.textures), (0, 0));
        assert_eq!(counts.pending_destruction, 2, "release is deferred");
    }

    fn stream(texture: &Arc<Texture>, revision: u64) -> StreamFrame {
        StreamFrame {
            name: "movie".into(),
            mode: TextureStreamMode::CpuUpload,
            size: [texture.width, texture.height],
            revision,
            texture: texture.clone(),
        }
    }

    /// One frame of `draws` and `streams`, as the sprite renderer syncs them.
    fn sync(
        cache: &mut ResourceCache,
        device: &mut RenderDevice<RecordingBackend>,
        draws: &[Draw],
        streams: &[StreamFrame],
    ) -> UploadCounts {
        cache.update_streams(device, draws, &[], streams).unwrap();
        cache.sync_with_textures(device, draws, &[]).unwrap()
    }

    #[test]
    fn new_stream_frames_reuse_the_gpu_texture_of_the_previous_frame() {
        let mut device = device();
        let mut cache = ResourceCache::default();
        let (mesh, first, second) = (triangle(), texture(), texture());
        let draws = |frame| [draw("a", &mesh, Some(frame)), draw("b", &mesh, Some(frame))];
        let uploads = sync(
            &mut cache,
            &mut device,
            &draws(&first),
            &[stream(&first, 1)],
        );
        assert_eq!(uploads.textures, 1);
        let handle = cache.texture_handle(&first).unwrap();
        // The same revision again writes nothing; the next one is written in place.
        sync(
            &mut cache,
            &mut device,
            &draws(&first),
            &[stream(&first, 1)],
        );
        assert_eq!(cache.texture_handle(&first), Some(handle));
        let uploads = sync(
            &mut cache,
            &mut device,
            &draws(&second),
            &[stream(&second, 2)],
        );
        assert_eq!(uploads.textures, 0);
        assert_eq!(cache.texture_handle(&second), Some(handle));
        assert_eq!(cache.texture_handle(&first), None);
        assert_eq!(device.counts().textures, 1);
        assert_eq!(device.counts().pending_destruction, 0);
    }

    #[test]
    fn stream_frames_that_cannot_share_a_texture_get_their_own() {
        let mut device = device();
        let mut cache = ResourceCache::default();
        let (mesh, first, second) = (triangle(), texture(), texture());
        sync(
            &mut cache,
            &mut device,
            &[draw("a", &mesh, Some(&first))],
            &[stream(&first, 1)],
        );
        // The previous frame is still drawn: overwriting it would change that draw.
        let both = [
            draw("a", &mesh, Some(&first)),
            draw("b", &mesh, Some(&second)),
        ];
        let uploads = sync(&mut cache, &mut device, &both, &[stream(&second, 2)]);
        assert_eq!(uploads.textures, 1);
        assert_ne!(cache.texture_handle(&first), cache.texture_handle(&second));
        // Another frame size needs another texture.
        let wide = Arc::new(Texture {
            width: 2,
            height: 1,
            pixels: vec![255; 8],
        });
        let uploads = sync(
            &mut cache,
            &mut device,
            &[draw("a", &mesh, Some(&wide))],
            &[stream(&wide, 1)],
        );
        assert_eq!(uploads.textures, 1);
        assert_eq!(cache.texture_count(), 1);
    }

    #[test]
    fn empty_meshes_are_cached_without_a_device_resource() {
        let mut device = device();
        let mut cache = ResourceCache::default();
        let empty = Arc::new(Mesh::default());
        let counts = cache
            .sync_with_textures(&mut device, &[draw("e", &empty, None)], &[])
            .unwrap();
        assert_eq!(counts.meshes, 1);
        assert_eq!(cache.mesh_count(), 1);
        assert_eq!(cache.mesh_handle(&empty), None);
        assert_eq!(device.counts().meshes, 0);
    }

    #[test]
    fn clear_retires_everything() {
        let mut device = device();
        let mut cache = ResourceCache::default();
        let (mesh, atlas) = (triangle(), texture());
        cache
            .sync_with_textures(&mut device, &[draw("a", &mesh, Some(&atlas))], &[])
            .unwrap();
        cache.clear(&mut device).unwrap();
        assert_eq!(cache.mesh_count() + cache.texture_count(), 0);
        assert_eq!(device.counts().pending_destruction, 2);
    }
}
