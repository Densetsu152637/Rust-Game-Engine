//! A separate process owns the global I/O credits during this overload test.
use engine_cpu::io::{CLASS_BYTES, Priority, try_submit};
use engine_project::world::streaming::{self, CellState};
use engine_project::{InputSnapshot, Project, Runtime};
use serde_json::json;
use std::fs;
use std::time::{Duration, Instant};

fn fixture() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    let mut cells = Vec::new();
    for x in [0, 9] {
        let file = format!("cell{x}.json");
        let scene = json!({"schema":1,"scene_id":format!("scene{x}"),"entities":[
            {"id":format!("entity{x}"),"name":"entity","components":{}}
        ]})
        .to_string();
        fs::write(dir.path().join(&file), &scene).unwrap();
        cells.push(json!({"key":[x,0,0],"file":file,"entities":1,"bytes":scene.len()}));
    }
    let partition = json!({"manifest":"world","load_radius":150.0,"unload_radius":250.0,
        "camera_source":false,"synchronous":true});
    let scene = json!({"schema":1,"scene_id":"main","entities":[
        {"id":"cam","name":"cam","components":{"Transform":{"position":[0,0,0]},"Camera3D":{}}},
        {"id":"source","name":"source","components":{"Transform":{"position":[50,0,50]},
            "custom":{"engine.StreamingSource":{"version":1,"data":{}}}}},
        {"id":"streaming","name":"streaming","components":{"Transform":{"position":[0,0,0]},
            "custom":{"engine.WorldPartition":{"version":1,"data":partition}}}}
    ]});
    let manifest = json!({"schema":1,"cell_size":100.0,"cells":cells});
    let project = json!({"schema":1,"name":"test","startup_scene":"scene.json","assets":[
        {"id":"world","kind":"partition","path":"world.partition.json"}
    ]});
    for (file, document) in [
        ("project.json", project),
        ("scene.json", scene),
        ("world.partition.json", manifest),
    ] {
        fs::write(dir.path().join(file), document.to_string()).unwrap();
    }
    dir
}

#[test]
fn overload_does_not_exhaust_synchronous_or_forced_retries() {
    let dir = fixture();
    let project = Project::load(dir.path().join("project.json")).unwrap();
    let mut runtime = Runtime::new(project).unwrap();
    runtime.start().unwrap();
    let mut held = try_submit(Priority::Urgent, CLASS_BYTES, || ()).unwrap();
    for _ in 0..16 {
        runtime.tick(0.1, InputSnapshot::default()).unwrap();
        let world = runtime.app_mut().world_mut();
        let error = streaming::force_load_cell(world, "streaming", [9, 0, 0], "").unwrap_err();
        assert_eq!(error.diagnostics[0].code, "streaming.cell.busy");
        let status = streaming::partition_status(world, "streaming").unwrap();
        assert_eq!(status.total_failed, 0);
        assert_eq!(
            streaming::cell_state(world, "streaming", [0, 0, 0], ""),
            Some(CellState::Loading)
        );
    }
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if let Some(result) = held.try_take() {
            result.unwrap();
            break;
        }
        assert!(Instant::now() < deadline);
        std::thread::yield_now();
    }
    let world = runtime.app_mut().world_mut();
    streaming::force_load_cell(world, "streaming", [9, 0, 0], "").unwrap();
    while runtime.entity("entity0").is_none() {
        assert!(Instant::now() < deadline);
        runtime.tick(0.1, InputSnapshot::default()).unwrap();
        std::thread::yield_now();
    }
    assert!(runtime.entity("entity9").is_some());
}
