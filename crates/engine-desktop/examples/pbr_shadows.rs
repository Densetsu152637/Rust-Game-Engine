//! Authored PBR scene: cargo run -p engine-desktop --example pbr_shadows -- [--window|output.png]
use engine_desktop::{OffscreenSprites, RenderLimits, RunOptions, WgpuBackends};
use engine_project::{Project, Runtime};

/// Options for `--window`: the project decides whether it presents on a render thread.
fn window_options(project: &Project) -> RunOptions {
    RunOptions {
        pipelined: project.threading.render_thread,
        ..Default::default()
    }
}

fn main() -> anyhow::Result<()> {
    let project = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../examples/pbr-shadows/project.json");
    let runtime = Runtime::new(Project::load(project)?)?;
    let output = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "pbr-shadows.png".into());
    if output == "--window" {
        let options = window_options(runtime.project());
        engine_desktop::run(runtime, options)?;
    } else {
        let mut renderer =
            OffscreenSprites::wgpu(WgpuBackends::Primary, 960, 640, RenderLimits::default())?;
        renderer.render_scene(&runtime.extract_scene_frame()?)?;
        image::save_buffer(
            &output,
            &renderer.read_rgba()?,
            960,
            640,
            image::ColorType::Rgba8,
        )?;
        println!("{}: {output}", renderer.backend_description());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_window_follows_the_project_render_thread_setting() {
        let manifest = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../examples/pbr-shadows/project.json");
        let mut project = Project::load(manifest).unwrap();
        for render_thread in [false, true] {
            project.threading.render_thread = render_thread;
            assert_eq!(window_options(&project).pipelined, render_thread);
        }
    }
}
