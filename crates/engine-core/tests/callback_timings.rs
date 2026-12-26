use engine_core::{EngineApp, Error, Stage};

#[test]
fn records_named_systems_and_host_boundary_only_when_enabled() {
    let mut app = EngineApp::new();
    app.add_profiled_system(Stage::Update, "move", |_| {});
    let timer = app.callback_timings(Stage::Extract);
    app.schedule_mut(Stage::Extract)
        .add_systems(move || timer.measure("copy", || ()));
    app.tick(0.02).unwrap();
    app.set_callback_profiling(true);
    app.tick(0.02).unwrap();
    app.set_callback_profiling(false);
    app.tick(0.02).unwrap();

    let profile = app.profile();
    for index in [0, 2] {
        for stage in &profile.frames[index].stages {
            assert_eq!(stage.callbacks.capacity(), 0);
        }
    }
    let stages = &profile.frames[1].stages;
    assert_eq!(stages[0].stage, Stage::Update);
    assert_eq!(stages[0].callbacks[0].name, "move");
    assert_eq!(stages[1].stage, Stage::PostUpdate);
    assert_eq!(stages[1].callbacks[0].name, "post_update");
    assert_eq!(stages[2].stage, Stage::Extract);
    assert_eq!(stages[2].callbacks[0].name, "copy");
    assert!(stages[3].callbacks.is_empty());
}

#[test]
fn records_a_failed_host_boundary() {
    let mut app = EngineApp::new();
    app.set_callback_profiling(true);
    app.tick_with_post_update(0.02, |_| Err(Error::msg("failed")))
        .unwrap_err();
    let snapshot = app.profile();
    let stage = &snapshot.frames[0].stages[1];
    assert!(!stage.succeeded);
    assert_eq!(stage.callbacks[0].name, "post_update");
}

#[test]
fn detached_render_keeps_its_setting_and_stays_out_of_the_next_tick() {
    let mut app = EngineApp::new();
    app.set_callback_profiling(true);
    app.add_profiled_system(Stage::Render, "encode", |_| {});
    app.tick_update(0.02, |_| Ok(())).unwrap();
    let mut job = app.tick_extract().unwrap().unwrap();
    app.set_callback_profiling(false);
    app.tick_update(0.02, |_| Ok(())).unwrap();
    assert!(job.run());
    assert!(job.run());
    app.finish_render(job).unwrap();
    let snapshot = app.profile();
    let render = snapshot
        .stages
        .iter()
        .find(|stage| stage.stage == Stage::Render)
        .unwrap();
    assert_eq!(render.last_callbacks.len(), 1);
    assert_eq!(render.last_callbacks[0].name, "encode");
    assert_eq!(snapshot.frames[0].stages.len(), 3);
}
