//! The baked atmosphere tables: transmittance and multiple scattering.

use super::AtmosphereFrame;
use super::gpu::{self, AtmosphereUniform, PassDescriptor, uniform_buffer};
use super::model::{MULTI_SCATTERING_SIZE, Medium, TRANSMITTANCE_SIZE};
use crate::error::Result;
use crate::pipeline::HdrImage;
use crate::view::ViewId;
use engine_render_wgpu::GpuContext;
use std::collections::HashMap;

/// The baked tables of one view's medium (`Rgba16Float`), shared handles.
///
/// `wgsl/atmosphere.wgsl` holds the lookups: `atm_transmittance` reads
/// `transmittance` (exit distance by altitude) and `atm_multi_scattering` in
/// `atmosphere_march.wgsl` reads `multi_scattering` (sun cosine by altitude),
/// both with `sampler` and the [`super::AtmosphereUniform`].
#[derive(Clone, Debug)]
pub struct AtmosphereLuts {
    /// Transmittance from an altitude to space ([`TRANSMITTANCE_SIZE`]).
    pub transmittance: wgpu::TextureView,
    /// Multiply scattered radiance per unit irradiance and scattering
    /// coefficient ([`MULTI_SCATTERING_SIZE`]).
    pub multi_scattering: wgpu::TextureView,
    /// Linear, clamped sampler of every atmosphere table.
    pub sampler: wgpu::Sampler,
    transmittance_texture: wgpu::Texture,
    multi_scattering_texture: wgpu::Texture,
}

/// The tables of an [`AtmosphereLuts`] read back to the CPU.
#[derive(Clone, Debug)]
pub struct LutImages {
    /// Texels of [`AtmosphereLuts::transmittance`].
    pub transmittance: HdrImage,
    /// Texels of [`AtmosphereLuts::multi_scattering`].
    pub multi_scattering: HdrImage,
}

impl AtmosphereLuts {
    fn new(device: &wgpu::Device, sampler: &wgpu::Sampler) -> Self {
        let transmittance_texture = gpu::create_table(
            device,
            "engine.atmosphere transmittance",
            TRANSMITTANCE_SIZE,
            1,
        );
        let multi_scattering_texture = gpu::create_table(
            device,
            "engine.atmosphere multiple scattering",
            MULTI_SCATTERING_SIZE,
            1,
        );
        Self {
            transmittance: transmittance_texture.create_view(&Default::default()),
            multi_scattering: multi_scattering_texture.create_view(&Default::default()),
            sampler: sampler.clone(),
            transmittance_texture,
            multi_scattering_texture,
        }
    }

    /// Blocking readback of both tables, for tests and tools.
    ///
    /// # Errors
    ///
    /// Returns an error if waiting for the GPU or mapping the readback fails.
    pub fn read_back(&self, gpu: &GpuContext) -> Result<LutImages> {
        Ok(LutImages {
            transmittance: crate::readback::read_rgba16f(gpu, &self.transmittance_texture)?,
            multi_scattering: crate::readback::read_rgba16f(gpu, &self.multi_scattering_texture)?,
        })
    }
}

/// The table pipelines of one device.
struct Baker {
    device: wgpu::Device,
    sampler: wgpu::Sampler,
    transmittance_layout: wgpu::BindGroupLayout,
    transmittance: wgpu::RenderPipeline,
    multi_scattering_layout: wgpu::BindGroupLayout,
    multi_scattering: wgpu::RenderPipeline,
}

impl Baker {
    fn new(device: &wgpu::Device) -> Self {
        let module = gpu::create_module(device, "engine.atmosphere tables", gpu::lut_source());
        let transmittance_layout = gpu::create_layout(
            device,
            "engine.atmosphere transmittance",
            wgpu::ShaderStages::FRAGMENT,
            &[gpu::uniform_binding::<AtmosphereUniform>()],
        );
        let multi_scattering_layout = gpu::create_layout(
            device,
            "engine.atmosphere multiple scattering",
            wgpu::ShaderStages::FRAGMENT,
            &[
                gpu::uniform_binding::<AtmosphereUniform>(),
                gpu::texture_binding(true),
                gpu::sampler_binding(),
            ],
        );
        let pipeline = |label, entry, layout| {
            gpu::create_pipeline(
                device,
                PassDescriptor {
                    label,
                    module: &module,
                    entry,
                    groups: &[Some(layout)],
                    targets: 1,
                    blend: None,
                    depth: None,
                },
            )
        };
        let transmittance = pipeline(
            "engine.atmosphere transmittance",
            "fs_transmittance",
            &transmittance_layout,
        );
        let multi_scattering = pipeline(
            "engine.atmosphere multiple scattering",
            "fs_multi_scattering",
            &multi_scattering_layout,
        );
        Self {
            device: device.clone(),
            sampler: device.create_sampler(&wgpu::SamplerDescriptor {
                label: Some("engine.atmosphere tables"),
                mag_filter: wgpu::FilterMode::Linear,
                min_filter: wgpu::FilterMode::Linear,
                ..Default::default()
            }),
            transmittance_layout,
            transmittance,
            multi_scattering_layout,
            multi_scattering,
        }
    }

    /// Render both tables of `frame`'s medium in a submission of their own.
    fn bake(&self, gpu: &GpuContext, frame: &AtmosphereFrame, luts: &AtmosphereLuts) {
        let device = &gpu.device;
        let uniform = uniform_buffer(
            gpu,
            "engine.atmosphere tables",
            &AtmosphereUniform::new(frame),
        );
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("engine.atmosphere tables"),
        });
        let transmittance = gpu::create_bind_group(
            device,
            "engine.atmosphere transmittance",
            &self.transmittance_layout,
            &[uniform.as_entire_binding()],
        );
        gpu::draw_fullscreen(
            &mut encoder,
            "engine.atmosphere transmittance",
            &self.transmittance,
            &[&transmittance],
            &[&luts.transmittance],
        );
        let multi_scattering = gpu::create_bind_group(
            device,
            "engine.atmosphere multiple scattering",
            &self.multi_scattering_layout,
            &[
                uniform.as_entire_binding(),
                wgpu::BindingResource::TextureView(&luts.transmittance),
                wgpu::BindingResource::Sampler(&self.sampler),
            ],
        );
        gpu::draw_fullscreen(
            &mut encoder,
            "engine.atmosphere multiple scattering",
            &self.multi_scattering,
            &[&multi_scattering],
            &[&luts.multi_scattering],
        );
        gpu.queue.submit([encoder.finish()]);
    }
}

/// The tables of one view and the medium they were baked from.
struct ViewLuts {
    medium: Medium,
    luts: AtmosphereLuts,
}

/// The table pipelines and the tables of every view, on one device.
#[derive(Default)]
pub(super) struct LutStore {
    baker: Option<Baker>,
    views: HashMap<ViewId, ViewLuts>,
}

impl LutStore {
    /// Create the pipelines on `gpu` unless they exist there; another device's
    /// pipelines and tables are dropped.
    pub fn prepare(&mut self, gpu: &GpuContext) {
        if self.baker.as_ref().is_none_or(|b| b.device != gpu.device) {
            self.views.clear();
            self.baker = Some(Baker::new(&gpu.device));
        }
    }

    /// The tables of `frame`'s medium for `view`, baked when it changed. The
    /// bake is submitted on its own, so a frame that fails later leaves
    /// finished tables behind.
    pub fn bake(
        &mut self,
        gpu: &GpuContext,
        view: ViewId,
        frame: &AtmosphereFrame,
    ) -> AtmosphereLuts {
        self.prepare(gpu);
        let medium = frame.medium();
        let known = self.views.get(&view);
        if let Some(known) = known.filter(|known| known.medium == medium) {
            return known.luts.clone();
        }
        #[allow(clippy::expect_used)] // Invariant: `prepare` created the pipelines.
        let baker = self.baker.as_ref().expect("prepared above");
        let luts = known.map_or_else(
            || AtmosphereLuts::new(&gpu.device, &baker.sampler),
            |known| known.luts.clone(),
        );
        baker.bake(gpu, frame, &luts);
        let entry = ViewLuts {
            medium,
            luts: luts.clone(),
        };
        self.views.insert(view, entry);
        luts
    }

    /// Release the tables of `view`.
    pub fn forget(&mut self, view: ViewId) {
        self.views.remove(&view);
    }
}
