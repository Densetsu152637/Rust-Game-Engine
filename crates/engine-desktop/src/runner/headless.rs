//! The headless loop: fixed ticks with offline audio and no window or GPU.
use super::{
    FIXED_DELTA, RunOptions, RunReport,
    shutdown::{ServiceSet, combine, stop_requested},
};
use crate::PipelineFeatures;
use anyhow::Result;
use engine_audio::AudioEngine;
use engine_project::{EventTrace, Runtime, input::merge_input, rendering3d::RenderPipelineControl};
use std::collections::BTreeSet;

pub(super) fn run_headless(
    mut runtime: Runtime,
    options: RunOptions,
    mut audio: AudioEngine,
    mut services: ServiceSet,
) -> Result<RunReport> {
    let mut previous = BTreeSet::new();
    let mut ticks = 0;
    let mut event_trace = EventTrace::default();
    let mut audio_frame = [0.0_f32; 1600]; // 48,000 / 60 frames, stereo.
    let result = (|| -> Result<()> {
        for tick in 0..options.ticks {
            if stop_requested(&runtime, &options) {
                break;
            }
            let actions = options.inputs.get(&tick).cloned().unwrap_or_default();
            let input = merge_input(&Default::default(), &actions, &mut previous);
            runtime.enqueue_scheduled_events(&options.events, tick)?;
            for service in &mut services.0 {
                service.before_tick(&mut runtime, tick);
            }
            runtime.tick(FIXED_DELTA as f32, input)?;
            event_trace.capture(&runtime, tick);
            audio.mix(&mut audio_frame)?;
            ticks += 1;
        }
        publish_preview_status(&mut runtime)
    })();
    let acoustics = runtime.acoustics_status();
    let cleanup = runtime.stop().map_err(anyhow::Error::from);
    audio.shutdown();
    services.finish();
    combine(result, cleanup)?;
    Ok(RunReport {
        event_trace,
        profile: runtime.app().profile(),
        ticks,
        fixed_delta: FIXED_DELTA,
        scene: {
            let mut scene = runtime.try_snapshot()?;
            scene.acoustics = acoustics;
            scene
        },
        presented_frames: 0,
    })
}

/// Publish the render feature state a renderer would resolve for the active
/// camera; headless runs never render, so the state stays `not_rendered`.
fn publish_preview_status(runtime: &mut Runtime) -> Result<()> {
    let Some(requested) = runtime.render_pipeline_status() else {
        return Ok(());
    };
    let world = runtime.app_mut().world_mut();
    let status = crate::preview_pipeline_status(
        world.get_resource::<PipelineFeatures>(),
        &requested.overrides,
    )?;
    if let Some(mut control) = world.get_resource_mut::<RenderPipelineControl>() {
        control.status = status;
    }
    Ok(())
}
