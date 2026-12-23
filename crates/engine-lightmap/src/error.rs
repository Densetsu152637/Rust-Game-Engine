//! The error of the baker.

/// Why a plan or a bake failed.
#[derive(Clone, Debug, PartialEq, thiserror::Error)]
#[non_exhaustive]
pub enum LightmapError {
    /// A value of [`BakeSettings`](crate::BakeSettings) or [`BakeControl`](crate::BakeControl)
    /// is out of range.
    #[error("setting {name}: {message}")]
    Setting {
        /// Field name.
        name: &'static str,
        /// What is wrong with the value.
        message: String,
    },
    /// Inconsistent input: a bad index, count or non-finite value.
    #[error("{entity}: {message}")]
    Input {
        /// Entity ID the value belongs to.
        entity: String,
        /// What is wrong with the value.
        message: String,
    },
    /// The input is larger than the baker accepts.
    #[error("{what}: {value} exceeds the limit {max}")]
    Limit {
        /// What was counted.
        what: &'static str,
        /// The count found.
        value: u64,
        /// The largest count accepted.
        max: u64,
    },
    /// Receivers whose mesh has no second UV set.
    #[error("no second UV set: {}", .entities.join(", "))]
    MissingUv2 {
        /// Entity IDs of the receivers.
        entities: Vec<String>,
    },
    /// A receiver whose second UV set cannot hold a lightmap.
    #[error("{entity}: invalid second UV set: {problem:?}")]
    InvalidUv2 {
        /// Entity ID of the receiver.
        entity: String,
        /// What is wrong with the UV set.
        problem: Uv2Problem,
    },
    /// The regions need more maps or texels than allowed.
    #[error("the regions do not fit; the largest density that fits is {fitting_density:?}")]
    AtlasFull {
        /// The largest `texels_per_metre` that fits; `None` when no density does.
        fitting_density: Option<f32>,
    },
    /// The cancel flag was set.
    #[error("cancelled")]
    Cancelled,
    /// A part whose roadmap node has not landed: `bake`, `atlas`, `denoise` or `seams`.
    #[error("not supported yet: {0}")]
    Unsupported(&'static str),
    /// A broken invariant of the baker itself.
    #[error("internal error: {0}")]
    Internal(&'static str),
}

/// What is wrong with a second UV set.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Uv2Problem {
    /// A coordinate lies outside 0..=1.
    OutOfRange,
    /// A chart has no area.
    Degenerate,
    /// Two triangles that share no edge own the same texel centre.
    Overlap {
        /// Number of texels owned more than once.
        texels: u32,
    },
}

/// Result type of the baker.
pub type Result<T> = std::result::Result<T, LightmapError>;
