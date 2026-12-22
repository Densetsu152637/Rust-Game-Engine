//! The split tick: Extract as the sync point and a `Send` render frame run elsewhere.
mod common;

use common::*;
use engine_core::prelude::*;

fn assert_send_static<T: Send + 'static>() {}

#[test]
fn the_render_frame_is_send_and_static() {
    assert_send_static::<RenderJob>();
}

fn no_service(_: &mut World) -> Result<()> {
    Ok(())
}

/// Runs the update half and extraction, returning the lent frame.
fn split(app: &mut EngineApp) -> RenderJob {
    assert!(app.tick_update(DT, no_service).unwrap());
    app.tick_extract().unwrap().unwrap()
}

#[test]
fn the_frame_carries_the_render_world_and_schedule_and_comes_back() {
    let mut app = app();
    app.extract_component::<Health>();
    let source = app.world_mut().spawn(Health(7)).id();
    app.render_world_mut().init_resource::<Counter>();
    app.schedule_mut(Stage::Render)
        .add_systems(|mut c: ResMut<Counter>, h: Query<&Health>| c.0 += h.iter().count() as i64);

    let mut frame = split(&mut app);
    assert_eq!(frame.tick(), 1);
    assert!(!frame.has_run());
    let entity = frame.render_snapshot().entity_for(source).unwrap();
    assert_eq!(frame.render_world().get::<Health>(entity), Some(&Health(7)));
    assert_eq!(frame.render_world().resource::<Time>().tick, 1);
    // The app keeps only a placeholder while the frame is lent.
    // (A fresh `World` holds internal entities, so compare against one.)
    assert_eq!(
        app.render_world().entities().len(),
        World::default().entities().len()
    );
    assert!(app.render_snapshot().entity_for(source).is_none());
    assert_eq!(app.schedule_mut(Stage::Render).systems_len(), 0);

    let mut frame = std::thread::spawn(move || {
        assert!(frame.run());
        frame
    })
    .join()
    .unwrap();
    assert!(frame.has_run());
    // A second run is a no-op.
    assert!(frame.run());
    app.finish_render(frame).unwrap();

    assert_eq!(app.render_world().resource::<Counter>().0, 1);
    assert_eq!(app.schedule_mut(Stage::Render).systems_len(), 1);
    assert_eq!(app.state(), AppState::Running);
}

#[test]
fn the_update_half_runs_while_a_frame_is_lent_but_extraction_waits() {
    let mut app = app();
    app.extract_component::<Health>();
    let source = app.world_mut().spawn(Health(1)).id();
    update(&mut app).add_systems(|mut q: Query<&mut Health>| {
        for mut h in &mut q {
            h.0 += 1;
        }
    });
    let frame = split(&mut app);
    assert!(app.tick_update(DT, no_service).unwrap());
    let error = app.tick_extract().unwrap_err().to_string();
    assert!(error.contains("still lent"), "{error}");
    // A refused extraction leaves the pending tick intact.
    app.finish_render(frame).unwrap();
    let frame = app.tick_extract().unwrap().unwrap();
    assert_eq!(frame.tick(), 2);
    let entity = frame.render_snapshot().entity_for(source).unwrap();
    assert_eq!(frame.render_world().get::<Health>(entity), Some(&Health(3)));
    app.finish_render(frame).unwrap();
}

#[test]
fn misuse_is_refused_without_changing_the_app() {
    let mut app = app();
    let error = app.tick_extract().unwrap_err().to_string();
    assert!(error.contains("needs a tick_update"), "{error}");

    assert!(app.tick_update(DT, no_service).unwrap());
    let error = app.tick_update(DT, no_service).unwrap_err().to_string();
    assert!(error.contains("awaits tick_extract"), "{error}");
    let error = app.tick(DT).unwrap_err().to_string();
    assert!(error.contains("split tick is in progress"), "{error}");
    assert_eq!(app.time().tick, 1);

    let frame = app.tick_extract().unwrap().unwrap();
    let error = app.tick(DT).unwrap_err().to_string();
    assert!(error.contains("split tick is in progress"), "{error}");
    assert_eq!(app.state(), AppState::Running);
    app.finish_render(frame).unwrap();
    app.tick(DT).unwrap();
    assert_eq!(app.time().tick, 2);
}

#[test]
fn a_frame_from_another_app_is_rejected() {
    let mut first = app();
    let mut second = app();
    let foreign = split(&mut first);
    let own = split(&mut second);
    let error = second.finish_render(foreign).unwrap_err().to_string();
    assert!(error.contains("not lent by this app"), "{error}");
    second.finish_render(own).unwrap();
    assert_eq!(second.state(), AppState::Running);
    // The foreign job was dropped, so the app that lent it is wedged until shutdown.
    assert!(first.tick_extract().is_err());
    first.shutdown().unwrap();
}

#[test]
fn systems_added_while_the_render_schedule_is_lent_are_reported() {
    let mut app = app();
    let frame = split(&mut app);
    app.schedule_mut(Stage::Render).add_systems(|| {});
    let error = app.finish_render(frame).unwrap_err().to_string();
    assert!(error.contains("were dropped"), "{error}");
    // The real schedule is restored and the app still extracts.
    let frame = split(&mut app);
    app.finish_render(frame).unwrap();
}

#[test]
fn a_render_stop_request_survives_the_dropped_systems_error() {
    let mut app = app();
    app.world_mut().init_resource::<Log>();
    app.schedule_mut(Stage::Render)
        .add_systems(|mut control: ResMut<RuntimeControl>| control.request_stop());
    app.schedule_mut(Stage::Shutdown)
        .add_systems(|mut log: ResMut<Log>| log.0.push("shutdown"));
    let mut frame = split(&mut app);
    app.schedule_mut(Stage::Render).add_systems(|| {});
    assert!(frame.run());
    let error = app.finish_render(frame).unwrap_err().to_string();
    assert!(error.contains("were dropped"), "{error}");
    // The stop request still applied: shutdown ran and the app stopped.
    assert_eq!(app.state(), AppState::Stopped);
    assert_eq!(log(&app), ["shutdown"]);
}

#[test]
fn a_dropped_frame_leaves_the_app_unable_to_tick_until_shutdown() {
    let mut app = app();
    app.world_mut().init_resource::<Log>();
    app.schedule_mut(Stage::Shutdown)
        .add_systems(|mut log: ResMut<Log>| log.0.push("shutdown"));
    let frame = split(&mut app);
    // A render thread that panicked drops the frame with it.
    let joined = std::thread::spawn(move || {
        let _frame = frame;
        panic!("render system panicked");
    })
    .join();
    assert!(joined.is_err());

    let error = app.tick(DT).unwrap_err().to_string();
    assert!(error.contains("split tick is in progress"), "{error}");
    let error = app.tick_extract().unwrap_err().to_string();
    assert!(error.contains("still lent"), "{error}");
    // The update half still runs, but its extraction is refused for good.
    assert!(app.tick_update(DT, no_service).unwrap());
    let error = app.tick_extract().unwrap_err().to_string();
    assert!(error.contains("still lent"), "{error}");
    assert_eq!(app.state(), AppState::Running);

    app.shutdown().unwrap();
    assert_eq!(app.state(), AppState::Stopped);
    assert_eq!(log(&app), ["shutdown"]);
}

#[test]
fn a_render_error_travels_back_and_fails_the_app() {
    let mut app = app();
    app.render_world_mut().init_resource::<Counter>();
    app.schedule_mut(Stage::Render).add_systems((
        |mut c: ResMut<Counter>| c.0 += 1,
        |mut c: ResMut<Counter>| c.0 += 1,
    ));
    let mut frame = split(&mut app);
    let mut frame = std::thread::spawn(move || {
        assert!(!frame.run());
        frame
    })
    .join()
    .unwrap();
    assert!(!frame.run());
    let error = app.finish_render(frame).unwrap_err().to_string();
    assert!(error.contains("Render schedule is invalid"), "{error}");
    assert_eq!(app.state(), AppState::Failed);
    app.shutdown().unwrap();
    assert_eq!(app.state(), AppState::Stopped);
}

#[test]
fn a_render_error_still_reports_systems_dropped_from_the_placeholder() {
    let mut app = app();
    app.render_world_mut().init_resource::<Counter>();
    app.schedule_mut(Stage::Render).add_systems((
        |mut c: ResMut<Counter>| c.0 += 1,
        |mut c: ResMut<Counter>| c.0 += 1,
    ));
    let mut frame = split(&mut app);
    app.schedule_mut(Stage::Render).add_systems(|| {});
    assert!(!frame.run());
    let error = format!("{:#}", app.finish_render(frame).unwrap_err());
    assert!(error.contains("were dropped"), "{error}");
    assert!(error.contains("Render schedule is invalid"), "{error}");
    assert_eq!(app.state(), AppState::Failed);
}

#[test]
fn writes_to_the_placeholder_render_world_are_discarded_when_the_job_returns() {
    let mut app = app();
    let frame = split(&mut app);
    app.render_world_mut().insert_resource(Counter(5));
    assert_eq!(app.render_world().resource::<Counter>().0, 5);
    app.finish_render(frame).unwrap();
    assert!(app.render_world().get_resource::<Counter>().is_none());
    assert_eq!(app.state(), AppState::Running);
}

#[test]
fn a_render_stop_request_stops_the_app_when_the_frame_returns() {
    let mut app = app();
    app.world_mut().init_resource::<Log>();
    app.schedule_mut(Stage::Render)
        .add_systems(|mut control: ResMut<RuntimeControl>| control.request_stop());
    app.schedule_mut(Stage::Shutdown)
        .add_systems(|mut log: ResMut<Log>| log.0.push("shutdown"));
    let mut frame = split(&mut app);
    // Pipelined: the next update half already ran when the frame comes back.
    assert!(app.tick_update(DT, no_service).unwrap());
    assert!(frame.run());
    app.finish_render(frame).unwrap();
    assert_eq!(app.state(), AppState::Stopped);
    assert_eq!(log(&app), ["shutdown"]);
    assert!(app.tick_extract().unwrap().is_none());
    assert!(app.tick_extract().unwrap().is_none());
    assert!(app.tick_update(DT, no_service).is_err());
}

#[test]
fn a_stop_during_the_update_half_shuts_down_without_extracting() {
    let mut app = app();
    update(&mut app).add_systems(|mut control: ResMut<RuntimeControl>| control.request_stop());
    app.schedule_mut(Stage::Extract)
        .add_systems(|| panic!("must not extract after stop"));
    assert!(!app.tick_update(DT, no_service).unwrap());
    // Shutdown belongs to the sync point: a frame may still be rendering here.
    assert_eq!(app.state(), AppState::Running);
    assert!(app.tick_extract().unwrap().is_none());
    assert_eq!(app.state(), AppState::Stopped);
}

#[test]
fn a_stop_during_the_update_half_shuts_down_after_the_lent_frame_returns() {
    // The request comes from Update, from the service boundary, or before the tick.
    for from in ["update", "service", "host"] {
        let mut app = app();
        app.world_mut().init_resource::<Log>();
        app.schedule_mut(Stage::Shutdown)
            .add_systems(|mut log: ResMut<Log>| log.0.push("shutdown"));
        update(&mut app).add_systems(
            move |time: Res<Time>, mut control: ResMut<RuntimeControl>| {
                if from == "update" && time.tick == 2 {
                    control.request_stop();
                }
            },
        );
        let frame = split(&mut app);
        if from == "host" {
            app.request_stop();
        }
        let reached = app.tick_update(DT, |world| {
            if from == "service" {
                world.resource_mut::<RuntimeControl>().request_stop();
            }
            Ok(())
        });
        assert!(!reached.unwrap(), "{from}");
        assert_eq!(app.state(), AppState::Running, "{from}");
        assert!(log(&app).is_empty(), "{from}: shutdown beside a lent frame");
        assert!(
            app.tick_extract().is_err(),
            "{from}: the frame is still lent"
        );
        assert!(log(&app).is_empty(), "{from}: shutdown beside a lent frame");

        app.finish_render(frame).unwrap();
        assert!(app.tick_extract().unwrap().is_none(), "{from}");
        assert_eq!(app.state(), AppState::Stopped, "{from}");
        app.shutdown().unwrap();
        assert_eq!(log(&app), ["shutdown"], "{from}");
    }
}

#[test]
fn a_stop_during_extraction_shuts_down_without_lending_a_frame() {
    let mut app = app();
    app.schedule_mut(Stage::Extract)
        .add_systems(|mut control: ResMut<RuntimeControl>| control.request_stop());
    assert!(app.tick_update(DT, no_service).unwrap());
    assert!(app.tick_extract().unwrap().is_none());
    assert_eq!(app.state(), AppState::Stopped);
}

#[test]
fn an_unrun_frame_returns_without_rendering() {
    let mut app = app();
    app.render_world_mut().init_resource::<Counter>();
    app.schedule_mut(Stage::Render)
        .add_systems(|mut c: ResMut<Counter>| c.0 += 1);
    let frame = split(&mut app);
    app.finish_render(frame).unwrap();
    assert_eq!(app.render_world().resource::<Counter>().0, 0);
    let profile = app.profile();
    let render = profile
        .stages
        .iter()
        .find(|s| s.stage == Stage::Render)
        .unwrap();
    assert_eq!(render.calls, 0);
}

#[test]
fn split_profiles_cover_the_simulation_half_and_aggregate_the_render_half() {
    let mut app = app();
    let mut frame = split(&mut app);
    assert!(frame.run());
    app.finish_render(frame).unwrap();
    let profile = app.profile();
    let frame = profile.frames.last().unwrap();
    assert_eq!(frame.tick, 1);
    assert!(frame.succeeded);
    let stages: Vec<Stage> = frame.stages.iter().map(|timing| timing.stage).collect();
    assert_eq!(stages, [Stage::Update, Stage::PostUpdate, Stage::Extract]);
    let render = profile
        .stages
        .iter()
        .find(|aggregate| aggregate.stage == Stage::Render)
        .unwrap();
    assert_eq!(render.calls, 1);
}

#[test]
fn split_frame_profiles_exclude_host_time_between_the_halves() {
    let pause = std::time::Duration::from_millis(100);
    let mut app = app();
    assert!(app.tick_update(DT, no_service).unwrap());
    // Host work between the halves, such as joining the previous render thread.
    std::thread::sleep(pause);
    let frame = app.tick_extract().unwrap().unwrap();
    app.finish_render(frame).unwrap();
    let profile = app.profile();
    let frame = profile.frames.last().unwrap();
    assert_eq!(frame.tick, 1);
    assert!(
        u128::from(frame.duration_ns) < pause.as_nanos(),
        "frame duration {} ns includes the {pause:?} host pause",
        frame.duration_ns
    );
}
