//! GPU tests of resource lifetimes, caching and load on offscreen targets:
//! uniform arena growth, pipeline caching, updates and destruction with frames in
//! flight, and shutdown. They fail (not skip) without a wgpu adapter and are
//! ignored in ordinary runs:
//! `cargo test -p engine-render-wgpu -- --ignored --nocapture`.

mod common;

use common::*;
use engine_render::*;

const OPAQUE: DrawState = DrawState {
    blend: BlendMode::Opaque,
    depth_test: true,
    depth_write: true,
    cull: CullMode::None,
    scissor: None,
};

#[test]
#[ignore = "requires a real wgpu adapter"]
fn uniform_arena_and_descriptor_pools_grow_within_one_frame() {
    let (mut device, log) = open(2);
    let target = device.create_target(48, 48).unwrap();
    let program = shader(&mut device, TEXTURED);
    // 144 cells of 4x4 pixels; 144 distinct textures force more than one
    // descriptor pool, and 3 passes x 144 distinct camera blocks (256 bytes
    // apart) force the arena past its 64 KiB starting size.
    const CELLS: u32 = 144;
    let colors: Vec<[u8; 4]> = (0..CELLS)
        .map(|i| {
            [
                (i * 7 % 256) as u8,
                (i * 13 % 256) as u8,
                (i * 29 % 256) as u8,
                255,
            ]
        })
        .collect();
    let textures: Vec<TextureHandle> = colors
        .iter()
        .map(|c| device.create_texture(&solid_texture(*c)).unwrap())
        .collect();
    let mesh = device
        .create_mesh(&quad(0.0, 0.0, 4.0, 4.0, 0.5, [1.0; 4]))
        .unwrap();
    let mut draws = Vec::new();
    for pass in 0..3u32 {
        for cell in 0..CELLS {
            let (cx, cy) = ((cell % 12) as f32 * 4.0, (cell / 12) as f32 * 4.0);
            let mut camera = pixel_camera(48.0, 48.0);
            // Translate the unit quad to its cell (x then y), in pixel space.
            camera[12] += 2.0 * cx / 48.0;
            camera[13] -= 2.0 * cy / 48.0;
            let texture = textures[((cell + pass) % CELLS) as usize];
            draws.push(draw(program, mesh, Some(texture), &camera, OPAQUE));
        }
    }
    let mut desc = FrameDesc::new(RenderTarget::Offscreen(target));
    desc.clear_color = BLACK;
    let outcome = submit(&mut device, desc, draws).unwrap();
    let FrameOutcome::Rendered(stats) = outcome else {
        panic!("{outcome:?}");
    };
    assert_eq!(stats.draws, 3 * CELLS as usize);
    let image = device.read_target(target).unwrap();
    for cell in 0..CELLS {
        let (x, y) = ((cell % 12) * 4 + 2, (cell / 12) * 4 + 2);
        // Pass 2 drew last: cell i shows texture (i + 2) % CELLS.
        let expected = colors[((cell + 2) % CELLS) as usize];
        assert_eq!(pixel(&image, x, y), expected, "cell {cell}");
    }
    assert_no_validation_errors(&log);
}

#[test]
#[ignore = "requires a real wgpu adapter"]
fn pipelines_are_cached_per_state_layout_and_destroyed_with_their_shader() {
    let (mut device, log) = open(2);
    let target = device.create_target(16, 16).unwrap();
    let program = shader(&mut device, TEXTURED);
    let mesh = device
        .create_mesh(&quad(0.0, 0.0, 16.0, 16.0, 0.5, [1.0; 4]))
        .unwrap();
    let camera = pixel_camera(16.0, 16.0);
    let pipelines = |device: &Device| device.backend().stats().unwrap().pipelines;
    assert_eq!(pipelines(&device), 0);
    render_and_read(
        &mut device,
        target,
        BLACK,
        vec![draw(program, mesh, None, &camera, OPAQUE)],
    );
    assert_eq!(pipelines(&device), 1);
    let mut clipped = OPAQUE;
    clipped.scissor = Some(PixelRect::new(0, 0, 4, 4));
    render_and_read(
        &mut device,
        target,
        BLACK,
        vec![draw(program, mesh, None, &camera, clipped)],
    );
    assert_eq!(pipelines(&device), 1, "scissor is dynamic state");
    render_and_read(
        &mut device,
        target,
        BLACK,
        vec![draw(
            program,
            mesh,
            None,
            &camera,
            state(BlendMode::StraightAlpha, true, true),
        )],
    );
    assert_eq!(pipelines(&device), 2);
    // A different vertex layout needs its own pipeline.
    let narrow_layout = VertexLayout::new(
        36,
        [
            VertexAttribute {
                location: 0,
                format: VertexFormat::Float32x3,
                offset: 0,
            },
            VertexAttribute {
                location: 1,
                format: VertexFormat::Float32x2,
                offset: 12,
            },
            VertexAttribute {
                location: 2,
                format: VertexFormat::Float32x4,
                offset: 20,
            },
            VertexAttribute {
                location: 5,
                format: VertexFormat::Float32,
                offset: 32,
            },
        ],
    );
    let other = device
        .create_mesh(&MeshResource::new(vec![0; 36 * 3], narrow_layout, vec![]).unwrap())
        .unwrap();
    render_and_read(
        &mut device,
        target,
        BLACK,
        vec![draw(program, other, None, &camera, OPAQUE)],
    );
    assert_eq!(pipelines(&device), 3);

    device.destroy(program).unwrap();
    device.wait_idle().unwrap();
    assert_eq!(pipelines(&device), 0, "pipelines go with their shader");
    assert_no_validation_errors(&log);
}

#[test]
#[ignore = "requires a real wgpu adapter"]
fn updating_and_destroying_resources_while_frames_are_in_flight() {
    let (mut device, log) = open(2);
    let target = device.create_target(32, 32).unwrap();
    let program = shader(&mut device, TEXTURED);
    let camera = pixel_camera(32.0, 32.0);
    let mut mesh = device
        .create_mesh(&quad(0.0, 0.0, 32.0, 32.0, 0.5, [1.0, 0.0, 0.0, 1.0]))
        .unwrap();
    let texture = device
        .create_texture(&solid_texture([255, 255, 255, 255]))
        .unwrap();
    let mut last_expected = [0u8; 4];
    let mut retired_meshes = Vec::new();

    // Submit without waiting so frames overlap; update and recreate resources in between.
    for frame in 0..40u32 {
        let shade = (frame * 6 % 250) as u8;
        let color = [
            f32::from(shade) / 255.0,
            0.0,
            1.0 - f32::from(shade) / 255.0,
            1.0,
        ];
        device
            .update_mesh(mesh, &quad(0.0, 0.0, 32.0, 32.0, 0.5, color))
            .unwrap();
        // Texture contents (and dimensions) change every few frames.
        let texel = [255 - shade, 255, 255, 255];
        let size = 1 + frame % 3;
        let data: Vec<u8> = (0..size * size).flat_map(|_| texel).collect();
        device
            .update_texture(texture, &Texture2D::new(size, size, data).unwrap())
            .unwrap();
        let mut desc = FrameDesc::new(RenderTarget::Offscreen(target));
        desc.clear_color = BLACK;
        let outcome = submit(
            &mut device,
            desc,
            vec![draw(program, mesh, Some(texture), &camera, OPAQUE)],
        )
        .unwrap();
        assert!(matches!(outcome, FrameOutcome::Rendered(_)));
        // Mesh churn: create, then retire after a few frames.
        let extra = device
            .create_mesh(&quad(0.0, 0.0, 4.0, 4.0, 0.5, [0.0, 1.0, 0.0, 1.0]))
            .unwrap();
        retired_meshes.push(extra);
        if retired_meshes.len() > 3 {
            device.destroy(retired_meshes.remove(0)).unwrap();
        }
        if frame % 7 == 0 {
            // Replace the whole mesh object mid-flight.
            let replacement = device
                .create_mesh(&quad(0.0, 0.0, 32.0, 32.0, 0.5, color))
                .unwrap();
            device.destroy(mesh).unwrap();
            mesh = replacement;
        }
        last_expected = {
            // Linear color shade/255 and blue (1 - shade/255) times the texel, then sRGB-encoded
            // by the target: compare with a tolerance below.
            let to_srgb = |v: f32| {
                let c = v.clamp(0.0, 1.0);
                let e = if c <= 0.003_130_8 {
                    c * 12.92
                } else {
                    1.055 * c.powf(1.0 / 2.4) - 0.055
                };
                (e * 255.0 + 0.5) as u8
            };
            let linear_texel = srgb_to_linear(255 - shade);
            [to_srgb(color[0] * linear_texel), 0, to_srgb(color[2]), 255]
        };
    }
    assert_eq!(device.frames_submitted(), 40);
    let image = device.read_target(target).unwrap();
    let got = pixel(&image, 16, 16);
    for channel in 0..4 {
        assert!(
            got[channel].abs_diff(last_expected[channel]) <= 1,
            "final frame {got:?} vs {last_expected:?}"
        );
    }
    device.wait_idle().unwrap();
    assert_eq!(device.counts().pending_destruction, 0);
    assert_no_validation_errors(&log);
}

#[test]
#[ignore = "requires a real wgpu adapter"]
fn destroying_everything_then_shutting_down_is_clean_and_idempotent() {
    let (mut device, log) = open(3);
    let target = device.create_target(16, 16).unwrap();
    let program = shader(&mut device, TEXTURED);
    let mesh = device
        .create_mesh(&quad(0.0, 0.0, 16.0, 16.0, 0.5, [1.0; 4]))
        .unwrap();
    let texture = device
        .create_texture(&solid_texture([9, 9, 9, 255]))
        .unwrap();
    let camera = pixel_camera(16.0, 16.0);
    for _ in 0..5 {
        let mut desc = FrameDesc::new(RenderTarget::Offscreen(target));
        desc.clear_color = BLACK;
        submit(
            &mut device,
            desc,
            vec![draw(program, mesh, Some(texture), &camera, OPAQUE)],
        )
        .unwrap();
    }
    // Destroy while the last frames may still run, then keep rendering.
    device.destroy(texture).unwrap();
    device.destroy(mesh).unwrap();
    let mesh2 = device
        .create_mesh(&quad(0.0, 0.0, 16.0, 16.0, 0.5, [1.0; 4]))
        .unwrap();
    submit(
        &mut device,
        FrameDesc::new(RenderTarget::Offscreen(target)),
        vec![draw(program, mesh2, None, &camera, OPAQUE)],
    )
    .unwrap();
    device.shutdown().unwrap();
    device.shutdown().unwrap();
    assert!(matches!(
        device.create_target(8, 8),
        Err(RenderError::NotReady(_))
    ));
    assert_no_validation_errors(&log);
}

#[test]
#[ignore = "requires a real wgpu adapter"]
fn dropping_the_device_without_shutdown_does_not_leak_or_crash() {
    let (mut device, log) = open(2);
    let target = device.create_target(16, 16).unwrap();
    let program = shader(&mut device, TEXTURED);
    let mesh = device
        .create_mesh(&quad(0.0, 0.0, 16.0, 16.0, 0.5, [1.0; 4]))
        .unwrap();
    let camera = pixel_camera(16.0, 16.0);
    for _ in 0..3 {
        submit(
            &mut device,
            FrameDesc::new(RenderTarget::Offscreen(target)),
            vec![draw(program, mesh, None, &camera, OPAQUE)],
        )
        .unwrap();
    }
    drop(device);
    assert_no_validation_errors(&log);

    // A raw backend dropped after initialize but before any shutdown call.
    let mut backend =
        engine_render_wgpu::WgpuBackend::offscreen(engine_render_wgpu::WgpuOptions::default());
    backend.initialize().unwrap();
    backend.initialize().unwrap();
    assert!(backend.capabilities().backend_ready);
    drop(backend);
}

#[test]
#[ignore = "requires a real wgpu adapter"]
fn offscreen_backend_rejects_surface_frames() {
    let (mut device, log) = open(2);
    let error = submit(&mut device, FrameDesc::new(RenderTarget::Surface), vec![]).unwrap_err();
    assert!(
        matches!(error, RenderError::Unsupported { .. }),
        "{error:?}"
    );
    let error = device.resize(64, 64).unwrap_err();
    assert!(
        matches!(error, RenderError::Unsupported { .. }),
        "{error:?}"
    );
    assert_no_validation_errors(&log);
}

#[test]
#[ignore = "requires a real wgpu adapter"]
fn packed_unorm_vertex_colors_feed_float_shader_inputs() {
    let (mut device, log) = open(2);
    let target = device.create_target(16, 16).unwrap();
    let program = shader(&mut device, TEXTURED);
    let layout = VertexLayout::new(
        24,
        [
            VertexAttribute {
                location: 0,
                format: VertexFormat::Float32x3,
                offset: 0,
            },
            VertexAttribute {
                location: 1,
                format: VertexFormat::Float32x2,
                offset: 12,
            },
            VertexAttribute {
                location: 2,
                format: VertexFormat::Unorm8x4,
                offset: 20,
            },
        ],
    );
    let mut bytes = Vec::new();
    for position in [[-1.0f32, 1.0], [1.0, 1.0], [-1.0, -1.0], [1.0, -1.0]] {
        for value in [position[0], position[1], 0.5, 0.0, 0.0] {
            bytes.extend_from_slice(&value.to_le_bytes());
        }
        bytes.extend_from_slice(&[255, 128, 0, 255]);
    }
    let mesh = device
        .create_mesh(&MeshResource::new(bytes, layout, vec![0, 1, 2, 2, 1, 3]).unwrap())
        .unwrap();
    let image = render_and_read(
        &mut device,
        target,
        BLACK,
        vec![draw(program, mesh, None, &IDENTITY, OPAQUE)],
    );
    let color = pixel(&image, 8, 8);
    assert_eq!(color[0], 255);
    assert!((187..=188).contains(&color[1]), "{color:?}");
    assert_eq!(&color[2..], &[0, 255]);
    assert_no_validation_errors(&log);
}

#[test]
#[ignore = "requires a real wgpu adapter"]
fn frame_rings_of_one_and_eight_render_correctly_under_load() {
    for frames in [1u32, 8] {
        let (mut device, log) = open(frames);
        assert_eq!(device.capabilities().max_frames_in_flight, frames);
        let target = device.create_target(32, 32).unwrap();
        let program = shader(&mut device, TEXTURED);
        let camera = pixel_camera(32.0, 32.0);
        let mesh = device
            .create_mesh(&quad(0.0, 0.0, 32.0, 32.0, 0.5, [0.0, 0.0, 1.0, 1.0]))
            .unwrap();
        for _ in 0..(frames * 4 + 3) {
            let mut desc = FrameDesc::new(RenderTarget::Offscreen(target));
            desc.clear_color = BLACK;
            submit(
                &mut device,
                desc,
                vec![draw(program, mesh, None, &camera, OPAQUE)],
            )
            .unwrap();
        }
        assert_eq!(
            pixel(&device.read_target(target).unwrap(), 16, 16),
            [0, 0, 255, 255],
            "{frames} frames in flight"
        );
        assert_no_validation_errors(&log);
    }
}
