//! Matched GPU readbacks of the asset-free weather lookout.
use engine_desktop::{OffscreenSprites, RenderLimits, WgpuBackends};
use engine_project::{
    Project, Runtime,
    rendering3d::{Weather3D, WeatherPreset},
};

fn pixels(renderer: &mut OffscreenSprites, settings: Weather3D) -> anyhow::Result<Vec<u8>> {
    let path =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/weather/project.json");
    let mut project = Project::load(path)?;
    project.scene.entities[0]
        .components
        .camera3d
        .as_mut()
        .unwrap()
        .weather = Some(settings);
    let game = Runtime::new(project)?;
    let frame = game.extract_scene_frame()?;
    renderer.gpu_renderer().unwrap().reset_temporal_history();
    renderer.render_scene(&frame)?;
    Ok(renderer.read_rgba()?)
}

fn changed(a: &[u8], b: &[u8]) -> usize {
    a.as_chunks::<4>()
        .0
        .iter()
        .zip(b.as_chunks::<4>().0.iter())
        .filter(|(x, y)| (0..3).any(|i| x[i].abs_diff(y[i]) >= 3))
        .count()
}

#[test]
#[ignore = "requires a native GPU adapter"]
fn weather_presets_are_distinct_and_precipitation_is_visible() -> anyhow::Result<()> {
    use WeatherPreset::*;
    let mut renderer =
        OffscreenSprites::wgpu(WgpuBackends::Primary, 192, 128, RenderLimits::default())?;
    eprintln!("{}", renderer.backend_description());
    let mut images: Vec<(WeatherPreset, Vec<u8>)> = Vec::new();
    for preset in [
        Clear,
        Cloudy,
        Overcast,
        Fog,
        GroundMist,
        Rain,
        Thunderstorm,
        Snow,
        Hail,
        Sandstorm,
    ] {
        let settings = Weather3D {
            preset,
            ..Default::default()
        };
        let image = pixels(&mut renderer, settings)?;
        if preset == GroundMist {
            let below = pixels(
                &mut renderer,
                Weather3D {
                    ground_height: -12.0,
                    ..settings
                },
            )?;
            let count = changed(&image, &below);
            eprintln!("Ground mist lowered by 12 m: {count}");
            assert!(count > 256);
        }
        for (other, reference) in &images {
            let count = changed(&image, reference);
            assert!(count > 64, "{preset:?} vs {other:?}: {count}");
        }
        if matches!(preset, Rain | Thunderstorm | Snow | Hail | Sandstorm) {
            let sheltered = pixels(
                &mut renderer,
                Weather3D {
                    sheltered: true,
                    ..settings
                },
            )?;
            let count = changed(&image, &sheltered);
            eprintln!("{preset:?} exposed vs sheltered: {count}");
            assert!(count > 24, "{preset:?} particle coverage");
        }
        if let Some((_, clear)) = images.first() {
            eprintln!("{preset:?} vs clear: {}", changed(&image, clear));
        }
        images.push((preset, image));
    }
    Ok(())
}
