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
    gains_with(world, listener, source, 0.0, 16)
}

/// Direct gains with a source of `radius_m` sampled by `rays` occlusion rays.
fn gains_with(
    world: &AcousticWorld,
    listener: [f32; 3],
    source: [f32; 3],
    radius_m: f32,
    rays: u16,
) -> BandGains {
    let frame = ListenerFrame::new(&ListenerPose {
        position: listener,
        forward: [1.0, 0.0, 0.0],
        up: [0.0, 1.0, 0.0],
    })
    .unwrap();
    let direct = direct_path(world, &frame, source, radius_m, rays, true);
    diffract_direct(world, &frame, source, radius_m, direct, &SETTINGS).gains
}

/// A round pillar: `segments` side facets of radius 0.5 m around the vertical
/// axis through (5, y, 0), from y = -10 to `top`, closed by a top cap. The
/// facets meet at 180 - 360 / segments degrees, flatter than the crease limit
/// for 32 segments, so only the top rim diffracts. It transmits 1 % (energy)
/// per face.
fn round_pillar(segments: u32, top: f32) -> AcousticWorld {
    let mut b = AcousticWorldBuilder::new(WorldLimits::default());
    let m = b
        .add_material(AcousticMaterial {
            absorption: [0.5; BANDS],
            scattering: 0.0,
            transmission: [0.01; BANDS],
        })
        .unwrap();
    let mut positions = Vec::new();
    let mut triangles = Vec::new();
    for k in 0..segments {
        let a = k as f32 / segments as f32 * std::f32::consts::TAU;
        let (x, z) = (5.0 + 0.5 * a.cos(), 0.5 * a.sin());
        positions.push([x, -10.0, z]);
        positions.push([x, top, z]);
    }
    positions.push([5.0, top, 0.0]);
    let centre = 2 * segments;
    for k in 0..segments {
        let (b0, t0) = (2 * k, 2 * k + 1);
        let (b1, t1) = (2 * ((k + 1) % segments), 2 * ((k + 1) % segments) + 1);
        triangles.push([b0, b1, t1]);
        triangles.push([b0, t1, t0]);
        triangles.push([t0, t1, centre]);
    }
    let n = triangles.len();
    let mesh = b
        .add_mesh(AcousticMesh {
            positions,
            triangles,
            materials: vec![m; n],
        })
        .unwrap();
    b.add_instance(mesh, IDENTITY_AFFINE, Mobility::Static, 1)
        .unwrap();
    b.build().unwrap()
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

/// Largest per-band step along `path(t)` in `steps` steps for a source of
/// `radius_m` sampled by `rays` occlusion rays: in amplitude, and in dB over
/// steps whose gains are both above -40 dB.
fn sweep_steps(
    world: &AcousticWorld,
    source: [f32; 3],
    path: impl Fn(f32) -> [f32; 3],
    radius_m: f32,
    rays: u16,
    steps: u32,
) -> (f32, f32) {
    let mut prev = gains_with(world, path(0.0), source, radius_m, rays);
    let (mut amplitude, mut decibels) = (0.0f32, 0.0f32);
    for i in 1..=steps {
        let g = gains_with(world, path(i as f32 / steps as f32), source, radius_m, rays);
        for b in 0..BANDS {
            amplitude = amplitude.max((g[b] - prev[b]).abs());
            if g[b] > 0.01 && prev[b] > 0.01 {
                decibels = decibels.max((db(g[b]) - db(prev[b])).abs());
            }
        }
        prev = g;
    }
    (amplitude, decibels)
}

#[test]
fn box_occluders_stay_continuous_at_the_default_source_size() {
    // Defaults: source radius 0.25 m, 16 occlusion rays. The visible fraction
    // the rays count moves in steps of 1/16; the gain must not. Each sweep is
    // measured at two resolutions: a discontinuity keeps its size when the
    // sampling is four times finer, while a continuous slope shrinks with it,
    // so the fine bound (half the coarse one) catches a step that a steep
    // slope could hide at the coarse resolution.
    type Path = fn(f32) -> [f32; 3];
    let screen_path: Path = |t| [0.0, -1.0 + 4.0 * t, 0.0];
    let pillar_path: Path = |t| [0.0, 0.0, 3.0 * t];
    let cases = [
        ("screen", screen(), [10.0, -1.0, 0.0], screen_path),
        ("pillar", pillar(), [10.0, 0.0, 0.0], pillar_path),
    ];
    for (name, world, source, path) in &cases {
        let (a, d) = sweep_steps(world, *source, path, 0.25, 16, 4000);
        let (fine_a, fine_d) = sweep_steps(world, *source, path, 0.25, 16, 16000);
        println!(
            "{name}, radius 0.25, 16 rays: largest step {a:.4} ({d:.3} dB) per 1/4000 \
             of the sweep, {fine_a:.4} ({fine_d:.3} dB) per 1/16000"
        );
        assert!(a < 0.01 && d < 0.2, "{name}: step {a} ({d} dB)");
        assert!(
            fine_a < 0.005 && fine_d < 0.1,
            "{name}: fine step {fine_a} ({fine_d} dB)"
        );
    }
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
        diffract_direct(&world, &frame, source, 0.0, direct, &tight).gains,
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

#[test]
fn a_round_pillar_keeps_a_soft_continuous_shadow() {
    // 1024 occlusion rays make the volumetric visible fraction fine-grained
    // (each ray is 1/1024 of the energy). Steps are compared as energy: in
    // amplitude a single ray near the deep shadow (energy 1e-4 through the
    // two faces) is sqrt quantisation of the sampling, not a model step.
    let source = [10.0, 0.0, 0.0];
    for top in [10.0f32, 1.5] {
        let world = round_pillar(32, top);
        let steps = 1000;
        let at = |i: u32| [0.0, 0.0, 2.0 * i as f32 / steps as f32];
        let mut prev = gains_with(&world, at(0), source, 0.25, 1024);
        let mut worst = 0.0f32;
        for i in 1..=steps {
            let g = gains_with(&world, at(i), source, 0.25, 1024);
            for b in 0..BANDS {
                worst = worst.max((g[b] * g[b] - prev[b] * prev[b]).abs());
            }
            prev = g;
        }
        let behind = gains_with(&world, at(0), source, 0.25, 1024);
        let clear = gains_with(&world, at(steps), source, 0.25, 1024);
        println!(
            "round pillar to y = {top}: largest energy step {worst:.4} per 2 mm; behind {:?} dB; clear {:?}",
            behind.map(db),
            clear
        );
        // The tall pillar has no usable edge: the volumetric soft shadow.
        // Over the short one, a two-edge path's last legs are traced hard, so
        // a third rim facet entering a leg leaves a residual step (about 0.04
        // in energy at 63 Hz, in view of the source, see the module docs).
        let bound = if top < 5.0 { 0.05 } else { 0.01 };
        assert!(worst < bound, "step {worst}");
        // In view near the rim the low bands dip slightly (lit-side edge term).
        assert!(clear.iter().all(|g| (g - 1.0).abs() < 0.01), "{clear:?}");
        if top < 5.0 {
            // Over the top of a short pillar the low bands reach further.
            assert!(behind[0] > behind[BANDS - 1], "{behind:?}");
        }
    }
}

#[test]
fn a_candidate_cut_by_rank_fades_out() {
    // A screen (top edge y = 0) with twelve side panels beside the path
    // (planes z = +-d, x from 2 to 8): their vertical edges compete with the
    // screen's top edge for the eight evaluated places. Walking towards the
    // screen in its shadow changes the detours of the edges at x = 2 and x = 8
    // at different rates, so edges overtake each other and leave the set; the
    // gain must stay continuous.
    let mut b = AcousticWorldBuilder::new(WorldLimits::default());
    let m = b.add_material(opaque()).unwrap();
    let mut panel = |positions: Vec<[f32; 3]>| {
        let mesh = b
            .add_mesh(AcousticMesh {
                positions,
                triangles: vec![[0, 1, 2], [0, 2, 3]],
                materials: vec![m],
            })
            .unwrap();
        b.add_instance(mesh, IDENTITY_AFFINE, Mobility::Static, 1)
            .unwrap();
    };
    panel(vec![
        [5.0, -10.0, -10.0],
        [5.0, 0.0, -10.0],
        [5.0, 0.0, 10.0],
        [5.0, -10.0, 10.0],
    ]);
    for k in 0..6 {
        let d = 0.25 + 0.17 * k as f32;
        let z = if k % 2 == 0 { d } else { -d };
        panel(vec![
            [2.0, -5.0, z],
            [2.0, 5.0, z],
            [8.0, 5.0, z],
            [8.0, -5.0, z],
        ]);
    }
    let world = b.build().unwrap();
    let source = [10.0, -0.5, 0.0];
    let (worst, _, _) = sweep(&world, source, |t| [4.0 * t, -0.5, 0.0], 0.5);
    println!("side panels: largest step {worst:.4}");
    assert!(worst < 0.01, "step {worst}");
}
