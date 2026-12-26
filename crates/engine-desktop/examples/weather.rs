//! Run the built-in weather lookout or select an immediate preset by name.
use engine_desktop::RunOptions;
use engine_project::{Project, Runtime, rendering3d::Weather3D};

fn main() -> anyhow::Result<()> {
    let path =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/weather/project.json");
    let mut project = Project::load(path)?;
    if let Some(name) = std::env::args().nth(1) {
        let preset = serde_json::from_value(serde_json::Value::String(name))?;
        let camera = project.scene.entities[0]
            .components
            .camera3d
            .as_mut()
            .ok_or_else(|| anyhow::anyhow!("weather lookout needs a camera"))?;
        camera.weather = Some(Weather3D {
            preset,
            ..Default::default()
        });
    }
    engine_desktop::run(Runtime::new(project)?, RunOptions::default())?;
    Ok(())
}
