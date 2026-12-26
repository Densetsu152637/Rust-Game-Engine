//! The feature reads the same snapshot through encode on a GPU and directly
//! from the render world during the deterministic CPU replay.
use super::{FrameHistory, InterpolatePosition, InterpolationPaused};
use crate::{FramePacer, GpuContext, GpuRenderer, OffscreenTarget, RenderLimits};
use bevy_ecs::prelude::{Entity, World};
use engine_project::{
    Project, Runtime, Transform, rendering3d::SceneRenderFrame, runtime::AuthoredId,
};
use engine_render_pipeline::{
    BoxResult, FeatureContext, FeatureDescriptor, PipelineFeature, PresentationInterpolation, Stage,
};
use std::sync::{Arc, Mutex};

#[derive(Default, Clone)]
struct Conveyor(Arc<Mutex<Vec<f32>>>);

impl Conveyor {
    fn draw(&self, motion: &PresentationInterpolation) {
        let sample = motion.positions["floor"];
        let x = sample.current[0];
        let x = sample
            .previous
            .map_or(x, |old| old[0] + (x - old[0]) * motion.fraction);
        self.0.lock().unwrap().push(x);
    }
}

impl PipelineFeature for Conveyor {
    fn descriptor(&self) -> FeatureDescriptor {
        FeatureDescriptor::new("test.conveyor", Stage::Overlay)
    }

    fn encode(&mut self, ctx: &mut FeatureContext<'_>) -> BoxResult<()> {
        self.draw(ctx.interpolation().expect("desktop motion snapshot"));
        Ok(())
    }
}

fn fixture() -> (Runtime, Entity) {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../examples/pbr-shadows/project.json");
    let mut runtime = Runtime::new(Project::load(path).unwrap()).unwrap();
    let floor = runtime.entity("floor").unwrap();
    runtime
        .app_mut()
        .world_mut()
        .entity_mut(floor)
        .insert(InterpolatePosition::default());
    (runtime, floor)
}

fn record(history: &mut FrameHistory, runtime: &Runtime) {
    history
        .record(
            runtime.extract_scene_sprites().unwrap(),
            runtime.scene_revision(),
            runtime.app().world(),
        )
        .unwrap();
}

fn floor_x(scene: &SceneRenderFrame) -> f32 {
    let floor = scene.meshes.iter().find(|m| m.id == "floor").unwrap();
    floor.model[3][0]
}

#[test]
fn conveyor_tracks_the_mesh_at_30_hz_across_144_redraws() {
    let (mut runtime, floor) = fixture();
    let mut history = FrameHistory::default();
    let mut pacer = FramePacer::new(1.0 / 30.0);
    let feature = Conveyor::default();
    let mut tick = 0;
    record(&mut history, &runtime);
    for redraw in 1..=144 {
        let step = pacer.advance(1.0 / 144.0);
        for _ in 0..step.ticks {
            tick += 1;
            let world = runtime.app_mut().world_mut();
            world.get_mut::<Transform>(floor).unwrap().position[0] = tick as f32 / 16.0;
            runtime.tick(1.0 / 30.0, Default::default()).unwrap();
            record(&mut history, &runtime);
        }
        let mut scene = runtime.extract_scene_frame().unwrap();
        let world = runtime.app_mut().render_world_mut();
        history.present(&mut scene, step.alpha, world);
        let motion = world.resource::<PresentationInterpolation>();
        feature.draw(motion);
        let expected = (redraw as f32 * 30.0 / 144.0 - 1.0).max(0.0) / 16.0;
        assert!((floor_x(&scene) - expected).abs() < 1e-6);
        let drawn = *feature.0.lock().unwrap().last().unwrap();
        assert!((drawn - expected).abs() < 1e-6);
        assert_eq!(motion.positions["floor"].current[0], tick as f32 / 16.0);
    }
    assert_eq!(tick, 30);
    runtime.stop().unwrap();
}

#[test]
fn conveyor_discards_invalid_tick_pairs() {
    let (mut runtime, floor) = fixture();
    let mut history = FrameHistory::default();
    let mut scene = runtime.extract_scene_frame().unwrap();
    let mut render = World::new();
    let mut sample = |runtime: &Runtime| {
        record(&mut history, runtime);
        history.present(&mut scene, 0.25, &mut render);
        let motion = render.resource::<PresentationInterpolation>();
        let pair = motion.positions["floor"];
        if pair.previous.is_none() {
            assert_eq!(floor_x(&scene), pair.current[0]);
        }
        pair.previous
    };
    assert_eq!(sample(&runtime), None);
    assert!(sample(&runtime).is_some());
    let world = runtime.app_mut().world_mut();
    world.get_mut::<Transform>(floor).unwrap().position[0] = 10000.0;
    assert_eq!(sample(&runtime), None);
    let world = runtime.app_mut().world_mut();
    world.get_mut::<Transform>(floor).unwrap().position[0] += 0.25;
    let mut track = world.get_mut::<InterpolatePosition>(floor).unwrap();
    track.revision += 1;
    assert_eq!(sample(&runtime), None);
    let world = runtime.app_mut().world_mut();
    world.insert_resource(InterpolationPaused);
    assert_eq!(sample(&runtime), None);
    let world = runtime.app_mut().world_mut();
    world.remove_resource::<InterpolationPaused>();
    assert_eq!(sample(&runtime), None);
    assert!(sample(&runtime).is_some());
    replace_floor(runtime.app_mut().world_mut(), floor);
    assert_eq!(sample(&runtime), None);
}

fn replace_floor(world: &mut World, floor: Entity) {
    world.despawn(floor);
    let replacement = world.spawn((
        AuthoredId {
            id: "floor".to_owned(),
            name: "Replacement".to_owned(),
        },
        Transform {
            position: [10000.5, 0.0, 0.0],
            ..Default::default()
        },
        InterpolatePosition { revision: 1 },
    ));
    assert_ne!(replacement.id(), floor);
}

#[test]
#[ignore = "requires a native GPU adapter"]
fn conveyor_encode_receives_both_ticks_and_the_redraw_fraction() -> anyhow::Result<()> {
    let (mut runtime, floor) = fixture();
    let mut history = FrameHistory::default();
    record(&mut history, &runtime);
    let world = runtime.app_mut().world_mut();
    world.get_mut::<Transform>(floor).unwrap().position[0] = 1.0;
    record(&mut history, &runtime);
    let mut scene = runtime.extract_scene_frame()?;
    let world = runtime.app_mut().render_world_mut();
    history.present(&mut scene, 0.25, world);
    let gpu = pollster::block_on(GpuContext::headless())?;
    let target = OffscreenTarget::new(&gpu, 64, 64)?;
    let mut renderer = GpuRenderer::new(gpu, target.info, RenderLimits::default())?;
    let feature = Conveyor::default();
    renderer.pipeline()?.register(feature.clone())?;
    renderer.render_scene(&scene, &target.view, Some(world))?;
    assert_eq!(floor_x(&scene), 0.25);
    assert_eq!(*feature.0.lock().unwrap(), [0.25]);
    Ok(())
}
