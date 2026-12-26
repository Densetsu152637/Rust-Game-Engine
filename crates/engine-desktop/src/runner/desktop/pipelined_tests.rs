//! The redraw path of a pipelined run against a presenter without a GPU: the real runtime,
//! tick and hand-off code on two real threads, without winit.
use super::{DesktopRunner, FrameStep, Host, RunOptions, RunReport, host::PipelinedHost};
use crate::{
    FIXED_DELTA, FramePacer, WgpuBackends,
    runner::{
        RenderThreadError,
        render_thread::{Limits, Presented, Presenter, RenderThread},
        shutdown::ServiceSet,
        start_runtime,
        timing::PresentEnd,
    },
};
use anyhow::{Result, ensure};
use engine_core::{RuntimeControl, Stage, Time, bevy_ecs::prelude::*};
use engine_project::{
    ActionFrame, EventBinding, EventBindings, EventSchedule, HostService, Project, Runtime,
    ScheduledEvent, Transform,
    particles::ParticleFrame,
    register_event_handler,
    rendering3d::SceneRenderFrame,
    ui_tree::{UiGpuFeature, UiGpuQueue},
};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{
        Arc, Condvar, Mutex,
        mpsc::{Sender, channel},
    },
    time::{Duration, Instant},
};

/// Turns a hang into a failure; no passing test waits this long.
const PATIENCE: Duration = Duration::from_secs(10);
/// A wait of this length would be noticed.
const LONG: Duration = Duration::from_secs(3600);
const GENEROUS: Limits = Limits {
    start: LONG,
    packet: LONG,
    finish: LONG,
};

/// What both threads did.
#[derive(Default)]
struct Events {
    /// Simulation updates run.
    updates: u64,
    /// Tick and extracted marker of every Render stage run.
    rendered: Vec<(u64, u64)>,
    /// Tick of every particle step.
    particles: Vec<u64>,
    /// Horizontal position of the sprite in every presented scene.
    drawn: Vec<f32>,
    modes: Vec<crate::PresentModeSetting>,
    resizes: Vec<[u32; 2]>,
    /// The end of presents, and the steps of ending a run.
    steps: Vec<&'static str>,
}

#[derive(Resource, Clone, Default)]
struct Trace(Arc<(Mutex<Events>, Condvar)>);

impl Trace {
    fn edit<T>(&self, edit: impl FnOnce(&mut Events) -> T) -> T {
        let result = edit(&mut self.0.0.lock().unwrap());
        self.0.1.notify_all();
        result
    }
    fn step(&self, step: &'static str) {
        self.edit(|events| events.steps.push(step));
    }
    /// Whether `reached` came true in time.
    fn wait_until(&self, reached: impl Fn(&Events) -> bool) -> bool {
        let events = self.0.0.lock().unwrap();
        let (_events, timeout) = self
            .0
            .1
            .wait_timeout_while(events, PATIENCE, |events| !reached(events))
            .unwrap();
        !timeout.timed_out()
    }
    fn steps(&self) -> Vec<&'static str> {
        self.edit(|events| events.steps.clone())
    }
}

type Present = Box<dyn FnMut(&World) -> Result<Presented>>;

struct Fake {
    trace: Trace,
    present: Present,
    finish: Box<dyn FnMut()>,
}

impl Presenter for Fake {
    fn replace_surface(&mut self, _: wgpu::Surface<'static>) -> Result<()> {
        unreachable!("no window, so no surface")
    }
    fn resize(&mut self, width: u32, height: u32) -> Result<()> {
        self.trace
            .edit(|events| events.resizes.push([width, height]));
        Ok(())
    }
    fn advance_particles(&mut self, frame: &ParticleFrame) -> Result<()> {
        self.trace.edit(|events| events.particles.push(frame.tick));
        Ok(())
    }
    fn reset_history(&mut self) {}
    fn present(
        &mut self,
        scene: &SceneRenderFrame,
        world: Option<&World>,
        mode: crate::PresentModeSetting,
        _: Option<u64>,
    ) -> Result<Presented> {
        self.trace.edit(|events| events.modes.push(mode));
        let world = world.expect("a drawn frame has its render world");
        let draws = &scene.sprites.draws;
        let sprite = draws.iter().find(|draw| draw.id == "sprite:sprite");
        if let Some((draw, motion)) = sprite.and_then(|draw| Some((draw, draw.motion?))) {
            let x = motion.position[0] + draw.offset[0];
            self.trace.edit(|events| events.drawn.push(x));
        }
        let presented = (self.present)(world)?;
        self.trace.step("presented");
        Ok(presented)
    }
    fn finish(&mut self) -> Result<Option<PresentEnd>> {
        (self.finish)();
        self.trace.step("gpu idle");
        Ok(None)
    }
}

impl Drop for Fake {
    fn drop(&mut self) {
        // Also while unwinding, so a poisoned lock must not panic again.
        if let Ok(mut events) = self.trace.0.0.lock() {
            events.steps.push("renderer dropped");
        }
        self.trace.0.1.notify_all();
    }
}

fn shown() -> Result<Presented> {
    Ok(Presented {
        shown: true,
        ..Presented::default()
    })
}

/// The simulation state the tests compare.
#[derive(Resource, Clone, Debug, Default, PartialEq)]
struct State(u64);

/// Extracted into the render world.
#[derive(Component, Clone)]
struct Marker(u64);

fn simulate(
    time: Res<Time>,
    input: Res<ActionFrame>,
    trace: Res<Trace>,
    mut state: ResMut<State>,
    mut markers: Query<&mut Marker>,
) {
    let mixed = time.tick ^ (u64::from(time.dt.to_bits()) << 8) ^ time.elapsed.to_bits();
    let pressed = u64::from(input.held("right"));
    state.0 = (state.0.rotate_left(7) ^ mixed)
        .wrapping_mul(0x100_0000_01b3)
        .wrapping_add(pressed);
    for mut marker in &mut markers {
        marker.0 = time.tick * 10;
    }
    trace.edit(|events| events.updates += 1);
}

fn draw(time: Res<Time>, markers: Query<&Marker>, trace: Res<Trace>) {
    let marker = markers.iter().map(|marker| marker.0).sum();
    trace.edit(|events| events.rendered.push((time.tick, marker)));
}

fn note_shutdown(trace: Res<Trace>) {
    trace.step("shutdown");
}

struct Service(Trace);

impl HostService for Service {
    fn name(&self) -> &str {
        "trace"
    }
    fn after_gpu_idle(&mut self) {
        self.0.step("services");
    }
}

/// A started runner without a window. `configure` runs before the start.
fn runner(
    ticks: u64,
    trace: &Trace,
    configure: impl FnOnce(&mut Runtime, &mut RunOptions),
) -> DesktopRunner {
    let project =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/assets/project.json");
    let mut runtime = Runtime::new(Project::load(project).unwrap()).unwrap();
    let right = BTreeSet::from(["right".to_owned()]);
    let mut options = RunOptions {
        // No audio device; the loop under test does not read it.
        headless: true,
        ticks,
        inputs: BTreeMap::from([(1, right.clone()), (3, right)]),
        ..Default::default()
    };
    let app = runtime.app_mut();
    app.extract_component::<Marker>();
    app.world_mut().spawn(Marker(0));
    app.world_mut().init_resource::<State>();
    app.world_mut().insert_resource(trace.clone());
    app.render_world_mut().insert_resource(trace.clone());
    app.schedule_mut(Stage::Update).add_systems(simulate);
    app.schedule_mut(Stage::Render).add_systems(draw);
    app.schedule_mut(Stage::Shutdown).add_systems(note_shutdown);
    configure(&mut runtime, &mut options);
    let (audio, mapper) = start_runtime(&mut runtime, &options).unwrap();
    let services = ServiceSet(vec![Box::new(Service(trace.clone()))]);
    DesktopRunner::new(
        runtime,
        options,
        WgpuBackends::Primary,
        services,
        audio,
        mapper,
    )
}

/// Present on a render thread whose presents run `present`, and whose end runs `finish`.
fn attach(
    runner: &mut DesktopRunner,
    trace: &Trace,
    limits: Limits,
    present: impl FnMut(&World) -> Result<Presented> + Send + 'static,
    finish: impl FnMut() + Send + 'static,
) {
    let trace = trace.clone();
    let thread = RenderThread::start(limits, move || {
        Ok(Fake {
            trace,
            present: Box::new(present),
            finish: Box::new(finish),
        })
    })
    .unwrap();
    // The option is off by default; a run with a render thread has it on.
    runner.options.pipelined = true;
    runner.surface = Some(Host::Pipelined(Box::new(PipelinedHost::new(thread))));
}

/// A redraw that runs `ticks` ticks, in place without a render thread.
fn redraw(runner: &mut DesktopRunner, ticks: u32) -> Result<bool> {
    redraw_step(
        runner,
        FrameStep {
            ticks,
            alpha: 0.25,
            dropped: 0.0,
        },
    )
}

fn redraw_step(runner: &mut DesktopRunner, step: FrameStep) -> Result<bool> {
    runner.last_frame = Instant::now();
    if runner.surface.is_some() {
        runner.advance_pipelined(640, 360, step)
    } else {
        runner.advance_in_place(640, 360, step)
    }
}

/// End the run as the event loop does after `error`.
fn end_with(mut runner: DesktopRunner, error: anyhow::Error) -> anyhow::Error {
    runner.error = Some(error);
    runner.finish(Ok(())).err().expect("the run failed")
}

fn state(runner: &DesktopRunner) -> String {
    let state = runner.runtime.app().world().resource::<State>();
    let snapshot = runner.runtime.try_snapshot().unwrap();
    format!("{state:?} {}", serde_json::to_string(&snapshot).unwrap())
}

/// The state after every redraw of `steps`, and the report.
fn run(steps: &[u32], pipelined: bool) -> (Vec<String>, RunReport, Trace) {
    let trace = Trace::default();
    let total: u64 = steps.iter().copied().map(u64::from).sum();
    let mut runner = runner(total, &trace, |_, _| {});
    if pipelined {
        attach(&mut runner, &trace, GENEROUS, |_| shown(), || {});
    }
    let mut states = Vec::new();
    for (index, &ticks) in steps.iter().enumerate() {
        let done = redraw(&mut runner, ticks).unwrap();
        assert_eq!(done, index + 1 == steps.len());
        states.push(state(&runner));
    }
    (states, runner.finish(Ok(())).unwrap(), trace)
}

#[test]
fn ultrawide_resize_remaps_hud_without_clamping_world_picks() {
    let mut runner = runner(3, &Trace::default(), |_, _| {});
    runner.pointer.current = true;
    runner.pointer.position = [1280.0, 540.0];
    runner.tick(2560, 1080).unwrap();
    let input = runner.runtime.app().world().resource::<ActionFrame>();
    assert_eq!(input.pointer, [160.0, 90.0]);
    let pick = input.pointer_3d.unwrap();
    assert_eq!(pick.position, [1280.0, 540.0]);
    assert_eq!(pick.size, [2560, 1080]);

    runner.tick(3440, 1440).unwrap();
    let input = runner.runtime.app().world().resource::<ActionFrame>();
    assert_eq!(input.pointer, [105.0, 67.5]);
    let pick = input.pointer_3d.unwrap();
    assert_eq!(pick.position, [1280.0, 540.0]);
    assert_eq!(pick.size, [3440, 1440]);

    runner.pointer.position = [3439.0, 1439.0];
    runner.tick(3440, 1440).unwrap();
    let input = runner.runtime.app().world().resource::<ActionFrame>();
    assert!(input.pointer[0] > 320.0);
    assert_eq!(input.pointer_3d.unwrap().position, [3439.0, 1439.0]);
    runner.finish(Ok(())).unwrap();
}

#[test]
fn gameplay_gets_both_pointer_spaces_after_a_resize() {
    use crate::input::window_input;
    use winit::dpi::PhysicalPosition;
    use winit::event::{DeviceId, WindowEvent};

    let mut runner = runner(4, &Trace::default(), |_, _| {});
    runner.tick(960, 540).unwrap();
    let input = runner.runtime.app().world().resource::<ActionFrame>();
    assert_eq!(input.pointer, [0.0; 2]);
    assert!(input.pointer_3d.is_none());

    let device_id = DeviceId::dummy();
    let moved = WindowEvent::CursorMoved {
        device_id,
        position: PhysicalPosition::new(140.0, 140.0),
    };
    window_input(&mut runner.raw, &moved, &mut runner.pointer);
    // At 3x the 320x180 camera leaves 20 pixels on the left and 80 above.
    runner.tick(1000, 700).unwrap();
    let input = runner.runtime.app().world().resource::<ActionFrame>();
    assert_eq!(input.pointer, [40.0, 20.0]);
    let pointer = input.pointer_3d.unwrap();
    assert_eq!(pointer.position, [120.0, 60.0]);
    assert_eq!(pointer.size, [960, 540]);

    // A half-scale fit changes both spaces without another cursor event.
    runner.tick(160, 200).unwrap();
    let input = runner.runtime.app().world().resource::<ActionFrame>();
    assert_eq!(input.pointer, [280.0, 170.0]);
    let pointer = input.pointer_3d.unwrap();
    assert_eq!(pointer.position, [140.0, 85.0]);
    assert_eq!(pointer.size, [160, 90]);

    let left = WindowEvent::CursorLeft { device_id };
    window_input(&mut runner.raw, &left, &mut runner.pointer);
    runner.tick(160, 200).unwrap();
    let input = runner.runtime.app().world().resource::<ActionFrame>();
    assert_eq!(input.pointer, [280.0, 170.0]);
    assert!(input.pointer_3d.is_none());
    runner.finish(Ok(())).unwrap();
}

#[test]
fn pipelining_does_not_change_the_simulation() {
    let steps = [1, 0, 3, 1, 0, 0, 2, 5, 1];
    let (in_place, expected, _) = run(&steps, false);
    let (pipelined, report, trace) = run(&steps, true);
    assert_eq!(pipelined, in_place);
    assert_eq!(report.ticks, expected.ticks);
    let json = |report: &RunReport| {
        let scene = serde_json::to_value(&report.scene).unwrap();
        let events = serde_json::to_value(&report.event_trace).unwrap();
        (scene, events)
    };
    assert_eq!(json(&report), json(&expected));
    assert_eq!(report.presented_frames, steps.len() as u64);
    // One Render stage and one particle step per tick, in order, with that tick's data,
    // whether the redraw ran 0, 1 or more ticks.
    trace.edit(|events| {
        let ticks: Vec<u64> = (1..=report.ticks).collect();
        let rendered: Vec<_> = ticks.iter().map(|tick| (*tick, tick * 10)).collect();
        assert_eq!(events.rendered, rendered);
        assert_eq!(events.particles, ticks);
    });
}

#[test]
fn motion_advances_evenly_when_only_every_second_redraw_runs_a_tick() {
    let trace = Trace::default();
    let mut runner = runner(100, &trace, |_, _| {});
    let sprite = runner.runtime.entity("sprite").unwrap();
    // Each presentation takes longer than a tick, so a blend factor that read the clock after
    // the sync wait would run ahead of one that did not.
    let present = |_: &World| {
        std::thread::sleep(Duration::from_millis(30));
        shown()
    };
    attach(&mut runner, &trace, GENEROUS, present, || {});
    // A 120 Hz display.
    let mut pacer = FramePacer::new(FIXED_DELTA);
    let mut ticks = Vec::new();
    for _ in 0..10 {
        let step = pacer.advance(FIXED_DELTA / 2.0);
        ticks.push(step.ticks);
        if step.ticks > 0 {
            // One unit per tick, so a position is the simulation time that is drawn.
            let x = (runner.ticks + 1) as f32;
            let world = runner.runtime.app_mut().world_mut();
            world.get_mut::<Transform>(sprite).unwrap().position[0] = x;
        }
        assert!(!redraw_step(&mut runner, step).unwrap());
    }
    assert_eq!(ticks, [0, 1, 0, 1, 0, 1, 0, 1, 0, 1]);
    runner.finish(Ok(())).unwrap();
    let drawn = trace.edit(|events| events.drawn.clone());
    // Nothing is drawn before tick 1, and nothing blends before tick 2.
    assert_eq!(drawn, [1.0, 1.0, 1.0, 1.5, 2.0, 2.5, 3.0, 3.5, 4.0]);
}

#[test]
fn a_presentation_keeps_its_own_ui_frame_and_overlaps_the_next_update() {
    // Ticks per redraw. A redraw without a tick has nothing to overlap, but its extraction
    // must wait as well.
    const STEPS: [u32; 9] = [1, 1, 0, 1, 0, 0, 1, 1, 1];
    /// How long a presentation watches for a frame that was published too early.
    const WATCH: Duration = Duration::from_millis(50);
    let trace = Trace::default();
    let total: u64 = STEPS.iter().copied().map(u64::from).sum();
    let mut runner = runner(total, &trace, |_, _| {});
    let queue = runner
        .runtime
        .app()
        .world()
        .resource::<UiGpuQueue>()
        .clone();
    queue.mark_registered(UiGpuFeature::SdfText);
    let frames = Arc::new(Mutex::new(Vec::new()));
    let (seen, updates, shared) = (frames.clone(), trace.clone(), queue.clone());
    let mut following = STEPS.into_iter().skip(1);
    attach(
        &mut runner,
        &trace,
        GENEROUS,
        move |world| {
            let tick = world.resource::<Time>().tick;
            let frame = shared.frame();
            // Before a redraw with a tick, the presentation ends only once that tick's update
            // ran. A main thread that waited before the update would never get there.
            ensure!(
                following.next().unwrap_or(0) == 0
                    || updates.wait_until(|events| events.updates > tick),
                "tick {} did not start while frame {tick} was presented",
                tick + 1
            );
            let watched = Instant::now();
            while watched.elapsed() < WATCH {
                ensure!(
                    Arc::ptr_eq(&frame, &shared.frame()),
                    "the next frame's UI was published while tick {tick} was presented"
                );
                std::thread::sleep(Duration::from_millis(1));
            }
            seen.lock().unwrap().push(frame);
            shown()
        },
        || {},
    );
    // The UI frame of each scene, as published when the scene was sent.
    let mut sent = Vec::new();
    for (index, &ticks) in STEPS.iter().enumerate() {
        let done = redraw(&mut runner, ticks).unwrap();
        assert_eq!(done, index + 1 == STEPS.len());
        sent.push(queue.frame());
    }
    let report = runner.finish(Ok(())).unwrap();
    assert_eq!(report.presented_frames, STEPS.len() as u64);
    // Every scene was presented with its own UI frame.
    let frames = frames.lock().unwrap();
    assert_eq!(frames.len(), sent.len());
    assert!(
        frames
            .iter()
            .zip(&sent)
            .all(|(seen, sent)| Arc::ptr_eq(seen, sent))
    );
    assert!(
        frames
            .windows(2)
            .all(|pair| !Arc::ptr_eq(&pair[0], &pair[1]))
    );
}

#[test]
fn a_stop_from_the_render_stage_ends_the_run_at_the_next_sync_point() {
    // The redraw after the stop runs a tick, or none.
    for (ticks, simulated) in [(1, 4), (0, 3)] {
        let trace = Trace::default();
        let mut runner = runner(100, &trace, |runtime, _| {
            runtime.app_mut().schedule_mut(Stage::Render).add_systems(
                |time: Res<Time>, mut control: ResMut<RuntimeControl>| {
                    if time.tick == 3 {
                        control.request_stop();
                    }
                },
            );
        });
        attach(&mut runner, &trace, GENEROUS, |_| shown(), || {});
        for _ in 0..3 {
            assert!(!redraw(&mut runner, 1).unwrap());
        }
        assert!(redraw(&mut runner, ticks).unwrap());
        let report = runner.finish(Ok(())).unwrap();
        assert_eq!(report.ticks, simulated);
        assert_eq!(report.presented_frames, 3, "nothing is presented after it");
        let shutdowns = trace.steps().iter().filter(|s| **s == "shutdown").count();
        assert_eq!(shutdowns, 1);
    }
}

#[test]
fn a_stop_from_update_shuts_down_after_the_frame_in_flight() {
    let trace = Trace::default();
    let mut runner = runner(100, &trace, |runtime, _| {
        runtime.app_mut().schedule_mut(Stage::Update).add_systems(
            |time: Res<Time>, mut control: ResMut<RuntimeControl>| {
                if time.tick == 2 {
                    control.request_stop();
                }
            },
        );
    });
    let updates = trace.clone();
    let present = move |_: &World| {
        ensure!(
            updates.wait_until(|events| events.updates > 1),
            "tick 2 did not start while frame 1 was presented"
        );
        // Time for a Shutdown stage that does not wait to run beside this presentation.
        std::thread::sleep(Duration::from_millis(100));
        shown()
    };
    attach(&mut runner, &trace, GENEROUS, present, || {});
    assert!(!redraw(&mut runner, 1).unwrap());
    assert!(redraw(&mut runner, 1).unwrap());
    let report = runner.finish(Ok(())).unwrap();
    assert_eq!((report.ticks, report.presented_frames), (2, 1));
    assert_eq!(
        trace.steps(),
        [
            "presented",
            "shutdown",
            "gpu idle",
            "renderer dropped",
            "services"
        ]
    );
    // The job of tick 1 came back; tick 2 was not extracted.
    trace.edit(|events| assert_eq!(events.rendered, [(1, 10)]));
}

#[test]
fn a_failing_render_stage_ends_the_run_at_the_next_sync_point() {
    #[derive(Resource, Default)]
    struct Clash(u32);
    let trace = Trace::default();
    let mut runner = runner(100, &trace, |runtime, _| {
        let app = runtime.app_mut();
        app.render_world_mut().init_resource::<Clash>();
        // Two writers without an order: the schedule is invalid.
        app.schedule_mut(Stage::Render).add_systems((
            |mut clash: ResMut<Clash>| clash.0 += 1,
            |mut clash: ResMut<Clash>| clash.0 += 2,
        ));
    });
    attach(&mut runner, &trace, GENEROUS, |_| shown(), || {});
    assert!(!redraw(&mut runner, 1).unwrap());
    let error = redraw(&mut runner, 1).err().unwrap();
    assert!(error.to_string().contains("Render schedule"), "{error:#}");
    let error = end_with(runner, error);
    assert!(format!("{error:#}").contains("Render schedule"));
    // The failed stage was not presented.
    assert_eq!(
        trace.steps(),
        ["shutdown", "gpu idle", "renderer dropped", "services"]
    );
}

#[test]
fn a_presentation_error_ends_the_run_at_the_next_sync_point() {
    for ticks in [1, 0] {
        let trace = Trace::default();
        let mut runner = runner(100, &trace, |_, _| {});
        let mut frames = 0;
        let present = move |_: &World| {
            frames += 1;
            ensure!(frames < 2, "device lost");
            shown()
        };
        attach(&mut runner, &trace, GENEROUS, present, || {});
        assert!(!redraw(&mut runner, 1).unwrap());
        assert!(!redraw(&mut runner, 1).unwrap());
        let error = redraw(&mut runner, ticks).err().unwrap();
        assert_eq!(error.to_string(), "device lost");
        assert_eq!(end_with(runner, error).to_string(), "device lost");
        assert_eq!(
            trace.steps(),
            [
                "presented",
                "shutdown",
                "gpu idle",
                "renderer dropped",
                "services"
            ]
        );
    }
}

#[test]
fn a_panicking_render_system_ends_the_run_with_its_message() {
    let trace = Trace::default();
    let mut runner = runner(100, &trace, |runtime, _| {
        runtime
            .app_mut()
            .schedule_mut(Stage::Render)
            .add_systems(|time: Res<Time>| assert!(time.tick < 2, "render system failure"));
    });
    attach(&mut runner, &trace, GENEROUS, |_| shown(), || {});
    assert!(!redraw(&mut runner, 1).unwrap());
    assert!(!redraw(&mut runner, 1).unwrap());
    let error = redraw(&mut runner, 1).err().unwrap();
    assert!(matches!(
        error.downcast_ref(),
        Some(RenderThreadError::Panicked { .. })
    ));
    // The job is lost with the thread; the runtime still stops, once.
    let error = end_with(runner, error);
    assert!(error.downcast_ref::<RenderThreadError>().is_some());
    assert_eq!(
        trace.steps(),
        ["presented", "renderer dropped", "shutdown", "services"]
    );
}

/// A present or finish that blocks from its `from`-th call on, until the sender is dropped.
fn blocking(from: u32) -> (Sender<()>, impl FnMut() + Send + 'static) {
    let (release, held) = channel();
    let mut calls = 0;
    let block = move || {
        calls += 1;
        if calls >= from {
            let _ = held.recv();
        }
    };
    (release, block)
}

#[test]
fn a_render_thread_that_keeps_its_packet_ends_the_run_without_a_second_wait() {
    let trace = Trace::default();
    let mut runner = runner(100, &trace, |_, _| {});
    let (release, mut block) = blocking(2);
    let limits = Limits {
        packet: Duration::from_millis(100),
        ..GENEROUS
    };
    let present = move |_: &World| {
        block();
        shown()
    };
    attach(&mut runner, &trace, limits, present, || {});
    assert!(!redraw(&mut runner, 1).unwrap());
    assert!(!redraw(&mut runner, 1).unwrap());
    let error = redraw(&mut runner, 1).err().unwrap();
    // The other limits are an hour, so waiting or joining again would hang here.
    let error = end_with(runner, error);
    assert!(matches!(
        error.downcast_ref(),
        Some(RenderThreadError::Timeout { .. })
    ));
    assert_eq!(trace.steps(), ["presented", "shutdown", "services"]);
    // When its call returns after all, the thread drops what it kept and ends.
    drop(release);
    assert!(trace.wait_until(|events| events.steps.last() == Some(&"renderer dropped")));
}

#[test]
fn a_render_thread_that_never_reports_done_ends_the_run_with_the_timeout() {
    let trace = Trace::default();
    let mut runner = runner(1, &trace, |_, _| {});
    let (release, block) = blocking(1);
    let limits = Limits {
        finish: Duration::from_millis(100),
        ..GENEROUS
    };
    attach(&mut runner, &trace, limits, |_| shown(), block);
    assert!(redraw(&mut runner, 1).unwrap());
    let error = runner.finish(Ok(())).err().unwrap();
    assert!(matches!(
        error.downcast_ref(),
        Some(RenderThreadError::Timeout { .. })
    ));
    assert_eq!(trace.steps(), ["presented", "shutdown", "services"]);
    drop(release);
    assert!(trace.wait_until(|events| events.steps.last() == Some(&"renderer dropped")));
}

#[test]
fn ending_the_run_takes_back_the_frame_in_flight_before_the_runtime_stops() {
    let trace = Trace::default();
    let mut runner = runner(100, &trace, |_, _| {});
    let present = |_: &World| {
        // Still presenting when the main thread ends the run.
        std::thread::sleep(Duration::from_millis(100));
        shown()
    };
    attach(&mut runner, &trace, GENEROUS, present, || {});
    assert!(!redraw(&mut runner, 1).unwrap());
    // The window was closed: no further redraw.
    let report = runner.finish(Ok(())).unwrap();
    assert_eq!((report.ticks, report.presented_frames), (1, 1));
    assert_eq!(
        trace.steps(),
        [
            "presented",
            "shutdown",
            "gpu idle",
            "renderer dropped",
            "services"
        ]
    );
    trace.edit(|events| assert_eq!(events.rendered, [(1, 10)]));
}

#[test]
fn a_failing_update_ends_the_run_after_the_frame_in_flight() {
    let trace = Trace::default();
    let mut runner = runner(100, &trace, |runtime, options| {
        let entity = runtime.entity("sprite").unwrap();
        let binding = EventBinding {
            event: "test.fail".into(),
            handler: "fail".into(),
        };
        runtime
            .app_mut()
            .world_mut()
            .entity_mut(entity)
            .insert(EventBindings {
                bindings: vec![binding],
            });
        register_event_handler(runtime.app_mut(), "fail", |_, _, _| {
            Err(engine_project::Error::new(
                "test.fail",
                "the handler failed",
            ))
        })
        .unwrap();
        options.events = EventSchedule::new(vec![ScheduledEvent {
            tick: 1,
            name: "test.fail".into(),
            source: None,
            target: Some("sprite".into()),
            payload: 0.into(),
        }])
        .unwrap();
    });
    let present = |_: &World| {
        std::thread::sleep(Duration::from_millis(100));
        shown()
    };
    attach(&mut runner, &trace, GENEROUS, present, || {});
    assert!(!redraw(&mut runner, 1).unwrap());
    let error = redraw(&mut runner, 1).err().unwrap();
    assert!(
        format!("{error:#}").contains("the handler failed"),
        "{error:#}"
    );
    end_with(runner, error);
    // The runtime stopped only after the presentation had returned the render world.
    assert_eq!(
        trace.steps(),
        [
            "presented",
            "shutdown",
            "gpu idle",
            "renderer dropped",
            "services"
        ]
    );
}

#[test]
fn a_window_that_shows_nothing_still_renders_and_simulates_every_tick() {
    let trace = Trace::default();
    let mut runner = runner(7, &trace, |_, _| {});
    attach(&mut runner, &trace, GENEROUS, |_| shown(), || {});
    redraw(&mut runner, 1).unwrap();
    runner.occluded = true;
    redraw(&mut runner, 2).unwrap();
    redraw(&mut runner, 0).unwrap();
    assert!(!runner.present_skipped, "occlusion is its own flag");
    runner.occluded = false;
    // No tick ran since the job rendered in place: it is drawn, not rendered again.
    redraw(&mut runner, 0).unwrap();
    // Minimized: the size travels with the packet, and nothing is drawn.
    runner.surface.as_mut().unwrap().resize(0, 0).unwrap();
    redraw(&mut runner, 1).unwrap();
    assert!(runner.present_skipped);
    runner.surface.as_mut().unwrap().resize(8, 4).unwrap();
    redraw(&mut runner, 1).unwrap();
    assert!(redraw(&mut runner, 2).unwrap());
    assert!(!runner.present_skipped);
    let report = runner.finish(Ok(())).unwrap();
    assert_eq!(report.presented_frames, 4);
    trace.edit(|events| {
        let ticks: Vec<u64> = (1..=7).collect();
        assert_eq!(events.particles, ticks);
        let rendered: Vec<u64> = events.rendered.iter().map(|(tick, _)| *tick).collect();
        assert_eq!(rendered, ticks);
        assert_eq!(events.resizes, [[0, 0], [8, 4]]);
    });
}

#[test]
fn a_frame_drawn_before_the_first_tick_borrows_the_apps_render_world() {
    let trace = Trace::default();
    let mut runner = runner(2, &trace, |_, _| {});
    let present = |world: &World| {
        ensure!(world.contains_resource::<Trace>(), "an empty render world");
        shown()
    };
    attach(&mut runner, &trace, GENEROUS, present, || {});
    let frame = runner.runtime.extract_scene_frame().unwrap();
    runner.present_first_frame(frame.clone()).unwrap();
    assert_eq!(
        runner.presented_frames, 0,
        "the hidden frame is not counted"
    );
    runner.history.push(frame.sprites, 0);
    // The world came back: the first ticks extract into it and render from it.
    for ticks in [0, 1, 0, 1] {
        redraw(&mut runner, ticks).unwrap();
    }
    assert_eq!(runner.finish(Ok(())).unwrap().presented_frames, 4);
    trace.edit(|events| assert_eq!(events.rendered, [(1, 10), (2, 20)]));
}

#[test]
fn an_unshown_frame_stops_back_to_back_redraws_until_one_is_shown() {
    let trace = Trace::default();
    let mut runner = runner(4, &trace, |_, _| {});
    let mut frames = 0;
    let present = move |_: &World| {
        frames += 1;
        Ok(Presented {
            shown: frames != 2,
            surface_lost: frames == 2,
            ..Presented::default()
        })
    };
    attach(&mut runner, &trace, GENEROUS, present, || {});
    let mut skipped = Vec::new();
    for _ in 0..4 {
        redraw(&mut runner, 1).unwrap();
        skipped.push(runner.present_skipped);
    }
    // Each redraw learns about the frame before it.
    assert_eq!(skipped, [false, false, true, false]);
    assert_eq!(runner.finish(Ok(())).unwrap().presented_frames, 3);
}

#[test]
fn presentation_follows_the_game_setting_across_redraws() {
    use crate::PresentModeSetting::{Fifo, Immediate};

    let trace = Trace::default();
    let mut runner = runner(3, &trace, |_, _| {});
    attach(&mut runner, &trace, GENEROUS, |_| shown(), || {});
    redraw(&mut runner, 1).unwrap();
    let world = runner.runtime.app_mut().world_mut();
    world.insert_resource(Immediate);
    redraw(&mut runner, 1).unwrap();
    let world = runner.runtime.app_mut().world_mut();
    world.remove_resource::<crate::PresentModeSetting>();
    redraw(&mut runner, 1).unwrap();
    runner.finish(Ok(())).unwrap();
    trace.edit(|events| assert_eq!(events.modes, [Fifo, Immediate, Fifo]));
}

#[test]
fn custom_presenter_receives_fresh_fractions_on_the_held_job() {
    use engine_render_pipeline::PresentationInterpolation;

    let trace = Trace::default();
    let mut runner = runner(5, &trace, |_, _| {});
    let sprite = runner.runtime.entity("sprite").unwrap();
    let world = runner.runtime.app_mut().world_mut();
    world
        .entity_mut(sprite)
        .insert(crate::InterpolatePosition::default());
    let samples = Arc::new(Mutex::new(Vec::new()));
    let received = samples.clone();
    let present = move |world: &World| {
        let motion = world.resource::<PresentationInterpolation>();
        let pair = motion.positions["sprite"];
        let previous = pair.previous.map(|position| position[0]);
        let mut values = received.lock().unwrap();
        values.push((previous, pair.current[0], motion.fraction));
        shown()
    };
    attach(&mut runner, &trace, GENEROUS, present, || {});
    redraw(&mut runner, 1).unwrap();
    let world = runner.runtime.app_mut().world_mut();
    world.get_mut::<Transform>(sprite).unwrap().position[0] = 1.0;
    redraw(&mut runner, 1).unwrap();
    let step = FrameStep {
        ticks: 0,
        alpha: 0.75,
        dropped: 0.0,
    };
    redraw_step(&mut runner, step).unwrap();
    runner.finish(Ok(())).unwrap();
    assert_eq!(
        *samples.lock().unwrap(),
        [
            (None, 0.0, 1.0),
            (Some(0.0), 1.0, 0.25),
            (Some(0.0), 1.0, 0.75)
        ]
    );
}
