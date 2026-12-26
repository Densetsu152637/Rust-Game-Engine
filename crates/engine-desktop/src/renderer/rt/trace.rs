//! Trace one effect's kernel, denoise its signal and blit it into the
//! pipeline's screen-lighting input.

use super::passes::{Params, dispatch};
use super::shared::{FrameInputs, Kernels, Shared};
use super::{CASTER_MASK, Effect};
use engine_render_pipeline::ViewData;
use engine_render_rt::{
    AoInputs, Denoiser, DenoiserInputs, DenoiserSettings, DenoiserSignal, GiInputs,
    ReflectionInputs, RtDevice, RtGBuffer, RtMaterialTable, RtScene, ShadowMaskParams,
    ShadowMaskTargets,
};

/// The effect to trace and the frame and view inputs it reads.
pub(super) struct TraceRequest<'a> {
    pub(super) effect: Effect,
    pub(super) frame: &'a FrameInputs,
    pub(super) view: &'a ViewData,
    pub(super) normals: &'a wgpu::TextureView,
    pub(super) guides: Option<&'a [wgpu::Texture; 3]>,
    pub(super) motion: &'a wgpu::TextureView,
    pub(super) screen: &'a [wgpu::TextureView; 4],
}

impl TraceRequest<'_> {
    fn observe(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        observer: &mut engine_render_rt::ReconstructionObserver,
        noisy: &wgpu::Texture,
        size: [u32; 2],
    ) {
        let Some([normal_roughness, specular, diffuse]) = self.guides else {
            return;
        };
        let inputs = engine_render_rt::ReconstructionInputs {
            view: self.view.id.0,
            frame: self.frame.serial,
            size,
            effect: self.effect.rt(),
            noisy,
            diffuse,
            specular,
            normal_roughness,
        };
        if inputs.is_compatible() {
            observer(encoder, inputs);
        }
    }
}

impl Shared {
    /// Trace, denoise and blit the requested effect; `Ok(denoised)`.
    pub(super) fn trace(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        request: &TraceRequest<'_>,
    ) -> std::result::Result<bool, String> {
        let &TraceRequest {
            effect,
            frame,
            view,
            normals,
            motion,
            screen,
            ..
        } = request;
        let rt = self.rt.as_ref().ok_or("RT device missing")?;
        let Some(Ok(kernels)) = &self.kernels else {
            return Err("RT kernels missing".into());
        };
        let scene = self.scene.as_ref().ok_or("RT scene missing")?;
        let materials = self.materials.as_ref().ok_or("RT materials missing")?;
        let passes = self.passes.as_ref().ok_or("RT passes missing")?;
        let targets = self.views.get_mut(&view.id).ok_or("RT targets missing")?;
        let size = targets.size;
        let gbuffer = RtGBuffer {
            world_position: &targets.position.view,
            world_normal: normals,
            width: size[0],
            height: size[1],
        };
        let index = effect as usize;
        let eye = view.camera_position().to_array();
        let traced = record_kernel(
            kernels,
            effect,
            encoder,
            &TraceInputs {
                scene,
                materials,
                frame,
                gbuffer,
                roughness: &targets.roughness.view,
                output: &targets.outputs[index].view,
                eye,
            },
        )?;
        let reconstruct = self.reconstruction.is_some();
        for observer in [&mut self.observer, &mut self.reconstruction]
            .into_iter()
            .flatten()
        {
            request.observe(encoder, observer, &targets.outputs[index].texture, size);
        }
        let denoised_view = if reconstruct {
            // Lighting must combine raw signals. Do not reuse conventional
            // history across the gap when the camera switches back.
            targets.denoisers[index] = None;
            None
        } else if traced.denoise {
            denoise_signal(
                rt,
                &mut targets.denoisers[index],
                encoder,
                &DenoiserInputs {
                    gbuffer,
                    signal: &targets.outputs[index].view,
                    motion,
                    eye,
                    camera_cut: view.reset_history,
                },
                traced.signal,
                &frame.settings.denoiser,
            )
        } else {
            None
        };
        let denoised = denoised_view.is_some();
        let source = denoised_view.unwrap_or(&targets.outputs[index].view);
        let params = Params {
            matrix: [[0.0; 4]; 4],
            view_from_world: [[0.0; 4]; 4],
            size: [size[0], size[1], traced.mode, 0],
            values: [0.0, 0.0, traced.cutoff, 0.0],
        };
        dispatch(
            rt.device(),
            encoder,
            &passes.blit,
            &[(8, source), (9, &screen[screen_slot(effect)])],
            &params,
            size,
        );
        Ok(denoised)
    }
}

/// What an effect's kernel reads besides the kernel itself.
struct TraceInputs<'a> {
    scene: &'a RtScene,
    materials: &'a RtMaterialTable,
    frame: &'a FrameInputs,
    gbuffer: RtGBuffer<'a>,
    roughness: &'a wgpu::TextureView,
    output: &'a wgpu::TextureView,
    eye: [f32; 3],
}

/// What follows the recorded kernel: whether to denoise its output and as what
/// signal, and the blit's mode and roughness cutoff.
struct Traced {
    denoise: bool,
    signal: DenoiserSignal,
    mode: u32,
    cutoff: f32,
}

/// Record the kernel of `effect`.
fn record_kernel(
    kernels: &Kernels,
    effect: Effect,
    encoder: &mut wgpu::CommandEncoder,
    inputs: &TraceInputs<'_>,
) -> std::result::Result<Traced, String> {
    let &TraceInputs {
        scene,
        materials,
        frame,
        gbuffer,
        roughness,
        output,
        eye,
    } = inputs;
    let s = &frame.settings;
    let frame_index = frame.serial as u32;
    let (denoise, signal, mode, cutoff) = match effect {
        Effect::Shadows => {
            record_shadows(kernels, encoder, inputs)?;
            (
                s.shadows.is_soft() && s.shadows.denoise,
                DenoiserSignal::Scalar,
                0,
                0.0,
            )
        }
        Effect::Ao => {
            kernels
                .ao
                .record(
                    encoder,
                    scene,
                    &AoInputs {
                        gbuffer,
                        output,
                        frame_index,
                    },
                    &s.ambient_occlusion,
                )
                .map_err(|e| e.to_string())?;
            (s.ambient_occlusion.denoise, DenoiserSignal::Scalar, 1, 0.0)
        }
        Effect::Reflections => {
            kernels
                .reflections
                .record(
                    encoder,
                    scene,
                    &ReflectionInputs {
                        gbuffer,
                        roughness,
                        output,
                        materials,
                        lighting: &frame.lighting,
                        eye,
                        frame_index,
                    },
                    &s.reflections,
                )
                .map_err(|e| e.to_string())?;
            (
                s.reflections.denoise,
                DenoiserSignal::RgbHitDistance,
                3,
                s.reflections.roughness_cutoff,
            )
        }
        Effect::Gi => {
            kernels
                .gi
                .record(
                    encoder,
                    scene,
                    &GiInputs {
                        gbuffer,
                        output,
                        materials,
                        lighting: &frame.lighting,
                        frame_index,
                    },
                    &s.diffuse_gi,
                )
                .map_err(|e| e.to_string())?;
            (s.diffuse_gi.denoise, DenoiserSignal::Rgb, 2, 0.0)
        }
    };
    Ok(Traced {
        denoise,
        signal,
        mode,
        cutoff,
    })
}

/// Record the shadow mask kernel, which needs the sun.
fn record_shadows(
    kernels: &Kernels,
    encoder: &mut wgpu::CommandEncoder,
    inputs: &TraceInputs<'_>,
) -> std::result::Result<(), String> {
    let frame = inputs.frame;
    let sun = frame
        .sun
        .ok_or("the scene has no directional light to trace shadows for")?;
    let mut params =
        ShadowMaskParams::from_settings(&frame.settings.shadows, sun, frame.serial as u32);
    params.mask = CASTER_MASK;
    kernels
        .shadow
        .record(
            encoder,
            inputs.scene,
            &ShadowMaskTargets {
                world_position: inputs.gbuffer.world_position,
                world_normal: inputs.gbuffer.world_normal,
                output: inputs.output,
                width: inputs.gbuffer.width,
                height: inputs.gbuffer.height,
            },
            &params,
        )
        .map_err(|e| e.to_string())
}

/// Denoise the effect's signal into `slot`'s denoiser, created or resized as
/// needed; `None` when it could not be created or recorded.
fn denoise_signal<'a>(
    rt: &RtDevice,
    slot: &'a mut Option<Denoiser>,
    encoder: &mut wgpu::CommandEncoder,
    inputs: &DenoiserInputs<'_>,
    signal: DenoiserSignal,
    settings: &DenoiserSettings,
) -> Option<&'a wgpu::TextureView> {
    let size = (inputs.gbuffer.width, inputs.gbuffer.height);
    if slot.as_ref().is_none_or(|d| d.size() != size) {
        *slot = Denoiser::new(rt, size.0, size.1, signal, settings).ok();
    }
    let denoiser = slot.as_mut()?;
    if denoiser.settings() != settings {
        let _ = denoiser.set_settings(settings);
    }
    denoiser.record(encoder, inputs).ok()?;
    Some(denoiser.output_view())
}

/// The screen-lighting input (binding order shadow, AO, indirect,
/// reflection) an effect writes.
fn screen_slot(effect: Effect) -> usize {
    match effect {
        Effect::Shadows => 0,
        Effect::Ao => 1,
        Effect::Gi => 2,
        Effect::Reflections => 3,
    }
}
