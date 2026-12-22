//! Baking under an atmosphere: the sky, the light of the suns, and what the input hash covers.
//!
//! The constants marked **independent** come from a separate implementation of the documented
//! model (`docs/rendering-atmosphere.md`, "Model") outside this repository. It shares no code
//! with the engine, reads the transmittance from a finer table (600 x 200, 80 steps) and
//! integrates the light of a sun over 20 000 steps. All are for the default settings.
#![cfg(feature = "lightmap")]
#![allow(clippy::unwrap_used, clippy::expect_used)]

use engine_core::glam::{Quat, Vec3};
use engine_lightmap::{BakeControl, BakeLightShape, BakeSettings, Sky, SkyMode, bake, plan};
use engine_render_pipeline::atmosphere::{AtmosphereSettings, SkyModel, sky_radiance};
use engine_tooling::lightmap::{CollectRequest, CollectedScene, ToolWarning, collect};
use serde_json::{Value, json};
use std::f64::consts::PI;
use std::fs;
use std::num::NonZeroUsize;
use std::sync::atomic::AtomicBool;

/// Independent: share of the light of a sun 30 degrees up that reaches 2 m, and 3000 m.
const REACHES_2M: [f64; 3] = [0.884_820, 0.753_912, 0.582_370];
const REACHES_3000M: [f64; 3] = [0.919_669, 0.814_428, 0.693_480];
/// Independent: the same for a sun 10 degrees up, at 2 m.
const LOW_SUN_REACHES_2M: [f64; 3] = [0.713_023, 0.459_470, 0.221_720];
/// Independent: irradiance / pi on level ground from the sky of a sun of irradiance 1 that is 30
/// degrees up, seen from 2 m, without the sun itself.
const GROUND: [f64; 3] = [0.009_697_14, 0.018_287_5, 0.037_006_6];

/// A project with one static floor of 2 x 2 m, a camera and suns.
struct Fixture {
    dir: tempfile::TempDir,
    entities: Vec<Value>,
    /// An `indirect` asset with a global environment of radiance 1.
    environment: bool,
    request: CollectRequest,
}

/// The unit direction `elevation` degrees up, `azimuth` degrees from +Z toward +X.
fn direction(elevation: f64, azimuth: f64) -> [f64; 3] {
    let (e, a) = (elevation.to_radians(), azimuth.to_radians());
    [e.cos() * a.sin(), e.sin(), e.cos() * a.cos()]
}

fn sun(id: &str, elevation: f64, azimuth: f64, lux: f32) -> Value {
    let toward = Vec3::from_array(direction(elevation, azimuth).map(|v| v as f32));
    // Light travels along the local -Z axis.
    let rotation = Quat::from_rotation_arc(Vec3::Z, toward).to_array();
    json!({"id": id, "name": id, "components": {
        "Transform": {"position": [0, 0, 0], "rotation": rotation},
        "DirectionalLight": {"lux": lux}}})
}

/// A camera 2 m up without ambient light, exposure 0.25, and a static sun of 4 lux that is 30
/// degrees up, 40 degrees from +Z toward +X: an irradiance of 1.
fn fixture() -> Fixture {
    let floor = json!({"id": "floor", "name": "floor", "components": {
        "Transform": {"position": [0, 0, 0]}, "MeshRenderer": {"mesh": "quad"},
        "LightmapStatic": {}}});
    let camera = json!({"id": "cam", "name": "cam", "components": {
        "Transform": {"position": [0, 2, 0]},
        "Camera3D": {"lighting": {"exposure": 0.25, "ambient": 0}, "atmosphere": {}}}});
    let mut fixture = Fixture {
        dir: tempfile::tempdir().unwrap(),
        entities: vec![camera, floor, sun("sun", 30.0, 40.0, 4.0)],
        environment: false,
        request: CollectRequest::default(),
    };
    fixture.of("sun")["LightmapStatic"] = json!({});
    fixture
}

impl Fixture {
    fn of(&mut self, id: &str) -> &mut Value {
        let entity = self.entities.iter_mut().find(|entity| entity["id"] == id);
        &mut entity.unwrap()["components"]
    }
    fn camera(&mut self) -> &mut Value {
        &mut self.of("cam")["Camera3D"]
    }
    fn atmosphere(&mut self) -> &mut Value {
        &mut self.camera()["atmosphere"]
    }
    fn height(&mut self, height: f64) {
        self.of("cam")["Transform"]["position"][1] = json!(height);
    }
    /// Leaves the sky out, so that only the light of the suns is left; quick to collect.
    fn without_sky(mut self) -> Self {
        self.request.settings.sky = SkyMode::Realtime;
        self
    }
    fn try_collect(&self) -> engine_tooling::lightmap::Result<CollectedScene> {
        let root = self.dir.path();
        let vertex =
            |x: f32, z: f32| json!({"position": [x, 0, z], "uv": [0, 0], "color": [1, 1, 1, 1]});
        let quad = json!({
            "vertices": [vertex(-1.0, -1.0), vertex(1.0, -1.0), vertex(-1.0, 1.0), vertex(1.0, 1.0)],
            "normals": vec![[0, 1, 0]; 4],
            "uv2": [[0, 0], [1, 0], [0, 1], [1, 1]],
            "indices": [0, 2, 1, 1, 2, 3]});
        let mut entities = self.entities.clone();
        let mut assets = vec![json!({"id": "quad", "kind": "mesh", "path": "quad.json"})];
        if self.environment {
            assets.push(json!({"id": "gi", "kind": "indirect", "path": "gi.json"}));
            let mut diffuse = vec![[0.0; 3]; 9];
            diffuse[0] = [1.0; 3];
            let descriptor = json!({"version": 1,
                "environments": [{"edge": 1, "diffuse": diffuse, "mips": [vec!["sky.rgb32f"; 6]]}],
                "global": {"environment": 0, "rotation": [0, 0, 0, 1], "intensity": 1.0}});
            fs::write(root.join("gi.json"), descriptor.to_string()).unwrap();
            fs::write(root.join("sky.rgb32f"), 1.0_f32.to_le_bytes().repeat(3)).unwrap();
            for entity in &mut entities {
                if let Some(camera) = entity["components"].get_mut("Camera3D") {
                    camera["lighting"]["indirect"] = json!("gi");
                }
            }
        }
        let scene = json!({"schema": 1, "scene_id": "air", "entities": entities});
        let manifest = json!({"schema": 1, "name": "air", "startup_scene": "scene.json",
            "assets": assets});
        fs::write(root.join("quad.json"), quad.to_string()).unwrap();
        fs::write(root.join("scene.json"), scene.to_string()).unwrap();
        fs::write(root.join("project.json"), manifest.to_string()).unwrap();
        collect(&root.join("project.json"), &self.request)
    }
    fn collect(&self) -> CollectedScene {
        self.try_collect().unwrap()
    }
    fn hash(&self) -> String {
        self.collect().input_hash
    }
    /// Whether the maps under this scene also fit the camera `other`.
    fn fits(&self, other: &str) -> bool {
        let warning = ToolWarning::CameraAtmosphereDiffers {
            camera: other.to_owned(),
        };
        !self.collect().warnings.contains(&warning)
    }
}

/// The light of the static sun `id` as the bake gets it.
fn light(collected: &CollectedScene, id: &str) -> [f32; 3] {
    let mut lights = collected.input.lights.iter();
    lights.find(|light| light.entity == id).unwrap().intensity
}

fn faces(collected: &CollectedScene) -> &[Vec<[f32; 3]>; 6] {
    let Sky::Cube {
        edge,
        faces,
        rotation,
        intensity,
    } = &collected.input.sky
    else {
        panic!("the sky is no cube");
    };
    assert_eq!((*edge, *intensity), (64, 1.0));
    assert_eq!(*rotation, [0.0, 0.0, 0.0, 1.0]);
    faces
}

#[track_caller]
fn assert_near(found: [f32; 3], expected: [f64; 3], tolerance: f64) {
    for (found, expected) in found.into_iter().zip(expected) {
        let difference = (f64::from(found) - expected).abs();
        assert!(
            difference <= tolerance * expected,
            "{found} is not {expected}"
        );
    }
}

/// Irradiance / pi on level ground: 128 x 256 directions, evenly over the squared cosine.
fn hemisphere(altitude: f64, toward: [f64; 3], irradiance: f64) -> [f64; 3] {
    let model = SkyModel::new(&AtmosphereSettings::default());
    let mut sum = [0.0; 3];
    for ring in 0..128 {
        let up = ((f64::from(ring) + 0.5) / 128.0).sqrt();
        let across = (1.0 - up * up).sqrt();
        for step in 0..256 {
            let (sin, cos) = ((f64::from(step) + 0.5) / 256.0 * 2.0 * PI).sin_cos();
            let from = [across * cos, up, across * sin];
            let light = sky_radiance(&model, altitude, from, toward, [irradiance; 3], 0.0);
            for (sum, light) in sum.iter_mut().zip(light) {
                *sum += light / (128.0 * 256.0);
            }
        }
    }
    sum
}

/// Every unit and factor shows here: the texel is `ambient + intensity * lux * exposure * GROUND`.
#[test]
fn every_texel_of_an_open_floor_holds_the_integral_of_the_sky() {
    let mut fixture = fixture();
    fixture.atmosphere()["intensity"] = json!(1.5);
    fixture.of("sun")["DirectionalLight"]["lux"] = json!(8.0);
    fixture.camera()["lighting"]["ambient"] = json!(0.02);
    fixture.request.settings = BakeSettings {
        texels_per_metre: 2.0,
        samples: 16_384,
        bounces: 1,
        ..BakeSettings::default()
    };
    // Not 1.5 times brighter above the air: the setting only scales what the air scatters.
    let irradiance = 8.0 * 0.25 * 1.5;
    let collected = fixture.collect();
    let plan = plan(
        &collected.input,
        &collected.settings,
        collected.texel_budget,
    )
    .unwrap();
    let control = BakeControl {
        threads: NonZeroUsize::MIN.saturating_add(3),
        cancel: &AtomicBool::new(false),
        progress: &|_| {},
    };
    let output = bake(&collected.input, &collected.settings, &plan, &control).unwrap();
    let model = hemisphere(2.0, direction(30.0, 40.0), irradiance);
    let [region] = output.regions.as_slice() else {
        panic!("one receiver");
    };
    assert!(region.size[0] >= 4 && region.size[1] >= 4);
    let map = &output.maps[region.lightmap];
    for y in region.origin[1]..region.origin[1] + region.size[1] {
        for x in region.origin[0]..region.origin[0] + region.size[0] {
            let texel = map.pixels[(y * map.size[0] + x) as usize];
            assert_near(texel, model.map(|v| v + 0.02), 0.03);
            assert_near(texel, GROUND.map(|v| v * irradiance + 0.02), 0.03);
        }
    }
}

/// Independent values in single texels, so that a mirrored or turned cube fails: the sun is
/// between +Z and +X, and no two of the four sides are equally bright.
#[test]
fn the_cube_holds_the_radiance_of_each_direction() {
    let expected = [
        (0, 20, 10, [0.028_554_7, 0.046_290_1, 0.079_354_3]),
        (1, 20, 10, [0.016_031_1, 0.031_754_9, 0.061_671_4]),
        (2, 32, 32, [0.004_672_72, 0.009_891_27, 0.022_970_4]),
        (2, 10, 50, [0.005_464_02, 0.011_584_9, 0.026_692_0]),
        // The planet, lit by the sun through the air.
        (3, 32, 32, [0.042_247_6, 0.035_997_8, 0.027_810_9]),
        (4, 20, 50, [0.033_322_7, 0.050_077_9, 0.082_120_4]),
        (4, 40, 5, [0.042_249_0, 0.036_001_9, 0.027_822_6]),
        (5, 20, 50, [0.015_614_1, 0.031_035_9, 0.060_726_1]),
    ];
    let collected = fixture().collect();
    for (face, row, column, radiance) in expected {
        let texel: [f32; 3] = faces(&collected)[face][row * 64 + column];
        assert_near(texel, radiance, 0.02);
    }
}

#[test]
fn the_sky_has_no_sun_disk_and_adds_up_over_the_suns_and_the_ambient_light() {
    let mut one = fixture();
    // Through the middle of a texel of the face +Y.
    let middle = f64::from(0.5_f32 / 32.0);
    let toward = [middle, 1.0, middle];
    let elevation = (1.0 / (1.0 + 2.0 * middle * middle).sqrt()).asin();
    *one.of("sun") = sun("sun", elevation.to_degrees(), 45.0, 4.0)["components"].take();
    one.atmosphere()["sun_angular_diameter"] = json!(0.0);
    let without = one.collect();
    one.atmosphere()["sun_angular_diameter"] = json!(0.5);
    let with = one.collect();
    assert_eq!(faces(&without), faces(&with));
    // The disk of a diameter of 0.5 has the radiance 5.
    let texel = faces(&with)[2][32 * 64 + 32];
    assert!(texel.iter().all(|v| *v < 0.5), "{texel:?} at {toward:?}");

    let mut other = fixture();
    let low = sun("sun", 12.0, 200.0, 12.0)["components"].take();
    *other.of("sun") = low;
    let mut both = fixture();
    both.entities.push(sun("second", 12.0, 200.0, 12.0));
    both.camera()["lighting"]["ambient"] = json!(0.25);
    let (first, second, both) = (fixture().collect(), other.collect(), both.collect());
    for face in 0..6 {
        for index in (0..64 * 64).step_by(37) {
            let sum: [f64; 3] = std::array::from_fn(|channel| {
                let sky = |of: &CollectedScene| f64::from(faces(of)[face][index][channel]);
                sky(&first) + sky(&second) + 0.25
            });
            assert_near(faces(&both)[face][index], sum, 1e-5);
        }
    }
}

#[test]
fn a_static_sun_gets_the_light_that_the_air_leaves_at_the_altitude_of_the_camera() {
    // 4 lx x 0.25 = 1 above the air.
    let mut fixture = fixture().without_sky();
    let collected = fixture.collect();
    assert_eq!(collected.input.sky, Sky::None);
    assert_near(light(&collected, "sun"), REACHES_2M, 0.005);
    // The direction does not change.
    let shape = collected.input.lights[0].shape;
    let BakeLightShape::Directional { toward } = shape else {
        panic!("{shape:?}");
    };
    let expected = direction(30.0, 40.0);
    assert!(
        toward
            .iter()
            .zip(expected)
            .all(|(a, b)| (f64::from(*a) - b).abs() < 1e-6)
    );

    // `intensity` scales the sky only.
    fixture.atmosphere()["intensity"] = json!(7.0);
    assert_near(light(&fixture.collect(), "sun"), REACHES_2M, 0.005);
    fixture.height(3000.0);
    assert_near(light(&fixture.collect(), "sun"), REACHES_3000M, 0.005);
    // The renderer's altitude does not go below the ground.
    fixture.height(-500.0);
    let below = light(&fixture.collect(), "sun");
    fixture.height(0.0);
    assert_eq!(light(&fixture.collect(), "sun"), below);

    // Colour, lux and exposure multiply it.
    fixture.height(2.0);
    *fixture.of("sun") = sun("sun", 10.0, 0.0, 40.0)["components"].take();
    fixture.of("sun")["LightmapStatic"] = json!({});
    fixture.of("sun")["DirectionalLight"]["color"] = json!([1.0, 0.5, 0.25]);
    let [red, green, blue] = LOW_SUN_REACHES_2M;
    let expected = [10.0 * red, 5.0 * green, 2.5 * blue];
    assert_near(light(&fixture.collect(), "sun"), expected, 0.005);
    // Nothing reaches the ground from below the horizon.
    *fixture.of("sun") = sun("sun", -3.0, 0.0, 40.0)["components"].take();
    fixture.of("sun")["LightmapStatic"] = json!({});
    assert_eq!(light(&fixture.collect(), "sun"), [0.0; 3]);
}

#[test]
fn a_camera_on_a_turned_and_moved_parent_has_its_world_height() {
    let mut fixture = fixture().without_sky();
    fixture.entities.push(
        json!({"id": "tower", "name": "tower", "components": {"Transform": {
        "position": [5, 1000, 5], "rotation": [0.0, 0.0, 0.707_106_77, 0.707_106_77]}}}),
    );
    let cam = fixture.entities.iter_mut().find(|e| e["id"] == "cam");
    cam.unwrap()["parent"] = json!("tower");
    // Local +X points up.
    fixture.of("cam")["Transform"]["position"] = json!([2000, 7, 0]);
    let collected = fixture.collect();
    assert_near(light(&collected, "sun"), REACHES_3000M, 0.005);

    fixture.of("tower")["Transform"] = json!({"position": [0, 0, 0]});
    fixture.of("cam")["Transform"]["position"] = json!([0, 3000, 0]);
    assert_eq!(fixture.hash(), collected.input_hash);
}

#[test]
fn the_first_four_enabled_directional_lights_are_the_suns() {
    let mut fixture = fixture().without_sky();
    fixture.entities.retain(|entity| entity["id"] != "sun");
    // Out of order on purpose.
    for id in ["d", "f", "a", "c", "e", "b"] {
        fixture.entities.push(sun(id, 30.0, 40.0, 4.0));
        fixture.of(id)["LightmapStatic"] = json!({});
    }
    fixture.of("a")["DirectionalLight"]["enabled"] = json!(false);
    let collected = fixture.collect();
    for id in ["b", "c", "d", "e"] {
        assert_near(light(&collected, id), REACHES_2M, 0.005);
    }
    assert_eq!(light(&collected, "f"), [1.0; 3]);

    // A light that is not static takes a place too, and that changes the hash.
    fixture.of("a")["DirectionalLight"]["enabled"] = json!(true);
    fixture
        .of("a")
        .as_object_mut()
        .unwrap()
        .remove("LightmapStatic");
    let taken = fixture.collect();
    assert_eq!(light(&taken, "e"), [1.0; 3]);
    assert_ne!(taken.input_hash, collected.input_hash);
    // Another kind of light on the entity of a sun stays as it is.
    fixture.of("b")["PointLight"] = json!({"lumens": 16.0 * PI, "range": 5.0});
    let lamp = fixture.collect();
    let point = |light: &&engine_lightmap::BakeLight| {
        light.entity == "b" && matches!(light.shape, BakeLightShape::Point { .. })
    };
    let point = lamp.input.lights.iter().find(point).unwrap();
    // 16 pi lm / 4 pi sr x 0.25 = 1 cd.
    assert_near(point.intensity, [1.0; 3], 1e-5);
}

#[test]
fn only_what_the_camera_shows_enters_the_bake() {
    let features = |sky: bool, aerial: bool, lighting: Option<bool>| {
        let mut features = json!({"engine.atmosphere": sky, "engine.atmosphere.aerial": aerial});
        if let Some(lighting) = lighting {
            features["engine.atmosphere.lighting"] = json!(lighting);
        }
        features
    };
    let mut plain = fixture();
    plain.camera()["lighting"]["ambient"] = json!(0.5);
    plain.camera().as_object_mut().unwrap().remove("atmosphere");
    let plain = plain.collect();
    assert_eq!(plain.input.sky, Sky::Constant([0.5; 3]));
    assert_eq!(light(&plain, "sun"), [1.0; 3]);

    let collected = |features: Value, intensity: f32| {
        let mut fixture = fixture();
        fixture.camera()["lighting"]["ambient"] = json!(0.5);
        fixture.camera()["render_features"] = features;
        fixture.atmosphere()["intensity"] = json!(intensity);
        fixture.collect()
    };
    // Without both passes, or without intensity, the scene bakes as one without an atmosphere.
    for off in [
        collected(features(false, false, None), 1.0),
        collected(features(false, false, Some(true)), 1.0),
        collected(json!({}), 0.0),
    ] {
        assert_eq!(off.input, plain.input);
        assert_eq!(off.input_hash, plain.input_hash);
    }
    // Aerial perspective alone, or the sky without its light on surfaces: only the sun changes.
    for sun_only in [
        collected(features(false, true, None), 1.0),
        collected(features(true, true, Some(false)), 1.0),
    ] {
        assert_eq!(sun_only.input.sky, Sky::Constant([0.5; 3]));
        assert_near(light(&sun_only, "sun"), REACHES_2M, 0.005);
        assert_ne!(sun_only.input_hash, plain.input_hash);
    }
    for lit in [
        collected(features(true, false, None), 1.0),
        collected(features(false, true, Some(true)), 1.0),
    ] {
        faces(&lit);
    }
    // No sun, no sky.
    let mut dark = fixture();
    dark.of("sun")["DirectionalLight"]["enabled"] = json!(false);
    assert_eq!(dark.collect().input.sky, Sky::Constant([0.0; 3]));
}

#[test]
fn a_global_environment_replaces_the_sky_but_not_the_air_in_front_of_the_sun() {
    let mut fixture = fixture();
    fixture.environment = true;
    let base = fixture.collect();
    let Sky::Cube { edge: 1, faces, .. } = &base.input.sky else {
        panic!("{:?}", base.input.sky);
    };
    assert_eq!(faces[0], [[1.0; 3]]);
    assert_near(light(&base, "sun"), REACHES_2M, 0.005);

    // Only the sky depends on these.
    for (name, value) in [
        ("mie_anisotropy", json!(0.5)),
        ("ground_albedo", json!([0.5, 0.5, 0.5])),
        ("intensity", json!(2.0)),
    ] {
        fixture.atmosphere()[name] = value;
        assert_eq!(fixture.hash(), base.input_hash, "{name}");
    }
    fixture.atmosphere()["mie_absorption"] = json!(1e-5);
    assert_ne!(fixture.hash(), base.input_hash);
}

#[test]
fn the_hash_covers_what_attenuates_a_sun_and_nothing_else() {
    type Edit = fn(&mut Fixture);
    let base = fixture().without_sky().hash();
    let changes: [(&str, Edit); 14] = [
        ("planet_radius", |f| {
            f.atmosphere()["planet_radius"] = json!(6.3e6)
        }),
        ("atmosphere_radius", |f| {
            f.atmosphere()["atmosphere_radius"] = json!(6.45e6)
        }),
        ("rayleigh_scattering", |f| {
            f.atmosphere()["rayleigh_scattering"] = json!([5.802e-6, 13.558e-6, 34e-6]);
        }),
        ("rayleigh_scale_height", |f| {
            f.atmosphere()["rayleigh_scale_height"] = json!(8001)
        }),
        ("mie_scattering", |f| {
            f.atmosphere()["mie_scattering"] = json!(4e-6)
        }),
        ("mie_absorption", |f| {
            f.atmosphere()["mie_absorption"] = json!(4e-7)
        }),
        ("mie_scale_height", |f| {
            f.atmosphere()["mie_scale_height"] = json!(1201)
        }),
        ("ozone_absorption", |f| {
            f.atmosphere()["ozone_absorption"] = json!([0.65e-6, 1.9e-6, 0.085e-6]);
        }),
        ("ozone_center_height", |f| {
            f.atmosphere()["ozone_center_height"] = json!(25_001)
        }),
        ("ozone_width", |f| {
            f.atmosphere()["ozone_width"] = json!(15_001)
        }),
        ("sun_angular_diameter", |f| {
            f.atmosphere()["sun_angular_diameter"] = json!(0.01)
        }),
        ("altitude", |f| f.height(2.5)),
        ("no atmosphere", |f| *f.atmosphere() = Value::Null),
        ("both passes off", |f| {
            f.camera()["render_features"] =
                json!({"engine.atmosphere": false, "engine.atmosphere.aerial": false});
        }),
    ];
    let mut seen = std::collections::BTreeMap::from([(base.clone(), "nothing")]);
    for (name, edit) in changes {
        let mut changed = fixture().without_sky();
        edit(&mut changed);
        let last = seen.insert(changed.hash(), name);
        if name == "both passes off" {
            assert_eq!(last, Some("no atmosphere"));
        } else {
            assert_eq!(last, None, "{name}");
        }
    }

    let same: [(&str, Edit); 9] = [
        ("mie_anisotropy", |f| {
            f.atmosphere()["mie_anisotropy"] = json!(0.5)
        }),
        ("ground_albedo", |f| {
            f.atmosphere()["ground_albedo"] = json!([0.5, 0.5, 0.5])
        }),
        ("intensity", |f| f.atmosphere()["intensity"] = json!(2.0)),
        ("aerial_perspective_scale", |f| {
            f.atmosphere()["aerial_perspective_scale"] = json!(3.0);
        }),
        ("sky pass off", |f| {
            f.camera()["render_features"] = json!({"engine.atmosphere": false});
        }),
        ("camera moved sideways and turned", |f| {
            f.of("cam")["Transform"] = json!({"position": [50, 2, -9], "rotation": [0, 1, 0, 0]});
        }),
        ("clouds and fog", |f| {
            f.camera()["clouds"] = json!({"shadow_strength": 1.0});
            f.camera()["fog"] = json!({});
        }),
        ("another camera", |f| {
            f.entities
                .push(json!({"id": "z", "name": "z", "components": {
                "Transform": {"position": [0, 900, 0]},
                "Camera3D": {"active": false, "atmosphere": {"mie_scattering": 1e-3}}}}));
        }),
        ("a fill light that is not static", |f| {
            f.entities.push(sun("zz", 60.0, 10.0, 1.0));
        }),
    ];
    for (name, edit) in same {
        let mut changed = fixture().without_sky();
        edit(&mut changed);
        assert_eq!(changed.hash(), base, "{name}");
    }
}

#[test]
fn the_hash_covers_the_settings_of_the_sky_and_suns_that_are_not_static() {
    type Edit = fn(&mut Fixture);
    let dynamic = || {
        let mut fixture = fixture();
        let sun = fixture.of("sun").as_object_mut().unwrap();
        sun.remove("LightmapStatic");
        fixture
    };
    let base = dynamic().collect();
    assert!(base.input.lights.is_empty());
    let changes: [(&str, Edit); 9] = [
        ("mie_anisotropy", |f| {
            f.atmosphere()["mie_anisotropy"] = json!(0.5)
        }),
        ("ground_albedo", |f| {
            f.atmosphere()["ground_albedo"] = json!([0.3, 0.3, 0.4])
        }),
        ("intensity", |f| f.atmosphere()["intensity"] = json!(2.0)),
        ("mie_scattering", |f| {
            f.atmosphere()["mie_scattering"] = json!(4e-6)
        }),
        ("altitude", |f| f.height(2.5)),
        ("lux", |f| {
            f.of("sun")["DirectionalLight"]["lux"] = json!(5.0)
        }),
        ("colour", |f| {
            f.of("sun")["DirectionalLight"]["color"] = json!([1.0, 1.0, 0.5])
        }),
        ("direction", |f| {
            f.of("sun")["Transform"]["rotation"] = json!([0, 0, 0, 1])
        }),
        ("ambient", |f| {
            f.camera()["lighting"]["ambient"] = json!(0.5)
        }),
    ];
    let mut seen = vec![base.input_hash.clone()];
    for (name, edit) in changes {
        let mut changed = dynamic();
        edit(&mut changed);
        let changed = changed.collect();
        assert!(!seen.contains(&changed.input_hash), "{name}");
        assert_ne!(changed.input.sky, base.input.sky, "{name}");
        seen.push(changed.input_hash);
    }

    let same: [(&str, Edit); 4] = [
        // Only the disk, which is not baked, and the fading of a static sun depend on it.
        ("sun_angular_diameter", |f| {
            f.atmosphere()["sun_angular_diameter"] = json!(0.1)
        }),
        ("aerial_perspective_scale", |f| {
            f.atmosphere()["aerial_perspective_scale"] = json!(0.0);
        }),
        ("place of the sun", |f| {
            f.of("sun")["Transform"]["position"] = json!([1, 2, 3])
        }),
        ("shadows of the sun", |f| {
            f.of("sun")["DirectionalLight"]["shadows"] = json!({"enabled": true});
        }),
    ];
    for (name, edit) in same {
        let mut changed = dynamic();
        edit(&mut changed);
        let changed = changed.collect();
        assert_eq!(changed.input_hash, base.input_hash, "{name}");
        assert_eq!(changed.input, base.input, "{name}");
    }
}

#[test]
fn a_camera_with_another_atmosphere_or_altitude_is_named() {
    let second = |camera: Value, height: f32| {
        let mut fixture = fixture().without_sky();
        fixture
            .entities
            .push(json!({"id": "second", "name": "second", "components": {
            "Transform": {"position": [9, height, 9]}, "Camera3D": camera}}));
        fixture
    };
    let mut lighting = json!({"active": false, "lighting": {"exposure": 0.25}});
    assert!(
        !second(lighting.clone(), 2.0).fits("second"),
        "no atmosphere"
    );
    lighting["atmosphere"] = json!({"mie_scale_height": 1300});
    assert!(!second(lighting.clone(), 2.0).fits("second"), "a setting");
    lighting["atmosphere"] = json!({"aerial_perspective_scale": 9.0});
    assert!(!second(lighting.clone(), 200.0).fits("second"), "altitude");
    let same = second(lighting.clone(), 2.0);
    assert!(same.fits("second"), "this setting is not baked");
    assert!(same.fits("cam"), "the baked camera fits itself");

    // The atmosphere of the camera that is baked counts, not that of the first one.
    let mut other = second(lighting, 200.0);
    other.request.camera = Some("second".into());
    assert!(other.fits("second") && !other.fits("cam"));

    // Nothing in the maps depends on an atmosphere here.
    let mut unlit = second(json!({"active": false}), 200.0);
    unlit
        .of("sun")
        .as_object_mut()
        .unwrap()
        .remove("LightmapStatic");
    assert!(unlit.fits("second"));
}

/// Values at the limits of the loader give finite light, and values beyond them its error.
#[test]
fn extreme_settings_stay_finite_and_wrong_ones_are_refused() {
    let thin = json!({"planet_radius": 1e3, "atmosphere_radius": 1100, "mie_anisotropy": 0.99,
        "rayleigh_scattering": [0.01, 0.01, 0.01], "mie_scattering": 0.01, "mie_absorption": 0.01,
        "rayleigh_scale_height": 1, "mie_scale_height": 1, "ozone_width": 1,
        "ozone_center_height": 0, "intensity": 1000, "sun_angular_diameter": 0.5});
    let thick = json!({"planet_radius": 1e8, "atmosphere_radius": 1.1e8, "mie_anisotropy": -0.99,
        "rayleigh_scattering": [0.01, 0, 0], "mie_scattering": 0.01, "mie_absorption": 0,
        "rayleigh_scale_height": 1e6, "mie_scale_height": 1e6, "intensity": 1000,
        "ground_albedo": [1, 1, 1], "sun_angular_diameter": 0});
    for (atmosphere, height) in [
        (&thin, 0.0),
        (&thin, 1e30),
        (&thick, 5e6),
        (&json!({}), -1e30),
    ] {
        let mut fixture = fixture();
        *fixture.atmosphere() = atmosphere.clone();
        fixture.height(height);
        fixture.camera()["lighting"]["exposure"] = json!(1000.0);
        fixture.of("sun")["DirectionalLight"]["lux"] = json!(200_000.0);
        let collected = fixture.collect();
        let bright = |v: &f32| v.is_finite() && (0.0..=60_000.0).contains(v);
        for face in faces(&collected) {
            assert!(face.as_flattened().iter().all(bright), "{atmosphere}");
        }
        assert!(
            light(&collected, "sun")
                .iter()
                .all(|v| v.is_finite() && *v >= 0.0)
        );
    }
    for (name, value) in [
        ("planet_radius", json!(0)),
        ("atmosphere_radius", json!(1e39)),
        ("mie_scale_height", json!(0)),
        ("mie_anisotropy", json!(1)),
        ("intensity", json!(-1)),
        ("ozone_width", json!(0)),
    ] {
        let mut fixture = fixture();
        fixture.atmosphere()[name] = value;
        let error = fixture.try_collect().unwrap_err();
        assert_eq!(error.code(), "camera3d.atmosphere.invalid", "{name}");
    }
}
