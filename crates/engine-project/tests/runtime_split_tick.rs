//! The split tick of a pipelined host (`Runtime::tick_update`, `tick_extract`,
//! `finish_render`): the same simulation as `Runtime::tick`, with the previous Render stage
//! running on another thread.
//!
//! A binary of its own: reserving the render thread changes how the process-global task pools
//! are sized for every other test of the process.
use bevy_ecs::prelude::*;
use engine_core::{Stage, Time};
use engine_project::{ActionFrame, Project, Runtime};
use std::{
    fs,
    sync::{Arc, Mutex},
};

const DT: f32 = 1.0 / 60.0;

#[derive(Resource, Clone, Default)]
struct Log(Arc<Mutex<Vec<String>>>);

impl Log {
    fn push(&self, entry: String) {
        self.0.lock().unwrap().push(entry);
    }
    fn take(&self) -> Vec<String> {
        std::mem::take(&mut self.0.lock().unwrap())
    }
}

/// A runtime that logs every stage it runs with the tick it runs for.
fn runtime() -> (tempfile::TempDir, Runtime, Log) {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("project.json"),
        r#"{"schema":1,"name":"split","startup_scene":"main.scene.json","assets":[],"inputActions":{}}"#,
    )
    .unwrap();
    fs::write(
        dir.path().join("main.scene.json"),
        r#"{"schema":1,"scene_id":"scene:main","entities":[]}"#,
    )
    .unwrap();
    let project = Project::load(dir.path().join("project.json")).unwrap();
    let mut runtime = Runtime::new(project).unwrap();
    let log = Log::default();
    let app = runtime.app_mut();
    app.world_mut().insert_resource(log.clone());
    app.render_world_mut().insert_resource(log.clone());
    app.schedule_mut(Stage::Update)
        .add_systems(|time: Res<Time>, log: Res<Log>| log.push(format!("update {}", time.tick)));
    app.schedule_mut(Stage::Render)
        .add_systems(|time: Res<Time>, log: Res<Log>| log.push(format!("render {}", time.tick)));
    app.schedule_mut(Stage::Shutdown)
        .add_systems(|log: Res<Log>| log.push("shutdown".into()));
    (dir, runtime, log)
}

fn snapshot(runtime: &Runtime) -> serde_json::Value {
    serde_json::to_value(runtime.try_snapshot().unwrap()).unwrap()
}

#[test]
fn split_ticks_with_the_render_stage_on_another_thread_equal_whole_ticks() {
    let (_whole_dir, mut whole, whole_log) = runtime();
    let (_split_dir, mut split, split_log) = runtime();
    let mut rendering = None;
    for _ in 0..5 {
        whole.tick(DT, ActionFrame::default()).unwrap();
        split.tick_update(DT, ActionFrame::default()).unwrap();
        if let Some(thread) = rendering.take() {
            let thread: std::thread::JoinHandle<engine_core::RenderJob> = thread;
            split.finish_render(thread.join().unwrap()).unwrap();
        }
        split.frame_boundary();
        let mut job = split.tick_extract().unwrap().unwrap();
        rendering = Some(std::thread::spawn(move || {
            job.run();
            job
        }));
        assert_eq!(snapshot(&split), snapshot(&whole));
    }
    let job = rendering.unwrap().join().unwrap();
    split.finish_render(job).unwrap();
    // The threads interleave, but each stage runs once per tick.
    let sorted = |log: &Log| {
        let mut entries = log.take();
        entries.sort();
        entries
    };
    assert_eq!(sorted(&split_log), sorted(&whole_log));
    assert_eq!(
        split.app().profile().frames.len(),
        whole.app().profile().frames.len()
    );
    split.stop().unwrap();
}

#[test]
fn the_halves_are_called_in_turn() {
    let (_dir, mut runtime, _) = runtime();
    let code = |error: engine_project::Error| error.diagnostics[0].code.clone();
    assert_eq!(
        code(runtime.tick_extract().unwrap_err()),
        "runtime.tick.split"
    );
    let invalid = runtime.tick_update(0.0, ActionFrame::default());
    assert_eq!(code(invalid.unwrap_err()), "runtime.delta.invalid");
    runtime.tick_update(DT, ActionFrame::default()).unwrap();
    let again = runtime.tick_update(DT, ActionFrame::default());
    assert_eq!(code(again.unwrap_err()), "runtime.tick.split");
    // None of these stopped the runtime, and the tick can be completed.
    let job = runtime.tick_extract().unwrap().unwrap();
    runtime.finish_render(job).unwrap();
    assert!(runtime.running());
}

#[test]
fn a_failed_update_leaves_the_stop_to_the_host_and_a_failed_extraction_does_not() {
    let (_dir, mut runtime, log) = runtime();
    runtime.tick_update(DT, ActionFrame::default()).unwrap();
    let job = runtime.tick_extract().unwrap().unwrap();
    // The next update fails while the job is out: a system that conflicts with `Log`'s users.
    runtime
        .app_mut()
        .schedule_mut(Stage::Update)
        .add_systems(|mut log: ResMut<Log>| *log = Log::default());
    assert!(runtime.tick_update(DT, ActionFrame::default()).is_err());
    assert!(runtime.running(), "the host has the job to take back first");
    runtime.finish_render(job).unwrap();
    runtime.stop().unwrap();
    assert_eq!(log.take(), ["update 1", "shutdown"]);

    // The job of tick 1 is still lent, so tick 2 cannot be extracted.
    let (_dir, mut runtime, log) = self::runtime();
    runtime.tick_update(DT, ActionFrame::default()).unwrap();
    let job = runtime.tick_extract().unwrap().unwrap();
    runtime.tick_update(DT, ActionFrame::default()).unwrap();
    assert!(runtime.tick_extract().is_err());
    assert!(!runtime.running());
    drop(job);
    assert_eq!(log.take(), ["update 1", "update 2", "shutdown"]);
}

#[test]
fn a_render_thread_is_reserved_before_the_start_only() {
    let (_dir, mut runtime, _) = runtime();
    runtime.reserve_render_thread().unwrap();
    runtime.start().unwrap();
    assert!(runtime.reserve_render_thread().is_err());
}
