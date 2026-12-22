//! The reduced-resolution march: against the full one, on edges, in motion, and after
//! everything that must drop the history.

use super::rig::*;

const SIZE: [u32; 2] = [96, 54];
const WALL: [f32; 3] = [0.5; 3];

/// Sunlit broken clouds that drift, `downscale` pixels per marched ray.
fn drifting(downscale: u32) -> CloudSettings {
    CloudSettings {
        noise_scale: 160.0,
        wind: [15.0, 0.0, -10.0],
        downscale,
        ..lumpy()
    }
}

fn shot(id: u64, downscale: u32) -> Shot {
    let mut shot = Shot::new(id);
    shot.size = SIZE;
    // Away from the horizon, where the noise is finer than a pixel.
    shot.pitch = 0.8;
    shot.settings = Some(drifting(downscale));
    shot.sun = true;
    shot.ambient = 0.2;
    shot
}

/// The frames of a flight at 60 Hz through a turn, jittered like a temporal upscaler.
fn flight(id: u64, downscale: u32, frame: u32) -> Shot {
    let mut shot = shot(id, downscale);
    let f = frame as f32;
    shot.camera = [0.4 * f, 2.0 + 0.1 * f, -0.7 * f];
    shot.yaw = 0.004 * f;
    shot.time = f64::from(frame) / 60.0;
    shot.jitter = [[0.25, -0.25], [-0.25, 0.25], [0.4, 0.1], [-0.1, -0.4]][frame as usize % 4];
    shot
}

#[test]
#[ignore = "requires a GPU adapter"]
fn a_still_view_converges_to_the_full_march() -> Result<()> {
    let mut rig = Rig::new(true, false)?;
    rig.wall_at(&shot(90, 1), WALL, BEYOND);
    let full = rig.render(&shot(90, 1))?;
    for downscale in [2u32, 4] {
        let view = shot(90 + u64::from(downscale), downscale);
        let first = rig.render(&view)?;
        let mut last = first.clone();
        for _ in 1..downscale * downscale {
            last = rig.render(&view)?;
        }
        let (start, end) = (error(&first, &full), error(&last, &full));
        eprintln!("downscale {downscale}: first {start:?}, converged {end:?}");
        assert!(start.0 > 0.0 && start.0 < 0.03, "interpolated: {start:?}");
        assert!(end.0 < 0.004 && end.1 < 0.06, "converged: {end:?}");
        assert!(end.0 < start.0);
        // Without the history every frame is the interpolation of the same rays.
        let mut alone = shot(100 + u64::from(downscale), downscale);
        alone.settings = alone.settings.map(|settings| CloudSettings {
            temporal: false,
            ..settings
        });
        let once = rig.render(&alone)?;
        assert!(error(&once, &full).0 < 0.03);
        assert_eq!(rig.render(&alone)?.pixels, once.pixels, "no history");
    }
    Ok(())
}

#[test]
#[ignore = "requires a GPU adapter"]
fn a_moving_view_stays_close_to_the_full_march() -> Result<()> {
    let mut rig = Rig::new(true, false)?;
    for downscale in [2u32, 4] {
        for frame in 0..24 {
            let view = flight(110 + u64::from(downscale), downscale, frame);
            rig.wall_at(&view, WALL, BEYOND);
            let image = rig.render(&view)?;
            let full = rig.render(&flight(110, 1, frame))?;
            let error = error(&image, &full);
            assert!(
                error.0 < 0.03 && error.1 < 0.3,
                "downscale {downscale} frame {frame}: {error:?}"
            );
        }
    }
    Ok(())
}

/// How much of the error of plain interpolation is left with the history: the summed error
/// of a run of `frame`s against the full march, over that of the same run without a
/// history. It starts after a cycle has marched every pixel and covers the pixels at most
/// `reach` from the centre of the image.
fn error_left(
    rig: &mut Rig,
    downscale: u32,
    reach: [u32; 2],
    frame: impl Fn(u32) -> Shot,
) -> Result<f64> {
    let [columns, rows] = [0, 1]
        .map(|k| (SIZE[k] / 2).saturating_sub(reach[k])..(SIZE[k] / 2 + reach[k]).min(SIZE[k]));
    let distance = |a: &HdrImage, b: &HdrImage| -> f64 {
        rows.clone()
            .flat_map(|y| columns.clone().map(move |x| (x, y)))
            .map(|(x, y)| (luma(rgb(a.pixel(x, y))) - luma(rgb(b.pixel(x, y)))).abs())
            .sum()
    };
    let (mut with, mut without) = (0.0, 0.0);
    for index in 0..24 {
        let mut render = |id: u64, downscale: u32, temporal: bool| {
            let mut view = frame(index);
            view.id = ViewId(id);
            view.settings = view.settings.map(|settings| CloudSettings {
                downscale,
                temporal,
                ..settings
            });
            rig.render(&view)
        };
        let full = render(140, 1, true)?;
        let reprojected = render(140 + u64::from(downscale), downscale, true)?;
        let interpolated = render(150 + u64::from(downscale), downscale, false)?;
        if index >= downscale * downscale {
            with += distance(&reprojected, &full);
            without += distance(&interpolated, &full);
        }
    }
    eprintln!("downscale {downscale}: with history {with}, without {without}");
    assert!(without > 0.0, "the clouds have detail between the rays");
    Ok(with / without)
}

/// A thin layer with detail finer than a block of pixels, where the history shows more than
/// the interpolation. Thin, because one distance stands for all the cloud along a ray.
fn detailed(base_altitude: f32, thickness: f32, density: f32, noise_scale: f32) -> CloudSettings {
    CloudSettings {
        base_altitude,
        top_altitude: base_altitude + thickness,
        density,
        noise_scale,
        noise_octaves: 3,
        ..lumpy()
    }
}

/// The history is sampled where the last frame showed the cloud. In a model of these frames
/// 0.50 and 0.58 of the error are left (`downscale` 2 and 4), and 0.98 or more without a
/// history, with the wind, the camera's step or the last view left out, or with the wind or
/// the camera's step turned around.
#[test]
#[ignore = "requires a GPU adapter"]
fn the_history_follows_the_wind_and_the_camera() -> Result<()> {
    let mut rig = Rig::new(true, false)?;
    let frame = |index: u32| {
        let f = index as f32;
        let mut view = shot(140, 1);
        view.settings = Some(CloudSettings {
            wind: [-50.0, 0.0, 25.0],
            ..detailed(200.0, 40.0, 0.05, 60.0)
        });
        // The wind blows against the flight, so that both move the image the same way.
        view.camera = [0.5 * f, 2.0 + 0.1 * f, -0.9 * f];
        view.yaw = 0.004 * f;
        view.pitch = 1.1;
        view.time = f64::from(index) / 60.0;
        view
    };
    rig.wall_at(&frame(0), WALL, BEYOND);
    for downscale in [2u32, 4] {
        let left = error_left(&mut rig, downscale, SIZE, frame)?;
        assert!(left < 0.75, "downscale {downscale}: {left} of the error");
    }
    Ok(())
}

/// Where geometry ends the rays, the history counts only if the last ray ended at the same
/// place. The camera looks straight up at a ceiling inside the layer and moves by 7 % of its
/// distance, more than the tolerance of the ends. In a model of these frames 0.77 and 0.66 of
/// the error are left (`downscale` 2 and 4), and 0.95 or more when the ends ignore the
/// camera's step or take it the wrong way round, which drops the history.
#[test]
#[ignore = "requires a GPU adapter"]
fn the_history_follows_geometry_as_the_camera_moves() -> Result<()> {
    let mut rig = Rig::new(true, false)?;
    let frame = |index: u32| {
        let mut view = shot(140, 1);
        view.settings = Some(detailed(240.0, 30.0, 0.08, 40.0));
        view.camera = [0.0, 2.0 + 18.0 * (index % 2) as f32, 0.0];
        view.pitch = std::f32::consts::FRAC_PI_2;
        view.time = f64::from(index) / 60.0;
        view
    };
    // At 266 m, wide enough for the lower camera and so for both.
    let ceiling = panel(
        &rig.gpu,
        &frame(0),
        264.0,
        [-1.1, 1.1],
        [0.5, 0.5, 0.5, 1.0],
        false,
    );
    rig.meshes = vec![ceiling];
    rig.wall_at(&frame(0), WALL, BEYOND);
    for downscale in [2u32, 4] {
        // The centre, where the ends change most and the step hardly moves the image.
        let left = error_left(&mut rig, downscale, [12, 12], frame)?;
        assert!(left < 0.87, "downscale {downscale}: {left} of the error");
    }
    Ok(())
}

/// Geometry in front of the clouds keeps its colour to the pixel, and next to its edge the
/// sky shows the clouds of its own rays.
#[test]
#[ignore = "requires a GPU adapter"]
fn clouds_do_not_bleed_over_the_edges_of_geometry() -> Result<()> {
    let mut rig = Rig::new(true, false)?;
    rig.wall_at(&shot(120, 1), WALL, BEYOND);
    for downscale in [2u32, 4] {
        // One panel below the layer and a thin one inside it.
        for (z, span) in [(60.0f32, [-0.52f32, 0.13]), (260.0, [0.05, 0.09])] {
            let view = shot(120 + u64::from(downscale), downscale);
            let tint = [0.1, 0.3, 0.2, 1.0];
            rig.meshes = vec![panel(&rig.gpu, &view, z, span, tint, false)];
            let full = rig.render(&shot(120, 1))?;
            for frame in 0..20 {
                let mut now = view.clone();
                now.cut = frame == 0;
                let image = rig.render(&now)?;
                let (mean, worst) = error(&image, &full);
                assert!(
                    mean < 0.03 && worst < 0.2,
                    "downscale {downscale}, panel at {z} m, frame {frame}: {mean} {worst}"
                );
                if z < 100.0 {
                    for y in 0..SIZE[1] {
                        for x in 25..52 {
                            let (a, b) = (image.pixel(x, y), full.pixel(x, y));
                            assert_eq!(a, b, "the panel at ({x},{y}), frame {frame}");
                        }
                    }
                }
            }
        }
    }
    Ok(())
}

/// Every reason to drop the history gives the image of a view that never had one.
#[test]
#[ignore = "requires a GPU adapter"]
fn a_dropped_history_leaves_no_trace() -> Result<()> {
    let mut rig = Rig::new(true, false)?;
    rig.wall_at(&shot(130, 4), WALL, BEYOND);
    let mut id = 130;
    let mut fresh = |rig: &mut Rig, view: &Shot| -> Result<HdrImage> {
        id += 1;
        rig.render(&Shot {
            id: ViewId(id),
            ..view.clone()
        })
    };
    let start = shot(130, 4);
    let same = |change: fn(&mut Shot)| {
        let mut shot = shot(130, 4);
        change(&mut shot);
        shot
    };
    let reasons = [
        ("a camera cut", same(|s| s.cut = true)),
        (
            "a shift of the origin",
            same(|s| {
                s.origin[0] = 512.0;
                s.camera[0] = -512.0;
            }),
        ),
        ("a far step of the camera", same(|s| s.camera[2] = -150.0)),
        ("a clock that runs backwards", same(|s| s.time = -0.1)),
        ("a jump of the clock", same(|s| s.time = 5.0)),
        ("another size", same(|s| s.size = [80, 54])),
        (
            "other settings",
            same(|s| {
                s.settings = s.settings.map(|settings| CloudSettings {
                    coverage: 0.7,
                    ..settings
                });
            }),
        ),
        (
            "another resolution",
            same(|s| {
                s.settings = s.settings.map(|settings| CloudSettings {
                    downscale: 2,
                    ..settings
                });
            }),
        ),
    ];
    for (reason, next) in reasons {
        for frame in 0..5 {
            let mut warm = start.clone();
            warm.cut = frame == 0;
            rig.render(&warm)?;
        }
        rig.wall_at(&next, WALL, BEYOND);
        let after = rig.render(&next)?;
        let want = fresh(&mut rig, &next)?;
        assert_eq!(after.pixels, want.pixels, "{reason}");
        rig.wall_at(&start, WALL, BEYOND);
    }
    // Without a reason the history is used: a sixth frame is not a first one. A paused
    // and a stepped clock both keep it.
    for time in [0.0, 0.5] {
        for frame in 0..5 {
            let mut warm = start.clone();
            warm.cut = frame == 0;
            rig.render(&warm)?;
        }
        let next = Shot {
            time,
            ..start.clone()
        };
        let after = rig.render(&next)?;
        let want = fresh(&mut rig, &next)?;
        assert_ne!(after.pixels, want.pixels, "clock at {time}");
        if time == 0.0 {
            // And it is closer to the truth.
            let mut full = next.clone();
            full.id = ViewId(199);
            full.settings = Some(drifting(1));
            let full = rig.render(&full)?;
            assert!(error(&after, &full).0 < error(&want, &full).0);
        }
    }
    // Clouds that were off come back without what was there before.
    let mut off = start.clone();
    off.settings = None;
    rig.render(&off)?;
    let back = rig.render(&start)?;
    let want = fresh(&mut rig, &start)?;
    assert_eq!(back.pixels, want.pixels, "after a frame without clouds");
    Ok(())
}

#[test]
#[ignore = "requires a GPU adapter"]
fn the_same_frames_give_the_same_images() -> Result<()> {
    let mut rig = Rig::new(true, false)?;
    rig.wall_at(&shot(200, 4), WALL, BEYOND);
    let run = |rig: &mut Rig, id: u64| -> Result<Vec<HdrImage>> {
        (0..12)
            .map(|frame| rig.render(&flight(id, 4, frame)))
            .collect()
    };
    let first = run(&mut rig, 200)?;
    let second = run(&mut rig, 201)?;
    // Again in a view that has a history: its first frame is a cut.
    let mut cut = flight(200, 4, 0);
    cut.cut = true;
    let mut third = vec![rig.render(&cut)?];
    for frame in 1..12 {
        third.push(rig.render(&flight(200, 4, frame))?);
    }
    for (frame, image) in first.iter().enumerate() {
        assert_eq!(image.pixels, second[frame].pixels, "frame {frame}");
        assert_eq!(image.pixels, third[frame].pixels, "frame {frame} again");
    }
    // Two views in turn keep their histories apart.
    for frame in 0..12 {
        let mut a = flight(202, 4, frame);
        a.cut = frame == 0;
        let mut other = shot(203, 2);
        other.pitch = 0.9;
        let image = rig.render(&a)?;
        rig.render(&other)?;
        assert_eq!(image.pixels, first[frame as usize].pixels, "frame {frame}");
    }
    Ok(())
}

/// A curved layer in an atmosphere at the reduced resolution, from the ground and above.
#[test]
#[ignore = "requires a GPU adapter"]
fn a_curved_layer_in_an_atmosphere_converges_too() -> Result<()> {
    let mut rig = Rig::linked()?;
    rig.set_wall(None);
    for (altitude, pitch) in [(2.0f32, 0.9f32), (900.0, -0.9)] {
        let view = |id: u64, downscale: u32| {
            let mut shot = shot(id, downscale);
            shot.camera[1] = altitude;
            shot.pitch = pitch;
            shot.linked = true;
            shot.atmosphere = true;
            // Out of the view: its disk would magnify every difference.
            shot.sun_elevation = 20.0;
            shot.sun_azimuth = 120.0;
            shot
        };
        let full = rig.render(&view(210, 1))?;
        let mut last = None;
        for frame in 0..16 {
            let mut now = view(211, 4);
            now.cut = frame == 0;
            last = Some(rig.render(&now)?);
        }
        let error = error(&last.expect("rendered"), &full);
        eprintln!("from {altitude} m: {error:?}");
        assert!(error.0 < 0.004 && error.1 < 0.15, "{altitude} m: {error:?}");
    }
    Ok(())
}
