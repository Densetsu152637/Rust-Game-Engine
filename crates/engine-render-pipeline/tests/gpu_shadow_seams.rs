//! GPU tests of shadows where casters meet their receivers: rooms of planes without
//! thickness, compared pixel by pixel with rays traced through the same planes.
//! Measured values are printed; run with
//! `cargo test -p engine-render-pipeline --test gpu_shadow_seams -- --ignored --test-threads=1 --nocapture`.

use engine_render_pipeline::BoxResult as Result;
use engine_render_pipeline::*;
use engine_render_wgpu::WgpuOptions;
use glam::{Mat4, Quat, Vec3, Vec4};
use std::sync::Arc;

/// Light 0's shadow visibility with `engine_sun_contact` (r) and without (b), zero on
/// surfaces facing away from it, and cascade index (g).
const VISIBILITY_WGSL: &str = "
#import engine::material
struct Output {
    @builtin(position) position: vec4<f32>,
    @location(0) world: vec3<f32>,
    @location(1) normal: vec3<f32>,
}
@vertex fn vs_main(vertex: EngineVertex, @builtin(instance_index) instance: u32) -> Output {
    var out: Output;
    let world = engine_world_from_local(instance) * vec4<f32>(vertex.position, 1.0);
    out.position = engine_clip_from_world() * world;
    out.world = world.xyz;
    out.normal = (engine_normal_from_local(instance) * vec4<f32>(vertex.normal, 0.0)).xyz;
    return out;
}
@fragment fn fs_main(input: Output) -> @location(0) vec4<f32> {
    let light = engine_light(0u);
    let n = normalize(input.normal);
    let v = normalize(engine_camera_position() - input.world);
    let lit = any(engine_light_incident(light, input.world, n, v).irradiance > vec3<f32>(0.0));
    let facing = select(0.0, 1.0, lit);
    let filtered = engine_light_visibility(light, input.world, n);
    let visibility = filtered * engine_sun_contact(input.world, cross(dpdx(input.world), dpdy(input.world)), v);
    return vec4<f32>(facing * visibility, f32(engine_cascade_index(light, input.world)),
        facing * filtered, 1.0);
}
";

/// The direct light of all lights with `engine_sun_contact` (r) and without (b), and that
/// contact (g).
const DIRECT_WGSL: &str = "
#import engine::material
struct Output {
    @builtin(position) position: vec4<f32>,
    @location(0) world: vec3<f32>,
    @location(1) normal: vec3<f32>,
}
@vertex fn vs_main(vertex: EngineVertex, @builtin(instance_index) instance: u32) -> Output {
    var out: Output;
    let world = engine_world_from_local(instance) * vec4<f32>(vertex.position, 1.0);
    out.position = engine_clip_from_world() * world;
    out.world = world.xyz;
    out.normal = (engine_normal_from_local(instance) * vec4<f32>(vertex.normal, 0.0)).xyz;
    return out;
}
@fragment fn fs_main(input: Output) -> @location(0) vec4<f32> {
    var surface: EngineSurface;
    surface.albedo = vec3<f32>(1.0);
    surface.metallic = 0.0;
    surface.roughness = 1.0;
    surface.normal = normalize(input.normal);
    let v = normalize(engine_camera_position() - input.world);
    let sun = engine_sun_contact(input.world, cross(dpdx(input.world), dpdy(input.world)), v);
    let contact = engine_direct_lighting_with_sun(surface, input.world, v, input.position.xy, true, sun);
    let plain = engine_direct_lighting(surface, input.world, v, input.position.xy, true);
    return vec4<f32>(contact.r, sun, plain.r, 1.0);
}
";

/// Visibility that still counts as dark: far below one step of an 8-bit image.
const DARK: f32 = 0.001;

/// A rectangle without thickness: its centre, half edges and unit normal.
#[derive(Clone, Copy)]
struct Plane {
    center: Vec3,
    right: Vec3,
    forward: Vec3,
    normal: Vec3,
}

impl Plane {
    fn world(&self) -> Mat4 {
        Mat4::from_cols(
            self.right.extend(0.0),
            self.normal.extend(0.0),
            self.forward.extend(0.0),
            self.center.extend(1.0),
        )
    }

    /// Distance along a ray to this rectangle, widened by a hair so rays cannot slip
    /// through a seam.
    fn hit(&self, origin: Vec3, direction: Vec3) -> Option<f32> {
        let slope = direction.dot(self.normal);
        if slope.abs() < 1e-7 {
            return None;
        }
        let distance = (self.center - origin).dot(self.normal) / slope;
        let place = origin + direction * distance - self.center;
        let inside = |edge: Vec3| place.dot(edge).abs() <= edge.length_squared() * 1.0001;
        (distance > 0.0 && inside(self.right) && inside(self.forward)).then_some(distance)
    }
}

/// The walls of a room of 6 x 3 x 8 metres around the origin, floor at y = 0. With
/// `window`, the west wall (x = -3) has a hole of 1 x 2 metres.
fn room(window: bool) -> Vec<Plane> {
    let plane = |center: [f32; 3], right: [f32; 3], forward: [f32; 3], normal: Vec3| Plane {
        center: center.into(),
        right: right.into(),
        forward: forward.into(),
        normal,
    };
    let west = |y: [f32; 2], z: [f32; 2]| {
        plane(
            [-3.0, (y[0] + y[1]) * 0.5, (z[0] + z[1]) * 0.5],
            [0.0, (y[1] - y[0]) * 0.5, 0.0],
            [0.0, 0.0, (z[1] - z[0]) * 0.5],
            Vec3::X,
        )
    };
    let mut planes = vec![
        plane([0.0; 3], [3.0, 0.0, 0.0], [0.0, 0.0, 4.0], Vec3::Y),
        plane(
            [0.0, 3.0, 0.0],
            [3.0, 0.0, 0.0],
            [0.0, 0.0, 4.0],
            Vec3::NEG_Y,
        ),
        plane(
            [3.0, 1.5, 0.0],
            [0.0, 1.5, 0.0],
            [0.0, 0.0, 4.0],
            Vec3::NEG_X,
        ),
        plane([0.0, 1.5, -4.0], [3.0, 0.0, 0.0], [0.0, 1.5, 0.0], Vec3::Z),
        plane(
            [0.0, 1.5, 4.0],
            [3.0, 0.0, 0.0],
            [0.0, 1.5, 0.0],
            Vec3::NEG_Z,
        ),
    ];
    if window {
        planes.extend([
            west([0.0, 1.0], [-4.0, 4.0]),
            west([2.0, 3.0], [-4.0, 4.0]),
            west([1.0, 2.0], [-4.0, -1.0]),
            west([1.0, 2.0], [1.0, 4.0]),
        ]);
    } else {
        planes.push(west([0.0, 3.0], [-4.0, 4.0]));
    }
    planes
}

/// Cameras inside the room that see every seam between them: eye and target.
const CAMERAS: [([f32; 3], [f32; 3]); 3] = [
    ([2.6, 1.6, 3.6], [-3.0, 0.8, -4.0]),
    ([-2.6, 1.6, -3.6], [3.0, 0.8, 4.0]),
    ([-2.0, 0.4, 3.0], [3.0, 3.0, -4.0]),
];

/// A sphere with smooth normals: its centre and radius.
#[derive(Clone, Copy)]
struct Ball {
    center: Vec3,
    radius: f32,
}

impl Ball {
    fn world(&self) -> Mat4 {
        Mat4::from_translation(self.center) * Mat4::from_scale(Vec3::splat(self.radius))
    }

    /// Distance along a ray from outside to the sphere.
    fn hit(&self, origin: Vec3, direction: Vec3) -> Option<f32> {
        let to = origin - self.center;
        let along = to.dot(direction);
        let depth = along * along - to.length_squared() + self.radius * self.radius;
        (depth > 0.0 && along < 0.0).then(|| -along - depth.sqrt())
    }
}

/// The unit sphere in 96 x 48 faces.
fn ball_mesh(gpu: &GpuContext) -> Result<Arc<GpuMesh>> {
    let vertex = |i: u32, j: u32| {
        let (sin_u, cos_u) = (i as f32 / 96.0 * std::f32::consts::TAU).sin_cos();
        let (sin_v, cos_v) = (j as f32 / 48.0 * std::f32::consts::PI).sin_cos();
        let place = [cos_u * sin_v, cos_v, sin_u * sin_v];
        EngineVertex {
            position: place,
            uv: [0.0; 2],
            color: [1.0; 4],
            normal: place,
        }
    };
    let vertices: Vec<_> = (0..=48)
        .flat_map(|j| (0..=96).map(move |i| vertex(i, j)))
        .collect();
    let indices: Vec<u32> = (0..48)
        .flat_map(|j| (0..96).map(move |i| j * 97 + i))
        .flat_map(|a| [a, a + 1, a + 98, a, a + 98, a + 97])
        .collect();
    Ok(GpuMesh::from_engine_vertices(
        &gpu.device,
        "ball",
        &vertices,
        &indices,
    )?)
}

/// The HDR image of `meshes` under `lights`.
fn draw(
    pipeline: &mut ScenePipeline,
    view: &ViewData,
    meshes: &[SceneMesh<'_>],
    lights: &[Light],
) -> Result<HdrImage> {
    let [width, height] = view.output_size;
    let format = wgpu::TextureFormat::Rgba8UnormSrgb;
    let texture = pipeline
        .gpu()
        .device
        .create_texture(&wgpu::TextureDescriptor {
            label: Some("test target"),
            size: wgpu::Extent3d {
                width,
                height,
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
                lights: lights.to_vec(),
            },
            world: None,
        },
        &OutputTarget {
            view: texture.create_view(&Default::default()),
            format,
            size: view.output_size,
            viewport: Viewport::full(view.output_size),
        },
        &mut NoHost,
    )?;
    Ok(pipeline.read_scene_hdr(view.id)?)
}

struct Bench {
    pipeline: ScenePipeline,
    /// The material of every shape.
    shader: &'static str,
    mesh: Arc<GpuMesh>,
    ball: Arc<GpuMesh>,
}

impl Bench {
    fn new() -> Result<Self> {
        let gpu = GpuContext::headless_with_options(&WgpuOptions::default())?;
        eprintln!("adapter: {:?}", gpu.adapter.get_info().name);
        let vertex = |x, z| EngineVertex {
            position: [x, 0.0, z],
            uv: [0.0; 2],
            color: [1.0; 4],
            normal: [0.0, 1.0, 0.0],
        };
        let corners = [
            vertex(-1.0, -1.0),
            vertex(1.0, -1.0),
            vertex(1.0, 1.0),
            vertex(-1.0, 1.0),
        ];
        let mesh =
            GpuMesh::from_engine_vertices(&gpu.device, "plane", &corners, &[0, 3, 2, 0, 2, 1])?;
        let ball = ball_mesh(&gpu)?;
        Ok(Self {
            pipeline: ScenePipeline::new(gpu)?,
            shader: VISIBILITY_WGSL,
            mesh,
            ball,
        })
    }

    /// `planes` under `lights`, also shadowed by `balls`.
    fn render(
        &mut self,
        planes: &[Plane],
        balls: &[Ball],
        lights: &[Light],
        camera: ([f32; 3], [f32; 3]),
    ) -> Result<Shot> {
        let size = [960, 540];
        let eye = Vec3::from(camera.0);
        let world_from_view =
            glam::camera::rh::view::look_at_mat4(eye, camera.1.into(), Vec3::Y).inverse();
        let projection = glam::camera::rh::proj::directx::perspective(1.3, 16.0 / 9.0, 0.1, 200.0);
        let view = ViewData::new(ViewId::MAIN, world_from_view, projection, size, size)?;
        let shapes: Vec<_> = planes
            .iter()
            .map(|plane| (&self.mesh, plane.world()))
            .chain(balls.iter().map(|ball| (&self.ball, ball.world())))
            .enumerate()
            .map(|(i, (mesh, world))| (format!("shape {i}"), mesh, world))
            .collect();
        let meshes: Vec<_> = shapes
            .iter()
            .map(|(id, mesh, world)| SceneMesh {
                id,
                mesh: (*mesh).clone(),
                world_from_local: *world,
                shader: Some(self.shader),
                params: MaterialParams::default(),
                base_color: None,
                metallic_roughness: None,
                normal_map: None,
                lightmap: None,
            })
            .collect();
        let image = draw(&mut self.pipeline, &view, &meshes, lights)?;
        let texels = lights[0].shadow.map_or_else(Vec::new, |shadow| {
            let c = shadow.cascades;
            cascade_splits(0.1, c.max_distance, c.count, c.split_lambda)
                .windows(2)
                .map(|w| {
                    2.0 * shadows::slice_sphere(projection, w[0], w[1]).1 / shadow.resolution as f32
                })
                .collect()
        });
        Ok(Shot {
            image,
            world_from_clip: view.clip_from_world().inverse(),
            eye,
            texels,
        })
    }
}

struct Shot {
    image: HdrImage,
    world_from_clip: Mat4,
    eye: Vec3,
    /// World size of a shadow texel of each cascade.
    texels: Vec<f32>,
}

/// One pixel: the point it shows, the plane that point is on and its visibility.
struct Sample {
    point: Vec3,
    plane: usize,
    visibility: f32,
    /// The visibility the filter alone gives.
    filtered: f32,
    /// World size of a shadow texel there, of the next cascade where they may blend.
    texel: f32,
}

impl Shot {
    fn samples<'a>(&'a self, planes: &'a [Plane]) -> impl Iterator<Item = Sample> + 'a {
        let [width, height] = self.image.size;
        (0..width * height).filter_map(move |index| {
            let (x, y) = (index % width, index / width);
            let far = self.world_from_clip
                * Vec4::new(
                    (x as f32 + 0.5) / width as f32 * 2.0 - 1.0,
                    1.0 - (y as f32 + 0.5) / height as f32 * 2.0,
                    1.0,
                    1.0,
                );
            let direction = (far.truncate() / far.w - self.eye).normalize();
            let (plane, distance) = planes
                .iter()
                .enumerate()
                .filter_map(|(i, plane)| Some((i, plane.hit(self.eye, direction)?)))
                .min_by(|a, b| a.1.total_cmp(&b.1))?;
            let [visibility, cascade, filtered, _] = self.image.pixel(x, y);
            let next = (cascade.max(0.0) as usize + 1).min(self.texels.len().max(1) - 1);
            Some(Sample {
                point: self.eye + direction * distance,
                plane,
                visibility,
                filtered,
                texel: self.texels.get(next).copied().unwrap_or(0.0),
            })
        })
    }
}

/// How a room's dark surfaces came out.
#[derive(Debug, Default)]
struct Leaks {
    /// Pixels that no light may reach.
    dark: usize,
    /// Those of them that are lit, away from the corners where three walls meet.
    seams: usize,
    /// As `seams`, with the filter alone.
    filtered_seams: usize,
    /// Those of them that are lit, near such a corner.
    corners: usize,
    /// The brightest of `seams`.
    brightest: f32,
    /// The farthest of `seams` from its seam, in shadow texels.
    farthest: f32,
}

impl Leaks {
    /// Count a pixel on one of the walls `planes` that no light may reach.
    fn count(&mut self, planes: &[Plane], sample: &Sample, texel: f32) {
        self.dark += 1;
        if sample.visibility <= DARK && sample.filtered <= DARK {
            return;
        }
        // Distances along the wall to the walls that meet it; parts of one wall once.
        let normal = planes[sample.plane].normal;
        let mut walls: Vec<(Vec3, f32)> = Vec::new();
        for plane in planes {
            let distance = (sample.point - plane.center).dot(plane.normal).abs();
            let sine = plane.normal.cross(normal).length();
            let known = walls.iter().any(|w| w.0.dot(plane.normal) > 0.999);
            if sine > 0.05 && !known {
                walls.push((plane.normal, distance / sine / texel));
            }
        }
        walls.sort_by(|a, b| a.1.total_cmp(&b.1));
        let corner = walls[1].1 < 4.0;
        self.filtered_seams += usize::from(!corner && sample.filtered > DARK);
        if sample.visibility > DARK && corner {
            self.corners += 1;
        } else if sample.visibility > DARK {
            self.seams += 1;
            self.brightest = self.brightest.max(sample.visibility);
            self.farthest = self.farthest.max(walls[0].1);
        }
    }
}

/// Compare the shots of the closed room `planes` with rays toward the sun. With
/// `window`, the surroundings of the patch of sun from the window of [`room`] are left out.
fn sun_leaks(
    bench: &mut Bench,
    planes: &[Plane],
    window: bool,
    toward: Vec3,
    shadow: ShadowSettings,
) -> Result<Leaks> {
    let toward = toward.normalize();
    let light = Light::directional(-toward, Vec3::ONE, 3.0).with_shadow(shadow);
    let mut leaks = Leaks::default();
    for camera in CAMERAS {
        let shot = bench.render(planes, &[], &[light], camera)?;
        for sample in shot.samples(planes) {
            if planes[sample.plane].normal.dot(toward) <= 0.0 {
                continue;
            }
            // Where the ray meets the west wall; the filter may light the surroundings
            // of the window's own patch of sun.
            let west = sample.point + toward * ((sample.point.x + 3.0) / -toward.x);
            let margin = 8.0 * sample.texel;
            let near_window = window
                && toward.x < 0.0
                && (west.y - 1.5).abs() < 0.5 + margin
                && west.z.abs() < 1.0 + margin;
            if !near_window {
                leaks.count(planes, &sample, sample.texel);
            }
        }
    }
    Ok(leaks)
}

fn filters() -> [(&'static str, ShadowSettings); 4] {
    let with = |filter| ShadowSettings {
        filter,
        ..Default::default()
    };
    [
        ("default", ShadowSettings::default()),
        ("hard", with(ShadowFilter::Hard)),
        ("pcf 2", with(ShadowFilter::Pcf { radius: 2 })),
        (
            "pcss",
            with(ShadowFilter::Pcss {
                source_size: 0.0093,
                max_radius: 16,
            }),
        ),
    ]
}

/// Directions toward the sun, through a wall and the roof, at different angles to the seams.
const SUNS: [[f32; 3]; 7] = [
    [-1.0, 0.8, 0.3],
    [-1.0, 0.8, -0.35],
    [-1.0, 1.0, 1.0],
    [-0.6, 0.5, -1.0],
    [-1.0, 0.35, 0.5],
    [-0.7, 1.2, 0.6],
    [1.0, 0.7, 0.4],
];

#[test]
#[ignore = "requires a GPU adapter"]
fn a_closed_room_of_planes_has_no_sun_along_its_seams() -> Result<()> {
    let mut bench = Bench::new()?;
    let mut failures = Vec::new();
    for (filter, shadow) in filters() {
        for sun in SUNS {
            for window in [true, false] {
                let leaks = sun_leaks(&mut bench, &room(window), window, sun.into(), shadow)?;
                eprintln!("{filter}, sun {sun:?}, window {window}: {leaks:?}");
                // Where three walls meet, the texels read can show two of them, which no
                // plane fits. The most seen is 45 pixels (1 in 18000), with the PCF radius
                // of 2 and the steepest sun; the bound leaves a fifth above that.
                if leaks.seams > 0 || leaks.corners * 15_000 > leaks.dark {
                    failures.push(format!("{filter}, sun {sun:?}, window {window}: {leaks:?}"));
                }
            }
        }
    }
    assert!(failures.is_empty(), "lit seams:\n{}", failures.join("\n"));
    Ok(())
}

/// A wall seen edge-on by the sun covers no texel, so the map cannot tell a room from a
/// roof without that wall. The filter then softens the roof's edge as it would there. A
/// few degrees off the wall's plane the map shows it, but too high above the receiver to
/// be told from a caster that floats there, so part of the line stays.
#[test]
#[ignore = "requires a GPU adapter"]
fn walls_edge_on_to_the_sun_leak_no_more_than_the_soft_edge_of_the_roof() -> Result<()> {
    let mut bench = Bench::new()?;
    // Degrees off the wall's plane, and one pixel in how many of the line may remain.
    for (degrees, share) in [(0.0f32, 5), (3.0, 100), (8.0, 1_000)] {
        // Off the plane of the north and south walls.
        let (sin, cos) = degrees.to_radians().sin_cos();
        let toward = Vec3::new(-0.78 * cos, 0.62 * cos, sin);
        let shadow = ShadowSettings::default();
        let leaks = sun_leaks(&mut bench, &room(false), false, toward, shadow)?;
        eprintln!("sun {degrees} degrees off the north and south walls: {leaks:?}");
        assert!(leaks.brightest < 0.65, "{degrees}: {leaks:?}");
        assert!(leaks.farthest < 2.5, "{degrees}: {leaks:?}");
        assert!(
            leaks.seams * share < leaks.filtered_seams,
            "{degrees}: {leaks:?}"
        );
    }
    Ok(())
}

/// A closed room whose west and east walls lean by `lean` radians: inward (positive), so
/// the floor meets them at less than a right angle, or outward.
fn leaning_room(lean: f32) -> Vec<Plane> {
    let mut planes = room(false);
    // Wide enough to close the room whichever way the walls lean.
    for plane in &mut planes {
        if plane.right.x != 0.0 {
            plane.right.x = 9.0;
        }
    }
    let (sin, cos) = lean.sin_cos();
    for plane in planes.iter_mut().filter(|plane| plane.normal.x != 0.0) {
        let inward = plane.normal.x;
        let up = Vec3::new(inward * sin, cos, 0.0);
        plane.normal = Vec3::new(inward * cos, -sin, 0.0);
        plane.right = up * (1.5 / cos);
        // The narrow end stays 6 metres wide, around the cameras.
        let foot = 3.0 + 3.0 * (sin / cos).max(0.0);
        plane.center = Vec3::new(-foot * inward, 0.0, 0.0) + plane.right;
    }
    planes
}

#[test]
#[ignore = "requires a GPU adapter"]
fn rooms_with_leaning_walls_lose_most_of_the_sun_along_their_seams() -> Result<()> {
    let mut bench = Bench::new()?;
    let mut failures = Vec::new();
    // Degrees off the vertical, and the largest share of the lit pixels that may remain.
    for (degrees, share) in [
        (5.0, 0.01),
        (-5.0, 0.01),
        (10.0, 0.01),
        (-10.0, 0.01),
        (20.0, 0.01),
        (-20.0, 0.12),
        (30.0, 0.05),
        (-30.0, 0.12),
        (45.0, 0.3),
        (-45.0, 0.6),
    ] {
        let planes = leaning_room(f32::to_radians(degrees));
        let (mut filtered, mut seams, mut corners) = (0, 0, 0);
        let mut suns = Vec::new();
        for sun in SUNS {
            let shadow = ShadowSettings::default();
            let leaks = sun_leaks(&mut bench, &planes, false, sun.into(), shadow)?;
            filtered += leaks.filtered_seams;
            seams += leaks.seams;
            corners += leaks.corners;
            suns.push(leaks.seams);
        }
        let result = format!(
            "walls leaning {degrees} degrees: {filtered} lit pixels along seams with the filter \
             alone, {seams} now (per sun {suns:?}), {corners} in corners"
        );
        eprintln!("{result}");
        assert!(filtered > 5_000, "{result}");
        if seams as f32 > share * filtered as f32 {
            failures.push(result);
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
    Ok(())
}

/// `engine_sun_contact` is for the sun alone: local lights and a second directional light
/// keep their line along the seams
/// (docs/rendering-lights.md), and not a bit of their light changes. A black sun beside
/// them shows its contacts without light of its own.
#[test]
#[ignore = "requires a GPU adapter"]
fn other_lights_are_unchanged_by_the_contact_of_the_sun() -> Result<()> {
    let mut bench = Bench::new()?;
    bench.shader = DIRECT_WGSL;
    let planes = room(false);
    let position = Vec3::new(-7.0, 5.0, 1.5);
    let toward_room = (Vec3::new(0.0, 1.0, 0.0) - position).normalize();
    let sun = Light::directional((-position).normalize(), Vec3::ZERO, 1.0)
        .with_shadow(ShadowSettings::default());
    let lights = [
        Light::spot(position, toward_room, Vec3::ONE, 100.0, 40.0, 0.6, 0.8),
        Light::point(position, Vec3::ONE, 100.0, 40.0),
        Light::directional(Vec3::new(1.0, -0.8, -0.3).normalize(), Vec3::ONE, 3.0),
    ];
    for light in lights {
        let light = light.with_shadow(ShadowSettings::default());
        let mut lines = 0;
        let mut contacts = 0;
        for camera in CAMERAS {
            let shot = bench.render(&planes, &[], &[sun, light], camera)?;
            for [contact, behind, plain, _] in &shot.image.pixels {
                assert_eq!(contact.to_bits(), plain.to_bits(), "{:?}", light.kind());
                lines += usize::from(*plain > DARK);
                contacts += usize::from(*plain > DARK && *behind < 0.5);
            }
        }
        eprintln!("{:?}: {lines} pixels lit in a closed room", light.kind());
        assert!(lines > 1_000, "the line along the seams: {lines}");
        assert!(contacts > 100, "the sun has contacts there: {contacts}");
    }
    Ok(())
}

/// The shadows of the sun fade out at the end of the last cascade, and its contacts with
/// them: a thin wall there has no dark strip that ends abruptly.
#[test]
#[ignore = "requires a GPU adapter"]
fn contacts_fade_out_with_the_last_cascade() -> Result<()> {
    let mut bench = Bench::new()?;
    let settings = ShadowSettings::default();
    let cascades = settings.cascades;
    let splits = cascade_splits(
        0.1,
        cascades.max_distance,
        cascades.count,
        cascades.split_lambda,
    );
    let end = splits[splits.len() - 1];
    let band = cascades.blend * (end - splits[splits.len() - 2]);
    // The ground, and a wall that runs away from the camera through the whole band.
    let planes = [
        Plane {
            center: Vec3::ZERO,
            right: Vec3::new(60.0, 0.0, 0.0),
            forward: Vec3::new(0.0, 0.0, 60.0),
            normal: Vec3::Y,
        },
        Plane {
            center: Vec3::new(0.0, 2.0, 0.0),
            right: Vec3::new(0.0, 2.0, 0.0),
            forward: Vec3::new(0.0, 0.0, 40.0),
            normal: Vec3::X,
        },
    ];
    let sun = Light::directional(Vec3::new(1.0, -0.8, -0.3).normalize(), Vec3::ONE, 3.0)
        .with_shadow(settings);
    let eye = Vec3::new(30.0, 50.0, end * 0.75);
    let shot = bench.render(&planes, &[], &[sun], (eye.into(), [0.0; 3]))?;
    let forward = (-eye).normalize();
    // Pixels with a contact: before the band, in its two halves, and beyond it.
    let mut contacts = [0; 4];
    for sample in shot.samples(&planes).filter(|sample| sample.plane == 0) {
        let fade = ((sample.point - eye).dot(forward) - end + band) / band;
        let (visibility, filtered) = (sample.visibility, sample.filtered);
        if filtered - visibility > 0.01 {
            let part = if fade < 0.0 {
                0
            } else {
                (1.0 + fade * 2.0) as usize
            };
            contacts[part.min(3)] += 1;
        }
        // The contact alone darkens the faded shadow by no more than its own faded rest.
        assert!(
            visibility >= filtered * fade.clamp(0.0, 1.0) - 0.01,
            "{:?}: {visibility} of {filtered}, {fade} into the band",
            sample.point
        );
    }
    eprintln!("contacts before, in and beyond the band of {band} m before {end} m: {contacts:?}");
    assert!(contacts[1] > 50 && contacts[2] > 50, "{contacts:?}");
    assert_eq!(contacts[3], 0);
    Ok(())
}

/// The six faces of a box turned by `yaw`.
fn solid(center: Vec3, half: Vec3, yaw: f32) -> Vec<Plane> {
    let turn = Quat::from_rotation_y(yaw);
    let axes = [Vec3::X, Vec3::Y, Vec3::Z].map(|axis| turn * axis * half.dot(axis));
    [(0, 1, 2), (1, 2, 0), (2, 0, 1)]
        .into_iter()
        .flat_map(|(a, b, c)| {
            [-1.0, 1.0].map(|sign| Plane {
                center: center + axes[a] * sign,
                right: axes[b],
                forward: axes[c],
                normal: axes[a].normalize() * sign,
            })
        })
        .collect()
}

/// One pixel in this many is compared with rays around it, which is slow.
const STEP: usize = 101;

/// What the sun does on the ground of an open scene.
#[derive(Debug, Default)]
struct Ground {
    /// Pixels in the sun, and in shadow, farther from a shadow's edge than the filter reaches.
    lit: usize,
    dark: usize,
    /// Those of them that came out wrong.
    darkened: usize,
    leaked: usize,
    /// Pixels in the sun that are darker than the filter alone makes them.
    widened: usize,
    /// Those of them farther from a shadow than 4 texels across the light.
    widened_far: usize,
}

/// Compare the ground (`planes[0]`, facing up) of an open scene with rays toward the sun.
fn ground(bench: &mut Bench, planes: &[Plane], balls: &[Ball], toward: Vec3) -> Result<Ground> {
    let toward = toward.normalize();
    let sun = |point: Vec3| {
        let origin = point + Vec3::Y * 1e-4;
        !planes
            .iter()
            .any(|plane| plane.hit(origin, toward).is_some())
            && !balls.iter().any(|ball| ball.hit(origin, toward).is_some())
    };
    // How many of 288 points up to `reach` around `point` are in the sun.
    let around = |point: Vec3, reach: f32| {
        let around = (0..288).filter(|&i| {
            let (sin, cos) = (i as f32 * std::f32::consts::TAU / 71.5).sin_cos();
            let reach = reach * (1 + i / 72) as f32 * 0.25;
            sun(point + Vec3::new(cos, 0.0, sin) * reach)
        });
        around.count()
    };
    let light = Light::directional(-toward, Vec3::ONE, 3.0).with_shadow(ShadowSettings::default());
    let mut ground = Ground::default();
    for camera in [
        ([1.0, 2.0, 5.0], [0.5, 0.0, -0.5]),
        ([3.0, 6.0, 14.0], [0.5, 0.0, -0.5]),
    ] {
        let shot = bench.render(planes, balls, &[light], camera)?;
        for (index, sample) in shot.samples(planes).enumerate() {
            let distance = (sample.point - shot.eye).length();
            let direction = (sample.point - shot.eye) / distance;
            let hidden = |ball: &Ball| ball.hit(shot.eye, direction).is_some_and(|d| d < distance);
            if sample.plane != 0 || sample.point.length() > 25.0 || balls.iter().any(hidden) {
                continue;
            }
            let texel = sample.texel / toward.y;
            if sample.visibility < sample.filtered - 0.01 && sun(sample.point) {
                ground.widened += 1;
                ground.widened_far += usize::from(around(sample.point, 4.0 * texel) == 288);
            }
            if index % STEP != 0 {
                continue;
            }
            let around = around(sample.point, 3.5 * texel);
            if around == 288 && sun(sample.point) {
                ground.lit += 1;
                ground.darkened += usize::from(sample.visibility < 0.99);
            } else if around == 0 && !sun(sample.point) {
                ground.dark += 1;
                ground.leaked += usize::from(sample.visibility > DARK);
            }
        }
    }
    Ok(ground)
}

#[test]
#[ignore = "requires a GPU adapter"]
fn open_scenes_keep_their_light_and_their_shadows() -> Result<()> {
    let mut bench = Bench::new()?;
    let v = Vec3::new;
    let floor = Plane {
        center: Vec3::ZERO,
        right: Vec3::X * 30.0,
        forward: Vec3::Z * 30.0,
        normal: Vec3::Y,
    };
    let boxes = |boxes: &[(Vec3, Vec3, f32)]| {
        let mut planes = vec![floor];
        for &(center, half, yaw) in boxes {
            planes.extend(solid(center, half, yaw));
        }
        planes
    };
    // Two slopes that meet in a ridge.
    let mut slopes = vec![floor];
    for (side, angle) in [(-1.0, 0.45f32), (1.0, 1.0)] {
        let (sin, cos) = angle.sin_cos();
        let up = v(-side * cos, sin, 0.0);
        slopes.push(Plane {
            center: v(0.0, 0.8, 0.0) - up * (0.4 / sin),
            right: up * (0.4 / sin),
            forward: Vec3::Z * 1.2,
            normal: v(side * sin, cos, 0.0),
        });
    }
    let ball = |height: f32| Ball {
        center: v(0.0, 0.5 + height, 0.0),
        radius: 0.5,
    };
    // Name, planes, spheres, and whether the casters float above the ground.
    let scenes = [
        (
            "standing boxes, a pole, a step and a wall",
            boxes(&[
                (v(0.0, 0.5, 0.0), v(0.5, 0.5, 0.5), 0.4),
                (v(-2.0, 1.0, 1.0), v(0.04, 1.0, 0.04), 0.0),
                (v(-1.5, 0.05, -1.5), v(0.6, 0.05, 0.6), 0.3),
                (v(0.0, 1.0, -3.0), v(3.0, 1.0, 0.15), 0.0),
            ]),
            vec![],
            false,
        ),
        (
            "slabs above the ground",
            boxes(&[
                (v(1.5, 0.55, 0.5), v(0.5, 0.05, 0.5), 0.2),
                (v(0.0, 0.2, 0.0), v(0.5, 0.03, 0.5), 0.0),
                (v(1.5, 0.11, -1.0), v(0.4, 0.01, 0.4), 0.2),
            ]),
            vec![],
            true,
        ),
        ("slopes", slopes, vec![], false),
        ("a ball on the ground", vec![floor], vec![ball(0.0)], true),
        (
            "a ball above the ground",
            vec![floor],
            vec![ball(0.1)],
            true,
        ),
    ];
    let (mut failures, mut shadowed) = (Vec::new(), 0);
    for (name, planes, balls, floating) in &scenes {
        for toward in [
            v(-1.0, 0.8, 0.3),
            v(1.0, 0.6, 0.4),
            v(-0.15, 1.0, 0.1),
            v(0.3, 0.7, -1.0),
        ] {
            let ground = ground(&mut bench, planes, balls, toward)?;
            eprintln!("{name}, sun {toward}: {ground:?}");
            assert!(ground.lit > 5_000, "{name}: {ground:?}");
            shadowed += ground.dark;
            let wrong = ground.darkened + ground.leaked + ground.widened_far;
            // The shadow of a caster above the ground may widen by a texel or two; that of a
            // standing one keeps its edge.
            let share = if *floating { 1_000 } else { 20_000 };
            if wrong > 0 || ground.widened * share > ground.lit * STEP {
                failures.push(format!("{name}, sun {toward}: {ground:?}"));
            }
        }
    }
    assert!(shadowed > 50, "{shadowed} shadowed pixels");
    assert!(failures.is_empty(), "{}", failures.join("\n"));
    Ok(())
}

/// Cards that stand for plants, lit as the ground they stand on: upright planes whose
/// normals point up. They cast shadows, and stand in their own.
#[test]
#[ignore = "requires a GPU adapter"]
fn cards_with_normals_pointing_up_keep_their_sun() -> Result<()> {
    let mut bench = Bench::new()?;
    let vertex = |x: f32, y: f32| EngineVertex {
        position: [x, y, 0.0],
        uv: [0.0; 2],
        color: [1.0; 4],
        normal: [0.0, 1.0, 0.0],
    };
    let corners = [
        vertex(-1.0, 0.0),
        vertex(1.0, 0.0),
        vertex(1.0, 3.0),
        vertex(-1.0, 3.0),
    ];
    let gpu = bench.pipeline.gpu().clone();
    let card = GpuMesh::from_engine_vertices(&gpu.device, "card", &corners, &[0, 1, 2, 0, 2, 3])?;
    for lean in [0.0, 0.3, -0.3] {
        for toward in [
            Vec3::new(-0.4, 0.8, 1.0),
            Vec3::new(0.7, 0.8, 0.8),
            Vec3::new(0.2, 0.5, 1.0),
        ] {
            // Mean brightness of the card with the built-in material.
            let mut brightness = |shadow: Option<ShadowSettings>| -> Result<f32> {
                let mut light = Light::directional(-toward.normalize(), Vec3::ONE, 3.0);
                light.shadow = shadow;
                let size = [320, 240];
                let camera = Mat4::from_translation(Vec3::new(0.0, 1.5, 6.0));
                let projection =
                    glam::camera::rh::proj::directx::perspective(0.7, 4.0 / 3.0, 0.1, 200.0);
                let mut view = ViewData::new(ViewId::MAIN, camera, projection, size, size)?;
                view.ambient = Vec3::ZERO;
                let mesh = SceneMesh {
                    id: "card",
                    mesh: card.clone(),
                    world_from_local: Mat4::from_rotation_x(lean),
                    shader: None,
                    params: MaterialParams {
                        roughness: 1.0,
                        ..Default::default()
                    },
                    base_color: None,
                    metallic_roughness: None,
                    normal_map: None,
                    lightmap: None,
                };
                let image = draw(&mut bench.pipeline, &view, &[mesh], &[light])?;
                Ok(image.pixels.iter().map(|p| p[0]).sum())
            };
            let share = brightness(Some(ShadowSettings::default()))? / brightness(None)?;
            eprintln!("card leaning {lean}, sun {toward}: keeps {share:.3} of its sun");
            assert!(share > 0.45, "card leaning {lean}, sun {toward}: {share}");
        }
    }
    Ok(())
}
