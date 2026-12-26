use super::collide::{COLLIDER_BYTES, rebased_clip};
use super::order::{
    DRAW_ARGS_BYTES, ENTRY_BYTES, ORDER_UNIFORM_BYTES, SORT_STEP_BYTES, SortStep, VIEW_Z_OFFSET,
    origin_shift, sort_count, sort_steps,
};
use super::shade::{SHADING_BYTES, is_shaded, shading_params};
use super::*;
use glam::Mat4;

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

fn tick(id: u64, dt: f32) -> ParticleTick {
    ParticleTick {
        id,
        dt,
        ..Default::default()
    }
}

#[test]
fn default_emitter_and_tick_are_valid() {
    ParticleEmitter::default().validate().unwrap();
    tick(1, 0.016).validate().unwrap();
    validate_tick(&tick(0, 0.1), &[]).unwrap();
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
        ("negative soft distance", |e| e.soft_distance = -0.1),
        ("nan soft distance", |e| e.soft_distance = f32::NAN),
        ("negative radius", |e| {
            e.collision = Some(ParticleCollision {
                radius: -0.1,
                ..Default::default()
            })
        }),
        ("bounce above one", |e| {
            e.collision = Some(ParticleCollision {
                bounce: 1.1,
                ..Default::default()
            })
        }),
        ("nan friction", |e| {
            e.collision = Some(ParticleCollision {
                friction: f32::NAN,
                ..Default::default()
            })
        }),
        ("infinite thickness", |e| {
            e.collision = Some(ParticleCollision {
                thickness: f32::INFINITY,
                ..Default::default()
            })
        }),
    ];
    for (name, mutate) in cases {
        let mut e = ParticleEmitter::default();
        mutate(&mut e);
        assert!(e.validate().is_err(), "{name} must be rejected");
    }
}

#[test]
fn only_the_shading_settings_select_the_shaded_billboards() {
    let plain = ParticleEmitter {
        collision: Some(ParticleCollision::default()),
        ..Default::default()
    };
    plain.validate().unwrap();
    assert!(!is_shaded(&plain) && !is_shaded(&ParticleEmitter::default()));
    let soft = ParticleEmitter {
        soft_distance: 0.5,
        ..Default::default()
    };
    assert!(is_shaded(&soft));
    assert_eq!(shading_params(&soft, true), [0.5, 0.0, 0.0, 0.0]);
    assert_eq!(
        shading_params(&soft, false),
        [0.0; 4],
        "no fade on an adapter that cannot sample the depth attachment"
    );
    let lit = ParticleEmitter {
        lit: true,
        ..Default::default()
    };
    assert!(is_shaded(&lit));
    assert_eq!(shading_params(&lit, false), [0.0, 0.0, 1.0, 0.0]);
}

#[test]
fn captured_depth_follows_the_local_origin() {
    let projection = glam::camera::rh::proj::directx::perspective(1.0, 1.0, 0.1, 100.0);
    let clip = projection * Mat4::from_translation(Vec3::new(0.0, -1.0, -5.0));
    let captured = [1.0e9, 0.0, 256.0];
    let point = Vec3::new(0.5, 1.25, -2.0);

    let (same, inverse) = rebased_clip(clip, captured, captured).unwrap();
    assert_eq!(same, clip);
    assert!(
        inverse
            .project_point3(clip.project_point3(point))
            .abs_diff_eq(point, 1e-3)
    );

    // The origin moves by (8, 0, -16), so the same place is at the opposite offset.
    let moved = [captured[0] + 8.0, 0.0, captured[2] - 16.0];
    let local = point + Vec3::new(-8.0, 0.0, 16.0);
    let (shifted, inverse) = rebased_clip(clip, captured, moved).unwrap();
    let ndc = shifted.project_point3(local);
    assert!(ndc.abs_diff_eq(clip.project_point3(point), 1e-5), "{ndc}");
    assert!(inverse.project_point3(ndc).abs_diff_eq(local, 1e-3));

    assert!(rebased_clip(Mat4::NAN, captured, captured).is_none());
}

#[test]
fn tick_and_set_validation_cover_dt_ids_and_budgets() {
    let ok = ParticleEmitter::default();
    for dt in [0.0, -0.1, f32::NAN, f32::INFINITY, MAX_TICK_DT * 2.0] {
        assert!(
            validate_tick(&tick(1, dt), std::slice::from_ref(&ok)).is_err(),
            "dt {dt}"
        );
    }
    for bad in [f64::NAN, f64::INFINITY, -MAX_PARTICLE_ORIGIN * 2.0] {
        let moved = ParticleTick {
            origin: [0.0, bad, 0.0],
            ..tick(1, 0.1)
        };
        assert!(moved.validate().is_err(), "origin {bad}");
    }
    let tick = tick(1, MAX_TICK_DT);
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

#[test]
fn translation_moves_live_particles_only() {
    let mut e = emitter();
    e.spawn_rate = 40.0;
    let mut reference = ParticleReference::new(e.capacity);
    reference.step(&e, 0.05);
    let before = reference.clone();
    reference.translate(Vec3::new(-512.0, 0.0, 256.0));
    for (moved, original) in reference.particles.iter().zip(&before.particles) {
        if original.is_alive() {
            assert_eq!(moved.position[0], original.position[0] - 512.0);
            assert_eq!(moved.position[2], original.position[2] + 256.0);
            assert_eq!(moved.velocity, original.velocity);
            assert_eq!(
                (moved.age, moved.lifetime),
                (original.age, original.lifetime)
            );
        } else {
            assert_eq!(moved, original, "a dead slot stays zero");
        }
    }
    assert_eq!(reference.counters, before.counters);
}

#[test]
fn an_origin_shift_is_the_exact_f64_difference_and_none_without_a_move() {
    let near = [999_999_995_904.0, 0.5, -512.0];
    assert_eq!(origin_shift(near, near), None);
    let far = [999_999_997_952.0, 0.5, 512.0];
    assert_eq!(
        origin_shift(near, far),
        Some(Vec3::new(-2048.0, 0.0, -1024.0))
    );
    let limit = [MAX_PARTICLE_ORIGIN; 3];
    let shift = origin_shift(limit, limit.map(|v| -v)).unwrap();
    assert!(shift.is_finite(), "{shift:?}");
}

#[test]
fn depth_keys_order_far_to_near_below_the_dead_entry() {
    let far_to_near = [
        f32::NEG_INFINITY,
        -1e30,
        -10.0,
        -9.999,
        -1e-30,
        0.0,
        1e-30,
        3.0,
        f32::INFINITY,
    ];
    for pair in far_to_near.windows(2) {
        assert!(depth_key(pair[0]) < depth_key(pair[1]), "{pair:?}");
    }
    assert!(depth_key(f32::NAN) < u32::MAX);
}

#[test]
fn the_reference_order_is_back_to_front_with_ties_in_slot_order() {
    let at = |z: f32, lifetime: f32| GpuParticle {
        position: [0.0, 0.0, z],
        lifetime,
        ..Default::default()
    };
    let pool = [
        at(-1.0, 1.0),
        at(-5.0, 0.0),
        at(-3.0, 1.0),
        at(-1.0, 1.0),
        at(-9.0, 1.0),
    ];
    assert_eq!(reference_order(&pool, Mat4::IDENTITY), [4, 2, 0, 3]);
    // From the other side the order of the depths reverses, not that of ties.
    let behind = Mat4::from_rotation_y(std::f32::consts::PI);
    assert_eq!(reference_order(&pool, behind), [0, 3, 2, 4]);
    assert!(reference_order(&[], Mat4::IDENTITY).is_empty());
}

/// Run the sorting network on the CPU as `particles_order.wgsl` does: one
/// invocation per pair, `workgroups` groups of [`WORKGROUP_SIZE`].
fn run_network(entries: &mut [(u32, u32)]) {
    fn exchange(entries: &mut [(u32, u32)], low: usize, high: usize) {
        if entries[high] < entries[low] {
            entries.swap(low, high);
        }
    }
    fn flip(entries: &mut [(u32, u32)], pairs: usize, height: usize) {
        let reach = height / 2;
        for t in 0..pairs {
            let (base, offset) = (t / reach * height, t % reach);
            exchange(entries, base + offset, base + height - 1 - offset);
        }
    }
    fn disperse(entries: &mut [(u32, u32)], pairs: usize, height: usize) {
        let reach = height / 2;
        for t in 0..pairs {
            let first = t / reach * height + t % reach;
            exchange(entries, first, first + reach);
        }
    }
    let window = WORKGROUP_SIZE as usize;
    let count = entries.len() as u32;
    let windows = |entries: &mut [(u32, u32)], groups: usize, sort: bool| {
        assert_eq!(groups * window, entries.len());
        for part in entries.chunks_mut(window) {
            let heights = |top: usize| std::iter::successors(Some(top), |h| Some(h / 2));
            if sort {
                for level in 1..=window.trailing_zeros() {
                    flip(part, window / 2, 1 << level);
                    for height in heights(1 << (level - 1)).take_while(|h| *h >= 2) {
                        disperse(part, window / 2, height);
                    }
                }
            } else {
                for height in heights(window).take_while(|h| *h >= 2) {
                    disperse(part, window / 2, height);
                }
            }
        }
    };
    for step in sort_steps(count) {
        let groups = step.workgroups(count) as usize;
        assert!((1..=1024).contains(&groups), "{step:?}");
        match step {
            SortStep::SortWindows => windows(entries, groups, true),
            SortStep::DisperseWindows => windows(entries, groups, false),
            SortStep::Flip(height) => {
                assert!(height > WORKGROUP_SIZE && height <= count);
                assert_eq!(groups * window * 2, entries.len());
                flip(entries, groups * window, height as usize);
            }
            SortStep::Disperse(height) => {
                assert!(height > WORKGROUP_SIZE && height <= count);
                assert_eq!(groups * window * 2, entries.len());
                disperse(entries, groups * window, height as usize);
            }
        }
    }
}

#[test]
fn the_sorting_network_sorts_every_pool_size_with_dead_entries_last() {
    assert_eq!(sort_count(0), 64);
    assert_eq!(sort_count(1), 64);
    assert_eq!(sort_count(64), 64);
    assert_eq!(sort_count(65), 128);
    assert_eq!(sort_count(MAX_PARTICLES_PER_EMITTER), 65_536);
    for live in [1, 2, 63, 64, 65, 128, 200, 1000, 4096, 65_535, 65_536u32] {
        let count = sort_count(live) as usize;
        // Few distinct keys, so many entries tie and fall back to the slot.
        let mut entries: Vec<_> = (0..live).map(|i| (pcg_hash(i) % 97, i)).collect();
        entries.reverse();
        entries.resize(count, (u32::MAX, u32::MAX));
        let mut expected = entries.clone();
        expected.sort_unstable();
        run_network(&mut entries);
        assert_eq!(entries, expected, "{live} live entries");
    }
}

/// `(size, array stride)` of the type of the global bound at `(group, binding)`:
/// the span of a struct, or the stride of a runtime array.
fn bound_layout(module: &naga::Module, group: u32, binding: u32) -> (u32, u32) {
    let (_, global) = module
        .global_variables
        .iter()
        .find(|(_, global)| {
            global
                .binding
                .as_ref()
                .is_some_and(|b| (b.group, b.binding) == (group, binding))
        })
        .unwrap();
    match &module.types[global.ty].inner {
        naga::TypeInner::Struct { span, .. } => (*span, 0),
        naga::TypeInner::Array { stride, .. } => (0, *stride),
        other => panic!("({group}, {binding}) is {other:?}"),
    }
}

#[test]
fn the_shaders_match_the_rust_layouts_and_workgroups() {
    let composer = crate::shader::ShaderComposer::new();
    let module = |source| crate::shader::validate_wgsl(&composer.compose(source).unwrap()).unwrap();
    let emitter = (EMITTER_UNIFORM_BYTES as u32, 0);
    let pool = (0, PARTICLE_BYTES as u32);
    let list = (0, ENTRY_BYTES as u32);

    let sim = module(crate::shader::PARTICLES_SIM_WGSL);
    assert_eq!(bound_layout(&sim, 0, 0), emitter);
    assert_eq!(bound_layout(&sim, 0, 1), pool);
    assert_eq!(bound_layout(&sim, 0, 2), (COUNTERS_BYTES as u32, 0));

    let draw = module(crate::shader::PARTICLES_DRAW_WGSL);
    assert_eq!(bound_layout(&draw, 1, 0), emitter);
    assert_eq!(bound_layout(&draw, 1, 1), pool);
    assert_eq!(bound_layout(&draw, 1, 2), list);

    assert_eq!(bound_layout(&draw, 2, 0), (SHADING_BYTES as u32, 0));
    let entries: Vec<_> = draw.entry_points.iter().map(|e| e.name.as_str()).collect();
    assert_eq!(entries, ["vs", "vs_shaded", "fs", "fs_shaded", "fs_half"]);

    let collide = module(crate::shader::PARTICLES_COLLIDE_WGSL);
    assert_eq!(bound_layout(&collide, 0, 0), (COLLIDER_BYTES as u32, 0));
    assert_eq!(bound_layout(&collide, 0, 1), pool);
    assert_eq!(collide.entry_points.len(), 1);

    let order = module(crate::shader::PARTICLES_ORDER_WGSL);
    assert_eq!(bound_layout(&order, 0, 0), (ORDER_UNIFORM_BYTES as u32, 0));
    assert_eq!(bound_layout(&order, 0, 1), pool);
    assert_eq!(bound_layout(&order, 0, 2), list);
    assert_eq!(bound_layout(&order, 0, 3), (DRAW_ARGS_BYTES as u32, 0));
    assert_eq!(bound_layout(&order, 0, 4), (0, 4));
    assert_eq!(bound_layout(&order, 1, 0), (SORT_STEP_BYTES as u32, 0));
    assert_eq!((ORDER_UNIFORM_BYTES, VIEW_Z_OFFSET), (48, 16));
    assert_eq!(
        DRAW_ARGS_BYTES as usize,
        std::mem::size_of::<wgpu::util::DrawIndirectArgs>()
    );

    let names: Vec<_> = order.entry_points.iter().map(|e| e.name.as_str()).collect();
    assert_eq!(
        names,
        [
            "translate",
            "count_live",
            "sum_blocks",
            "compact_live",
            "set_keys",
            "sort_windows",
            "disperse_windows",
            "flip",
            "disperse"
        ]
    );
    let compute = [&sim, &collide, &order];
    for entry in compute.iter().flat_map(|module| &module.entry_points) {
        let lanes = if entry.name == "sum_blocks" {
            1
        } else {
            WORKGROUP_SIZE
        };
        assert_eq!(entry.workgroup_size, [lanes, 1, 1], "{}", entry.name);
    }
}
