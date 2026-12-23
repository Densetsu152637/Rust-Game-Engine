//! GPU tests of the shadows of `world.foliage` on itself and on the ground, against the
//! same scene without shadows and against traced rays. Run with
//! `cargo test -p engine-world-render --test gpu_foliage_shadows -- --ignored --test-threads=1 --nocapture`.
use bevy_ecs::prelude::*;
use engine_core::Result;
use engine_foliage::{FoliageField, FoliageType, Impostor, Instance, LodBands, WindParams};
use engine_project::content::{Mesh, Texture, Vertex};
use engine_project::world::foliage::{
    FoliageRenderItem, FoliageRenderSet, FoliageRenderType, RenderImpostor,
};
use engine_render_pipeline::*;
use engine_render_wgpu::WgpuOptions;
use glam::{Mat4, Vec3, Vec4};
use std::sync::Arc;

const SIZE: [u32; 2] = [640, 480];
/// Width and height of the impostor cards in metres.
const CARD: [f32; 2] = [2.0, 3.0];

/// Shadow visibility of light 0 with `engine_sun_contact` (r) and without (g), and 1
/// in blue where the ground shows.
const GROUND_WGSL: &str = "
#import engine::material
struct Output {
    @builtin(position) position: vec4<f32>,
    @location(0) world: vec3<f32>,
}
@vertex fn vs_main(vertex: EngineVertex, @builtin(instance_index) instance: u32) -> Output {
    var out: Output;
    let world = engine_world_from_local(instance) * vec4<f32>(vertex.position, 1.0);
    out.position = engine_clip_from_world() * world;
    out.world = world.xyz;
    return out;
}
@fragment fn fs_main(input: Output) -> @location(0) vec4<f32> {
    let n = vec3<f32>(0.0, 1.0, 0.0);
    let filtered = engine_light_visibility(engine_light(0u), input.world, n);
    let v = normalize(engine_camera_position() - input.world);
    let contact = engine_sun_contact(input.world, cross(dpdx(input.world), dpdy(input.world)), v);
    return vec4<f32>(filtered * contact, filtered, 1.0, 1.0);
}
";

/// A field of impostors only, `texture` on each, at the places (x, z).
fn impostors(texture: Texture, places: &[[f32; 2]]) -> Result<World> {
    // Not drawn: the cards take over at one metre.
    let corner = |x: f32, y: f32| Vertex {
        position: [x, y, 0.0],
        uv: [0.0; 2],
        color: [1.0; 4],
    };
    let mesh = Arc::new(Mesh {
        uv2: vec![],
        normals: Vec::new(),
        vertices: vec![corner(-1.0, 0.0), corner(1.0, 0.0), corner(0.0, 1.0)],
        indices: vec![0, 1, 2],
    });
    let mut kind = FoliageType::new("tree", "m");
    kind.impostor = Some(Impostor {
        texture: "card".into(),
        size: CARD,
    });
    kind.impostor_distance = Some(1.0);
    kind.cull_distance = Some(200.0);
    kind.validate().unwrap();
    let texture = Arc::new(texture);
    let render_type = FoliageRenderType {
        name: "tree".to_owned(),
        meshes: vec![mesh],
        texture: Some(texture.clone()),
        tint: [1.0; 4],
        impostor: Some(RenderImpostor {
            texture,
            size: CARD,
        }),
        bands: LodBands::for_type(&kind, 200.0, 1.0, 0.1),
        wind_weight: 0.0,
    };
    let mut field = FoliageField::new(32.0)?;
    for &[x, z] in places {
        field.insert(Instance::new(0, [x, 0.0, z]))?;
    }
    let mut world = World::new();
    world.insert_resource(FoliageRenderSet {
        items: vec![FoliageRenderItem {
            owner: Entity::PLACEHOLDER,
            id: "trees".into(),
            types: vec![render_type],
            field: Arc::new(field),
            wind: WindParams::default(),
        }],
    });
    Ok(world)
}

fn pipeline() -> Result<ScenePipeline> {
    let gpu = GpuContext::headless_with_options(&WgpuOptions::default())?;
    eprintln!("adapter: {:?}", gpu.adapter.get_info().name);
    let mut pipeline = ScenePipeline::new(gpu)?;
    let mut features = PipelineFeatures::default();
    engine_world_render::register_all(&mut features)?;
    pipeline.add_features(features.0)?;
    Ok(pipeline)
}

fn view(eye: Vec3, target: Vec3) -> Result<ViewData> {
    let camera = glam::camera::rh::view::look_at_mat4(eye, target, Vec3::Y).inverse();
    let projection = glam::camera::rh::proj::directx::perspective(0.8, 4.0 / 3.0, 0.1, 200.0);
    let mut view = ViewData::new(ViewId::MAIN, camera, projection, SIZE, SIZE)?;
    view.ambient = Vec3::ZERO;
    Ok(view)
}

fn render(
    pipeline: &mut ScenePipeline,
    world: &World,
    view: &ViewData,
    meshes: &[SceneMesh<'_>],
    light: Light,
) -> Result<HdrImage> {
    let format = wgpu::TextureFormat::Rgba8UnormSrgb;
    let texture = pipeline
        .gpu()
        .device
        .create_texture(&wgpu::TextureDescriptor {
            label: Some("foliage shadow target"),
            size: wgpu::Extent3d {
                width: SIZE[0],
                height: SIZE[1],
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
        });
    pipeline.render_view(
        &SceneFrame {
            view,
            meshes,
            lights: &LightList {
                lights: vec![light],
            },
            world: Some(world),
        },
        &OutputTarget {
            view: texture.create_view(&Default::default()),
            format,
            size: SIZE,
            viewport: Viewport::full(SIZE),
        },
        &mut NoHost,
    )?;
    pipeline.gpu().check_errors()?;
    Ok(pipeline.read_scene_hdr(view.id)?)
}

/// Impostor cards stand upright, take their light as the ground does, and cast shadows,
/// so each stands in its own. They must not go dark for it.
#[test]
#[ignore = "requires a native GPU adapter"]
fn impostors_under_a_shadowed_sun_keep_their_light() -> Result<()> {
    let mut pipeline = pipeline()?;
    let white = Texture {
        width: 1,
        height: 1,
        pixels: vec![255; 4],
    };
    // Far enough apart not to shade each other under these suns.
    let world = impostors(white, &[[-12.0, 0.0], [0.0, 0.0], [12.0, 0.0]])?;
    for distance in [12.0, 40.0] {
        let view = view(Vec3::new(3.0, 2.0, distance), Vec3::new(0.0, 1.5, 0.0))?;
        for toward in [
            Vec3::new(-0.4, 0.8, 1.0),
            Vec3::new(0.7, 0.8, 0.8),
            Vec3::new(0.2, 0.5, 1.0),
        ] {
            let sun = Light::directional(-toward.normalize(), Vec3::ONE, 3.0);
            let mut brightness = |light| -> Result<f32> {
                let image = render(&mut pipeline, &world, &view, &[], light)?;
                Ok(image.pixels.iter().map(|p| p[1]).sum())
            };
            let bare = brightness(sun)?;
            let share = brightness(sun.with_shadow(ShadowSettings::default()))? / bare;
            eprintln!("{distance} m, sun {toward}: the cards keep {share:.3} of their sun");
            assert!(bare > 100.0, "the cards are in view: {bare}");
            assert!(share > 0.45, "{distance} m, sun {toward}: {share}");
        }
    }
    Ok(())
}

/// The part of a card at the origin that faces +z and is cut out right of the middle,
/// widened by `spare` metres on every side: whether a ray from `place` on the ground
/// toward the sun passes it by.
fn passes_the_card(place: Vec3, toward: Vec3, spare: f32) -> bool {
    let distance = -place.z / toward.z;
    let at = place + toward * distance;
    let hit = distance > -spare
        && (-CARD[0] * 0.5 - spare..=spare).contains(&at.x)
        && (-spare..=CARD[1] + spare).contains(&at.y);
    !hit
}

/// Cards cut out by their texture: half a card is empty. The ground beside them stays in
/// the sun, and the shadow behind them keeps its edge within the filter's reach.
#[test]
#[ignore = "requires a native GPU adapter"]
fn the_ground_around_cut_out_cards_keeps_its_light() -> Result<()> {
    let mut pipeline = pipeline()?;
    let half = Texture {
        width: 2,
        height: 1,
        pixels: vec![255, 255, 255, 255, 255, 255, 255, 0],
    };
    let world = impostors(half, &[[0.0, 0.0]])?;
    let corner = |x: f32, z: f32| EngineVertex {
        position: [x, 0.0, z],
        uv: [0.0; 2],
        color: [1.0; 4],
        normal: [0.0, 1.0, 0.0],
    };
    let ground = GpuMesh::from_engine_vertices(
        &pipeline.gpu().device,
        "ground",
        &[
            corner(-20.0, -20.0),
            corner(-20.0, 20.0),
            corner(20.0, 20.0),
            corner(20.0, -20.0),
        ],
        &[0, 1, 2, 0, 2, 3],
    )?;
    let receiver = [SceneMesh {
        id: "ground",
        mesh: ground,
        world_from_local: Mat4::IDENTITY,
        shader: Some(GROUND_WGSL),
        params: MaterialParams::default(),
        base_color: None,
        metallic_roughness: None,
        normal_map: None,
        lightmap: None,
    }];
    // Cards turn to the camera about the vertical, so this one faces +z.
    let eye = Vec3::new(0.0, 3.0, 7.0);
    let view = view(eye, Vec3::ZERO)?;
    let world_from_clip = view.clip_from_world().inverse();
    for toward in [
        Vec3::new(-1.0, 0.8, -0.6),
        Vec3::new(0.7, 0.9, -0.8),
        Vec3::new(0.3, 0.6, 1.0),
    ] {
        let toward = toward.normalize();
        let light =
            Light::directional(-toward, Vec3::ONE, 3.0).with_shadow(ShadowSettings::default());
        let image = render(&mut pipeline, &world, &view, &receiver, light)?;
        let (mut lit, mut widened, mut far) = (0, 0, 0);
        for y in 0..SIZE[1] {
            for x in 0..SIZE[0] {
                let [visibility, filtered, is_ground, _] = image.pixel(x, y);
                let clip = Vec4::new(
                    (x as f32 + 0.5) / SIZE[0] as f32 * 2.0 - 1.0,
                    1.0 - (y as f32 + 0.5) / SIZE[1] as f32 * 2.0,
                    1.0,
                    1.0,
                );
                let point = world_from_clip * clip;
                let direction = point.truncate() / point.w - eye;
                if is_ground < 0.5 || direction.y >= 0.0 {
                    continue;
                }
                let place = eye - direction * (eye.y / direction.y);
                if place.length() > 15.0 || !passes_the_card(place, toward, 0.0) {
                    continue;
                }
                lit += 1;
                if visibility < filtered - 0.01 {
                    widened += 1;
                    // Shadow texels are 2 to 5 cm here.
                    far += usize::from(passes_the_card(place, toward, 0.3));
                }
            }
        }
        eprintln!(
            "sun {toward}: {widened} of {lit} sunny pixels darkened, {far} far from the card"
        );
        assert!(lit > 50_000, "{lit}");
        assert_eq!(far, 0, "sun {toward}");
        assert!(widened * 1_000 < lit, "sun {toward}: {widened} of {lit}");
    }
    Ok(())
}
