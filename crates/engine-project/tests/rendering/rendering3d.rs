use engine_project::{Project, Runtime, rendering3d::*};
use serde_json::json;
use std::fs;

fn fixture() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("mesh.cgmesh"),
        "CGMESH 1\nvertex -1 -1 0 0 0\nvertex 1 -1 0 1 0\nvertex 0 1 0 0 1\n",
    )
    .unwrap();
    fs::write(
        dir.path().join("material.wgsl"),
        "custom shader source snapshot",
    )
    .unwrap();
    fs::write(dir.path().join("scene.json"),serde_json::to_vec(&json!({"schema":1,"scene_id":"scene","entities":[
        {"id":"camera","name":"Camera","components":{"Transform":{"position":[0,0,4]},"Camera3D":{}}},
        {"id":"parent","name":"Parent","components":{"Transform":{"position":[1,0,0],"rotation":[0,0,0.70710677,0.70710677],"scale":[2,2,2]}}},
        {"id":"mesh","name":"Mesh","parent":"parent","components":{"Transform":{"position":[1,0,0]},"MeshRenderer":{"mesh":"mesh-asset"},"MeshMaterial":{"shader":"shader-asset","tint":[0.2,0.4,0.8,1.0]}}}
    ]})).unwrap()).unwrap();
    fs::write(
        dir.path().join("project.json"),
        serde_json::to_vec(
            &json!({"schema":1,"name":"rendering-test","startup_scene":"scene.json","assets":[
                {"id":"mesh-asset","kind":"mesh","path":"mesh.cgmesh"},
                {"id":"shader-asset","kind":"shader","path":"material.wgsl"}
            ]}),
        )
        .unwrap(),
    )
    .unwrap();
    dir
}
#[test]
fn authored_3d_extracts_hierarchy_material_and_camera_and_snapshots_them() {
    let dir = fixture();
    let mut runtime =
        Runtime::new(Project::load(dir.path().join("project.json")).unwrap()).unwrap();
    let frame = runtime.extract_scene_frame().unwrap();
    assert!(frame.sprites.draws.is_empty());
    assert_eq!(frame.meshes.len(), 1);
    assert_eq!(
        frame.camera3d.as_ref().unwrap().world[3],
        [0.0, 0.0, 4.0, 1.0]
    );
    let mesh = &frame.meshes[0];
    assert!((mesh.model[3][0] - 1.0).abs() < 1e-5 && (mesh.model[3][1] - 2.0).abs() < 1e-5);
    assert_eq!(
        mesh.shader.as_deref(),
        Some("custom shader source snapshot")
    );
    assert_eq!(mesh.material.tint, [0.2, 0.4, 0.8, 1.0]);
    let snapshot = runtime.try_snapshot().unwrap();
    assert!(
        snapshot
            .scene
            .entities
            .iter()
            .any(|e| e.components.camera3d.is_some())
    );
    assert!(
        snapshot
            .scene
            .entities
            .iter()
            .any(|e| e.components.material.is_some())
    );
    let camera = runtime.entity("camera").unwrap();
    runtime
        .app_mut()
        .world_mut()
        .entity_mut(camera)
        .remove::<Camera3D>();
    let frame = runtime.extract_scene_frame().unwrap();
    assert!(frame.camera3d.is_none() && frame.meshes.is_empty());
    assert_eq!(frame.sprites.draws.len(), 1);
    assert_eq!(
        frame.materials2d["mesh:mesh"].shader.as_deref(),
        Some("custom shader source snapshot")
    );
}
#[test]
fn the_sprite_layer_alone_matches_the_sprite_layer_of_the_scene_frame() {
    let dir = fixture();
    let mut runtime =
        Runtime::new(Project::load(dir.path().join("project.json")).unwrap()).unwrap();
    // With the 3D camera the mesh draws in 3D and leaves the sprite layer.
    let full = runtime.extract_scene_frame().unwrap();
    let sprites = runtime.extract_scene_sprites().unwrap();
    assert!(sprites.draws.is_empty());
    assert_eq!(format!("{sprites:?}"), format!("{:?}", full.sprites));
    // Without it the mesh is a 2D draw with its material.
    let camera = runtime.entity("camera").unwrap();
    runtime
        .app_mut()
        .world_mut()
        .entity_mut(camera)
        .remove::<Camera3D>();
    let full = runtime.extract_scene_frame().unwrap();
    let sprites = runtime.extract_scene_sprites().unwrap();
    assert_eq!(sprites.draws.len(), 1);
    assert_eq!(format!("{sprites:?}"), format!("{:?}", full.sprites));
}
#[test]
fn shader_sources_are_read_once_until_the_asset_is_reloaded() {
    let dir = fixture();
    let runtime = Runtime::new(Project::load(dir.path().join("project.json")).unwrap()).unwrap();
    let shader = |runtime: &Runtime| {
        runtime.extract_scene_frame().unwrap().meshes[0]
            .shader
            .as_deref()
            .map(str::to_owned)
    };
    assert_eq!(
        shader(&runtime).as_deref(),
        Some("custom shader source snapshot")
    );
    fs::write(dir.path().join("material.wgsl"), "edited").unwrap();
    assert_eq!(
        shader(&runtime).as_deref(),
        Some("custom shader source snapshot"),
        "the source is cached, not re-read at every extraction"
    );
    runtime.reload_shader_asset("shader-asset");
    assert_eq!(shader(&runtime).as_deref(), Some("edited"));
}
#[test]
fn invalid_camera_and_material_asset_kinds_fail_before_runtime() {
    let dir = fixture();
    let mut project = Project::load(dir.path().join("project.json")).unwrap();
    project.scene.entities[0]
        .components
        .camera3d
        .as_mut()
        .unwrap()
        .projection = Projection3D::Perspective {
        fov_y_radians: 1.0,
        near: 0.0,
        far: 100.0,
    };
    assert!(project.validate_scene(&project.scene).is_err());
    project.scene.entities[0].components.camera3d = Some(Camera3D::default());
    project.scene.entities[2]
        .components
        .material
        .as_mut()
        .unwrap()
        .shader = Some("mesh-asset".into());
    assert!(
        project
            .validate_scene(&project.scene)
            .unwrap_err()
            .to_string()
            .contains("must be shader")
    );
}
#[test]
fn pbr_and_shadow_controls_validate_and_round_trip_through_authored_components() {
    let dir = fixture();
    let mut project = Project::load(dir.path().join("project.json")).unwrap();
    let material = project.scene.entities[2]
        .components
        .material
        .as_mut()
        .unwrap();
    material.metallic = 0.8;
    material.roughness = 0.25;
    material.cast_shadows = false;
    let camera = project.scene.entities[0]
        .components
        .camera3d
        .as_mut()
        .unwrap();
    camera.lighting.exposure = 0.5;
    let mut sun = engine_project::lights::DirectionalLight::default();
    sun.shadows.enabled = true;
    sun.shadows.resolution = 512;
    sun.lux = 4.0;
    project.scene.entities[0].components.directional_light = Some(sun);
    project.validate_scene(&project.scene).unwrap();
    let runtime = Runtime::new(project).unwrap();
    let frame = runtime.extract_scene_frame().unwrap();
    assert_eq!(frame.meshes[0].material.metallic, 0.8);
    assert!(!frame.meshes[0].material.cast_shadows);
    assert_eq!(frame.camera3d.unwrap().camera.lighting.exposure, 0.5);
    let engine_project::lights::SceneLight::Directional(light) = &frame.lights[0].light else {
        panic!("{:?}", frame.lights);
    };
    assert_eq!(light.shadows.resolution, 512);
    let snapshot = runtime.try_snapshot().unwrap();
    let value = serde_json::to_value(&snapshot.scene.entities[0].components).unwrap();
    assert_eq!(value["DirectionalLight"]["shadows"]["enabled"], true);
    assert_eq!(value["Camera3D"]["lighting"]["exposure"], 0.5);
}
#[test]
fn invalid_pbr_light_and_shadow_values_are_rejected_at_boundary() {
    for value in [f32::NAN, f32::INFINITY, -0.1, 1.1] {
        let material = MeshMaterial {
            metallic: value,
            ..Default::default()
        };
        assert!(material.validate().is_err());
        let material = MeshMaterial {
            roughness: value,
            ..Default::default()
        };
        assert!(material.validate().is_err());
    }
    for resolution in [0, 63, 65, 8192] {
        let mut light = engine_project::lights::DirectionalLight::default();
        light.shadows.resolution = resolution;
        assert!(light.validate().is_err());
    }
    for exposure in [0.0, -1.0, f32::NAN, 1e6] {
        let mut camera = Camera3D::default();
        camera.lighting.exposure = exposure;
        assert!(camera.validate().is_err());
    }
    let mut lighting = SceneLighting::default();
    lighting.validate().unwrap();
    lighting.ambient = f32::NAN;
    assert!(lighting.validate().is_err());
    let dir = fixture();
    let mut project = Project::load(dir.path().join("project.json")).unwrap();
    project.scene.entities[2]
        .components
        .material
        .as_mut()
        .unwrap()
        .normal_texture = Some("mesh-asset".into());
    assert!(
        project
            .validate_scene(&project.scene)
            .unwrap_err()
            .to_string()
            .contains("must be texture")
    );
}
#[test]
fn authored_upscaler_round_trips_and_rejects_unknown_values() {
    let camera: Camera3D = serde_json::from_value(
        json!({"upscaler":{"mode":"dlss_sr","quality":"ultra_performance"}}),
    )
    .unwrap();
    assert_eq!(camera.upscaler.mode, UpscalerMode::DlssSr);
    assert_eq!(camera.upscaler.quality, UpscalerQuality::UltraPerformance);
    camera.validate().unwrap();
    let value = serde_json::to_value(&camera).unwrap();
    assert_eq!(
        value["upscaler"],
        json!({"mode":"dlss_sr","quality":"ultra_performance"})
    );
    let defaulted: Camera3D = serde_json::from_value(json!({})).unwrap();
    assert_eq!(defaulted.upscaler, UpscalerSettings::default());
    assert_eq!(defaulted.upscaler.mode, UpscalerMode::None);
    assert_eq!(defaulted.upscaler.quality, UpscalerQuality::Quality);
    let dlaa: UpscalerSettings = serde_json::from_value(json!({"quality":"dlaa"})).unwrap();
    assert_eq!(dlaa.quality, UpscalerQuality::Dlaa);
    for bad in [
        json!({"upscaler":{"mode":"dlss5"}}),
        json!({"upscaler":{"mode":"DLSS_SR"}}),
        json!({"upscaler":{"quality":"ultra"}}),
        json!({"upscaler":{"mode":"none","sharpness":1}}),
        json!({"upscaler":"dlss_sr"}),
    ] {
        assert!(
            serde_json::from_value::<Camera3D>(bad.clone()).is_err(),
            "{bad}"
        );
    }
}
#[test]
fn authored_native_temporal_modes_round_trip_and_name_their_owner() {
    for (name, mode, dlss, native) in [
        ("none", UpscalerMode::None, false, false),
        ("dlss_sr", UpscalerMode::DlssSr, true, false),
        ("native_temporal", UpscalerMode::NativeTemporal, false, true),
        ("auto_temporal", UpscalerMode::AutoTemporal, true, true),
    ] {
        let camera: Camera3D =
            serde_json::from_value(json!({"upscaler":{"mode":name,"quality":"balanced"}})).unwrap();
        camera.validate().unwrap();
        assert_eq!(camera.upscaler.mode, mode);
        assert_eq!(mode.requests_dlss(), dlss, "{name}");
        assert_eq!(mode.allows_native_temporal(), native, "{name}");
        assert_eq!(
            serde_json::to_value(&camera).unwrap()["upscaler"],
            json!({"mode":name,"quality":"balanced"})
        );
    }
    for bad in ["native", "temporal", "fsr", "xess", "NATIVE_TEMPORAL"] {
        assert!(
            serde_json::from_value::<Camera3D>(json!({"upscaler":{"mode":bad}})).is_err(),
            "{bad}"
        );
    }
}

#[test]
fn native_render_sizes_follow_the_quality_presets() {
    let output = [1920, 1080];
    assert_eq!(UpscalerQuality::Dlaa.native_render_size(output), output);
    assert_eq!(
        UpscalerQuality::Performance.native_render_size(output),
        [960, 540]
    );
    assert_eq!(
        UpscalerQuality::Quality.native_render_size(output),
        [1280, 720]
    );
    assert_eq!(
        UpscalerQuality::UltraPerformance.native_render_size(output),
        [640, 360]
    );
    assert_eq!(
        UpscalerQuality::Balanced.native_render_size(output),
        [1114, 626]
    );
    // Never zero, never larger than the output, even at tiny targets.
    for quality in [
        UpscalerQuality::UltraPerformance,
        UpscalerQuality::Performance,
        UpscalerQuality::Balanced,
        UpscalerQuality::Quality,
        UpscalerQuality::Dlaa,
    ] {
        for output in [[1, 1], [2, 3], [7, 5], [4096, 2160]] {
            let render = quality.native_render_size(output);
            assert!(render[0] >= 1 && render[1] >= 1, "{quality:?} {output:?}");
            assert!(render[0] <= output[0] && render[1] <= output[1]);
        }
    }
}

#[test]
fn upscaler_status_reports_the_backend_and_a_skipped_spatial_filter() {
    let status = UpscalerStatus {
        requested: UpscalerSettings {
            mode: UpscalerMode::AutoTemporal,
            quality: UpscalerQuality::Performance,
        },
        state: UpscalerState::Active,
        fallback_reason: Some("DLSS requires an NVIDIA Vulkan adapter".into()),
        render_size: Some([320, 180]),
        output_size: Some([640, 360]),
        backend: Some(UpscalerBackend::NativeTemporal),
        spatial_aa_skipped: true,
        ..Default::default()
    };
    let value = serde_json::to_value(&status).unwrap();
    assert_eq!(value["backend"], "native_temporal");
    assert_eq!(value["spatial_aa_skipped"], true);
    assert_eq!(value["state"], "active");
    // Defaults stay out of the report, so absent/disabled output is unchanged.
    let plain = serde_json::to_value(UpscalerStatus::default()).unwrap();
    assert!(plain.get("backend").is_none());
    assert!(plain.get("spatial_aa_skipped").is_none());
}

#[test]
fn native_override_wins_over_the_authored_request_and_is_reported() {
    let dir = fixture();
    let mut project = Project::load(dir.path().join("project.json")).unwrap();
    project.scene.entities[0]
        .components
        .camera3d
        .as_mut()
        .unwrap()
        .upscaler
        .mode = UpscalerMode::DlssSr;
    let mut runtime = Runtime::new(project).unwrap();
    let frame = runtime.extract_scene_frame().unwrap();
    let authored = frame.camera3d.unwrap().camera.upscaler;
    assert_eq!(authored.mode, UpscalerMode::DlssSr);
    // Before any renderer presents, the request is visible but not claimed.
    let status = runtime.try_snapshot().unwrap().upscaler.unwrap();
    assert_eq!(status.state, UpscalerState::NotRendered);
    assert_eq!(status.requested, authored);
    assert_eq!(status.evaluated_frames, 0);
    let value = serde_json::to_value(&status).unwrap();
    assert_eq!(value["state"], "not_rendered");
    assert_eq!(value["requested"]["mode"], "dlss_sr");
    assert!(value.get("fallback_reason").is_none());
    let override_settings = UpscalerSettings {
        mode: UpscalerMode::DlssSr,
        quality: UpscalerQuality::Dlaa,
    };
    runtime
        .app_mut()
        .world_mut()
        .resource_mut::<UpscalerControl>()
        .override_settings = Some(override_settings);
    let frame = runtime.extract_scene_frame().unwrap();
    assert_eq!(frame.camera3d.unwrap().camera.upscaler, override_settings);
    assert_eq!(
        runtime.try_snapshot().unwrap().upscaler.unwrap().requested,
        override_settings
    );
    // A host-written status is reported as-is.
    let mut written = UpscalerStatus {
        requested: override_settings,
        state: UpscalerState::Fallback,
        fallback_reason: Some(bounded_upscaler_reason(&"x".repeat(2000))),
        ..Default::default()
    };
    runtime
        .app_mut()
        .world_mut()
        .resource_mut::<UpscalerControl>()
        .status = written.clone();
    let reported = runtime.try_snapshot().unwrap().upscaler.unwrap();
    assert_eq!(
        reported.fallback_reason.as_ref().unwrap().len(),
        MAX_UPSCALER_REASON_BYTES
    );
    written.fallback_reason = reported.fallback_reason.clone();
    assert_eq!(reported, written);
}
#[test]
fn scenes_without_a_3d_camera_report_no_upscaler() {
    let dir = fixture();
    let mut project = Project::load(dir.path().join("project.json")).unwrap();
    project.scene.entities[0].components.camera3d = None;
    let mut runtime = Runtime::new(project).unwrap();
    assert!(runtime.try_snapshot().unwrap().upscaler.is_none());
    // A host writes a native status for 2D-only frames; it is still not reported.
    runtime
        .app_mut()
        .world_mut()
        .resource_mut::<UpscalerControl>()
        .status
        .state = UpscalerState::Native;
    assert!(runtime.upscaler_status().is_none());
}
#[test]
fn authored_frame_generation_is_validated_documented_and_overridable() {
    let camera: Camera3D =
        serde_json::from_value(json!({"frame_generation":{"mode":"dlss_fg","multiplier":4}}))
            .unwrap();
    camera.validate().unwrap();
    assert_eq!(camera.frame_generation.mode, FrameGenerationMode::DlssFg);
    assert_eq!(
        serde_json::to_value(&camera).unwrap()["frame_generation"],
        json!({"mode":"dlss_fg","multiplier":4})
    );
    let defaulted: Camera3D = serde_json::from_value(json!({})).unwrap();
    assert_eq!(
        defaulted.frame_generation,
        FrameGenerationSettings::default()
    );
    assert_eq!(defaulted.frame_generation.multiplier, 2);
    for multiplier in [0, 1, 5, 8] {
        let camera: Camera3D = serde_json::from_value(
            json!({"frame_generation":{"mode":"dlss_fg","multiplier":multiplier}}),
        )
        .unwrap();
        assert!(camera.validate().is_err(), "{multiplier}");
    }
    for bad in [
        json!({"frame_generation":{"mode":"dlss_mfg"}}),
        json!({"frame_generation":{"multiplier":2.5}}),
        json!({"frame_generation":{"mode":"off","pacing":1}}),
    ] {
        assert!(
            serde_json::from_value::<Camera3D>(bad.clone()).is_err(),
            "{bad}"
        );
    }
    // The schema served by MCP component_schema documents the same bounds.
    let doc = engine_project::schema::component_docs()
        .into_iter()
        .find(|d| d.name == "Camera3D")
        .unwrap();
    let schema = &doc.schema["properties"]["frame_generation"]["properties"];
    assert_eq!(schema["mode"]["enum"], json!(["off", "dlss_fg"]));
    assert_eq!(
        (
            schema["multiplier"]["minimum"].clone(),
            schema["multiplier"]["maximum"].clone()
        ),
        (json!(2), json!(4))
    );

    let dir = fixture();
    let mut project = Project::load(dir.path().join("project.json")).unwrap();
    project.scene.entities[0]
        .components
        .camera3d
        .as_mut()
        .unwrap()
        .frame_generation
        .mode = FrameGenerationMode::DlssFg;
    let mut bad_scene = project.scene.clone();
    bad_scene.entities[0]
        .components
        .camera3d
        .as_mut()
        .unwrap()
        .frame_generation
        .multiplier = 9;
    assert!(project.validate_scene(&bad_scene).is_err());
    let mut runtime = Runtime::new(project).unwrap();
    let status = runtime.try_snapshot().unwrap().frame_generation.unwrap();
    assert_eq!(status.state, FrameGenerationState::NotRendered);
    assert_eq!(status.requested.mode, FrameGenerationMode::DlssFg);
    assert_eq!(status.generated_frames, 0);
    let value = serde_json::to_value(&status).unwrap();
    assert_eq!(value["state"], "not_rendered");
    assert!(value.get("multiplier").is_none());
    let world = runtime.app_mut().world_mut();
    world
        .resource_mut::<FrameGenerationControl>()
        .override_settings = Some(FrameGenerationSettings {
        mode: FrameGenerationMode::DlssFg,
        multiplier: 3,
    });
    let frame = runtime.extract_scene_frame().unwrap();
    assert_eq!(
        frame.camera3d.unwrap().camera.frame_generation.multiplier,
        3
    );
    // An invalid native override is ignored rather than reaching the renderer.
    runtime
        .app_mut()
        .world_mut()
        .resource_mut::<FrameGenerationControl>()
        .override_settings = Some(FrameGenerationSettings {
        mode: FrameGenerationMode::DlssFg,
        multiplier: 7,
    });
    let frame = runtime.extract_scene_frame().unwrap();
    assert_eq!(
        frame.camera3d.unwrap().camera.frame_generation.multiplier,
        2
    );
}

#[test]
fn render_feature_overrides_are_authored_through_component_set_and_reported() {
    use engine_project::document::{EditOperation, SceneDocument};
    let dir = fixture();
    let mut document = SceneDocument::load(dir.path().join("project.json")).unwrap();
    let revision = document.revision().to_owned();
    let set = |value: serde_json::Value| EditOperation::SetComponent {
        entity_id: "camera".into(),
        component: "Camera3D".into(),
        value,
        merge: true,
    };
    let revision = document
        .apply(
            set(json!({"render_features": {"engine.opaque": false, "world.terrain": true}})),
            &revision,
        )
        .unwrap();
    for bad in [
        json!({"render_features": {"Bad Name": false}}),
        json!({"render_features": {"engine.opaque": "no"}}),
        json!({"render_features": (0..65).map(|i| (format!("f{i}"), json!(true))).collect::<serde_json::Map<_, _>>()}),
    ] {
        assert!(document.apply(set(bad), &revision).is_err());
    }
    let mut project = Project::load(dir.path().join("project.json")).unwrap();
    project.scene = document.snapshot().clone();
    let runtime = Runtime::new(project).unwrap();
    let frame = runtime.extract_scene_frame().unwrap();
    let camera = &frame.camera3d.as_ref().unwrap().camera;
    assert_eq!(camera.render_features.get("engine.opaque"), Some(&false));
    let status = runtime.render_pipeline_status().unwrap();
    assert_eq!(status.state, RenderPipelineState::NotRendered);
    assert_eq!(status.overrides, camera.render_features);
    let snapshot = serde_json::to_value(runtime.try_snapshot().unwrap()).unwrap();
    assert_eq!(
        snapshot["render_pipeline"]["overrides"]["engine.opaque"],
        json!(false)
    );
    // Round trip: empty maps are not serialized; authored ones are.
    let camera: Camera3D = serde_json::from_value(json!({})).unwrap();
    assert!(
        serde_json::to_value(&camera)
            .unwrap()
            .get("render_features")
            .is_none()
    );
    let docs = engine_project::component_docs();
    let doc = docs.iter().find(|d| d.name == "Camera3D").unwrap();
    assert!(
        doc.schema["properties"]["render_features"]["description"]
            .as_str()
            .unwrap()
            .contains("engine.opaque")
    );
}

#[test]
fn texture_streams_resolve_for_mesh_materials_by_stream_name() {
    let dir = fixture();
    let scene: serde_json::Value =
        serde_json::from_slice(&fs::read(dir.path().join("scene.json")).unwrap()).unwrap();
    let mut scene = scene;
    scene["entities"][2]["components"]["MeshMaterial"]["texture"] = json!("stream:video");
    fs::write(
        dir.path().join("scene.json"),
        serde_json::to_vec(&scene).unwrap(),
    )
    .unwrap();
    let project = Project::load(dir.path().join("project.json")).unwrap();
    let mut runtime = Runtime::new(project).unwrap();
    let error = runtime.extract_scene_frame().unwrap_err();
    assert!(
        format!("{error}").contains("render.texture_stream.unknown"),
        "{error}"
    );
    {
        let world = runtime.app_mut().world_mut();
        let mut streams = world.resource_mut::<TextureStreams>();
        streams.create_cpu("video", 2, 1).unwrap();
        assert!(streams.create_cpu("bad name", 2, 1).is_err());
        assert!(streams.create_cpu("huge", 9000, 1).is_err());
        assert!(
            streams.upload_rgba("video", vec![0; 3]).is_err(),
            "wrong size"
        );
        assert_eq!(streams.upload_rgba("video", vec![255; 8]).unwrap(), 1);
        streams.create_external("camera", 4, 4).unwrap();
        assert!(
            streams.upload_rgba("camera", vec![0; 64]).is_err(),
            "external streams are written on the GPU"
        );
        assert_eq!(streams.mark_written("camera").unwrap(), 1);
    }
    let frame = runtime.extract_scene_frame().unwrap();
    assert_eq!(frame.streams.len(), 1);
    let stream = &frame.streams[0];
    assert_eq!(
        (stream.name.as_str(), stream.revision, stream.size),
        ("video", 1, [2, 1])
    );
    assert!(std::sync::Arc::ptr_eq(
        frame.meshes[0].texture.as_ref().unwrap(),
        &stream.texture
    ));
    runtime
        .app_mut()
        .world_mut()
        .resource_mut::<TextureStreams>()
        .upload_rgba("video", vec![0; 8])
        .unwrap();
    let next = runtime.extract_scene_frame().unwrap();
    assert_eq!(next.streams[0].revision, 2);
    assert!(!std::sync::Arc::ptr_eq(
        &next.streams[0].texture,
        &stream.texture
    ));
    // Stream references are validated by name, not as catalog assets.
    scene["entities"][2]["components"]["MeshMaterial"]["texture"] = json!("stream:bad name");
    fs::write(
        dir.path().join("scene.json"),
        serde_json::to_vec(&scene).unwrap(),
    )
    .unwrap();
    assert!(Project::load(dir.path().join("project.json")).is_err());
}

#[test]
fn fractured_entities_hide_their_intact_mesh_only_when_a_fragment_renderer_is_installed() {
    use engine_project::simulation::physics::{Fractured, FragmentRenderer};
    let dir = fixture();
    let mut runtime =
        Runtime::new(Project::load(dir.path().join("project.json")).unwrap()).unwrap();
    assert_eq!(runtime.extract_scene_frame().unwrap().meshes.len(), 1);
    let mesh = runtime.entity("mesh").unwrap();
    let marker = Fractured {
        fragments: 4,
        impulse: 1.0,
        point: glam::Vec3::ZERO,
    };
    runtime
        .app_mut()
        .world_mut()
        .entity_mut(mesh)
        .insert(marker);
    // No fragment renderer: nothing draws the fragments, so the intact mesh must stay visible
    // (otherwise the object vanishes entirely).
    assert_eq!(
        runtime.extract_scene_frame().unwrap().meshes.len(),
        1,
        "without a fragment renderer the intact mesh keeps drawing"
    );
    runtime
        .app_mut()
        .world_mut()
        .insert_resource(FragmentRenderer);
    let frame = runtime.extract_scene_frame().unwrap();
    assert!(frame.meshes.is_empty(), "fractured mesh must not draw");
    // Without a 3D camera the mesh would take the 2D draw path; it is hidden there too.
    let camera = runtime.entity("camera").unwrap();
    runtime
        .app_mut()
        .world_mut()
        .entity_mut(camera)
        .remove::<Camera3D>();
    assert!(
        runtime
            .extract_scene_frame()
            .unwrap()
            .sprites
            .draws
            .is_empty()
    );
    runtime
        .app_mut()
        .world_mut()
        .remove_resource::<FragmentRenderer>();
    assert_eq!(
        runtime.extract_scene_frame().unwrap().sprites.draws.len(),
        1,
        "removing the renderer shows the intact mesh again"
    );
    runtime
        .app_mut()
        .world_mut()
        .insert_resource(FragmentRenderer);
    runtime
        .app_mut()
        .world_mut()
        .entity_mut(mesh)
        .remove::<Fractured>();
    assert_eq!(
        runtime.extract_scene_frame().unwrap().sprites.draws.len(),
        1
    );
}

#[test]
fn authored_subsurface_survives_extraction_and_rejects_invalid_inputs() {
    let dir = fixture();
    let path = dir.path().join("scene.json");
    let mut scene: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    let profile = json!({
        "distance": [0.01, 0.004, 0.002], "strength": 0.7, "quality": "high",
        "tint": [1.0, 0.9, 0.8], "thickness": 0.001
    });
    scene["entities"][2]["components"]["MeshMaterial"] = json!({"subsurface":profile});
    fs::write(path, serde_json::to_vec(&scene).unwrap()).unwrap();
    let project = Project::load(dir.path().join("project.json")).unwrap();
    let runtime = Runtime::new(project).unwrap();
    let frame = runtime.extract_scene_frame().unwrap();
    let material = &frame.meshes[0].material;
    let expected: Subsurface = serde_json::from_value(profile).unwrap();
    assert_eq!(material.subsurface, Some(expected));
    assert!(frame.meshes[0].shader.is_none());
    assert_eq!(expected.quality, SubsurfaceQuality::High);
    assert!(MeshMaterial::default().subsurface.is_none());
    for invalid in [
        json!({"strength":1.1}),
        json!({"thickness":-0.1}),
        json!({"distance":[-1,0,0]}),
        json!({"tint":[0,0,2]}),
        json!({"thickness_from_red":true,"thickness":0.2}),
    ] {
        let m: MeshMaterial = serde_json::from_value(json!({"subsurface":invalid})).unwrap();
        assert!(m.validate().is_err());
    }
    assert!(serde_json::from_value::<Subsurface>(json!({"quality":"unknown"})).is_err());
}
