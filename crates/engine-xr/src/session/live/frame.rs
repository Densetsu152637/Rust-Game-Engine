use super::*;

/// The eye views of one frame: as the runtime located them and as the renderer sees them.
type EyeViews = (Vec<xr::View>, Vec<XrView>);

fn locate(space: &xr::Space, base: &xr::Space, time: xr::Time) -> Result<XrPose, XrError> {
    let location = space.locate(base, time).map_err(runtime("xrLocateSpace"))?;
    let valid = xr::SpaceLocationFlags::POSITION_VALID | xr::SpaceLocationFlags::ORIENTATION_VALID;
    Ok(Pose::from_xr(location.pose).to_project(location.location_flags.contains(valid)))
}

impl XrSession {
    fn ensure_swapchains(&mut self) -> Result<(), XrError> {
        if !self.swapchains.is_empty() {
            return Ok(());
        }
        let formats = self
            .session
            .enumerate_swapchain_formats()
            .map_err(runtime("xrEnumerateSwapchainFormats"))?;
        let (vk_format, format) =
            crate::render::choose_swapchain_format(&formats).ok_or_else(|| {
                XrError::Unavailable(XrStatus::GraphicsBindingUnavailable {
                    runtime: self.instance.runtime().to_owned(),
                    reason: format!(
                        "no 8-bit RGBA/BGRA swapchain format among the runtime's {formats:?}"
                    ),
                })
            })?;
        let swapchains = build_stereo(|eye| -> Result<EyeSwapchain, XrError> {
            let index = eye.index();
            let eye = &self.system.eyes[index];
            let extent = scaled_extent(eye.recommended, eye.max, self.config.render_scale);
            let handle = self
                .session
                .create_swapchain(&xr::SwapchainCreateInfo {
                    create_flags: xr::SwapchainCreateFlags::EMPTY,
                    usage_flags: xr::SwapchainUsageFlags::COLOR_ATTACHMENT
                        | xr::SwapchainUsageFlags::SAMPLED
                        | xr::SwapchainUsageFlags::TRANSFER_SRC,
                    format: vk_format,
                    sample_count: 1,
                    width: extent[0],
                    height: extent[1],
                    face_count: 1,
                    array_size: 1,
                    mip_count: 1,
                })
                .map_err(runtime("xrCreateSwapchain"))?;
            let images = handle
                .enumerate_images()
                .map_err(runtime("xrEnumerateSwapchainImages"))?;
            let label = if index == 0 {
                "xr left eye"
            } else {
                "xr right eye"
            };
            let owner = Arc::new(SwapchainOwner {
                handle: Mutex::new(handle),
                _library: self.instance._library.clone(),
            });
            let textures = images
                .into_iter()
                .map(|image| {
                    vulkan::wrap_swapchain_image(
                        &self.graphics.device,
                        image,
                        format,
                        extent,
                        label,
                        owner.clone(),
                    )
                })
                .collect::<Result<Vec<_>, _>>()
                .map_err(XrError::Render)?;
            let views = textures
                .iter()
                .map(|t| t.create_view(&Default::default()))
                .collect();
            let target =
                crate::render::EyeRenderTexture::new(&self.graphics.device, extent, format, label);
            Ok(EyeSwapchain {
                views,
                textures,
                owner,
                target,
                extent,
                format,
            })
        })?;
        self.swapchains = Vec::from(swapchains);
        Ok(())
    }

    fn sample_input(&mut self, time: xr::Time) -> Result<(), XrError> {
        // Never publish a previous frame if syncing or any pose query fails.
        clear_input(&mut self.controls, &mut self.tracking);
        if self.lifecycle.phase() != crate::SessionPhase::Focused
            || !self.lifecycle.frame_loop_active()
        {
            return Ok(());
        }
        if let Err(result) = self
            .session
            .sync_actions(&[xr::ActiveActionSet::new(&self.actions.set)])
        {
            return self.fail("xrSyncActions", result);
        }
        let left = self.actions.controls(&self.session, 0)?;
        let right = self.actions.controls(&self.session, 1)?;
        let controls = XrControllerState {
            connected: true,
            left,
            right,
        };
        let base = &self.base_space;
        let mut tracking = XrTracking {
            head: locate(&self.head_space, base, time)?,
            predicted_display_time_ns: time.as_nanos(),
            frame: self.tracking.frame + 1,
            ..Default::default()
        };
        for hand in 0..2 {
            let pose = engine_project::xr::XrHandPose {
                grip: locate(&self.actions.grip_spaces[hand], base, time)?,
                aim: locate(&self.actions.aim_spaces[hand], base, time)?,
            };
            if hand == 0 {
                tracking.left = pose;
            } else {
                tracking.right = pose;
            }
        }
        self.controls = controls;
        self.tracking = tracking;
        Ok(())
    }

    /// Run one XR frame: wait, begin, sample input and poses, render both
    /// eyes through `renderer`, optionally mirror one eye, release and end.
    /// Returns without waiting when the session is not running.
    ///
    /// # Errors
    ///
    /// [`XrError::Runtime`] when an OpenXR call fails, [`XrError::Render`] when
    /// the renderer or a GPU step fails and [`XrError::Unavailable`] when the
    /// runtime offers no usable swapchain format.
    pub fn frame(
        &mut self,
        renderer: &mut dyn XrViewRenderer,
        mirror: Option<MirrorTarget<'_>>,
    ) -> Result<FrameReport, XrError> {
        if !self.lifecycle.frame_loop_active() {
            return Ok(FrameReport::default());
        }
        let state = match self.frame_waiter.wait() {
            Ok(state) => state,
            Err(result) => return self.fail("xrWaitFrame", result),
        };
        if let Err(result) = self.frame_stream.begin() {
            return self.fail("xrBeginFrame", result);
        }
        let time = state.predicted_display_time;
        let mut report = FrameReport {
            submitted: true,
            rendered: false,
            predicted_display_time_ns: time.as_nanos(),
            views: Vec::new(),
        };
        // Input first so gameplay and the renderer see this frame's poses.
        let input = self.sample_input(time);
        let mut ended = false;
        let rendered = if state.should_render && input.is_ok() {
            self.render(time, renderer, mirror, &mut report, &mut ended)
        } else {
            Ok(())
        };
        if !ended && let Err(result) = self.frame_stream.end(time, self.system.blend_mode, &[]) {
            return self.fail("xrEndFrame", result);
        }
        for result in [rendered, input] {
            if let Err(error) = result {
                return match error {
                    XrError::Runtime { operation, result } => self.fail(operation, result),
                    other => Err(other),
                };
            }
        }
        report.rendered = ended && !report.views.is_empty();
        Ok(report)
    }

    /// Render and end the frame with a projection layer. Sets `ended` once
    /// `xrEndFrame` was called; otherwise the caller ends the frame empty.
    fn render(
        &mut self,
        time: xr::Time,
        renderer: &mut dyn XrViewRenderer,
        mirror: Option<MirrorTarget<'_>>,
        report: &mut FrameReport,
        ended: &mut bool,
    ) -> Result<(), XrError> {
        self.ensure_swapchains()?;
        let Some((located, views)) = self.locate_eyes(time)? else {
            return Ok(());
        };
        let images = self.acquire_images()?;
        let rendered = self.draw_eyes(time, renderer, mirror, &views, images);
        self.release_images()?;
        rendered.map_err(XrError::Render)?;
        self.end_with_layer(time, &located, ended)?;
        report.views = views;
        Ok(())
    }

    /// Eye views for `time`, as the runtime reported them and as the renderer
    /// sees them; `None` without a valid stereo orientation.
    fn locate_eyes(&self, time: xr::Time) -> Result<Option<EyeViews>, XrError> {
        let (flags, located) = self
            .session
            .locate_views(
                xr::ViewConfigurationType::PRIMARY_STEREO,
                time,
                &self.base_space,
            )
            .map_err(runtime("xrLocateViews"))?;
        if !flags.contains(xr::ViewStateFlags::ORIENTATION_VALID) || located.len() != 2 {
            return Ok(None);
        }
        let mut views = Vec::with_capacity(2);
        for (eye, (view, swapchain)) in Eye::BOTH
            .into_iter()
            .zip(located.iter().zip(&self.swapchains))
        {
            views.push(
                XrView::new(
                    eye,
                    Pose::from_xr(view.pose),
                    view.fov.into(),
                    self.config.near,
                    self.config.far,
                    swapchain.extent,
                )
                .map_err(XrError::Render)?,
            );
        }
        Ok(Some((located, views)))
    }

    /// Acquire and wait one image per eye; a failure loses the session.
    fn acquire_images(&mut self) -> Result<[usize; 2], XrError> {
        let mut images = [0usize; 2];
        let acquired = (|| {
            for (index, swapchain) in self.swapchains.iter_mut().enumerate() {
                let mut handle = swapchain.owner.lock()?;
                images[index] = handle
                    .acquire_image()
                    .map_err(runtime("xrAcquireSwapchainImage"))?
                    as usize;
                handle
                    .wait_image(xr::Duration::INFINITE)
                    .map_err(runtime("xrWaitSwapchainImage"))?;
            }
            Ok(())
        })();
        guard_image_ownership(
            acquired,
            &mut self.lifecycle,
            &mut self.controls,
            &mut self.tracking,
        )?;
        Ok(images)
    }

    /// Run the renderer into the owned eye targets, blit them to the acquired
    /// images (and the mirror) and leave the images ready for release.
    fn draw_eyes(
        &mut self,
        time: xr::Time,
        renderer: &mut dyn XrViewRenderer,
        mirror: Option<MirrorTarget<'_>>,
        views: &[XrView],
        images: [usize; 2],
    ) -> Result<(), String> {
        let targets: Vec<XrRenderTarget<'_>> = views
            .iter()
            .zip(&self.swapchains)
            .map(|(view, swapchain)| XrRenderTarget {
                view,
                texture: &swapchain.target.texture,
                color: &swapchain.target.color,
                format: swapchain.format,
            })
            .collect();
        let device = &self.graphics.device;
        let queue = &self.graphics.queue;
        let rendered = renderer.render_views(&XrFrameContext {
            device,
            queue,
            predicted_display_time_ns: time.as_nanos(),
            targets: &targets,
        });
        if rendered.is_ok() {
            let blit = self.mirror.get_or_insert_with(|| MirrorBlit::new(device));
            let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("xr swapchain and mirror blit"),
            });
            // Only internal commands can reference acquired runtime images.
            // Public renderer resources remain ordinary, independently owned textures.
            for ((target, swapchain), image) in targets.iter().zip(&self.swapchains).zip(images) {
                blit.encode(
                    device,
                    &mut encoder,
                    target.color,
                    &swapchain.views[image],
                    swapchain.format,
                );
            }
            if let Some(mirror) = &mirror {
                blit.encode(
                    device,
                    &mut encoder,
                    targets[mirror.eye.index()].color,
                    mirror.view,
                    mirror.format,
                );
            }
            queue.submit([encoder.finish()]);
        }
        let colors: Vec<&wgpu::TextureView> = self
            .swapchains
            .iter()
            .zip(images)
            .map(|(swapchain, image)| &swapchain.views[image])
            .collect();
        crate::render::finish_eye_layouts(device, queue, &colors);
        drop(targets);
        rendered
    }

    /// Release both acquired images; a failure loses the session.
    fn release_images(&mut self) -> Result<(), XrError> {
        let released = (|| {
            for swapchain in &mut self.swapchains {
                swapchain
                    .owner
                    .lock()?
                    .release_image()
                    .map_err(runtime("xrReleaseSwapchainImage"))?;
            }
            Ok(())
        })();
        guard_image_ownership(
            released,
            &mut self.lifecycle,
            &mut self.controls,
            &mut self.tracking,
        )?;
        Ok(())
    }

    /// End the frame with a projection layer of the released images.
    fn end_with_layer(
        &mut self,
        time: xr::Time,
        located: &[xr::View],
        ended: &mut bool,
    ) -> Result<(), XrError> {
        let handles = self
            .swapchains
            .iter()
            .map(|swapchain| swapchain.owner.lock())
            .collect::<Result<Vec<_>, _>>();
        let handles = guard_image_ownership(
            handles,
            &mut self.lifecycle,
            &mut self.controls,
            &mut self.tracking,
        )?;
        let projection_views: Vec<_> = located
            .iter()
            .zip(&self.swapchains)
            .zip(&handles)
            .map(|((view, swapchain), handle)| {
                xr::CompositionLayerProjectionView::new()
                    .pose(view.pose)
                    .fov(view.fov)
                    .sub_image(
                        xr::SwapchainSubImage::new()
                            .swapchain(handle)
                            .image_array_index(0)
                            .image_rect(xr::Rect2Di {
                                offset: xr::Offset2Di { x: 0, y: 0 },
                                extent: xr::Extent2Di {
                                    width: swapchain.extent[0] as i32,
                                    height: swapchain.extent[1] as i32,
                                },
                            }),
                    )
            })
            .collect();
        let layer = xr::CompositionLayerProjection::new()
            .space(&self.base_space)
            .views(&projection_views);
        *ended = true;
        let end = self
            .frame_stream
            .end(time, self.system.blend_mode, &[&layer]);
        drop(handles);
        if let Err(result) = end {
            return self.fail("xrEndFrame", result);
        }
        Ok(())
    }
}
