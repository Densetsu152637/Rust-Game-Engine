//! GPU tests of shadows where casters meet their receivers: rooms of planes without
//! thickness, compared pixel by pixel with rays traced through the same planes.
//! Measured values are printed; run with
//! `cargo test -p engine-render-pipeline --test gpu_shadow_seams -- --ignored --test-threads=1 --nocapture`.

use engine_render_pipeline::BoxResult as Result;
use engine_render_pipeline::*;
use engine_render_wgpu::WgpuOptions;
use glam::{Mat4, Quat, Vec3, Vec4};
use std::sync::Arc;

/// Light 0's shadow visibility (r), zero on surfaces facing away from it, and cascade
/// index (g).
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
    let facing = any(engine_light_incident(light, input.world, n, v).irradiance > vec3<f32>(0.0));
    return vec4<f32>(select(0.0, engine_light_visibility(light, input.world, n), facing),
        f32(engine_cascade_index(light, input.world)), 0.0, 1.0);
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

struct Bench {
    pipeline: ScenePipeline,
    mesh: Arc<GpuMesh>,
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
        Ok(Self {
            pipeline: ScenePipeline::new(gpu)?,
            mesh,
        })
    }

    /// The visibility of `light` on `planes`: what each pixel shows, and its image.
    fn render(
        &mut self,
        planes: &[Plane],
        light: Light,
        camera: ([f32; 3], [f32; 3]),
    ) -> Result<Shot> {
        let size = [960, 540];
        let eye = Vec3::from(camera.0);
        let world_from_view =
            glam::camera::rh::view::look_at_mat4(eye, camera.1.into(), Vec3::Y).inverse();
        let projection = glam::camera::rh::proj::directx::perspective(1.3, 16.0 / 9.0, 0.1, 200.0);
        let view = ViewData::new(ViewId::MAIN, world_from_view, projection, size, size)?;
        let ids: Vec<String> = (0..planes.len()).map(|i| format!("plane {i}")).collect();
        let meshes: Vec<_> = planes
            .iter()
            .zip(&ids)
            .map(|(plane, id)| SceneMesh {
                id,
                mesh: self.mesh.clone(),
                world_from_local: plane.world(),
                shader: Some(VISIBILITY_WGSL),
                params: MaterialParams::default(),
                base_color: None,
                metallic_roughness: None,
                normal_map: None,
                lightmap: None,
            })
            .collect();
        let format = wgpu::TextureFormat::Rgba8UnormSrgb;
        let texture = self
            .pipeline
            .gpu()
            .device
            .create_texture(&wgpu::TextureDescriptor {
                label: Some("test target"),
                size: wgpu::Extent3d {
                    width: size[0],
                    height: size[1],
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
                view_formats: &[],
            });
        self.pipeline.render_view(
            &SceneFrame {
                view: &view,
                meshes: &meshes,
                lights: &LightList {
                    lights: vec![light],
                },
                world: None,
            },
            &OutputTarget {
                view: texture.create_view(&Default::default()),
                format,
                size,
                viewport: Viewport::full(size),
            },
            &mut NoHost,
        )?;
        let texels = light.shadow.map_or_else(Vec::new, |shadow| {
            let c = shadow.cascades;
            cascade_splits(0.1, c.max_distance, c.count, c.split_lambda)
                .windows(2)
                .map(|w| {
                    2.0 * shadows::slice_sphere(projection, w[0], w[1]).1 / shadow.resolution as f32
                })
                .collect()
        });
        Ok(Shot {
            image: self.pipeline.read_scene_hdr(view.id)?,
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
            let [visibility, cascade, ..] = self.image.pixel(x, y);
            let next = (cascade.max(0.0) as usize + 1).min(self.texels.len().max(1) - 1);
            Some(Sample {
                point: self.eye + direction * distance,
                plane,
                visibility,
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
    /// Those of them that are lit, near such a corner.
    corners: usize,
    /// The brightest of them away from corners, and its distance from the nearest seam
    /// in shadow texels.
    brightest: f32,
    /// The farthest of them from a seam, in shadow texels.
    farthest: f32,
}

/// Compare the shots of a room with a window in its west wall, or without one, with rays
/// toward the sun.
fn sun_leaks(
    bench: &mut Bench,
    window: bool,
    toward: Vec3,
    shadow: ShadowSettings,
) -> Result<Leaks> {
    let planes = room(window);
    let toward = toward.normalize();
    let light = Light::directional(-toward, Vec3::ONE, 3.0).with_shadow(shadow);
    let mut leaks = Leaks::default();
    for camera in CAMERAS {
        let shot = bench.render(&planes, light, camera)?;
        for sample in shot.samples(&planes) {
            let normal = planes[sample.plane].normal;
            if normal.dot(toward) <= 0.0 {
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
            if near_window {
                continue;
            }
            leaks.dark += 1;
            if sample.visibility <= DARK {
                continue;
            }
            let mut seams: Vec<f32> = planes
                .iter()
                .filter(|other| other.normal.dot(normal).abs() < 0.5)
                .filter(|other| other.normal != Vec3::X || other.center.y == 0.5 || !window)
                .map(|other| (sample.point - other.center).dot(other.normal).abs() / sample.texel)
                .collect();
            seams.sort_by(f32::total_cmp);
            if seams[1] < 4.0 {
                leaks.corners += 1;
            } else {
                leaks.seams += 1;
                leaks.brightest = leaks.brightest.max(sample.visibility);
                leaks.farthest = leaks.farthest.max(seams[0]);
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

#[test]
#[ignore = "requires a GPU adapter"]
fn a_closed_room_of_planes_has_no_sun_along_its_seams() -> Result<()> {
    let mut bench = Bench::new()?;
    // Through the west wall and the roof, at different angles to the seams.
    let suns = [
        [-1.0, 0.8, 0.3],
        [-1.0, 0.8, -0.35],
        [-1.0, 1.0, 1.0],
        [-0.6, 0.5, -1.0],
        [-1.0, 0.35, 0.5],
        [-0.7, 1.2, 0.6],
        [1.0, 0.7, 0.4],
    ];
    let mut failures = Vec::new();
    for (filter, shadow) in filters() {
        for sun in suns {
            for window in [true, false] {
                let leaks = sun_leaks(&mut bench, window, sun.into(), shadow)?;
                eprintln!("{filter}, sun {sun:?}, window {window}: {leaks:?}");
                if leaks.seams > 0 || leaks.corners * 50_000 > leaks.dark {
                    failures.push(format!("{filter}, sun {sun:?}, window {window}: {leaks:?}"));
                }
            }
        }
    }
    assert!(failures.is_empty(), "lit seams:\n{}", failures.join("\n"));
    Ok(())
}

/// A wall seen edge-on by the sun covers no texel, so the map cannot tell a room from a
/// roof without that wall. The filter then softens the roof's edge as it would there.
#[test]
#[ignore = "requires a GPU adapter"]
fn walls_edge_on_to_the_sun_leak_no_more_than_the_soft_edge_of_the_roof() -> Result<()> {
    let mut bench = Bench::new()?;
    let leaks = sun_leaks(
        &mut bench,
        false,
        Vec3::new(-1.0, 0.8, 0.0),
        ShadowSettings::default(),
    )?;
    eprintln!("sun along the north and south walls: {leaks:?}");
    assert!(leaks.brightest < 0.65, "{leaks:?}");
    assert!(leaks.farthest < 2.5, "{leaks:?}");
    Ok(())
}

#[test]
#[ignore = "requires a GPU adapter"]
fn a_closed_room_of_planes_keeps_out_local_lights() -> Result<()> {
    let mut bench = Bench::new()?;
    let planes = room(false);
    let position = Vec3::new(-7.0, 5.0, 1.5);
    let shadow = ShadowSettings::default();
    let lights = [
        (
            "spot",
            Light::spot(
                position,
                (Vec3::new(0.0, 1.0, 0.0) - position).normalize(),
                Vec3::ONE,
                100.0,
                40.0,
                0.6,
                0.8,
            ),
        ),
        ("point", Light::point(position, Vec3::ONE, 100.0, 40.0)),
    ];
    for (name, light) in lights {
        let (mut dark, mut lit) = (0, 0);
        for camera in CAMERAS {
            let shot = bench.render(&planes, light.with_shadow(shadow), camera)?;
            for sample in shot.samples(&planes) {
                if planes[sample.plane].normal.dot(position - sample.point) <= 0.0 {
                    continue;
                }
                dark += 1;
                lit += usize::from(sample.visibility > DARK);
            }
        }
        eprintln!("{name}: {lit} of {dark} pixels lit");
        assert!(dark > 100_000);
        assert!(lit * 20_000 <= dark, "{name}: {lit} of {dark} pixels lit");
    }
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

#[test]
#[ignore = "requires a GPU adapter"]
fn open_scenes_keep_their_light_and_their_shadows() -> Result<()> {
    let mut bench = Bench::new()?;
    let v = Vec3::new;
    let mut planes = vec![Plane {
        center: Vec3::ZERO,
        right: Vec3::X * 30.0,
        forward: Vec3::Z * 30.0,
        normal: Vec3::Y,
    }];
    // A box, a pole, a slab in the air, a step, a slab just above the ground, a wall.
    for (center, half, yaw) in [
        (v(0.0, 0.5, 0.0), v(0.5, 0.5, 0.5), 0.4),
        (v(-2.0, 1.0, 1.0), v(0.04, 1.0, 0.04), 0.0),
        (v(2.0, 0.55, 1.0), v(0.5, 0.05, 0.5), 0.2),
        (v(-1.5, 0.05, -1.5), v(0.6, 0.05, 0.6), 0.3),
        (v(2.0, 0.11, -1.0), v(0.4, 0.01, 0.4), 0.2),
        (v(0.0, 1.0, -3.0), v(3.0, 1.0, 0.15), 0.0),
    ] {
        planes.extend(solid(center, half, yaw));
    }
    for toward in [
        v(-1.0, 0.8, 0.3),
        v(1.0, 0.6, 0.4),
        v(-0.15, 1.0, 0.1),
        v(0.3, 0.7, -1.0),
    ] {
        let toward = toward.normalize();
        let sun = |point: Vec3| {
            let origin = point + Vec3::Y * 1e-4;
            !planes
                .iter()
                .any(|plane| plane.hit(origin, toward).is_some())
        };
        let light =
            Light::directional(-toward, Vec3::ONE, 3.0).with_shadow(ShadowSettings::default());
        let (mut lit, mut dark, mut darkened, mut leaked) = (0, 0, 0, 0);
        for camera in [
            ([1.0, 2.0, 5.0], [0.5, 0.0, -0.5]),
            ([3.0, 6.0, 14.0], [0.5, 0.0, -0.5]),
        ] {
            let shot = bench.render(&planes, light, camera)?;
            for sample in shot
                .samples(&planes)
                .filter(|sample| sample.plane == 0)
                .step_by(23)
            {
                // Points at least the reach of the filter away from any edge.
                let reach = 3.5 * sample.texel / toward.y;
                let around = (0..288).filter(|&i| {
                    let (sin, cos) = (i as f32 * std::f32::consts::TAU / 71.5).sin_cos();
                    let reach = reach * (1 + i / 72) as f32 * 0.25;
                    sun(sample.point + v(cos, 0.0, sin) * reach)
                });
                let around = around.count();
                if around == 288 && sun(sample.point) && sample.point.length() < 25.0 {
                    lit += 1;
                    darkened += usize::from(sample.visibility < 0.99);
                } else if around == 0 && !sun(sample.point) {
                    dark += 1;
                    leaked += usize::from(sample.visibility > DARK);
                }
            }
        }
        eprintln!(
            "sun {toward}: {darkened} of {lit} sunny pixels darkened, {leaked} of {dark} shadowed pixels lit"
        );
        assert!(lit > 20_000 && dark > 50);
        assert_eq!((darkened, leaked), (0, 0), "sun {toward}");
    }
    Ok(())
}
