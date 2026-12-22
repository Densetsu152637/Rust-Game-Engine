//! Real-adapter readbacks of `engine.clouds`. Pixels are compared with the CPU
//! reference in `clouds::model` (same medium, `f64`): a uniform slab against
//! its closed-form transmittance, the noisy layer against the CPU march, the
//! sun (forward scattering, self-shadowing, sun changes), depth occlusion
//! with an opaque wall at a chosen view depth, the order against the
//! atmosphere and the fog, and the wind against an exact symmetry (advecting
//! the noise equals moving the camera against the wind). The lighting tests
//! compare the shadow of the clouds on a lit floor and in the froxel fog, the
//! curved layer at the horizon, and the sun behind the planet and the air of an
//! atmosphere with the same reference. Run:
//! `cargo test -p engine-render-pipeline --test gpu_clouds -- --include-ignored --test-threads=1 --nocapture`.

#[path = "gpu_clouds/compositing.rs"]
mod compositing;
#[path = "gpu_clouds/detail.rs"]
mod detail;
#[path = "gpu_clouds/march.rs"]
mod march;
#[path = "gpu_clouds/planet.rs"]
mod planet;
#[path = "gpu_clouds/rig.rs"]
mod rig;
#[path = "gpu_clouds/shadows.rs"]
mod shadows;
#[path = "gpu_clouds/temporal.rs"]
mod temporal;
#[path = "gpu_clouds/transparency.rs"]
mod transparency;
