//! Drive the authored `ParticleEmitter` components into the pipeline's
//! once-per-scene-tick GPU particle simulation.
//!
//! Nothing here runs from `render_scene`: hosts call
//! [`GpuRenderer::advance_particles`](super::GpuRenderer::advance_particles)
//! right after each scene tick, so drawing a tick for several views, eyes or
//! generated frames never advances the simulation.

use super::cache::address;
use crate::error::{Context, Result};
use engine_project::content::Texture;
use engine_project::particles::{
    MAX_PARTICLE_DT, ParticleBlend3D, ParticleEmitterInstance, ParticleFrame,
};
use engine_render_pipeline::{
    GpuContext, GpuTexture, ParticleBlend, ParticleCollision, ParticleEmitter, ParticleTexture,
    ParticleTick, ParticleTickReport, ScenePipeline,
};
use glam::{Mat4, Vec3, Vec4};
use std::collections::HashMap;
use std::sync::Arc;

/// Uploaded emitter textures by the address of the `Arc` each entry retains: the same
/// `Arc` means unchanged.
#[derive(Default)]
pub(super) struct ParticleTextures(HashMap<usize, (Arc<Texture>, Arc<GpuTexture>)>);

impl ParticleTextures {
    /// The texture of each emitter of `frame`, in order. Uploads new ones and releases
    /// those no emitter uses.
    pub(super) fn sync(
        &mut self,
        gpu: &GpuContext,
        frame: &ParticleFrame,
    ) -> Result<Vec<Option<Arc<GpuTexture>>>> {
        let used = |key: &usize| {
            let mut sources = frame.emitters.iter().filter_map(|e| e.texture.as_ref());
            sources.any(|source| address(source) == *key)
        };
        self.0.retain(|key, _| used(key));
        frame
            .emitters
            .iter()
            .map(|instance| self.uploaded(gpu, instance))
            .collect()
    }

    fn uploaded(
        &mut self,
        gpu: &GpuContext,
        instance: &ParticleEmitterInstance,
    ) -> Result<Option<Arc<GpuTexture>>> {
        let Some(source) = &instance.texture else {
            return Ok(None);
        };
        let key = address(source);
        if let Some((_, uploaded)) = self.0.get(&key) {
            return Ok(Some(uploaded.clone()));
        }
        let uploaded = GpuTexture::rgba8(
            &gpu.device,
            &gpu.queue,
            "engine particle texture",
            [source.width, source.height],
            &source.pixels,
        )
        .with_context(|| format!("uploading the texture of emitter {}", instance.id))?;
        self.0.insert(key, (source.clone(), uploaded.clone()));
        Ok(Some(uploaded))
    }
}

/// The native emitter of an extracted one: position from the world
/// transform, launch axis rotated into world space. The matrix already
/// carries the applied floating origin, like the extracted camera and meshes. The
/// texture is left out: [`advance`] adds the uploaded one.
pub(super) fn native(instance: &ParticleEmitterInstance) -> ParticleEmitter {
    let authored = &instance.emitter;
    let world = Mat4::from_cols_array_2d(&instance.world);
    ParticleEmitter {
        id: instance.id.clone(),
        position: world.w_axis.truncate(),
        direction: world.transform_vector3(Vec3::from(authored.direction)),
        capacity: authored.capacity,
        spawn_rate: authored.spawn_rate,
        lifetime: authored.lifetime,
        speed: authored.speed,
        spread: authored.spread,
        spawn_extent: authored.spawn_extent,
        gravity: Vec3::from(authored.gravity),
        drag: authored.drag,
        size: authored.size,
        start_color: Vec4::from(authored.start_color),
        end_color: Vec4::from(authored.end_color),
        blend: match authored.blend {
            ParticleBlend3D::Alpha => ParticleBlend::Alpha,
            ParticleBlend3D::Additive => ParticleBlend::Additive,
        },
        seed: authored.seed,
        collision: authored.collision.map(|c| ParticleCollision {
            radius: c.radius,
            bounce: c.bounce,
            friction: c.friction,
            thickness: c.thickness,
        }),
        soft_distance: authored.soft_distance,
        texture: None,
        lit: authored.lit,
    }
}

/// Simulate `frame`'s tick on `pipeline`; `textures` holds the texture of each emitter
/// ([`ParticleTextures::sync`]). Emitters whose transformed
/// description fails native validation (a zero-scaled or otherwise degenerate
/// entity, the usual way to hide one) are skipped, not fatal: their ids are
/// returned and their pools are freed, while every other emitter simulates.
/// A frame before the first scene
/// tick (`dt == 0`) has nothing to simulate, and a repeated `frame.tick` is a
/// no-op inside the pipeline. Scene steps longer than the renderer accepts
/// are clamped rather than rejected, so a stalled frame cannot fail the run.
pub(super) fn advance(
    pipeline: &mut ScenePipeline,
    frame: &ParticleFrame,
    textures: Vec<Option<Arc<GpuTexture>>>,
) -> Result<(ParticleTickReport, Vec<String>)> {
    if frame.dt.is_nan() || frame.dt <= 0.0 {
        return Ok((
            ParticleTickReport {
                tick: frame.tick,
                ..Default::default()
            },
            Vec::new(),
        ));
    }
    let mut emitters = Vec::with_capacity(frame.emitters.len());
    let mut skipped = Vec::new();
    for (instance, texture) in frame.emitters.iter().zip(textures) {
        let mut emitter = native(instance);
        emitter.texture = texture.map(ParticleTexture);
        if emitter.validate().is_ok() {
            emitters.push(emitter);
        } else {
            skipped.push(instance.id.clone());
        }
    }
    let report = pipeline
        .advance_particles(
            ParticleTick {
                id: frame.tick,
                dt: frame.dt.min(MAX_PARTICLE_DT),
                origin: frame.origin,
            },
            &emitters,
        )
        .context("advancing the particle simulation")?;
    Ok((report, skipped))
}

#[cfg(test)]
mod tests {
    use super::*;
    use engine_project::particles::{ParticleCollision3D, ParticleEmitter as Authored};

    fn instance(world: Mat4, emitter: Authored) -> ParticleEmitterInstance {
        ParticleEmitterInstance {
            id: "spark".to_owned(),
            emitter,
            texture: None,
            world: world.to_cols_array_2d(),
        }
    }

    #[test]
    fn the_entity_transform_places_and_aims_the_emitter() {
        let world = Mat4::from_translation(Vec3::new(1.0, 2.0, 3.0))
            * Mat4::from_rotation_z(-std::f32::consts::FRAC_PI_2);
        let authored = Authored {
            capacity: 32,
            seed: 7,
            blend: ParticleBlend3D::Additive,
            collision: Some(ParticleCollision3D {
                radius: 0.1,
                bounce: 0.2,
                friction: 0.3,
                thickness: 0.4,
            }),
            soft_distance: 0.5,
            lit: true,
            ..Default::default()
        };
        let native = native(&instance(world, authored));
        assert_eq!(native.id, "spark");
        assert_eq!(native.position, Vec3::new(1.0, 2.0, 3.0));
        // Local +Y rotated a quarter turn clockwise about Z points along +X.
        assert!((native.direction - Vec3::X).length() < 1e-5, "{native:?}");
        assert_eq!((native.capacity, native.seed), (32, 7));
        assert_eq!(native.blend, ParticleBlend::Additive);
        assert_eq!((native.soft_distance, native.lit), (0.5, true));
        assert_eq!(
            native.collision,
            Some(ParticleCollision {
                radius: 0.1,
                bounce: 0.2,
                friction: 0.3,
                thickness: 0.4,
            })
        );
        native.validate().unwrap();
    }

    #[test]
    fn a_degenerate_transform_is_rejected_by_native_validation() {
        let flat = Mat4::from_scale(Vec3::ZERO);
        let native = native(&instance(flat, Authored::default()));
        assert!(native.validate().is_err(), "zero direction");
    }
}
