//! Deterministic bounding volume hierarchy, vector math and random streams shared by the
//! CPU ray tracers of the engine (`engine-acoustics` and `engine-lightmap`).
//!
//! The crate is still empty: roadmap node `lightmap-bvh-extract` moves the builder, `math` and
//! `rng` here from `engine-acoustics`, which re-exports them at their old paths. The interface is
//! in `docs/decisions/lightmap-baker.md`, section "Interfaces between nodes".
#![deny(
    missing_docs,
    clippy::missing_errors_doc,
    clippy::missing_panics_doc,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::too_many_lines
)]
#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]
