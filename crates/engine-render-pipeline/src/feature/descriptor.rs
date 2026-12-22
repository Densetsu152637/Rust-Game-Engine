//! Stages, input needs and registration data of a feature.

use super::MAX_FEATURE_NAME_BYTES;
use crate::error::{Result, ensure};

/// Where in the frame a feature runs. Stages execute in declaration order;
/// within a stage features run in [`FeatureRegistry::order`](super::FeatureRegistry).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[non_exhaustive]
pub enum Stage {
    /// CPU preparation, uploads and compute dispatches (GPU culling,
    /// skinning, particle simulation). No render target is bound.
    Prepare,
    /// Shadow map rendering into the view's shadow atlas.
    Shadow,
    /// Depth/normal/motion prepasses at the render size.
    Prepass,
    /// Certified current-frame camera occluders into a separate depth target.
    OccluderDepth,
    /// Conservative Hi-Z queries and native indirect draw preparation.
    Visibility,
    /// Opaque geometry into HDR colour + depth (render size).
    Opaque,
    /// Sky and background, after opaque geometry (depth-tested at far depth).
    Sky,
    /// Full-image HDR effects after opaque/sky and before blended geometry.
    OpaqueEffects,
    /// Blended geometry, sorted by the feature.
    Transparent,
    /// Render size to output size: temporal resolve/upscalers. The last
    /// enabled feature of this stage runs (see [`StageRule::LastEnabledWins`]).
    Upscale,
    /// HDR post-processing at the output size (ping-pong colour targets).
    PostProcess,
    /// The output operator: HDR to the target format. The last enabled
    /// feature of this stage runs; `engine.output` is the default.
    Tonemap,
    /// After tonemapping, in the target format: UI, gizmos, debug draw.
    Overlay,
    /// Final display-colour filters after all overlays, including 2D-only frames.
    Composite,
}

impl Stage {
    /// Every stage, in execution order.
    pub const ALL: [Stage; 14] = [
        Self::Prepare,
        Self::Shadow,
        Self::Prepass,
        Self::OccluderDepth,
        Self::Visibility,
        Self::Opaque,
        Self::Sky,
        Self::OpaqueEffects,
        Self::Transparent,
        Self::Upscale,
        Self::PostProcess,
        Self::Tonemap,
        Self::Overlay,
        Self::Composite,
    ];

    /// Stable lowercase name used in status reports.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Prepare => "prepare",
            Self::Shadow => "shadow",
            Self::Prepass => "prepass",
            Self::OccluderDepth => "occluder_depth",
            Self::Visibility => "visibility",
            Self::Opaque => "opaque",
            Self::Sky => "sky",
            Self::OpaqueEffects => "opaque_effects",
            Self::Transparent => "transparent",
            Self::Upscale => "upscale",
            Self::PostProcess => "post_process",
            Self::Tonemap => "tonemap",
            Self::Overlay => "overlay",
            Self::Composite => "composite",
        }
    }

    /// How a stage treats several enabled features.
    pub const fn rule(self) -> StageRule {
        match self {
            Self::Upscale | Self::Tonemap => StageRule::LastEnabledWins,
            _ => StageRule::All,
        }
    }
}

/// How many enabled features of a stage run.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StageRule {
    /// Every enabled feature runs in order.
    All,
    /// Only the last enabled feature in order runs; the others are reported
    /// as superseded. Lets a tonemapper or upscaler replace the default.
    LastEnabledWins,
}

/// Optional inputs a feature needs; the pipeline produces them for a view
/// only when an enabled feature (or the host) requests them.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FeatureNeeds {
    /// World-space normals from the `engine.prepass.normals` prepass.
    pub normals: bool,
    /// Current-to-previous motion vectors from `engine.prepass.motion`.
    pub motion: bool,
    /// The screen-lighting inputs ([`crate::ScreenLighting`]) that Prepass
    /// features write and `engine::lighting` reads.
    pub screen_lighting: bool,
}

impl FeatureNeeds {
    /// The inputs needed by either of the two.
    pub fn union(self, other: Self) -> Self {
        Self {
            normals: self.normals || other.normals,
            motion: self.motion || other.motion,
            screen_lighting: self.screen_lighting || other.screen_lighting,
        }
    }
}

/// Registration data of one feature.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FeatureDescriptor {
    /// Stable unique name: 1..=64 bytes of `[a-z0-9._-]`, conventionally
    /// `<crate-or-domain>.<feature>` (`engine.` is reserved for built-ins).
    pub name: String,
    /// The stage the feature runs in.
    pub stage: Stage,
    /// Features (same stage) this one must run before. Names that are not
    /// registered are ignored, so optional neighbours can be named.
    pub before: Vec<String>,
    /// Features (same stage) this one must run after.
    pub after: Vec<String>,
    /// State in views without an override.
    pub enabled_by_default: bool,
    /// Built-ins the host cannot run without (`engine.output`); per-view
    /// overrides cannot disable them.
    pub required: bool,
    /// Optional frame inputs the feature needs.
    pub needs: FeatureNeeds,
    /// May run again on UI-free generated frames, without scene targets or
    /// advancing scene history. Opt in only for presentation-only features.
    pub replayable: bool,
}

impl FeatureDescriptor {
    /// An enabled, optional feature with no constraints or needs.
    ///
    /// ```
    /// use engine_render_pipeline::{FeatureDescriptor, Stage};
    ///
    /// let bloom = FeatureDescriptor::new("game.bloom", Stage::PostProcess)
    ///     .before("game.vignette");
    /// assert_eq!(bloom.stage, Stage::PostProcess);
    /// assert_eq!(bloom.before, ["game.vignette"]);
    /// ```
    #[must_use]
    pub fn new(name: impl Into<String>, stage: Stage) -> Self {
        Self {
            name: name.into(),
            stage,
            before: Vec::new(),
            after: Vec::new(),
            enabled_by_default: true,
            required: false,
            needs: FeatureNeeds::default(),
            replayable: false,
        }
    }

    /// Require this feature to run before `name` (same stage).
    #[must_use]
    pub fn before(mut self, name: impl Into<String>) -> Self {
        self.before.push(name.into());
        self
    }

    /// Require this feature to run after `name` (same stage).
    #[must_use]
    pub fn after(mut self, name: impl Into<String>) -> Self {
        self.after.push(name.into());
        self
    }

    /// Run only in views that enable the feature.
    #[must_use]
    pub fn disabled_by_default(mut self) -> Self {
        self.enabled_by_default = false;
        self
    }

    /// Replace the inputs the feature needs.
    #[must_use]
    pub fn needs(mut self, needs: FeatureNeeds) -> Self {
        self.needs = needs;
        self
    }

    /// Declare that this Overlay/Composite feature supports late presentation
    /// on real and generated frames. Scene HDR/depth/normals are unavailable.
    #[must_use]
    pub fn replayable(mut self) -> Self {
        self.replayable = true;
        self
    }

    pub(crate) fn required(mut self) -> Self {
        self.required = true;
        self
    }
}

/// Whether `name` is a valid feature name.
///
/// # Errors
///
/// Returns [`Error::Invalid`](crate::Error::Invalid) if `name` is empty, longer
/// than 64 bytes or has a character outside `[a-z0-9._-]`.
///
/// # Examples
///
/// ```
/// use engine_render_pipeline::validate_feature_name;
///
/// assert!(validate_feature_name("game.bloom").is_ok());
/// assert!(validate_feature_name("Game Bloom").is_err());
/// ```
pub fn validate_feature_name(name: &str) -> Result<()> {
    ensure!(
        !name.is_empty() && name.len() <= MAX_FEATURE_NAME_BYTES,
        "render feature names must be 1..={MAX_FEATURE_NAME_BYTES} bytes: {name:?}"
    );
    ensure!(
        name.bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"._-".contains(&b)),
        "render feature names use only [a-z0-9._-]: {name:?}"
    );
    Ok(())
}
