//! Weather, curl and erosion against the CPU march, in the clouds and in their shadow.

use super::rig::*;
use super::shadows::{check_shadows, floor, ground_shot};

fn storms() -> CloudWeather {
    CloudWeather {
        cells: 2,
        coverage_variation: 0.8,
        density_variation: 0.5,
        height_variation: 0.5,
        seed: 4,
        offset: [30.0, -70.0],
    }
}

/// [`lumpy`] with a change.
fn shaped(change: impl FnOnce(&mut CloudSettings)) -> CloudSettings {
    let mut settings = lumpy();
    change(&mut settings);
    settings
}

#[test]
#[ignore = "requires a GPU adapter"]
fn weather_curl_and_erosion_match_the_cpu_march() -> Result<()> {
    let mut rig = Rig::new(true, false)?;
    let wall = [0.5f32; 3];
    let mut shot = Shot::new(70);
    rig.wall_at(&shot, wall, BEYOND);
    shot.settings = Some(lumpy());
    let plain = rig.render(&shot)?;
    let variants = [
        ("curl", shaped(|s| s.curl = 1.0)),
        ("erosion", shaped(|s| s.erosion = 0.8)),
        ("weather", shaped(|s| s.weather = Some(storms()))),
        (
            "all of them with wind",
            shaped(|s| {
                s.curl = 0.6;
                s.erosion = 0.5;
                s.weather = Some(storms());
                s.wind = [20.0, 0.0, -15.0];
            }),
        ),
    ];
    for (name, settings) in variants {
        for sun in [false, true] {
            shot.settings = Some(settings);
            shot.sun = sun;
            shot.ambient = if sun { 0.1 } else { 0.0 };
            shot.time = 2.5;
            shot.origin = [4.0e6, 0.0, -9.0e6];
            let image = rig.render(&shot)?;
            for (x, y) in SAMPLES {
                assert_close(
                    rgb(image.pixel(x, y)),
                    shot.expected(x, y, wall.map(f64::from), Some(BEYOND)),
                    0.05,
                    &format!("{name}, sun {sun}, pixel ({x},{y})"),
                );
            }
        }
        // It changes the sky seen from the same place.
        let mut here = Shot::new(70);
        here.settings = Some(settings);
        let changed = rig.render(&here)?;
        assert!(max_difference(&changed, &plain) > 0.01, "{name}");
    }
    // Erosion only takes cloud away: more of the wall shows.
    let mut eroded = Shot::new(70);
    eroded.settings = Some(shaped(|s| s.erosion = 0.8));
    assert!(mean_luma(&rig.render(&eroded)?) > mean_luma(&plain));
    Ok(())
}

#[test]
#[ignore = "requires a GPU adapter"]
fn the_shadow_map_sees_the_same_weather_and_noise() -> Result<()> {
    let mut rig = Rig::new(true, false)?;
    rig.meshes = vec![floor(&rig.gpu, 0.0)?];
    let mut shot = ground_shot(71);
    shot.time = 4.0;
    shot.settings = shot.settings.map(|settings| CloudSettings {
        // Cells that the samples of the map resolve.
        noise_scale: 200.0,
        curl: 0.8,
        erosion: 0.4,
        weather: Some(storms()),
        wind: [10.0, 0.0, 5.0],
        ..settings
    });
    let shaped = check_shadows(&mut rig, &shot, 0.0, 0.06, "weather and detail")?;
    // The reference without them has other shadows, so the check above can fail.
    let mut plain = shot.clone();
    plain.settings = plain.settings.map(|settings| CloudSettings {
        curl: 0.0,
        erosion: 0.0,
        weather: None,
        ..settings
    });
    let plain = check_shadows(&mut rig, &plain, 0.0, 0.06, "plain")?;
    let changed = shaped.iter().zip(&plain).any(|(a, b)| (a - b).abs() > 0.12);
    assert!(changed, "{shaped:.3?} vs {plain:.3?}");
    Ok(())
}
