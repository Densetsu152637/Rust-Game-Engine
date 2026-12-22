//! How a bake is controlled, and what it returns.
use std::num::NonZeroUsize;
use std::sync::atomic::AtomicBool;

/// How a bake runs. Not part of the result, so not hashed.
pub struct BakeControl<'a> {
    /// Worker threads, at most 256.
    pub threads: NonZeroUsize,
    /// Set to true to stop; the bake then returns
    /// [`LightmapError::Cancelled`](crate::LightmapError::Cancelled).
    pub cancel: &'a AtomicBool,
    /// Receives progress, from any worker thread.
    pub progress: &'a (dyn Fn(BakeProgress) + Sync),
}

/// How far a phase has come.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BakeProgress {
    /// The running phase.
    pub phase: BakePhase,
    /// Finished steps of the phase.
    pub done: u64,
    /// All steps of the phase.
    pub total: u64,
}

/// The phases of a bake, in order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum BakePhase {
    /// Checks the input and builds the scene to trace.
    Prepare,
    /// Traces the texels.
    Trace,
    /// Denoises, fits seams and fills padding.
    Filter,
}

/// The texels of one receiver, without padding. A plan has one region per receiver, in the order
/// of [`BakeInput::instances`](crate::BakeInput::instances).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Region {
    /// Index into [`BakeInput::instances`](crate::BakeInput::instances).
    pub instance: usize,
    /// Index of the map.
    pub lightmap: usize,
    /// First column and row in the map.
    pub origin: [u32; 2],
    /// Columns and rows.
    pub size: [u32; 2],
}

impl Region {
    /// The `MeshLightmap` scale and offset for a map of `map_size` texels: `uv2 * scale + offset`
    /// addresses the region. For a region inside a map of at most 2048 texels per edge,
    /// `offset + scale` does not exceed 1. Both edges of `map_size` must be above 0.
    #[must_use]
    pub fn binding(&self, map_size: [u32; 2]) -> ([f32; 2], [f32; 2]) {
        // Exact: a map edge is far below 2^24.
        let fraction = |texels: [u32; 2]| [0, 1].map(|i| texels[i] as f32 / map_size[i] as f32);
        (fraction(self.size), fraction(self.origin))
    }
}

/// Where every receiver lies in the maps.
#[derive(Clone, Debug, PartialEq)]
pub struct AtlasPlan {
    /// Width and height of each map in texels.
    pub map_sizes: Vec<[u32; 2]>,
    /// One region per receiver.
    pub regions: Vec<Region>,
    /// Problems that do not stop a bake.
    pub warnings: Vec<BakeWarning>,
}

/// One finished map.
#[derive(Clone, Debug, PartialEq)]
pub struct LightmapImage {
    /// Width and height in texels.
    pub size: [u32; 2],
    /// Linear RGB irradiance / pi, top row first, finite, 0..=65504.
    pub pixels: Vec<[f32; 3]>,
}

/// The result of a bake.
#[derive(Clone, Debug, PartialEq)]
pub struct BakeOutput {
    /// The maps, indexed by [`Region::lightmap`].
    pub maps: Vec<LightmapImage>,
    /// The regions of the plan.
    pub regions: Vec<Region>,
    /// Counts and the noise estimate.
    pub stats: BakeStats,
    /// Problems found while tracing; the warnings of the plan are not repeated.
    pub warnings: Vec<BakeWarning>,
}

/// Counts of a bake and its noise estimate.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct BakeStats {
    /// Texels whose area a triangle covers.
    pub covered_texels: u64,
    /// Covered texels that were invalid and took the light of their neighbours.
    pub filled_texels: u64,
    /// Rays traced.
    pub rays: u64,
    /// Triangles without area that were left out.
    pub dropped_triangles: u64,
    /// RMS difference of the two half-sample buffers over their mean, halved.
    pub noise: f32,
}

/// A problem that does not stop a bake but can make the result look wrong.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub enum BakeWarning {
    /// Two charts are less than 2 texels apart, so light can bleed between them.
    ChartGap {
        /// Entity ID of the receiver.
        entity: String,
        /// The smallest gap in texels.
        texels: f32,
    },
    /// Every texel is black; the baked side may be the wrong one.
    BlackRegion {
        /// Entity ID of the receiver.
        entity: String,
    },
    /// No texel lies outside a solid mesh, so the traced values were kept as they are.
    RegionInsideSolid {
        /// Entity ID of the receiver.
        entity: String,
    },
    /// A large part of the region was filled from neighbours.
    LargeFill {
        /// Entity ID of the receiver.
        entity: String,
        /// Filled share of the covered texels, above 0.25.
        share: f32,
    },
}
