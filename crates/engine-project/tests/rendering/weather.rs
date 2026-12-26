use engine_audio::{AudioConfig, AudioEngine};
use engine_project::{Project, Runtime, rendering3d::*};
use serde_json::{Value, json};
use std::fs;

fn runtime(weather: Value) -> Runtime {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("scene.json"),
        json!({
            "schema":1, "scene_id":"scene", "entities":[
                {"id":"camera", "name":"Camera", "components":{
                    "Transform":{"position":[0,2,0]}, "Camera3D":{"weather":weather}}}
            ]
        })
        .to_string(),
    )
    .unwrap();
    let path = dir.path().join("project.json");
    fs::write(
        &path,
        json!({"schema":1,"name":"weather","startup_scene":"scene.json","assets":[]}).to_string(),
    )
    .unwrap();
    Runtime::new(Project::load(path).unwrap()).unwrap()
}

#[test]
fn weather_rejects_invalid_controls_and_keeps_legacy_scenes_unchanged() {
    for bad in [
        json!({"particles":8193}),
        json!({"wind":[101,0]}),
        json!({"transition_seconds":-1}),
        json!({"strike_distance":0}),
        json!({"lightning":1.1}),
        json!({"thunder":-1}),
    ] {
        let camera: Camera3D = serde_json::from_value(json!({"weather":bad})).unwrap();
        assert!(camera.validate().is_err());
    }
    for bad in [
        json!({"preset":"unknown"}),
        json!({"quality":"ultra"}),
        json!({"typo":3}),
    ] {
        assert!(serde_json::from_value::<Weather3D>(bad).is_err());
    }
    let frame = runtime(Value::Null).extract_scene_frame().unwrap();
    assert!(frame.meshes.is_empty() && frame.lights.is_empty());
    assert_eq!(frame.camera3d.unwrap().camera, Camera3D::default());
}

#[test]
fn weather_blends_deterministically_and_respects_wind_shelter_and_budget() {
    let settings = json!({"from":"clear","preset":"rain","wind":[7,-2],
        "transition_seconds":2,"particles":512});
    let mut game = runtime(settings);
    let start = game.extract_scene_frame().unwrap();
    assert!(start.meshes.is_empty());
    for _ in 0..60 {
        game.tick(1.0 / 60.0, Default::default()).unwrap();
    }
    let mid = game.extract_scene_frame().unwrap();
    let again = game.extract_scene_frame().unwrap();
    assert_eq!(mid.meshes[0].mesh, again.meshes[0].mesh);
    assert!(mid.meshes[0].mesh.vertices.len() <= 4 * 256);
    let overrides = game.render_pipeline_status().unwrap().overrides;
    assert_eq!(overrides.get(CLOUDS_FEATURE), Some(&true));
    assert_eq!(overrides.get(FOG_FEATURE), Some(&true));
    let clouds = mid.camera3d.unwrap().camera.clouds.unwrap();
    assert_eq!(clouds.wind, [7.0, 0.0, -2.0]);
    assert!((clouds.coverage - 0.43).abs() < 0.001);
    assert_eq!((clouds.primary_steps, clouds.downscale), (12, 4));
    for _ in 0..60 {
        game.tick(1.0 / 60.0, Default::default()).unwrap();
    }
    let end = game.extract_scene_frame().unwrap();
    assert!(end.meshes[0].mesh.vertices.len() <= 4 * 512);
    assert!((end.camera3d.unwrap().camera.clouds.unwrap().coverage - 0.86).abs() < 0.001);
    let sheltered = runtime(json!({"preset":"snow","sheltered":true,"quality":"high"}))
        .extract_scene_frame()
        .unwrap();
    assert!(sheltered.meshes.is_empty());
    let high = sheltered.camera3d.unwrap().camera.clouds.unwrap();
    assert_eq!((high.primary_steps, high.downscale), (32, 2));
    let mist = runtime(json!({"preset":"ground_mist"}))
        .extract_scene_frame()
        .unwrap();
    let fog = mist.camera3d.unwrap().camera.fog.unwrap();
    assert!((-fog.height_falloff * 3.0).exp() < 0.1);
}

#[test]
fn weather_flash_is_optional_and_generated_thunder_arrives_after_sound_travel() {
    let mut game = runtime(json!({"preset":"thunderstorm","strike_distance":343,"particles":0}));
    let mut reduced = runtime(json!({"preset":"thunderstorm","lightning":0,"particles":0}));
    let mut mixer = AudioEngine::offline(AudioConfig::default()).unwrap();
    game.set_audio(mixer.control()).unwrap();
    let mut output = [0.0; 1600];
    for tick in 1..=120 {
        game.tick(1.0 / 60.0, Default::default()).unwrap();
        if tick <= 60 {
            reduced.tick(1.0 / 60.0, Default::default()).unwrap();
        }
        if tick == 60 {
            let ambient = |g: &Runtime| {
                g.extract_scene_frame()
                    .unwrap()
                    .camera3d
                    .unwrap()
                    .camera
                    .lighting
                    .ambient
            };
            assert!(ambient(&game) > ambient(&reduced) + 0.2);
            assert_eq!(ambient(&reduced), Camera3D::default().lighting.ambient);
        }
        mixer.mix(&mut output).unwrap();
        assert!(output.iter().all(|s| s.is_finite() && s.abs() <= 1.0));
        assert_eq!(output.iter().any(|s| s.abs() > 0.01), tick == 120);
    }
    game.stop().unwrap();
    mixer.mix(&mut output).unwrap();
    assert!(output.iter().all(|s| *s == 0.0));
}

#[test]
fn weather_wind_moves_the_flakes_without_changing_the_particle_budget() {
    let mut calm = runtime(json!({"preset":"snow", "wind":[0,0]}));
    let mut windy = runtime(json!({"preset":"snow", "wind":[3,0]}));
    let vertices = |game: &Runtime| {
        game.extract_scene_frame().unwrap().meshes[0]
            .mesh
            .vertices
            .clone()
    };
    for game in [&mut calm, &mut windy] {
        game.tick(1.0 / 60.0, Default::default()).unwrap();
    }
    let center = |quad: &[engine_project::content::Vertex]| {
        quad.iter().map(|v| v.position[0]).sum::<f32>() * 0.25
    };
    let a = vertices(&calm);
    let b = vertices(&windy);
    assert_eq!(a.len(), b.len());
    assert!(a.len().is_multiple_of(4));
    for (one, two) in a.as_chunks::<4>().0.iter().zip(b.as_chunks::<4>().0) {
        let moved = (center(two) - center(one)).rem_euclid(14.0);
        assert!((moved - 0.05).abs() < 0.00001);
    }
}

#[test]
fn weather_scene_entry_does_not_inherit_an_unobserved_strike() {
    let dir = tempfile::tempdir().unwrap();
    for preset in ["clear", "thunderstorm"] {
        let scene = json!({
            "schema":1, "scene_id":preset, "entities":[
                {"id":"camera","name":"Camera","components":{"Transform":{"position":[0,2,0]},
                    "Camera3D":{"weather":{"preset":preset,"particles":0,"strike_distance":343}}}}
            ]
        });
        fs::write(dir.path().join(format!("{preset}.json")), scene.to_string()).unwrap();
    }
    let path = dir.path().join("project.json");
    let project = json!({"schema":1,"name":"weather","startup_scene":"clear.json",
        "assets":[{"id":"storm","kind":"scene","path":"thunderstorm.json"}]});
    fs::write(&path, project.to_string()).unwrap();
    let mut game = Runtime::new(Project::load(path).unwrap()).unwrap();
    let mut mixer = AudioEngine::offline(AudioConfig::default()).unwrap();
    game.set_audio(mixer.control()).unwrap();
    let mut output = [0.0; 1600];
    for tick in 1..=600 {
        if tick == 66 {
            game.request_scene("storm", "", "").unwrap();
        }
        game.tick(1.0 / 60.0, Default::default()).unwrap();
        if tick == 66 || tick == 540 {
            let camera = game.extract_scene_frame().unwrap().camera3d.unwrap().camera;
            assert_eq!(camera.weather.unwrap().preset, WeatherPreset::Thunderstorm);
            if tick == 66 {
                assert_eq!(
                    camera.lighting.ambient,
                    Camera3D::default().lighting.ambient
                );
            } else {
                assert!(camera.lighting.ambient > Camera3D::default().lighting.ambient + 0.2);
            }
        }
        mixer.mix(&mut output).unwrap();
        assert_eq!(
            output.iter().any(|s| s.abs() > 0.01),
            tick == 600,
            "tick {tick}"
        );
    }
    game.stop().unwrap();
}
