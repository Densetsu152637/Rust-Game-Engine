use super::*;

struct Stub(FeatureDescriptor);
impl PipelineFeature for Stub {
    fn descriptor(&self) -> FeatureDescriptor {
        self.0.clone()
    }
    fn encode(&mut self, _: &mut FeatureContext<'_>) -> BoxResult<()> {
        Ok(())
    }
}

fn feature(name: &str, stage: Stage) -> FeatureDescriptor {
    FeatureDescriptor::new(name, stage)
}

fn build(features: impl IntoIterator<Item = FeatureDescriptor>) -> FeatureRegistry {
    let mut registry = FeatureRegistry::default();
    for descriptor in features {
        registry.register(Stub(descriptor)).unwrap();
    }
    registry
}

#[test]
fn stages_order_first_then_registration_order() {
    let registry = build([
        feature("a.overlay", Stage::Overlay),
        feature("a.post", Stage::PostProcess),
        feature("a.opaque", Stage::Opaque),
        feature("b.opaque", Stage::Opaque),
        feature("a.prepare", Stage::Prepare),
    ]);
    assert_eq!(
        registry.names(),
        ["a.prepare", "a.opaque", "b.opaque", "a.post", "a.overlay"]
    );
}

#[test]
fn before_and_after_constraints_are_respected_deterministically() {
    let registry = build([
        feature("post.bloom", Stage::PostProcess).after("post.exposure"),
        feature("post.exposure", Stage::PostProcess),
        feature("post.grain", Stage::PostProcess).before("post.bloom"),
        feature("post.vignette", Stage::PostProcess)
            .after("post.bloom")
            .after("missing.optional"),
    ]);
    assert_eq!(
        registry.names(),
        ["post.exposure", "post.grain", "post.bloom", "post.vignette"]
    );
    // Same set registered in another order: constraints still hold and
    // ties follow registration order.
    let other = build([
        feature("post.vignette", Stage::PostProcess).after("post.bloom"),
        feature("post.exposure", Stage::PostProcess),
        feature("post.bloom", Stage::PostProcess).after("post.exposure"),
    ]);
    assert_eq!(
        other.names(),
        ["post.exposure", "post.bloom", "post.vignette"]
    );
}

#[test]
fn cycles_cross_stage_constraints_and_bad_names_are_rejected_without_changes() {
    let mut registry = build([feature("a.x", Stage::Opaque).after("a.y")]);
    let error = registry
        .register(Stub(feature("a.y", Stage::Opaque).after("a.x")))
        .unwrap_err();
    assert!(error.to_string().contains("cycle"), "{error}");
    assert_eq!(registry.names(), ["a.x"]);
    let error = registry
        .register(Stub(feature("a.z", Stage::Overlay).before("a.x")))
        .unwrap_err();
    assert!(error.to_string().contains("within one stage"), "{error}");
    for bad in ["", "Upper", "white space", &"x".repeat(65)] {
        assert!(
            registry
                .register(Stub(feature(bad, Stage::Opaque)))
                .is_err()
        );
    }
    assert!(
        registry
            .register(Stub(feature("engine.fake", Stage::Opaque)))
            .unwrap_err()
            .to_string()
            .contains("reserved")
    );
    assert!(
        registry
            .register(Stub(feature("a.x", Stage::Sky)))
            .unwrap_err()
            .to_string()
            .contains("duplicate")
    );
    assert_eq!(registry.len(), 1);
}

#[test]
fn per_view_overrides_resolve_with_required_and_single_winner_rules() {
    let mut registry = FeatureRegistry::default();
    registry
        .insert(
            feature("engine.output", Stage::Tonemap).required(),
            FeatureBody::Builtin,
        )
        .unwrap();
    registry
        .register(Stub(feature("post.aces", Stage::Tonemap)))
        .unwrap();
    registry
        .register(Stub(
            feature("debug.grid", Stage::Overlay).disabled_by_default(),
        ))
        .unwrap();
    let resolved = registry.resolve(&FeatureOverrides::default());
    assert!(!resolved.is_enabled("engine.output"), "superseded by aces");
    assert_eq!(
        resolved.get("engine.output").unwrap().activity,
        Activity::Superseded("post.aces".into())
    );
    assert!(resolved.is_enabled("post.aces"));
    assert!(!resolved.is_enabled("debug.grid"));
    let mut overrides = FeatureOverrides::default();
    overrides.set("post.aces", false);
    overrides.set("debug.grid", true);
    overrides.set("engine.output", false);
    overrides.set("not.registered", true);
    let resolved = registry.resolve(&overrides);
    assert!(resolved.is_enabled("engine.output"));
    assert_eq!(
        resolved.get("engine.output").unwrap().source,
        EnableSource::RequiredOverrideIgnored
    );
    assert!(!resolved.is_enabled("post.aces"));
    assert!(resolved.is_enabled("debug.grid"));
    assert_eq!(resolved.unknown, ["not.registered"]);
}

#[test]
fn implied_features_resolve_like_overrides_and_yield_to_explicit_ones() {
    let registry = build([
        feature("a.post", Stage::PostProcess).disabled_by_default(),
        feature("a.sky", Stage::Sky).disabled_by_default(),
        feature("a.decals", Stage::OpaqueEffects).disabled_by_default(),
        feature("a.tonemap", Stage::Tonemap),
        feature("a.output", Stage::Tonemap).disabled_by_default(),
    ]);
    let mut view = FeatureOverrides::default();
    view.set("a.sky", false);
    view.set("missing", true);
    let mut explicit = view.clone();
    explicit.set("a.post", true);
    explicit.set("a.output", true);
    let resolved = registry.resolve_implied(
        &view,
        &[
            ("a.post", true),
            ("a.output", true),
            ("a.sky", true),
            ("a.decals", false),
        ],
    );
    assert_eq!(resolved, registry.resolve(&explicit));
    assert!(resolved.is_enabled("a.post") && resolved.is_enabled("a.output"));
    assert!(!resolved.is_enabled("a.sky"), "the override wins");
    assert!(!resolved.is_enabled("a.decals"), "not implied");
    assert_eq!(resolved.unknown, ["missing"]);
}

#[test]
fn screen_space_reflections_register_between_opaque_and_transparent() {
    let registry = crate::pipeline::builtin_registry().unwrap();
    let names = registry.names();
    let at = |name: &str| names.iter().position(|n| *n == name).unwrap();
    let ssr = crate::pipeline::names::SSR;
    let material = crate::pipeline::names::SURFACE_MATERIAL;
    assert!(at("engine.opaque") < at(material));
    // Decals (ordered before SSR) may sit between the producer and the trace:
    // they change the lit colour, not the surface description.
    let decals = crate::pipeline::names::DECALS;
    assert!(at(material) < at(ssr), "the producer runs before the trace");
    assert_eq!(
        at(ssr) - at(material),
        2,
        "only the decal pass sits between"
    );
    assert!(at(material) < at(decals) && at(decals) < at(ssr));
    assert!(at(ssr) < at("engine.transparent"));
    assert!(at(ssr) < at("engine.upscale"));
    for name in [material, ssr] {
        assert_eq!(
            registry.descriptor(name).unwrap().stage,
            Stage::OpaqueEffects
        );
    }
    assert!(!registry.descriptor(ssr).unwrap().enabled_by_default);
    assert!(registry.descriptor(material).unwrap().enabled_by_default);
    // Registered later or earlier, constraints keep the producer first.
    let resolved = registry.resolve(&FeatureOverrides::default());
    assert!(
        !resolved.is_enabled(ssr),
        "off without settings or overrides"
    );
    assert!(
        resolved.is_enabled(material),
        "idle producer, enabled by default"
    );
}

#[test]
fn hardware_reflections_supersede_screen_space_reflections() {
    let mut registry = crate::pipeline::builtin_registry().unwrap();
    registry
        .register_engine(Stub(
            feature(crate::pipeline::names::RT_REFLECTIONS, Stage::Prepass).disabled_by_default(),
        ))
        .unwrap();
    let ssr = crate::pipeline::names::SSR;
    let rt = crate::pipeline::names::RT_REFLECTIONS;
    let mut overrides = FeatureOverrides::default();
    assert!(
        !registry.resolve(&overrides).is_enabled(ssr),
        "off by default"
    );
    overrides.set(ssr, true);
    let resolved = registry.resolve(&overrides);
    assert!(resolved.is_enabled(ssr));
    assert_eq!(resolved.get(ssr).unwrap().activity, Activity::Pending);
    overrides.set(rt, true);
    let resolved = registry.resolve(&overrides);
    assert!(!resolved.is_enabled(ssr), "RT reflections win");
    assert!(resolved.is_enabled(rt));
    assert_eq!(
        resolved.get(ssr).unwrap().activity,
        Activity::Superseded(rt.into())
    );
    assert!(resolved.get(ssr).unwrap().enabled, "still requested");
    assert!(!registry.needs(&resolved).normals);
    // Disabling the winner hands the view back to screen-space reflections.
    overrides.set(rt, false);
    assert!(registry.resolve(&overrides).is_enabled(ssr));
}

#[test]
fn needs_are_the_union_of_running_features() {
    let registry = build([
        feature("a.ssao", Stage::PostProcess).needs(FeatureNeeds {
            normals: true,
            motion: false,
            screen_lighting: false,
        }),
        feature("a.blur", Stage::PostProcess)
            .needs(FeatureNeeds {
                normals: false,
                motion: true,
                screen_lighting: false,
            })
            .disabled_by_default(),
    ]);
    let resolved = registry.resolve(&FeatureOverrides::default());
    assert_eq!(
        registry.needs(&resolved),
        FeatureNeeds {
            normals: true,
            motion: false,
            screen_lighting: false,
        }
    );
}

#[test]
fn generated_frames_accept_replayable_ui_and_ignore_disabled_blockers() {
    let registry = build([
        feature("ui.sdf_text", Stage::Overlay).replayable(),
        feature("ui.color_filter", Stage::Composite).replayable(),
        feature("custom.depth_overlay", Stage::Overlay),
    ]);
    assert_eq!(
        registry.presentation_blockers(&FeatureOverrides::default()),
        ["custom.depth_overlay"]
    );
    let mut overrides = FeatureOverrides::default();
    overrides.set("custom.depth_overlay", false);
    assert!(registry.presentation_blockers(&overrides).is_empty());
}

#[test]
fn absorb_merges_registries_or_fails_without_changes() {
    let mut base = build([feature("a.one", Stage::Opaque)]);
    let extra = build([feature("b.two", Stage::Opaque).before("a.one")]);
    base.absorb(extra).unwrap();
    assert_eq!(base.names(), ["b.two", "a.one"]);
    let duplicate = build([feature("a.one", Stage::Sky)]);
    assert!(base.absorb(duplicate).is_err());
    assert_eq!(base.len(), 2);
}
