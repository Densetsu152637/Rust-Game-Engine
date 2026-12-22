//! Per-real-frame input staging and native generation.
use super::{
    BACKBUFFER, DEPTH, DISABLE_SENTINEL, DISABLE_SIZE, FrameGenerator, HUDLESS, MOTION,
    NativeFrame, OUTPUT, Resources, check, engine_ngx_evaluate_fg, extent,
};
use crate::framegen::check_sequence;
use crate::{Error, Generated, GenerationFrame, GenerationInputs, Result};
use ash::vk::Handle;

impl FrameGenerator {
    /// Generate the frame between the previous real frame and `inputs` (the
    /// current real frame) into `output`, which needs `COPY_DST`, the color
    /// format and the output size. Producers of `inputs` must be submitted to
    /// this generator's queue first. Invalid inputs (including textures from
    /// another device) are rejected before native work; a native or GPU
    /// failure poisons the generator, so recreate it before retrying.
    ///
    /// # Errors
    ///
    /// [`Error::InvalidInput`] for rejected constants, sequence or textures,
    /// [`Error::Unavailable`] for more generated frames than NGX reports, and
    /// [`Error::Native`] or [`Error::Gpu`] for a native or GPU failure.
    pub fn evaluate(
        &mut self,
        inputs: &GenerationInputs<'_>,
        frame: &GenerationFrame,
        output: &wgpu::Texture,
    ) -> Result<Generated> {
        frame.validate()?;
        if let Some(error) = &self.failure {
            return Err(error.clone());
        }
        check_sequence(
            self.last,
            frame.interpolation,
            frame.reset,
            self.status.multi_frame_max,
        )?;
        self.check_inputs(inputs, output)?;
        self.stage_inputs(inputs, output)?;
        let scope = self.device.push_error_scope(wgpu::ErrorFilter::Validation);
        let result = self.generate(frame, output);
        let result = match pollster::block_on(scope.pop()) {
            Some(error) => Err(Error::Gpu(format!("DLSS-G GPU validation: {error}"))),
            None => result,
        };
        match &result {
            Ok(_) => {
                self.status.evaluated_frames += 1;
                self.history = true;
                self.last = Some(frame.interpolation);
                if frame.interpolation.index == 1 {
                    self.frame_id += 1;
                }
            }
            Err(error) => self.failure = Some(error.clone()),
        }
        result
    }
    fn check_inputs(&self, inputs: &GenerationInputs<'_>, output: &wgpu::Texture) -> Result<()> {
        if inputs.hudless.is_some() != self.options.hudless {
            return Err(Error::InvalidInput(format!(
                "this generator was created with hudless={}; supply the HUD-less input exactly then",
                self.options.hudless
            )));
        }
        let color = self.targets[BACKBUFFER].texture.format();
        let (out, render) = (self.options.output_size, self.options.render_size);
        let copy_src = wgpu::TextureUsages::COPY_SRC;
        let mut checks = vec![
            ("backbuffer", inputs.backbuffer, out, color, copy_src),
            (
                "depth",
                inputs.depth,
                render,
                wgpu::TextureFormat::R32Float,
                copy_src,
            ),
            (
                "motion",
                inputs.motion,
                render,
                wgpu::TextureFormat::Rg16Float,
                copy_src,
            ),
            ("output", output, out, color, wgpu::TextureUsages::COPY_DST),
        ];
        if let Some(hudless) = inputs.hudless {
            checks.push(("HUD-less", hudless, out, color, copy_src));
        }
        for (name, texture, size, format, usage) in checks {
            if texture.size() != extent(size)
                || texture.format() != format
                || texture.mip_level_count() != 1
                || texture.sample_count() != 1
                || texture.dimension() != wgpu::TextureDimension::D2
                || !texture.usage().contains(usage)
            {
                return Err(Error::InvalidInput(format!(
                    "DLSS-G {name} must be a single-sample 2D {format:?} {}x{} texture with {usage:?}",
                    size[0], size[1]
                )));
            }
            // SAFETY: only testing liveness; no raw handle escapes the guard.
            if unsafe { texture.as_hal::<wgpu::hal::api::Vulkan>() }.is_none() {
                return Err(Error::InvalidInput(format!(
                    "DLSS-G {name} texture was destroyed"
                )));
            }
        }
        Ok(())
    }
    /// Copy caller inputs into private textures in their own validated
    /// submission. Also copies into `output`, which `generate` overwrites, so
    /// wgpu validates it (for example a texture from another device) before
    /// any native work. Failures here leave the generator usable.
    fn stage_inputs(&self, inputs: &GenerationInputs<'_>, output: &wgpu::Texture) -> Result<()> {
        let scope = self.device.push_error_scope(wgpu::ErrorFilter::Validation);
        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("DLSS-G input copies"),
            });
        let sources = [
            (Some(inputs.backbuffer), BACKBUFFER),
            (Some(inputs.depth), DEPTH),
            (Some(inputs.motion), MOTION),
            (inputs.hudless, HUDLESS),
        ];
        for (source, index) in sources {
            if let Some(source) = source {
                let destination = &self.targets[index].texture;
                encoder.copy_texture_to_texture(
                    source.as_image_copy(),
                    destination.as_image_copy(),
                    destination.size(),
                );
            }
        }
        encoder.copy_texture_to_texture(
            self.targets[OUTPUT].texture.as_image_copy(),
            output.as_image_copy(),
            output.size(),
        );
        let index = self.queue.submit([encoder.finish()]);
        let completion = self.device.poll(wgpu::PollType::Wait {
            submission_index: Some(index),
            timeout: None,
        });
        if let Some(error) = pollster::block_on(scope.pop()) {
            return Err(Error::InvalidInput(format!(
                "DLSS-G inputs rejected before native work (wrong device or invalid texture): {error}"
            )));
        }
        completion
            .map(|_| ())
            .map_err(|e| Error::Gpu(format!("DLSS-G input copy completion: {e}")))
    }
    fn generate(&mut self, frame: &GenerationFrame, output: &wgpu::Texture) -> Result<Generated> {
        let first = frame.interpolation.index == 1;
        // check_sequence rejects reset after index 1, so later indices inherit
        // the pair's decision.
        let reset = if first {
            frame.reset || !self.history
        } else {
            self.pair_reset
        };
        let transitions = self.tracked_transitions();
        let resources = self.native_resources()?;
        let frame_id = self.frame_id + u64::from(first);
        let native_frame = native_frame(frame, reset, frame_id);
        // wgpu 30 forbids mixing raw and wgpu commands in one encoder; the
        // tracked transitions are submitted immediately before this buffer.
        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("DLSS-G native commands"),
            });
        // SAFETY: no pass is open; native code records into this command buffer
        // only, never ends it, and leaves resources in the states transitioned
        // above. All referenced resources are private and live through the
        // synchronous submission below.
        unsafe {
            encoder.as_hal_mut::<wgpu::hal::api::Vulkan, _, _>(|hal| {
                let hal =
                    hal.ok_or_else(|| Error::Gpu("Vulkan command encoder unavailable".into()))?;
                check(
                    "frame generation evaluation",
                    engine_ngx_evaluate_fg(
                        self.bridge.0.as_ptr(),
                        hal.raw_handle().as_raw(),
                        &resources,
                        &native_frame,
                    ),
                )
            })
        }?;
        let native = encoder.finish();
        let mut resolve = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("DLSS-G output copy"),
            });
        resolve.copy_texture_to_texture(
            self.targets[OUTPUT].texture.as_image_copy(),
            output.as_image_copy(),
            output.size(),
        );
        resolve.copy_buffer_to_buffer(&self.disable, 0, &self.readback, 0, DISABLE_SIZE);
        let index = self.queue.submit([transitions, native, resolve.finish()]);
        self.device
            .poll(wgpu::PollType::Wait {
                submission_index: Some(index),
                timeout: None,
            })
            .map_err(|e| Error::Gpu(format!("DLSS-G GPU completion: {e}")))?;
        let written = self.read_disable_flag()?;
        let disabled = if first {
            written
        } else {
            written.or(self.pair_disabled)
        };
        self.pair_reset = reset;
        self.pair_disabled = disabled;
        Ok(match (reset, disabled) {
            (true, _) => Generated::NoHistory,
            (false, None) => Generated::Unreported,
            (false, Some(true)) => Generated::Disabled,
            (false, Some(false)) => Generated::Presentable,
        })
    }
    /// Clear the private destinations and the disable flag, and leave every
    /// resource in the state the native evaluation expects.
    fn tracked_transitions(&self) -> wgpu::CommandBuffer {
        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("DLSS-G native preparation"),
            });
        // Make the private destination initialized in wgpu's tracker before
        // native writes; otherwise a later copy could lazily zero NGX's result.
        // The HUD-less placeholder is cleared for the same reason when unused.
        let mut clears = vec![OUTPUT];
        if !self.options.hudless {
            clears.push(HUDLESS);
        }
        for index in clears {
            let _pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("initialize DLSS-G target"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &self.targets[index].view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                ..Default::default()
            });
        }
        // Queue writes land before the next submission's command buffers.
        self.queue.write_buffer(&self.disable, 0, &DISABLE_SENTINEL);
        encoder.transition_resources(
            std::iter::once(wgpu::BufferTransition {
                buffer: &self.disable,
                state: wgpu::BufferUses::STORAGE_READ_WRITE,
            }),
            self.targets
                .iter()
                .enumerate()
                .map(|(i, t)| wgpu::TextureTransition {
                    texture: &t.texture,
                    selector: None,
                    state: if i == OUTPUT {
                        wgpu::TextureUses::STORAGE_READ_WRITE
                    } else {
                        wgpu::TextureUses::RESOURCE
                    },
                }),
        );
        encoder.finish()
    }
    /// Raw handles of the private targets and the disable flag buffer.
    fn native_resources(&self) -> Result<Resources> {
        let mut images = Vec::with_capacity(5);
        for target in &self.targets {
            images.push(target.native()?);
        }
        let disable_buffer = {
            // SAFETY: private buffer on our live device, retained through completion.
            let hal = unsafe { self.disable.as_hal::<wgpu::hal::api::Vulkan>() }
                .ok_or_else(|| Error::Gpu("DLSS-G flag buffer unavailable".into()))?;
            // SAFETY: copies the handle value; ownership stays with wgpu.
            unsafe { hal.raw_handle().as_raw() }
        };
        Ok(Resources {
            images: images
                .try_into()
                .map_err(|_| Error::Gpu("DLSS-G resource count".into()))?,
            disable_buffer,
            disable_size: DISABLE_SIZE as u32,
        })
    }
    /// `None` when NGX left the sentinel untouched.
    fn read_disable_flag(&self) -> Result<Option<bool>> {
        let (tx, rx) = std::sync::mpsc::channel();
        self.readback
            .slice(..)
            .map_async(wgpu::MapMode::Read, move |r| {
                let _ = tx.send(r);
            });
        self.device
            .poll(wgpu::PollType::Wait {
                submission_index: None,
                timeout: None,
            })
            .map_err(|e| Error::Gpu(format!("DLSS-G flag readback: {e}")))?;
        rx.recv()
            .map_err(|_| Error::Gpu("DLSS-G flag readback dropped".into()))?
            .map_err(|e| Error::Gpu(format!("DLSS-G flag map: {e}")))?;
        let disabled = {
            let data = self
                .readback
                .slice(..)
                .get_mapped_range()
                .map_err(|e| Error::Gpu(format!("DLSS-G flag range: {e}")))?;
            (data[..] != DISABLE_SENTINEL).then_some(data[0] != 0)
        };
        self.readback.unmap();
        Ok(disabled)
    }
}
pub(super) fn native_frame(frame: &GenerationFrame, reset: bool, frame_id: u64) -> NativeFrame {
    let c = &frame.camera;
    let flat = |m: [[f32; 4]; 4]| -> [f32; 16] {
        let mut out = [0.; 16];
        for (row, values) in m.iter().enumerate() {
            out[row * 4..row * 4 + 4].copy_from_slice(values);
        }
        out
    };
    NativeFrame {
        view_to_clip: flat(c.view_to_clip),
        clip_to_view: flat(c.clip_to_view),
        clip_to_lens_clip: flat(c.clip_to_lens_clip),
        clip_to_prev_clip: flat(c.clip_to_prev_clip),
        prev_clip_to_clip: flat(c.prev_clip_to_clip),
        jitter: frame.jitter,
        motion_scale: frame.motion_scale,
        pinhole: c.pinhole_offset,
        position: c.position,
        up: c.up,
        right: c.right,
        forward: c.forward,
        near_plane: c.near,
        far_plane: c.far,
        fov: c.fov_y,
        aspect: c.aspect,
        reset: u32::from(reset),
        depth_inverted: u32::from(frame.depth_inverted),
        camera_motion_included: u32::from(frame.camera_motion_included),
        hdr: u32::from(frame.hdr),
        orthographic: u32::from(frame.orthographic),
        multi_frame_count: frame.interpolation.count,
        multi_frame_index: frame.interpolation.index,
        frame_id,
    }
}
