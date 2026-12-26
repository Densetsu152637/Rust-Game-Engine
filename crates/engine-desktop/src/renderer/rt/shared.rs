//! The state the features and the host share.

use super::device::unavailable;
use super::passes::{Passes, ViewTargets};
use engine_project::content::Mesh;
use engine_render_pipeline::ViewId;
use engine_render_rt::{
    AmbientOcclusionKernel, DiffuseGiKernel, InstanceId, MeshId, RayTracingStatus,
    ReflectionKernel, RtCommitStats, RtDevice, RtEffectsSettings, RtLighting, RtMaterial,
    RtMaterialTable, RtScalarFormat, RtScene, RtUnavailableCause, ShadowMaskKernel,
};
use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard};

pub(super) struct Kernels {
    pub(super) shadow: ShadowMaskKernel,
    pub(super) ao: AmbientOcclusionKernel,
    pub(super) reflections: ReflectionKernel,
    pub(super) gi: DiffuseGiKernel,
}

#[derive(Clone, Debug, Default)]
pub(super) struct Outcome {
    pub(super) ran: bool,
    pub(super) traced: bool,
    pub(super) denoised: bool,
    pub(super) reason: Option<String>,
}

#[derive(Clone)]
pub(super) struct FrameInputs {
    pub(super) settings: RtEffectsSettings,
    pub(super) lighting: RtLighting,
    pub(super) sun: Option<[f32; 3]>,
    pub(super) serial: u64,
}

pub(super) struct Shared {
    pub(super) reconstruction: Option<engine_render_rt::ReconstructionObserver>,
    pub(super) observer: Option<engine_render_rt::ReconstructionObserver>,
    pub(super) passes: Option<Passes>,
    pub(super) rt: Option<Arc<RtDevice>>,
    pub(super) status: RayTracingStatus,
    pub(super) kernels: Option<std::result::Result<Kernels, String>>,
    pub(super) scene: Option<RtScene>,
    pub(super) meshes: HashMap<usize, (Arc<Mesh>, MeshId)>,
    pub(super) instances: Vec<InstanceId>,
    pub(super) material_values: Vec<RtMaterial>,
    pub(super) materials: Option<RtMaterialTable>,
    pub(super) sync_error: Option<String>,
    pub(super) last_commit: RtCommitStats,
    pub(super) frame: Option<FrameInputs>,
    pub(super) views: HashMap<ViewId, ViewTargets>,
    pub(super) outcomes: [Outcome; 4],
}

pub(super) fn lock(shared: &Mutex<Shared>) -> MutexGuard<'_, Shared> {
    shared
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

impl Shared {
    pub(super) fn new() -> Self {
        Self {
            reconstruction: None,
            observer: None,
            passes: None,
            rt: None,
            status: unavailable(
                RtUnavailableCause::DeviceMissingFeature,
                "no frame has requested a ray-traced effect yet",
            ),
            kernels: None,
            scene: None,
            meshes: HashMap::new(),
            instances: Vec::new(),
            material_values: Vec::new(),
            materials: None,
            sync_error: None,
            last_commit: RtCommitStats::default(),
            frame: None,
            views: HashMap::new(),
            outcomes: Default::default(),
        }
    }

    /// Why the hardware path cannot run this frame, if it cannot.
    pub(super) fn hardware_blocker(&mut self) -> Option<String> {
        let Some(rt) = &self.rt else {
            return Some(self.status.to_string());
        };
        let status = rt.status();
        if !status.is_hardware() {
            self.status = status.clone();
            return Some(status.to_string());
        }
        if let Some(error) = &self.sync_error {
            return Some(format!("RT scene sync failed: {error}"));
        }
        if self.scene.is_none() || self.materials.is_none() {
            return Some("the RT scene is not built".into());
        }
        if self.kernels.is_none() {
            self.kernels = Some(
                (|| -> std::result::Result<Kernels, engine_render_rt::RtError> {
                    Ok(Kernels {
                        shadow: ShadowMaskKernel::new(rt, RtScalarFormat::R32Float)?,
                        ao: AmbientOcclusionKernel::new(rt, RtScalarFormat::R32Float)?,
                        reflections: ReflectionKernel::new(rt)?,
                        gi: DiffuseGiKernel::new(rt)?,
                    })
                })()
                .map_err(|e| e.to_string()),
            );
        }
        match &self.kernels {
            Some(Err(error)) => Some(format!("creating the RT kernels failed: {error}")),
            _ => None,
        }
    }
}
