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
