use super::*;

fn emitter() -> ParticleEmitter {
    ParticleEmitter {
        capacity: 8,
        spawn_rate: 40.0,
        lifetime: [0.5, 0.5],
        speed: [2.0, 2.0],
        spread: 0.0,
        gravity: Vec3::ZERO,
        ..Default::default()
    }
}

#[test]
fn default_emitter_and_tick_are_valid() {
    ParticleEmitter::default().validate().unwrap();
    ParticleTick { id: 1, dt: 0.016 }.validate().unwrap();
    validate_tick(&ParticleTick { id: 0, dt: 0.1 }, &[]).unwrap();
}

#[test]
fn invalid_emitters_are_rejected_by_field() {
    type Mutation = fn(&mut ParticleEmitter);
    let cases: Vec<(&str, Mutation)> = vec![
        ("empty id", |e| e.id.clear()),
        ("long id", |e| e.id = "x".repeat(65)),
        ("nan position", |e| e.position.x = f32::NAN),
        ("far position", |e| e.position.y = 1e9),
        ("zero direction", |e| e.direction = Vec3::ZERO),
        ("infinite direction", |e| {
            e.direction = Vec3::splat(f32::INFINITY)
        }),
        ("zero capacity", |e| e.capacity = 0),
        ("huge capacity", |e| {
            e.capacity = MAX_PARTICLES_PER_EMITTER + 1
        }),
        ("negative rate", |e| e.spawn_rate = -1.0),
        ("nan rate", |e| e.spawn_rate = f32::NAN),
        ("huge rate", |e| e.spawn_rate = 1e9),
        ("zero lifetime", |e| e.lifetime = [0.0, 1.0]),
        ("negative lifetime", |e| e.lifetime = [-1.0, 1.0]),
        ("inverted lifetime", |e| e.lifetime = [2.0, 1.0]),
        ("long lifetime", |e| e.lifetime = [1.0, 1e6]),
        ("negative speed", |e| e.speed = [-1.0, 1.0]),
        ("inverted speed", |e| e.speed = [3.0, 1.0]),
        ("wide spread", |e| e.spread = 1.6),
        ("negative spread", |e| e.spread = -0.1),
        ("negative extent", |e| e.spawn_extent = -1.0),
        ("nan gravity", |e| e.gravity.z = f32::NAN),
        ("negative drag", |e| e.drag = -1.0),
        ("negative size", |e| e.size = [-0.1, 0.1]),
        ("nan size", |e| e.size[1] = f32::NAN),
        ("negative colour", |e| e.start_color.x = -0.5),
        ("alpha above one", |e| e.end_color.w = 1.5),
    ];
    for (name, mutate) in cases {
        let mut e = ParticleEmitter::default();
        mutate(&mut e);
        assert!(e.validate().is_err(), "{name} must be rejected");
    }
}

#[test]
fn tick_and_set_validation_cover_dt_ids_and_budgets() {
    let ok = ParticleEmitter::default();
    for dt in [0.0, -0.1, f32::NAN, f32::INFINITY, MAX_TICK_DT * 2.0] {
        assert!(
            validate_tick(&ParticleTick { id: 1, dt }, std::slice::from_ref(&ok)).is_err(),
            "dt {dt}"
        );
    }
    let tick = ParticleTick {
        id: 1,
        dt: MAX_TICK_DT,
    };
    validate_tick(&tick, std::slice::from_ref(&ok)).unwrap();

    let twin = ParticleEmitter {
        id: "emitter".to_owned(),
        ..ok.clone()
    };
    assert!(
        validate_tick(&tick, &[ok.clone(), twin]).is_err(),
        "duplicate id"
    );

    let many: Vec<_> = (0..=MAX_EMITTERS)
        .map(|i| ParticleEmitter {
            id: format!("e{i}"),
            capacity: 1,
            ..ok.clone()
        })
        .collect();
    assert!(validate_tick(&tick, &many).is_err(), "too many emitters");
    assert!(validate_tick(&tick, &many[..MAX_EMITTERS]).is_ok());

    let big: Vec<_> = (0..5)
        .map(|i| ParticleEmitter {
            id: format!("big{i}"),
            capacity: MAX_PARTICLES_PER_EMITTER,
            ..ok.clone()
        })
        .collect();
    assert!(
        validate_tick(&tick, &big[..4]).is_ok(),
        "exactly the total budget"
    );
    assert!(validate_tick(&tick, &big).is_err(), "over the total budget");
}

#[test]
fn spawn_plan_carries_fractions_and_wraps_the_ring() {
    let mut e = emitter();
    e.spawn_rate = 10.0;
    let mut cursor = EmitterCursor::default();
    // 0.25 s at 10/s is 2.5 particles: 2 now, the half carries over.
    let first = cursor.plan(&e, 0.25);
    assert_eq!((first.count, first.head, first.base), (2, 0, 0));
    let second = cursor.plan(&e, 0.25);
    assert_eq!((second.count, second.head, second.base), (3, 2, 2));
    assert_eq!(cursor.attempts(), 5);
    // Ring of 8: head 5 + 5 spawns wraps to 2.
    let third = cursor.plan(&e, 0.5);
    assert_eq!((third.count, third.head), (5, 5));
    let fourth = cursor.plan(&e, 0.1);
    assert_eq!((fourth.count, fourth.head), (1, 2));
    assert_eq!(cursor.high_water(e.capacity), 8);
}

#[test]
fn spawn_plan_limits_one_tick_to_the_capacity() {
    let mut e = emitter();
    e.spawn_rate = 1000.0;
    let mut cursor = EmitterCursor::default();
    let plan = cursor.plan(&e, 0.1);
    assert_eq!((plan.count, plan.excess), (8, 92));
    assert_eq!(cursor.rate_limited(), 92);
    assert_eq!(cursor.attempts(), 8);
    e.spawn_rate = 0.0;
    assert_eq!(cursor.plan(&e, 0.1).count, 0);
}

#[test]
fn random_streams_are_deterministic_unit_values() {
    for n in 0..64 {
        for stream in 0..7 {
            let a = unit_random(7, n, stream);
            assert_eq!(a, unit_random(7, n, stream));
            assert!((0.0..1.0).contains(&a), "{a}");
        }
    }
    assert_ne!(unit_random(1, 0, 0), unit_random(2, 0, 0));
    assert_ne!(unit_random(1, 0, 0), unit_random(1, 1, 0));
    assert_ne!(unit_random(1, 0, 0), unit_random(1, 0, 1));
    let mean: f32 = (0..4096).map(|n| unit_random(3, n, 0)).sum::<f32>() / 4096.0;
    assert!((mean - 0.5).abs() < 0.03, "mean {mean}");
}

#[test]
fn launch_basis_is_orthonormal() {
    for axis in [
        Vec3::Y,
        Vec3::X,
        Vec3::NEG_Z,
        Vec3::new(1.0, 2.0, 3.0).normalize(),
    ] {
        let (t, b) = launch_basis(axis);
        assert!((t.length() - 1.0).abs() < 1e-5);
        assert!((b.length() - 1.0).abs() < 1e-5);
        assert!(t.dot(axis).abs() < 1e-5 && b.dot(axis).abs() < 1e-5);
        assert!(t.dot(b).abs() < 1e-5);
    }
}

#[test]
fn uniform_layout_is_eleven_vec4s() {
    assert_eq!(EMITTER_UNIFORM_BYTES, 176);
    assert_eq!(PARTICLE_BYTES, 32);
    assert_eq!(COUNTERS_BYTES, 16);
}

#[test]
fn reference_spawns_integrates_and_kills() {
    let e = emitter();
    let mut reference = ParticleReference::new(e.capacity);
    // 0.05 s at 40/s: 2 particles per tick, none expires for 0.5 s.
    for _ in 0..4 {
        reference.step(&e, 0.05);
    }
    assert_eq!(reference.counters.alive, 8);
    assert_eq!(reference.counters.spawned, 8);
    assert_eq!(reference.counters.dropped, 0);
    // Straight up at 2 m/s, no gravity or drag: the oldest moved 3 ticks.
    let oldest = reference.particles[0];
    assert!(
        (oldest.position[1] - 2.0 * 0.05 * 3.0).abs() < 1e-5,
        "{oldest:?}"
    );
    assert!(oldest.velocity[1] > 1.99 && oldest.velocity[1] < 2.01);
    // The oldest pair has taken 3 steps; 11 steps (age 0.55) is past its
    // 0.5 s life, with margin for float accumulation.
    let mut stopped = e.clone();
    stopped.spawn_rate = 0.0;
    for _ in 0..8 {
        reference.step(&stopped, 0.05);
    }
    assert!(reference.counters.alive < 8);
    for _ in 0..3 {
        reference.step(&stopped, 0.05);
    }
    assert_eq!(reference.counters.alive, 0);
    assert_eq!(reference.counters.killed, 8);
    assert!(reference.particles.iter().all(|p| !p.is_alive()));
}

#[test]
fn reference_overflow_drops_and_counts_spawns() {
    let mut e = emitter();
    e.lifetime = [100.0, 100.0];
    e.spawn_rate = 400.0;
    let mut reference = ParticleReference::new(e.capacity);
    for _ in 0..5 {
        reference.step(&e, 0.05);
    }
    // 20 spawns per tick asked, 8 attempted per tick: the first fills the
    // pool, every later attempt hits a live slot.
    assert_eq!(reference.counters.alive, 8);
    assert_eq!(reference.counters.spawned, 8);
    assert_eq!(reference.counters.dropped, 32);
    assert_eq!(reference.cursor.rate_limited(), 60);
}

#[test]
fn reference_is_deterministic_and_seeded() {
    let mut a = ParticleReference::new(8);
    let mut b = ParticleReference::new(8);
    let mut c = ParticleReference::new(8);
    let e = ParticleEmitter {
        spread: 0.5,
        spawn_extent: 0.2,
        drag: 0.5,
        ..emitter()
    };
    let other = ParticleEmitter {
        seed: 99,
        ..e.clone()
    };
    for _ in 0..6 {
        a.step(&e, 0.05);
        b.step(&e, 0.05);
        c.step(&other, 0.05);
    }
    assert_eq!(a.particles, b.particles);
    assert_ne!(a.particles, c.particles);
}

#[test]
fn drag_and_gravity_shape_the_velocity() {
    let mut e = emitter();
    e.spawn_rate = 20.0;
    e.lifetime = [10.0, 10.0];
    e.gravity = Vec3::new(0.0, -10.0, 0.0);
    e.drag = 2.0;
    let mut reference = ParticleReference::new(e.capacity);
    reference.step(&e, 0.05);
    e.spawn_rate = 0.0;
    reference.step(&e, 0.1);
    let particle = reference.particles[0];
    // (2 - 10 * 0.1) * (1 - 2 * 0.1) = 0.8
    assert!((particle.velocity[1] - 0.8).abs() < 1e-4, "{particle:?}");
}

#[test]
fn gpu_particle_matching_uses_the_documented_tolerance() {
    let a = GpuParticle {
        position: [1.0, 2.0, 3.0],
        age: 0.1,
        velocity: [0.0, 1.0, 0.0],
        lifetime: 1.0,
    };
    let mut b = a;
    b.position[0] += 0.5 * REFERENCE_TOLERANCE;
    assert!(b.matches(&a));
    b.position[0] += 10.0 * REFERENCE_TOLERANCE;
    assert!(!b.matches(&a));
}
