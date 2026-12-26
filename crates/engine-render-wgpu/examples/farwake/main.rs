//! Native 4K Farwake title sequence. Pipe stdout to a raw RGBA encoder.
use engine_render::*;
use engine_render_wgpu::{WgpuBackend, WgpuOptions};
use std::io::{self, Write};

const WIDTH: u32 = 3840;
const HEIGHT: u32 = 2160;
const FRAMES: u32 = 1200;

fn main() -> std::result::Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args().skip(1);
    let first = args.next().map(|a| a.parse()).transpose()?.unwrap_or(0u32);
    let count = args
        .next()
        .map(|a| a.parse())
        .transpose()?
        .unwrap_or(FRAMES - first.min(FRAMES));
    if count == 0 || count > FRAMES.saturating_sub(first) {
        return Err("expected first frame and count within 0..1200".into());
    }
    let scene = match args.next().as_deref() {
        Some("mountain") => include_str!("mountain.wgsl").to_owned(),
        Some("ocean") | None => include_str!("ocean.wgsl").to_owned(),
        Some(path) => std::fs::read_to_string(path)?,
    };
    let width = args.next().map(|v| v.parse()).transpose()?.unwrap_or(WIDTH);
    let height = args
        .next()
        .map(|v| v.parse())
        .transpose()?
        .unwrap_or(HEIGHT);
    if width < height || height == 0 || width > 8192 || height > 4320 {
        return Err("expected landscape dimensions up to 8192 x 4320".into());
    }
    let mode = args.next();
    let measure = mode.as_deref() == Some("measure");
    let stride = match mode.as_deref() {
        Some("30") => 4u32,
        Some("120" | "measure") | None => 1,
        _ => return Err("expected 30, 120 or measure".into()),
    };
    let source = [
        include_str!("common.wgsl"),
        &scene,
        include_str!("title.wgsl"),
    ]
    .join("\n");
    let backend = WgpuBackend::offscreen(WgpuOptions::default());
    let mut device = RenderDevice::new(backend, DeviceConfig::default())?;
    eprintln!("{}", device.capabilities().diagnostics());
    let target = device.create_target(width, height)?;
    let shader =
        device.create_shader(ShaderResource::new("Farwake", ShaderSource::wgsl(source)))?;
    let layout = VertexLayout::new(
        8,
        [VertexAttribute {
            location: 0,
            format: VertexFormat::Float32x2,
            offset: 0,
        }],
    );
    let triangle = [-1f32, -1., 3., -1., -1., 3.];
    let mesh = device.create_mesh(&MeshResource::new(
        bytemuck::cast_slice(&triangle).to_vec(),
        layout,
        vec![],
    )?)?;
    let mut out = io::stdout().lock();
    let mut started = std::time::Instant::now();
    for frame in (first..first + count).step_by(stride as usize) {
        let sample = if frame + stride == FRAMES {
            FRAMES - 1
        } else {
            frame
        };
        let mut camera = [0.0f32; 16];
        camera[..3].copy_from_slice(&[sample as f32 / 120.0, width as f32, height as f32]);
        let draw = DrawCommand::new(shader, mesh)
            .with_state(DrawState {
                blend: BlendMode::Opaque,
                depth_test: false,
                depth_write: false,
                cull: CullMode::None,
                scissor: None,
            })
            .with_uniform(DrawUniform::from_bytes(
                "camera",
                UniformSlot::new(0, 0),
                bytemuck::cast_slice(&camera).to_vec(),
            ));
        let mut commands = device.make_frame();
        commands.record(draw)?;
        let desc = FrameDesc::new(RenderTarget::Offscreen(target));
        if !matches!(device.submit(desc, commands)?, FrameOutcome::Rendered(_)) {
            return Err("frame skipped".into());
        }
        if measure && frame != first && frame + 1 != first + count {
            continue;
        }
        let image = device.read_target(target)?;
        device.backend().gpu().check_errors()?;
        if measure {
            if frame == first {
                started = std::time::Instant::now();
            } else {
                eprintln!(
                    "{}x{}: {} frames in {:.3} ms, {:.3} ms/frame",
                    width,
                    height,
                    count - 1,
                    started.elapsed().as_secs_f64() * 1000.,
                    started.elapsed().as_secs_f64() * 1000. / f64::from(count - 1)
                );
            }
        } else {
            out.write_all(&image.rgba8)?;
        }
        if frame % 120 == 0 {
            eprintln!("frame {frame}");
        }
    }
    device.shutdown()?;
    Ok(())
}
