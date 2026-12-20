//! ECS layer of the engine.
//!
//! Bevy ECS owns entities, components, queries, resources, deferred commands and
//! scheduling; this crate re-exports it so every engine crate shares one
//! dependency identity. It adds only what Bevy does not provide: published
//! [`Current`]/[`Next`] buffered values and the change-driven simulation to
//! render-world extraction ([`RenderWorld`]). It has no app lifecycle and no
//! stages: those live in `engine-core`.
//!
//! ```
//! use engine_ecs::prelude::*;
//!
//! #[derive(Component, Clone, Debug, PartialEq)]
//! struct Health(u32);
//!
//! let mut world = World::new();
//! world.init_resource::<RenderWorld>();
//! let source = world.spawn((Health(10), Buffered::new(1.5_f32))).id();
//!
//! let mut schedule = Schedule::default();
//! schedule.add_systems((publish_buffered::<f32>, extract_component::<Health>));
//! schedule.run(&mut world);
//!
//! let render = world.resource::<RenderWorld>();
//! let extracted = render.entity_for(source).ok_or("not extracted")?;
//! assert_eq!(render.world().get::<Health>(extracted), Some(&Health(10)));
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```

#![deny(
    missing_docs,
    clippy::missing_errors_doc,
    clippy::missing_panics_doc,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::too_many_lines
)]
#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]

mod buffered;
mod snapshot;

pub use bevy_ecs;
pub use glam;

pub use buffered::{Buffered, Current, Next, publish_buffered};
pub use snapshot::{
    ExtractedFrom, ExtractionSet, RenderWorld, cleanup_extracted_entities, extract_component,
};

/// Glob-importable set of the ECS types engine crates use most: this crate's
/// buffered and extraction items, the Bevy ECS prelude and the common `glam` types.
pub mod prelude {
    pub use crate::{
        Buffered, Current, ExtractedFrom, ExtractionSet, Next, RenderWorld, extract_component,
        publish_buffered,
    };
    pub use bevy_ecs::prelude::*;
    pub use glam::{Mat4, Quat, Vec2, Vec3, Vec4};
}
