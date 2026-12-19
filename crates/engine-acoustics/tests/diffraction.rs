//! Edge diffraction of the direct path: low frequencies reach further into the
//! shadow than high ones, and the gain is continuous as the listener crosses
//! the shadow boundary (a thin screen and a square pillar).

use engine_acoustics::diffraction::{DiffractionSettings, diffract_direct};
use engine_acoustics::direct::{ListenerFrame, direct_path};
use engine_acoustics::reference::box_mesh;
use engine_acoustics::*;

const SETTINGS: DiffractionSettings = DiffractionSettings {
    max_detour_m: 10.0,
    speed_of_sound: 343.0,
};

fn opaque() -> AcousticMaterial {
    AcousticMaterial {
        absorption: [1.0; BANDS],
        scattering: 0.0,
        transmission: [0.0; BANDS],
    }
}

/// A 20 m wide, single-sided screen in the plane x = 5 whose top (free) edge is
/// the line y = 0.
fn screen() -> AcousticWorld {
    let mut b = AcousticWorldBuilder::new(WorldLimits::default());
    let m = b.add_material(opaque()).unwrap();
    let mesh = b
        .add_mesh(AcousticMesh {
            positions: vec![
                [5.0, -10.0, -10.0],
                [5.0, 0.0, -10.0],
                [5.0, 0.0, 10.0],
                [5.0, -10.0, 10.0],
            ],
            triangles: vec![[0, 1, 2], [0, 2, 3]],
            materials: vec![m],
        })
        .unwrap();
    b.add_instance(mesh, IDENTITY_AFFINE, Mobility::Static, 1)
        .unwrap();
    b.build().unwrap()
}

/// A 1 m square pillar, 20 m tall, centred on (5, 0) in x-z.
fn pillar() -> AcousticWorld {
    let mut b = AcousticWorldBuilder::new(WorldLimits::default());
    let m = b.add_material(opaque()).unwrap();
    let mesh = b
        .add_mesh(box_mesh([4.5, -10.0, -0.5], [5.5, 10.0, 0.5], m))
        .unwrap();
    b.add_instance(mesh, IDENTITY_AFFINE, Mobility::Static, 1)
        .unwrap();
    b.build().unwrap()
}

fn gains(world: &AcousticWorld, listener: [f32; 3], source: [f32; 3]) -> BandGains {
    let frame = ListenerFrame::new(&ListenerPose {
        position: listener,
        forward: [1.0, 0.0, 0.0],
        up: [0.0, 1.0, 0.0],
    })
    .unwrap();
    let direct = direct_path(world, &frame, source, 0.0, 16, true);
    diffract_direct(world, &frame, source, direct, &SETTINGS).gains
}

fn db(g: f32) -> f32 {
    20.0 * g.max(1e-9).log10()
}

/// Walks the listener along `path(t)` for `t` in `[0, 1]` and returns the
/// largest per-band gain step and the gains on both sides of `boundary`.
fn sweep(
    world: &AcousticWorld,
    source: [f32; 3],
    path: impl Fn(f32) -> [f32; 3],
    boundary: f32,
) -> (f32, BandGains, BandGains) {
    let steps = 4000;
    let mut prev = gains(world, path(0.0), source);
    let mut worst = 0.0f32;
    for i in 1..=steps {
        let g = gains(world, path(i as f32 / steps as f32), source);
        for b in 0..BANDS {
            worst = worst.max((g[b] - prev[b]).abs());
        }
        prev = g;
    }
    let eps = 1e-6;
    (
        worst,
        gains(world, path(boundary - eps), source),
        gains(world, path(boundary + eps), source),
    )
}

#[test]
fn low_frequencies_reach_further_into_the_shadow_of_a_screen() {
    let world = screen();
    let source = [10.0, -1.0, 0.0];
    for y in [-0.5f32, -2.0, -4.0] {
        let g = gains(&world, [0.0, y, 0.0], source);
        println!("y = {y}: {:?} dB", g.map(db));
        for b in 1..BANDS {
            assert!(g[b] < g[b - 1], "band {b} at y = {y}: {g:?}");
        }
        assert!(g[0] > 0.05 && g[BANDS - 1] < 0.1, "{g:?}");
    }
    // Deeper in the shadow is quieter.
    let shallow = gains(&world, [0.0, -0.5, 0.0], source);
    let deep = gains(&world, [0.0, -4.0, 0.0], source);
    assert!((0..BANDS).all(|b| deep[b] < shallow[b]));
    // Far into the lit side the high band is unattenuated.
    let lit = gains(&world, [0.0, 6.0, 0.0], source);
    assert!((lit[BANDS - 1] - 1.0).abs() < 1e-6, "{lit:?}");
}

#[test]
fn the_gain_is_continuous_across_a_screen_shadow_boundary() {
    let world = screen();
    let source = [10.0, -1.0, 0.0];
    // The line of sight grazes the edge at listener y = 1; walk y from -1 to 3.
    let (worst, below, above) = sweep(&world, source, |t| [0.0, -1.0 + 4.0 * t, 0.0], 0.5);
    println!("largest step {worst:.4}; at the boundary {below:?} | {above:?}");
    // About 0.07 dB per millimetre at most, and no jump at the boundary.
    assert!(worst < 0.01, "step {worst}");
    for b in 0..BANDS {
        assert!(
            (below[b] - above[b]).abs() < 2e-3,
            "band {b}: {below:?} vs {above:?}"
        );
        // Grazing incidence: about -6 dB (half the field) in every band.
        assert!(
            (db(below[b]) + 6.0).abs() < 0.3,
            "band {b}: {}",
            db(below[b])
        );
    }
}

#[test]
fn a_pillar_shadows_high_frequencies_more_and_its_boundary_is_continuous() {
    let world = pillar();
    let source = [10.0, 0.0, 0.0];
    let behind = gains(&world, [0.0, 0.0, 0.0], source);
    println!("behind the pillar: {:?} dB", behind.map(db));
    for b in 1..BANDS {
        assert!(behind[b] < behind[b - 1], "{behind:?}");
    }
    // Walk sideways (z) out of the shadow. The line of sight from (10, 0, 0)
    // last touches the corner nearer the source, (5.5, z = 0.5), so it clears
    // at listener z = 0.5 * 10 / 4.5. On the way the path around the far
    // corner (4.5, 0.5) also clears it (at z = 0.5), which must be continuous
    // too.
    let graze = 0.5 * 10.0 / 4.5;
    let (z0, z1) = (0.0f32, 3.0f32);
    let boundary = (graze - z0) / (z1 - z0);
    let (worst, below, above) = sweep(&world, source, |t| [0.0, 0.0, z0 + (z1 - z0) * t], boundary);
    println!("largest step {worst:.4}; at the boundary {below:?} | {above:?}");
    assert!(worst < 0.01, "step {worst}");
    for b in 0..BANDS {
        assert!(
            (below[b] - above[b]).abs() < 2e-3,
            "band {b}: {below:?} vs {above:?}"
        );
    }
}

#[test]
fn diffraction_can_be_switched_off_and_respects_the_detour_limit() {
    let world = screen();
    let frame = ListenerFrame::new(&ListenerPose {
        position: [0.0, -2.0, 0.0],
        forward: [1.0, 0.0, 0.0],
        up: [0.0, 1.0, 0.0],
    })
    .unwrap();
    let source = [10.0, -1.0, 0.0];
    let direct = direct_path(&world, &frame, source, 0.0, 16, true);
    assert_eq!(
        direct.gains, [0.0; BANDS],
        "the opaque screen blocks the straight path"
    );
    // A detour limit below the edge's detour (about 0.43 m) leaves it blocked.
    let tight = DiffractionSettings {
        max_detour_m: 0.1,
        ..SETTINGS
    };
    assert_eq!(
        diffract_direct(&world, &frame, source, direct, &tight).gains,
        [0.0; BANDS]
    );
    let settings = PropagationSettings {
        diffraction_max_detour_m: 0.0,
        ..PropagationSettings::default()
    };
    assert_eq!(
        validate_settings(&settings).unwrap_err().code,
        "acoustics.request.invalid"
    );
}

/// Cost probe for the design record: average time of one diffracted direct
/// path behind the pillar (two-edge paths) and behind the screen.
#[test]
#[ignore = "timing probe; run with --release -- --ignored --nocapture"]
fn diffraction_cost_per_source() {
    for (name, world, listener, source) in [
        ("pillar", pillar(), [0.0, 0.0, 0.0], [10.0, 0.0, 0.0]),
        ("screen", screen(), [0.0, -2.0, 0.0], [10.0, -1.0, 0.0]),
    ] {
        let calls = 2000;
        let started = std::time::Instant::now();
        let mut sink = 0.0;
        for _ in 0..calls {
            sink += gains(&world, listener, source)[0];
        }
        let each = started.elapsed().as_secs_f64() / f64::from(calls) * 1e6;
        println!("{name}: {each:.1} us per source (incl. 16 occlusion rays) {sink}");
    }
}
