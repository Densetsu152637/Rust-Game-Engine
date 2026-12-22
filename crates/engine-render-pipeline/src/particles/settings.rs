//! The optional settings of an emitter: collisions with scene depth and the
//! billboard texture.

use super::{MAX_PARTICLE_SIZE, in_range};
use crate::error::{Result, ensure};
use crate::resources::GpuTexture;
use std::sync::Arc;

/// Largest collision surface thickness, in world units.
pub(super) const MAX_SURFACE_THICKNESS: f32 = 1000.0;
/// Largest soft fade distance, in world units.
pub(super) const MAX_SOFT_DISTANCE: f32 = 1000.0;

/// How the particles of an emitter collide with the scene.
///
/// The surfaces are those of the scene depth that the last view to draw particles
/// was rendered with: what that view did not see cannot be hit
/// (docs/rendering-particles.md).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ParticleCollision {
    /// Distance from a surface at which a particle touches it, `0..=1000`.
    pub radius: f32,
    /// Fraction of the speed into the surface that is returned, `0..=1`.
    pub bounce: f32,
    /// Fraction of the speed along the surface lost at each contact, `0..=1`.
    pub friction: f32,
    /// How deep behind the visible surface a particle still counts as inside the
    /// object, `0..=1000`; the distance it travelled into the surface this tick is
    /// added. Deeper particles are taken to be behind the object and pass.
    pub thickness: f32,
}

impl Default for ParticleCollision {
    fn default() -> Self {
        Self {
            radius: 0.05,
            bounce: 0.3,
            friction: 0.2,
            thickness: 0.5,
        }
    }
}

impl ParticleCollision {
    /// Check every value against its range, naming emitter `id`.
    pub(super) fn validate(&self, id: &str) -> Result<()> {
        ensure!(
            in_range(self.radius, 0.0, MAX_PARTICLE_SIZE)
                && in_range(self.thickness, 0.0, MAX_SURFACE_THICKNESS),
            "emitter {id}: collision radius must be within 0..={MAX_PARTICLE_SIZE} and thickness within 0..={MAX_SURFACE_THICKNESS}"
        );
        ensure!(
            in_range(self.bounce, 0.0, 1.0) && in_range(self.friction, 0.0, 1.0),
            "emitter {id}: collision bounce and friction must be within 0..=1"
        );
        Ok(())
    }
}

/// A billboard texture; two are equal when they are the same GPU texture.
#[derive(Clone, Debug)]
pub struct ParticleTexture(
    /// RGBA8 colour (sRGB) of the pipeline's device, top row at the top of the
    /// billboard.
    pub Arc<GpuTexture>,
);

impl PartialEq for ParticleTexture {
    fn eq(&self, other: &Self) -> bool {
        self.0.id() == other.0.id()
    }
}
