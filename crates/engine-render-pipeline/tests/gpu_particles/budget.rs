use super::*;
use engine_render_pipeline::particles::ParticleBudget;

#[test]
#[ignore = "requires a native GPU adapter"]
fn batched_ticks_match_pools_and_preserve_the_warning() -> Result<()> {
    let mut rig = Rig::new()?;
    let smoke = ParticleEmitter {
        soft_distance: 0.5,
        ..fountain("smoke", 42)
    };
    let sparks = ParticleEmitter {
        blend: ParticleBlend::Additive,
        ..fountain("sparks", 71)
    };
    let warning = dot(1.0);
    let emitters = [smoke, sparks, warning.clone()];
    let mut reference = Vec::new();
    for id in 1..=4 {
        let tick = rig.tick(id, 0.25, &emitters)?;
        assert_eq!((tick.compute_passes, tick.submissions), (3, 1));
        for emitter in &emitters {
            reference.push(rig.pipeline.read_particles(&emitter.id)?);
        }
    }
    let (full, _) = rig.render(ViewId::MAIN, 64, &[])?;
    let order = rig.pipeline.read_particle_order("smoke")?;
    rig.tick(5, 0.25, &[])?;
    let mut budget = ParticleBudget {
        batch: true,
        pixels: 0,
        cosmetics: [("smoke".into(), 1), ("sparks".into(), 2)].into(),
    };
    rig.pipeline.set_particle_budget(Some(budget.clone()))?;
    let mut expected = reference.into_iter();
    for id in 1..=4 {
        let tick = rig.tick(id, 0.25, &emitters)?;
        assert_eq!((tick.compute_passes, tick.submissions), (1, 1));
        assert_eq!(tick.dispatches, 15);
        assert_eq!(rig.tick(id, 0.25, &emitters)?.dispatches, 0);
        for emitter in &emitters {
            let pool = rig.pipeline.read_particles(&emitter.id)?;
            assert_eq!(Some(pool), expected.next());
        }
    }
    let (limited, _) = rig.render(ViewId::MAIN, 64, &[])?;
    let report = rig.pipeline.particle_view_report(ViewId::MAIN).unwrap();
    assert_eq!((report.emitters_drawn, report.skipped), (1, 2));
    assert!(limited.pixel(32, 32)[0] > GREY);
    budget.pixels = u64::MAX;
    rig.pipeline.set_particle_budget(Some(budget))?;
    let (restored, _) = rig.render(ViewId::MAIN, 64, &[])?;
    assert_eq!(changed_pixels(&full, &restored), 0);
    assert_eq!(rig.pipeline.read_particle_order("smoke")?, order);
    rig.pipeline.set_particle_budget(None)?;
    let (fallback, _) = rig.render(ViewId::MAIN, 64, &[])?;
    assert_eq!(changed_pixels(&full, &fallback), 0);
    rig.tick(5, 0.25, &[])?;
    for id in 1..=4 {
        rig.tick(id, 0.25, std::slice::from_ref(&warning))?;
    }
    let (cue, _) = rig.render(ViewId::MAIN, 64, &[])?;
    assert_eq!(changed_pixels(&limited, &cue), 0);
    Ok(())
}

#[test]
#[ignore = "requires a native GPU adapter"]
fn repeated_tick_keeps_perspective_admission_across_a_rebase() -> Result<()> {
    let mut rig = Rig::new()?;
    let mut smoke = dot(0.0);
    smoke.position.z = -4.0;
    rig.pipeline.set_particle_budget(Some(ParticleBudget {
        batch: true,
        pixels: 400,
        cosmetics: [(smoke.id.clone(), 1)].into(),
    }))?;
    let projection = glam::camera::rh::proj::directx::perspective(FRAC_PI_2, 1.0, 0.1, 20.0);
    let dims = [64; 2];
    let mut view = ViewData::new(ViewId::MAIN, Mat4::IDENTITY, projection, dims, dims)?;
    rig.tick(1, 0.25, &[smoke])?;
    rig.render_as(&view, &[])?;
    let before = rig.pipeline.particle_view_report(view.id).unwrap();
    assert_eq!(before.emitters_drawn, 1);
    let tick = rig.tick_at(1, 0.25, [0.0, 0.0, 3.0], &[])?;
    assert!(!tick.advanced);
    assert_eq!(tick.dispatches, 1);
    view.world_from_view = Mat4::from_translation(-3.0 * Vec3::Z);
    rig.render_as(&view, &[])?;
    assert_eq!(rig.pipeline.particle_view_report(view.id), Some(before));
    // Now move the camera toward the particle without shifting the origin.
    view.world_from_view = Mat4::from_translation(-5.0 * Vec3::Z);
    rig.render_as(&view, &[])?;
    let near = rig.pipeline.particle_view_report(view.id).unwrap();
    assert_eq!((near.emitters_drawn, near.skipped), (0, 1));
    Ok(())
}

#[test]
#[ignore = "requires a native GPU adapter"]
fn budgeted_soft_draws_respect_the_opaque_edge() -> Result<()> {
    let mut rig = Rig::new()?;
    let mesh = quad(&rig.gpu, 20.0);
    let roof = unlit(
        "roof",
        &mesh,
        Mat4::from_translation(Vec3::new(-20.0, 2.0, 0.0)),
        [0.0, 0.0, 1.0],
    );
    let scene = &[roof];
    let (empty, _) = rig.render(ViewId::MAIN, 64, scene)?;
    let mut smoke = dot(1.0);
    smoke.soft_distance = 0.25;
    let mut dust = smoke.clone();
    dust.id = "dust".into();
    dust.position.x = 2.0;
    rig.pipeline.set_particle_budget(Some(ParticleBudget {
        batch: true,
        pixels: 256,
        cosmetics: [(smoke.id.clone(), 2), (dust.id.clone(), 1)].into(),
    }))?;
    rig.tick(1, 0.25, &[smoke, dust])?;
    let (image, _) = rig.render(ViewId::MAIN, 64, scene)?;
    let report = rig.pipeline.particle_view_report(ViewId::MAIN).unwrap();
    assert_eq!((report.emitters_drawn, report.skipped), (1, 1));
    assert_eq!(image.pixel(31, 32), empty.pixel(31, 32));
    assert!(image.pixel(32, 32)[0] > GREY);
    assert_eq!(image.pixel(48, 32), empty.pixel(48, 32));
    Ok(())
}
