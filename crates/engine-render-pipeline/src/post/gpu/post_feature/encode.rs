//! Per-frame encoding of `engine.post`: the auto-exposure, bloom and main
//! post passes.

use super::{BloomChain, PostFrame, PostPipelines, ViewPost, exposure_mode};
use crate::error::{Context, Result};
use crate::post::gpu::{BLOOM_SLOT, PostShared, STATE_BYTES, f32_bytes, mip_size, upload_lut};
use crate::post::settings::{PostSettings, white_balance};
use std::sync::Arc;

/// One bloom draw: `src` through `pipeline` into `target`.
struct BloomPass<'a> {
    pipeline: &'a wgpu::RenderPipeline,
    src: &'a wgpu::TextureView,
    /// Parameter slot in the view's bloom uniform buffer.
    slot: u64,
    target: &'a wgpu::TextureView,
    load: wgpu::LoadOp<wgpu::Color>,
    /// Additive blend constant of the upsample passes.
    constant: Option<f64>,
}

fn main_params(settings: &PostSettings) -> Vec<[f32; 4]> {
    let g = &settings.grading;
    let wb = white_balance(g.temperature, g.tint);
    let (lut_on, lut_size, dmin, dmax) = match (&g.lut, g.enabled) {
        (Some(lut), true) => (1.0, lut.size as f32, lut.domain_min, lut.domain_max),
        _ => (0.0, 2.0, [0.0; 3], [1.0; 3]),
    };
    let mode = exposure_mode(settings);
    let b = &settings.bloom;
    let bloom_on = if b.enabled && b.intensity > 0.0 {
        1.0
    } else {
        0.0
    };
    let grading_on = if g.enabled { 1.0 } else { 0.0 };
    vec![
        [mode, settings.manual_scale(), bloom_on, b.intensity],
        [b.tint[0], b.tint[1], b.tint[2], grading_on],
        [wb[0], wb[1], wb[2], g.exposure_offset.exp2()],
        [
            g.contrast,
            g.saturation,
            g.hue_shift_degrees.to_radians(),
            lut_on,
        ],
        [g.lift[0], g.lift[1], g.lift[2], g.lut_intensity],
        [
            1.0 / g.gamma[0],
            1.0 / g.gamma[1],
            1.0 / g.gamma[2],
            lut_size,
        ],
        [g.gain[0], g.gain[1], g.gain[2], 0.0],
        [dmin[0], dmin[1], dmin[2], 0.0],
        [dmax[0], dmax[1], dmax[2], 0.0],
    ]
}

/// The bloom parameter slots: prefilter, each downsample, then each upsample.
fn bloom_slots(frame: &PostFrame<'_>, chain: &BloomChain) -> Vec<u8> {
    let settings = frame.settings;
    let output = frame.output;
    let mode = exposure_mode(settings);
    let b = &settings.bloom;
    let mips = chain.mips;
    let mut slots = vec![0u8; (BLOOM_SLOT * u64::from(mips) * 2) as usize];
    let mut put = |slot: u64, texel: [f32; 2], extra: [f32; 2], dest: [u32; 2]| {
        let data = [
            [texel[0], texel[1], extra[0], extra[1]],
            [
                mode,
                settings.manual_scale(),
                dest[0] as f32,
                dest[1] as f32,
            ],
        ];
        let at = (slot * BLOOM_SLOT) as usize;
        slots[at..at + 32].copy_from_slice(&f32_bytes(&data));
    };
    let knee = (b.threshold * b.knee).max(1e-5);
    put(
        0,
        [1.0 / output[0] as f32, 1.0 / output[1] as f32],
        [b.threshold, knee],
        chain.base,
    );
    for level in 1..mips {
        let src = mip_size(chain.base, level - 1);
        put(
            u64::from(level),
            [1.0 / src[0] as f32, 1.0 / src[1] as f32],
            [0.0, 0.0],
            mip_size(chain.base, level),
        );
    }
    for (index, level) in (0..mips.saturating_sub(1)).rev().enumerate() {
        let src = mip_size(chain.base, level + 1);
        put(
            u64::from(mips) + index as u64,
            [1.0 / src[0] as f32, 1.0 / src[1] as f32],
            [0.0, 0.0],
            mip_size(chain.base, level),
        );
    }
    slots
}

impl PostPipelines {
    /// Histogram auto-exposure into the view's state buffer, then its copy
    /// into the readback buffer.
    pub(super) fn encode_exposure(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        frame: &PostFrame<'_>,
        state: &ViewPost,
        shared: &PostShared,
    ) -> Result<()> {
        let output = frame.output;
        let e = &frame.settings.exposure;
        let params = [
            [output[0] as f32, output[1] as f32, e.min_ev, e.max_ev],
            [
                e.low_percentile,
                e.high_percentile,
                e.compensation,
                if frame.view.reset_history { 1.0 } else { 0.0 },
            ],
            [
                e.speed_up,
                e.speed_down,
                frame.view.delta_time.max(0.0),
                0.0,
            ],
        ];
        frame
            .queue
            .write_buffer(&state.expo_params, 0, &f32_bytes(&params));
        let bind = frame.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("engine auto exposure"),
            layout: self.expo_layout.as_ref().context("exposure layout")?,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(frame.source),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: state.histogram.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: state.expo_params.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: state.state.as_entire_binding(),
                },
            ],
        });
        let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: Some("engine auto exposure"),
            timestamp_writes: None,
        });
        pass.set_bind_group(0, &bind, &[]);
        pass.set_pipeline(self.histogram_pipeline.as_ref().context("histogram")?);
        pass.dispatch_workgroups(output[0].div_ceil(16), output[1].div_ceil(16), 1);
        pass.set_pipeline(self.reduce_pipeline.as_ref().context("reduce")?);
        pass.dispatch_workgroups(1, 1, 1);
        drop(pass);
        #[allow(clippy::expect_used)] // Invariant: no code panics while holding this lock.
        if let Some(readback) = shared
            .readbacks
            .lock()
            .expect("post readbacks lock")
            .get(&frame.view.id)
        {
            encoder.copy_buffer_to_buffer(&state.state, 0, readback, 0, STATE_BYTES);
        }
        Ok(())
    }

    /// The bloom chain: prefilter into mip 0, downsample, then additive
    /// upsample back to mip 0. Returns the mip-0 view.
    pub(super) fn encode_bloom(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        frame: &PostFrame<'_>,
        state: &ViewPost,
    ) -> Result<wgpu::TextureView> {
        let chain = state.bloom.as_ref().context("bloom chain")?;
        let mips = chain.mips;
        frame
            .queue
            .write_buffer(&state.bloom_params, 0, &bloom_slots(frame, chain));
        let layout = self.bloom_layout.as_ref().context("bloom layout")?;
        let clear = wgpu::LoadOp::Clear(wgpu::Color::BLACK);
        bloom_pass(
            encoder,
            frame,
            state,
            layout,
            BloomPass {
                pipeline: self.prefilter.as_ref().context("prefilter")?,
                src: frame.source,
                slot: 0,
                target: &chain.views[0],
                load: clear,
                constant: None,
            },
        );
        for level in 1..mips {
            bloom_pass(
                encoder,
                frame,
                state,
                layout,
                BloomPass {
                    pipeline: self.down.as_ref().context("down")?,
                    src: &chain.views[level as usize - 1],
                    slot: u64::from(level),
                    target: &chain.views[level as usize],
                    load: clear,
                    constant: None,
                },
            );
        }
        for (index, level) in (0..mips.saturating_sub(1)).rev().enumerate() {
            bloom_pass(
                encoder,
                frame,
                state,
                layout,
                BloomPass {
                    pipeline: self.up.as_ref().context("up")?,
                    src: &chain.views[level as usize + 1],
                    slot: u64::from(mips) + index as u64,
                    target: &chain.views[level as usize],
                    load: wgpu::LoadOp::Load,
                    constant: Some(f64::from(frame.settings.bloom.scatter)),
                },
            );
        }
        let _ = &chain.texture;
        Ok(chain.views[0].clone())
    }

    /// Exposure, bloom composite and grading into `destination`.
    pub(super) fn encode_main(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        frame: &PostFrame<'_>,
        state: &ViewPost,
        bloom_view: &wgpu::TextureView,
        lut_view: &wgpu::TextureView,
    ) -> Result<()> {
        frame.queue.write_buffer(
            &state.main_params,
            0,
            &f32_bytes(&main_params(frame.settings)),
        );
        let bind = frame.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("engine post"),
            layout: self.main_layout.as_ref().context("post layout")?,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(frame.source),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(bloom_view),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::TextureView(lut_view),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: wgpu::BindingResource::Sampler(frame.sampler),
                },
                wgpu::BindGroupEntry {
                    binding: 4,
                    resource: state.main_params.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 5,
                    resource: state.state.as_entire_binding(),
                },
            ],
        });
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("engine post"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: frame.destination,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                    store: wgpu::StoreOp::Store,
                },
            })],
            ..Default::default()
        });
        pass.set_pipeline(self.main.as_ref().context("post pipeline")?);
        pass.set_bind_group(0, &bind, &[]);
        pass.draw(0..3, 0..1);
        Ok(())
    }

    /// The grading LUT view: the settings' LUT (uploaded when it changed) or
    /// the identity placeholder.
    #[allow(clippy::expect_used)] // Invariant: `prepare` creates the identity LUT before any encode.
    pub(super) fn lut_view(
        &self,
        frame: &PostFrame<'_>,
        state: &mut ViewPost,
    ) -> wgpu::TextureView {
        let grading = &frame.settings.grading;
        match (&grading.lut, grading.enabled) {
            (Some(lut), true) => {
                let current = state
                    .lut
                    .as_ref()
                    .is_some_and(|(held, _)| Arc::ptr_eq(held, lut) || **held == **lut);
                if !current {
                    state.lut = Some((lut.clone(), upload_lut(frame.device, frame.queue, lut)));
                }
                state.lut.as_ref().map(|(_, view)| view.clone())
            }
            _ => None,
        }
        .unwrap_or_else(|| self.identity_lut.clone().expect("placeholder"))
    }
}

/// Encode one bloom draw.
fn bloom_pass(
    encoder: &mut wgpu::CommandEncoder,
    frame: &PostFrame<'_>,
    state: &ViewPost,
    layout: &wgpu::BindGroupLayout,
    pass: BloomPass<'_>,
) {
    let BloomPass {
        pipeline,
        src,
        slot,
        target,
        load,
        constant,
    } = pass;
    let group = frame.device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("engine bloom"),
        layout,
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::TextureView(src),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: wgpu::BindingResource::Sampler(frame.sampler),
            },
            wgpu::BindGroupEntry {
                binding: 2,
                resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                    buffer: &state.bloom_params,
                    offset: slot * BLOOM_SLOT,
                    size: wgpu::BufferSize::new(32),
                }),
            },
            wgpu::BindGroupEntry {
                binding: 3,
                resource: state.state.as_entire_binding(),
            },
        ],
    });
    let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some("engine bloom"),
        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
            view: target,
            depth_slice: None,
            resolve_target: None,
            ops: wgpu::Operations {
                load,
                store: wgpu::StoreOp::Store,
            },
        })],
        ..Default::default()
    });
    if let Some(c) = constant {
        pass.set_blend_constant(wgpu::Color {
            r: c,
            g: c,
            b: c,
            a: c,
        });
    }
    pass.set_pipeline(pipeline);
    pass.set_bind_group(0, &group, &[]);
    pass.draw(0..3, 0..1);
}
