//! Per-real-frame input staging and native generation.
use super::{
    ALPHA, BACKBUFFER, DEPTH, DISABLE_SENTINEL, DISABLE_SIZE, FrameGenerator, HUDLESS, MOTION,
    NativeFrame, OUTPUT, REAL, Resources, check, engine_ngx_evaluate_fg, extent,
};
use crate::framegen::check_sequence;
use crate::{Error, Generated, GenerationFrame, GenerationInputs, Result};
use ash::vk::Handle;

pub(super) const MAX_BATCH: usize = 3;

/// The generator owns the bridge, context, targets and mapped buffer throughout
/// this submission. A second batch cannot reuse any of them before retirement.
pub(super) struct Pending {
    done: std::sync::mpsc::Receiver<Result<()>>,
    submission: wgpu::SubmissionIndex,
    reset: bool,
    first: bool,
    count: usize,
}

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
        self.enqueue(inputs, frame, &[output])?;
        self.finish(true)?
            .and_then(|batch| batch.first().copied())
            .ok_or_else(|| Error::Gpu("missing DLSS-G evaluation".into()))
    }

    /// Queue one complete pair (one to three distinct outputs, in index order).
    /// Supply the first index and the same textures as for [`Self::evaluate`].
    /// Poll before reusing the generator or displaying any output.
    ///
    /// # Errors
    ///
    /// Returns evaluation errors or invalid input for an incomplete or overlapping batch.
    pub fn submit_pair(
        &mut self,
        inputs: &GenerationInputs<'_>,
        frame: &GenerationFrame,
        outputs: &[&wgpu::Texture],
    ) -> Result<()> {
        if frame.interpolation.index != 1
            || outputs.len() != frame.interpolation.count as usize
            || !(1..=MAX_BATCH).contains(&outputs.len())
        {
            return Err(Error::InvalidInput(
                "expected a complete DLSS-G pair".into(),
            ));
        }
        self.enqueue(inputs, frame, outputs)
    }

    /// Retire the pending pair without waiting. Outcomes follow submission order.
    /// `None` means its disable flags are still pending.
    ///
    /// # Errors
    ///
    /// Returns an error if idle or if GPU completion or readback failed.
    pub fn poll_pair(&mut self) -> Result<Option<Vec<Generated>>> {
        self.finish(false)
    }

    /// Wait for the queued pair when all outputs are required, e.g. for capture.
    ///
    /// # Errors
    ///
    /// Returns an error if idle or if completion or readback failed.
    pub fn wait_pair(&mut self) -> Result<Vec<Generated>> {
        self.finish(true)?
            .ok_or_else(|| Error::Gpu("missing DLSS-G batch".into()))
    }

    fn enqueue(
        &mut self,
        inputs: &GenerationInputs<'_>,
        frame: &GenerationFrame,
        outputs: &[&wgpu::Texture],
    ) -> Result<()> {
        frame.validate()?;
        if frame.hdr && self.options.color_format != crate::ColorFormat::Rgba16Float {
            return Err(Error::InvalidInput("HDR requires Rgba16Float".into()));
        }
        if let Some(error) = &self.failure {
            return Err(error.clone());
        }
        if self.pending.is_some() {
            return Err(Error::InvalidInput("DLSS-G batch still in flight".into()));
        }
        check_sequence(
            self.last,
            frame.interpolation,
            frame.reset,
            self.status.multi_frame_max,
        )?;
        for (index, output) in outputs.iter().enumerate() {
            self.check_inputs(inputs, output)?;
            if outputs[..index].contains(output) {
                return Err(Error::InvalidInput("duplicate DLSS-G output".into()));
            }
        }
        self.stage_inputs(inputs, outputs)?;
        let scope = self.device.push_error_scope(wgpu::ErrorFilter::Validation);
        let result = self.record_batch(frame, inputs, outputs);
        let result = match pollster::block_on(scope.pop()) {
            Some(error) => Err(Error::Gpu(format!("DLSS-G GPU validation: {error}"))),
            None => result,
        };
        if let Err(error) = &result {
            self.failure = Some(error.clone());
        }
        result
    }

    fn record_batch(
        &mut self,
        frame: &GenerationFrame,
        inputs: &GenerationInputs<'_>,
        outputs: &[&wgpu::Texture],
    ) -> Result<()> {
        let first = frame.interpolation.index == 1;
        let mut last = None;
        for (offset, output) in outputs.iter().enumerate() {
            let mut current = *frame;
            current.interpolation.index += offset as u32;
            current.reset &= offset == 0;
            last = Some(self.generate(&current, inputs, output, offset as u64 * DISABLE_SIZE)?);
            self.last = Some(current.interpolation);
            self.history = true;
            if current.interpolation.index == 1 {
                self.frame_id += 1;
            }
        }
        let submission = last.ok_or_else(|| Error::InvalidInput("empty DLSS-G batch".into()))?;
        let (tx, done) = std::sync::mpsc::sync_channel(1);
        self.readback
            .slice(..)
            .map_async(wgpu::MapMode::Read, move |result| {
                let _ = tx.send(result.map_err(|e| Error::Gpu(format!("DLSS-G flag map: {e}"))));
            });
        self.pending = Some(Pending {
            done,
            submission,
            reset: self.pair_reset,
            first,
            count: outputs.len(),
        });
        Ok(())
    }

    fn check_inputs(&self, inputs: &GenerationInputs<'_>, output: &wgpu::Texture) -> Result<()> {
        if inputs.hudless.is_some() != self.options.hudless {
            return Err(Error::InvalidInput(format!(
                "this generator was created with hudless={}; supply the HUD-less input exactly then",
                self.options.hudless
            )));
        }
        let color = self.targets[BACKBUFFER].texture.format();
        let out = self.options.output_size;
        let render = [inputs.depth.width(), inputs.depth.height()];
        let maximum = self.options.render_size;
        if (!self.options.dynamic_resolution && render != maximum)
            || render[0] > maximum[0]
            || render[1] > maximum[1]
        {
            return Err(Error::InvalidInput("invalid DLSS-G render size".into()));
        }
        if inputs.ui_alpha.is_some() != self.options.ui_alpha
            || inputs.output_real.is_some() != self.options.output_real
        {
            return Err(Error::InvalidInput("DLSS-G resource set changed".into()));
        }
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
        if let Some(alpha) = inputs.ui_alpha {
            checks.push((
                "UI alpha",
                alpha,
                out,
                wgpu::TextureFormat::R8Unorm,
                copy_src,
            ));
        }
        if let Some(real) = inputs.output_real {
            if real == output || checks.iter().any(|(_, input, ..)| *input == real) {
                return Err(Error::InvalidInput("aliased real frame".into()));
            }
            checks.push(("real", real, out, color, wgpu::TextureUsages::COPY_DST));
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
    fn stage_inputs(
        &self,
        inputs: &GenerationInputs<'_>,
        outputs: &[&wgpu::Texture],
    ) -> Result<()> {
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
            (inputs.ui_alpha, ALPHA),
        ];
        for (source, index) in sources {
            if let Some(source) = source {
                let destination = &self.targets[index].texture;
                encoder.copy_texture_to_texture(
                    source.as_image_copy(),
                    destination.as_image_copy(),
                    source.size(),
                );
            }
        }
        for output in outputs.iter().copied().chain(inputs.output_real) {
            encoder.copy_texture_to_texture(
                self.targets[OUTPUT].texture.as_image_copy(),
                output.as_image_copy(),
                output.size(),
            );
        }
        // Queue order makes the copies visible to the following transitions.
        self.queue.submit([encoder.finish()]);
        if let Some(error) = pollster::block_on(scope.pop()) {
            return Err(Error::InvalidInput(format!(
                "DLSS-G inputs rejected before native work (wrong device or invalid texture): {error}"
            )));
        }
        Ok(())
    }

    fn generate(
        &mut self,
        frame: &GenerationFrame,
        inputs: &GenerationInputs<'_>,
        output: &wgpu::Texture,
        offset: u64,
    ) -> Result<wgpu::SubmissionIndex> {
        let first = frame.interpolation.index == 1;
        // check_sequence rejects reset after index 1, so later indices inherit
        // the pair's decision.
        let reset = if first {
            frame.reset || !self.history
        } else {
            self.pair_reset
        };
        let transitions = self.tracked_transitions();
        let resources = self.native_resources([inputs.depth.width(), inputs.depth.height()])?;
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
        // pending submission, including the drop path.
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
        if let Some(real) = inputs.output_real {
            resolve.copy_texture_to_texture(
                self.targets[REAL].texture.as_image_copy(),
                real.as_image_copy(),
                real.size(),
            );
        }
        resolve.copy_buffer_to_buffer(&self.disable, 0, &self.readback, offset, DISABLE_SIZE);
        self.pair_reset = reset;
        Ok(self.queue.submit([transitions, native, resolve.finish()]))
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
        if self.options.output_real {
            let real = &self.targets[REAL].texture;
            encoder.copy_texture_to_texture(
                self.targets[BACKBUFFER].texture.as_image_copy(),
                real.as_image_copy(),
                real.size(),
            );
        } else {
            clears.push(REAL);
        }
        if !self.options.ui_alpha {
            clears.push(ALPHA);
        }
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
                    state: if i == OUTPUT || i == REAL {
                        wgpu::TextureUses::STORAGE_READ_WRITE
                    } else {
                        wgpu::TextureUses::RESOURCE
                    },
                }),
        );
        encoder.finish()
    }
    /// Raw handles of the private targets and the disable flag buffer.
    fn native_resources(&self, render_size: [u32; 2]) -> Result<Resources> {
        let mut images = Vec::with_capacity(self.targets.len());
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
            render_size,
        })
    }
    fn finish(&mut self, wait: bool) -> Result<Option<Vec<Generated>>> {
        if let Some(error) = &self.failure {
            return Err(error.clone());
        }
        let pending = self
            .pending
            .as_ref()
            .ok_or_else(|| Error::InvalidInput("no pending DLSS-G batch".into()))?;
        let result = self.read_flags(pending, wait);
        match result {
            Ok(None) => Ok(None),
            Ok(Some((generated, disabled))) => {
                self.pending = None;
                self.status.evaluated_frames += generated.len() as u64;
                self.pair_disabled = disabled;
                Ok(Some(generated))
            }
            Err(error) => {
                self.failure = Some(error.clone());
                Err(error)
            }
        }
    }

    fn read_flags(&self, pending: &Pending, wait: bool) -> Result<Option<BatchResult>> {
        let mode = if wait {
            wgpu::PollType::Wait {
                submission_index: Some(pending.submission.clone()),
                timeout: None,
            }
        } else {
            wgpu::PollType::Poll
        };
        self.device
            .poll(mode)
            .map_err(|e| Error::Gpu(format!("DLSS-G flag readback: {e}")))?;
        match pending.done.try_recv() {
            Ok(result) => result?,
            Err(std::sync::mpsc::TryRecvError::Empty) if !wait => return Ok(None),
            Err(_) => return Err(Error::Gpu("DLSS-G flag readback dropped".into())),
        }
        let flags = self
            .readback
            .slice(..)
            .get_mapped_range()
            .map_err(|e| Error::Gpu(format!("DLSS-G flag range: {e}")))?;
        let mut disabled = if pending.first {
            None
        } else {
            self.pair_disabled
        };
        let generated = flags
            .chunks_exact(DISABLE_SIZE as usize)
            .take(pending.count)
            .map(|flag| {
                if flag != DISABLE_SENTINEL {
                    disabled = Some(flag[0] != 0);
                }
                match (pending.reset, disabled) {
                    (true, _) => Generated::NoHistory,
                    (false, None) => Generated::Unreported,
                    (false, Some(true)) => Generated::Disabled,
                    (false, Some(false)) => Generated::Presentable,
                }
            })
            .collect();
        drop(flags);
        self.readback.unmap();
        Ok(Some((generated, disabled)))
    }
}

type BatchResult = (Vec<Generated>, Option<bool>);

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
        non_game: u32::from(frame.not_rendering_game_frames),
        orthographic: u32::from(frame.orthographic),
        multi_frame_count: frame.interpolation.count,
        multi_frame_index: frame.interpolation.index,
        frame_id,
    }
}
