//! Dynamic textures that materials and sprites sample by name.
use crate::{Error, Result, content::Texture};
use serde::Serialize;
use std::collections::BTreeMap;
use std::sync::Arc;

/// Texture IDs with this prefix name a [`TextureStreams`] stream instead of a
/// catalog texture (`MeshMaterial.texture` or `SpriteRenderer.texture` =
/// `"stream:intro_video"`).
pub const STREAM_TEXTURE_PREFIX: &str = "stream:";
/// Most texture streams a runtime keeps.
pub const MAX_TEXTURE_STREAMS: usize = 64;
/// Largest stream edge, in pixels.
pub const MAX_STREAM_DIMENSION: u32 = 8192;

/// Whether `name` is a valid stream name (1..=64 bytes of `[A-Za-z0-9_.-]`).
pub fn valid_stream_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_.-".contains(&b))
}

/// How the texels of a stream reach the GPU.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TextureStreamMode {
    /// [`TextureStreams::upload_rgba`] frames; the renderer uploads each new
    /// revision into one persistent texture.
    CpuUpload,
    /// The host renderer owns the GPU texture and the caller writes into it
    /// (`GpuRenderer::stream_texture` on desktop).
    External,
}

/// The latest frame of one stream, as extracted for rendering.
#[derive(Clone, Debug)]
pub struct StreamFrame {
    /// Stream name.
    pub name: String,
    /// Stream mode.
    pub mode: TextureStreamMode,
    /// Frame size.
    pub size: [u32; 2],
    /// Bumped with every new frame.
    pub revision: u64,
    /// CPU pixels of the current revision (CPU mode), or a stable
    /// transparent placeholder of the stream size (external mode). Draws
    /// sampling the stream reference this exact `Arc`, which identifies it.
    pub texture: Arc<Texture>,
}

/// Dynamic textures (video frames, camera feeds, render-to-texture) that
/// materials and sprites sample by `stream:<name>`.
#[derive(bevy_ecs::prelude::Resource, Default, Debug)]
pub struct TextureStreams {
    streams: BTreeMap<String, StreamFrame>,
}

impl TextureStreams {
    fn create(&mut self, name: &str, mode: TextureStreamMode, size: [u32; 2]) -> Result<()> {
        if !valid_stream_name(name) {
            return Err(Error::new(
                "texture_stream.name",
                "Stream names are 1..=64 bytes of [A-Za-z0-9_.-]",
            ));
        }
        if size.iter().any(|&n| n == 0 || n > MAX_STREAM_DIMENSION) {
            return Err(Error::new(
                "texture_stream.size",
                "Stream sizes are 1..=8192 pixels per edge",
            ));
        }
        if !self.streams.contains_key(name) && self.streams.len() >= MAX_TEXTURE_STREAMS {
            return Err(Error::new(
                "texture_stream.limit",
                "At most 64 texture streams",
            ));
        }
        let pixels = vec![0; size[0] as usize * size[1] as usize * 4];
        self.streams.insert(
            name.to_owned(),
            StreamFrame {
                name: name.to_owned(),
                mode,
                size,
                revision: 0,
                texture: Arc::new(Texture {
                    width: size[0],
                    height: size[1],
                    pixels,
                }),
            },
        );
        Ok(())
    }

    /// A CPU-upload stream starting as transparent black.
    ///
    /// # Errors
    /// The errors of creating a stream with that name and size.
    pub fn create_cpu(&mut self, name: &str, width: u32, height: u32) -> Result<()> {
        self.create(name, TextureStreamMode::CpuUpload, [width, height])
    }

    /// A stream whose GPU texture the caller writes into.
    ///
    /// # Errors
    /// The errors of creating a stream with that name and size.
    pub fn create_external(&mut self, name: &str, width: u32, height: u32) -> Result<()> {
        self.create(name, TextureStreamMode::External, [width, height])
    }

    /// Replace the frame of a CPU stream (tightly packed sRGB RGBA8 rows, top
    /// row first, of the stream size). Returns the new revision.
    ///
    /// # Errors
    /// Returns a `texture_stream.*` error when the stream is unknown, has another mode or the data
    /// has the wrong size.
    pub fn upload_rgba(&mut self, name: &str, pixels: Vec<u8>) -> Result<u64> {
        let stream = self
            .streams
            .get_mut(name)
            .ok_or_else(|| Error::new("texture_stream.unknown", name))?;
        if stream.mode != TextureStreamMode::CpuUpload {
            return Err(Error::new(
                "texture_stream.mode",
                "Only CPU-upload streams accept uploads",
            ));
        }
        if pixels.len() != stream.size[0] as usize * stream.size[1] as usize * 4 {
            return Err(Error::new(
                "texture_stream.size",
                "Uploads are tightly packed RGBA8 of the stream size",
            ));
        }
        stream.revision += 1;
        stream.texture = Arc::new(Texture {
            width: stream.size[0],
            height: stream.size[1],
            pixels,
        });
        Ok(stream.revision)
    }

    /// Note that the caller wrote new content into an external stream.
    ///
    /// # Errors
    /// Returns `texture_stream.unknown` when no stream has that name, and the mode errors.
    pub fn mark_written(&mut self, name: &str) -> Result<u64> {
        let stream = self
            .streams
            .get_mut(name)
            .ok_or_else(|| Error::new("texture_stream.unknown", name))?;
        stream.revision += 1;
        Ok(stream.revision)
    }

    /// Removes the stream `name`; whether it existed.
    pub fn remove(&mut self, name: &str) -> bool {
        self.streams.remove(name).is_some()
    }

    /// The latest frame of stream `name`.
    pub fn get(&self, name: &str) -> Option<&StreamFrame> {
        self.streams.get(name)
    }

    /// Number of streams.
    pub fn len(&self) -> usize {
        self.streams.len()
    }

    /// Whether there are no streams.
    pub fn is_empty(&self) -> bool {
        self.streams.is_empty()
    }
}
