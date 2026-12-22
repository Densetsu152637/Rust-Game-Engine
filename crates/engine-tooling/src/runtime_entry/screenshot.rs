//! `--screenshot`: a headless run whose final frame is rendered to a PNG.

use crate::arguments::RunArguments;
use anyhow::Result;
use engine_core::bevy_ecs::world::World;
use engine_desktop::{
    DlssConfig, DlssRequest, FIXED_DELTA, GpuContext, GpuRenderer, GpuRequirements,
    OffscreenTarget, PipelineFeatures, RenderLimits, WgpuOptions,
};
use engine_project::rendering3d::{
    FrameGenerationControl, FrameGenerationMode, RenderPipelineControl, SceneRenderFrame,
    UpscalerControl,
};
use engine_project::{EventTrace, Runtime};
use image::ImageEncoder;
use serde_json::{Value, json};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

/// Runs the fixed-tick headless simulation (including scripted input, offline
/// audio and the optional user-data root), then renders the final frame to a PNG
/// through an offscreen GPU target. The report is the normal run report plus a
/// `screenshot` object. No GPU adapter yields the diagnostic
/// `render.gpu.unavailable`.
///
/// The wgpu graphics API is chosen like a visible run's: `--render-backend`,
/// else `ENGINE_RENDER_BACKEND`, else the platform default; an invalid
/// environment value fails before anything is simulated or written.
pub(super) fn screenshot(
    runtime: Runtime,
    arguments: &RunArguments,
    path: &Path,
    shutdown: &AtomicBool,
) -> Result<Value> {
    let backends = engine_desktop::resolve_backends_from_environment(arguments.render_backend);
    screenshot_on(runtime, arguments, path, shutdown, backends)
}

/// As [`screenshot`] with the graphics API already resolved.
pub(super) fn screenshot_on(
    mut runtime: Runtime,
    arguments: &RunArguments,
    path: &Path,
    shutdown: &AtomicBool,
    backends: Result<engine_desktop::WgpuBackends>,
) -> Result<Value> {
    let backends = backends?;
    if let Some(root) = &arguments.user_data {
        runtime.set_user_data_root(root.clone())?;
    }
    let mut audio = engine_audio::AudioEngine::offline(engine_audio::AudioConfig::default())?;
    runtime.set_audio(audio.control())?;
    engine_desktop::configure_acoustics(&mut runtime, true, arguments.acoustics_backend)?;
    engine_desktop::install_default_ui_features(runtime.app_mut())?;
    // The image is rendered on the GPU: the same default render features as a window.
    engine_desktop::install_default_render_features(runtime.app_mut())?;
    runtime.start()?;
    let mut event_trace = EventTrace::default();
    let result = simulate(
        &mut runtime,
        &mut audio,
        &mut event_trace,
        arguments,
        shutdown,
    )
    .and_then(|simulated| render(&mut runtime, arguments, path, backends, simulated));
    let acoustics = runtime.acoustics_status();
    let cleanup = runtime.stop();
    audio.shutdown();
    let shot = result?;
    cleanup?;
    let mut scene = runtime.try_snapshot()?;
    scene.acoustics = acoustics;
    Ok(json!({
        "event_trace": event_trace,
        "ticks": shot["ticks"],
        "fixed_delta": FIXED_DELTA,
        "scene": scene,
        "presented_frames": 0,
        "screenshot": shot,
    }))
}

/// What the simulated ticks leave behind for the render.
struct Simulated {
    ticks: u64,
    /// The frame before the last one, kept only for DLSS frame generation.
    previous_frame: Option<SceneRenderFrame>,
}

fn simulate(
    runtime: &mut Runtime,
    audio: &mut engine_audio::AudioEngine,
    event_trace: &mut EventTrace,
    arguments: &RunArguments,
    shutdown: &AtomicBool,
) -> Result<Simulated> {
    use engine_project::input::merge_input;
    // Frame generation needs the previous real frame to generate the
    // frames before the final one.
    let mut previous_frame = None;
    let mut previous = std::collections::BTreeSet::new();
    let mut ticks = 0_u64;
    let mut mixed = [0.0_f32; 1600];
    for tick in 0..arguments.ticks {
        if shutdown.load(Ordering::Acquire) || runtime.app().stop_requested() {
            break;
        }
        let actions = arguments.inputs.get(&tick).cloned().unwrap_or_default();
        let input = merge_input(&Default::default(), &actions, &mut previous);
        runtime.enqueue_scheduled_events(&arguments.events, tick)?;
        runtime.tick(FIXED_DELTA as f32, input)?;
        event_trace.capture(runtime, tick);
        audio.mix(&mut mixed)?;
        ticks += 1;
        if tick + 2 == arguments.ticks {
            let frame = runtime.extract_scene_frame()?;
            if frame
                .camera3d
                .as_ref()
                .is_some_and(|c| c.camera.frame_generation.mode == FrameGenerationMode::DlssFg)
            {
                previous_frame = Some(frame);
            }
        }
    }
    Ok(Simulated {
        ticks,
        previous_frame,
    })
}

/// The offscreen renderer and target, plus the adapter it runs on.
struct Offscreen {
    renderer: GpuRenderer,
    target: OffscreenTarget,
    adapter: Value,
}

fn open_offscreen(
    runtime: &mut Runtime,
    [width, height]: [u32; 2],
    backends: engine_desktop::WgpuBackends,
) -> Result<Offscreen> {
    let frame = runtime.extract_scene_frame()?;
    let requirements = runtime
        .app_mut()
        .world_mut()
        .remove_resource::<GpuRequirements>()
        .unwrap_or_default();
    let features = runtime
        .app_mut()
        .world_mut()
        .remove_resource::<PipelineFeatures>()
        .unwrap_or_default();
    let dlss = runtime
        .app_mut()
        .world_mut()
        .remove_resource::<DlssConfig>()
        .unwrap_or_default();
    let request = DlssRequest::for_frame(&frame, &dlss);
    let options = WgpuOptions {
        backends,
        requirements,
        ..Default::default()
    };
    let open = async |instance: engine_desktop::wgpu::Instance| -> engine_desktop::Result<_> {
        let mut options = options.clone();
        let ray_tracing =
            engine_desktop::prepare_ray_tracing(&instance, None, &mut options, &frame).await;
        let (gpu, upscaler) =
            engine_desktop::request_upscaler_gpu(instance, None, &options, &dlss, request).await?;
        Ok((gpu, (upscaler, ray_tracing)))
    };
    let (gpu, (upscaler, ray_tracing)) = pollster::block_on(GpuContext::open_with(&options, open))
        .map_err(|error| {
            engine_project::Error::new(
                "render.gpu.unavailable",
                format!("No usable GPU adapter for an offscreen render: {error:#}"),
            )
        })?;
    let info = gpu.adapter.get_info();
    let adapter = json!({
        "name": info.name,
        "backend": format!("{:?}", info.backend),
        "device_type": format!("{:?}", info.device_type),
        "dx12_shader_compiler": gpu.dx12_compiler().map(ToString::to_string),
    });
    let target = OffscreenTarget::new(&gpu, width, height)?;
    let mut renderer =
        GpuRenderer::with_upscaler_device(gpu, target.info, RenderLimits::default(), upscaler)?;
    renderer.set_features(features)?;
    renderer.note_ray_tracing_request(ray_tracing);
    Ok(Offscreen {
        renderer,
        target,
        adapter,
    })
}

/// Renders the final frame, writes it (and any generated frames) as PNG files and
/// returns the `screenshot` object.
fn render(
    runtime: &mut Runtime,
    arguments: &RunArguments,
    path: &Path,
    backends: engine_desktop::WgpuBackends,
    simulated: Simulated,
) -> Result<Value> {
    let [width, height] = arguments.screenshot_size;
    let Offscreen {
        mut renderer,
        target,
        adapter,
    } = open_offscreen(runtime, [width, height], backends)?;
    // Readiness is now established; use the GPU text route for the final image.
    let frame = runtime.extract_scene_frame()?;
    if let Some(previous) = &simulated.previous_frame {
        // The old 3D source advances history once. Its discarded presentation
        // uses the coherent current UI snapshot, prepared above, rather than
        // mixing pre-readiness coverage text with current SDF glyphs.
        let mut warm_up = previous.clone();
        warm_up.sprites = frame.sprites.clone();
        warm_up.materials2d = frame.materials2d.clone();
        renderer.render_scene(&warm_up, &target.view, Some(runtime.app().render_world()))?;
    }
    renderer.render_scene(&frame, &target.view, Some(runtime.app().render_world()))?;
    publish_status(runtime.app_mut().world_mut(), &renderer);
    // Generated frames before the final real frame, as sibling PNGs.
    let generated = write_generated(&renderer, path)?;
    let pixels = target.read_rgba(&renderer.gpu)?;
    let png = encode_png(&pixels, width, height)?;
    std::fs::write(path, &png)?;
    Ok(json!({"width": width, "height": height, "bytes": png.len(),
        "path": path, "adapter": adapter, "ticks": simulated.ticks, "generated_frames": generated}))
}

/// Copies what the renderer did into the world's control resources.
fn publish_status(world: &mut World, renderer: &GpuRenderer) {
    if let Some(mut control) = world.get_resource_mut::<UpscalerControl>() {
        control.status = renderer.upscaler_status().clone();
    }
    if let Some(mut control) = world.get_resource_mut::<FrameGenerationControl>() {
        control.status = renderer.frame_generation_status().clone();
    }
    if let Some(mut control) = world.get_resource_mut::<RenderPipelineControl>() {
        control.status = renderer.pipeline_status().clone();
    }
    if let Some(mut control) = world.get_resource_mut::<engine_project::lights::LightingControl>() {
        control.status = renderer.lighting_status().clone();
    }
    if let Some(mut control) = world.get_resource_mut::<engine_project::post::PostControl>() {
        control.status = renderer.post_status().clone();
    }
    if let Some(mut control) =
        world.get_resource_mut::<engine_project::raytracing::RayTracingControl>()
    {
        control.status = renderer.ray_tracing_status().cloned();
    }
}

fn write_generated(renderer: &GpuRenderer, path: &Path) -> Result<Vec<Value>> {
    let mut generated = Vec::new();
    for (index, captured) in renderer
        .capture_generated()?
        .into_iter()
        .filter(|f| f.generated)
        .enumerate()
    {
        let png = encode_png(&captured.rgba8, captured.width, captured.height)?;
        let generated_path = path.with_file_name(format!(
            "{}-generated-{}.png",
            path.file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("screenshot"),
            index + 1
        ));
        std::fs::write(&generated_path, &png)?;
        generated.push(json!({"path": generated_path, "width": captured.width,
            "height": captured.height, "bytes": png.len()}));
    }
    Ok(generated)
}

fn encode_png(rgba8: &[u8], width: u32, height: u32) -> Result<Vec<u8>> {
    let mut png = Vec::new();
    image::codecs::png::PngEncoder::new(&mut png).write_image(
        rgba8,
        width,
        height,
        image::ExtendedColorType::Rgba8,
    )?;
    Ok(png)
}
