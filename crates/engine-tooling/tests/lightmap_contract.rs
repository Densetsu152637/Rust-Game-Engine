//! The contract between the lightmap tools: stable error codes and the records on disk
//! (`docs/decisions/lightmap-baker.md`).
#![cfg(feature = "lightmap")]

use engine_lightmap::{LightmapError, Uv2Problem};
use engine_tooling::lightmap::{
    BakeRecord, BakeState, LightmapToolError, PayloadRecord, PendingRecord, PriorState,
};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

fn text(value: &str) -> String {
    value.to_owned()
}

/// Every error of the baker with its code.
fn bake_errors() -> Vec<(LightmapError, &'static str)> {
    vec![
        (
            LightmapError::Setting {
                name: "samples",
                message: text("3 is odd"),
            },
            "lightmap.setting",
        ),
        (
            LightmapError::Input {
                entity: text("floor"),
                message: text("bad index"),
            },
            "lightmap.input",
        ),
        (
            LightmapError::Limit {
                what: "receivers",
                value: 4097,
                max: 4096,
            },
            "lightmap.limit",
        ),
        (
            LightmapError::MissingUv2 {
                entities: vec![text("floor")],
            },
            "lightmap.uv2.missing",
        ),
        (
            LightmapError::InvalidUv2 {
                entity: text("floor"),
                problem: Uv2Problem::OutOfRange,
            },
            "lightmap.uv2.invalid",
        ),
        (
            LightmapError::AtlasFull {
                fitting_density: Some(4.0),
            },
            "lightmap.atlas.full",
        ),
        (LightmapError::Cancelled, "lightmap.cancelled"),
        (
            LightmapError::Unsupported("bake"),
            "lightmap.bake.unsupported",
        ),
        (LightmapError::Internal("invariant"), "lightmap.internal"),
    ]
}

/// Every error of the tools themselves with its code.
fn tool_errors() -> Vec<(LightmapToolError, &'static str)> {
    vec![
        (
            LightmapToolError::AtmosphereUnsupported {
                cameras: vec![text("a"), text("b")],
            },
            "lightmap.atmosphere.unsupported",
        ),
        (
            LightmapToolError::SkyRealtimeWithProbes { asset: text("gi") },
            "lightmap.sky.probes",
        ),
        (
            LightmapToolError::CameraConflict {
                camera: text("b"),
                asset: text("other"),
                target: text("gi"),
            },
            "lightmap.camera.conflict",
        ),
        (LightmapToolError::NoCamera, "lightmap.camera.missing"),
        (
            LightmapToolError::NotStatic {
                entity: text("crate"),
                reason: text("dynamic body"),
            },
            "lightmap.static.invalid",
        ),
        (LightmapToolError::NothingToBake, "lightmap.static.missing"),
        (
            LightmapToolError::Supplied { asset: text("gi") },
            "lightmap.supplied",
        ),
        (
            LightmapToolError::Conflict {
                path: "scenes/main.json".into(),
            },
            "lightmap.conflict",
        ),
        (LightmapToolError::Busy, "lightmap.busy"),
        (
            LightmapToolError::Record {
                path: "bake.json".into(),
                message: text("version 2"),
            },
            "lightmap.record",
        ),
        (
            LightmapToolError::Restore {
                message: text("disk full"),
                restore: text("disk full"),
            },
            "lightmap.restore",
        ),
        (
            LightmapToolError::Unsupported("run"),
            "lightmap.unsupported",
        ),
    ]
}

#[test]
fn every_error_has_its_own_stable_code() {
    let mut errors = tool_errors();
    for (error, code) in bake_errors() {
        errors.push((error.into(), code));
    }
    let count = errors.len();
    let mut seen = BTreeSet::new();
    for (error, code) in errors {
        assert_eq!(error.code(), code, "{error}");
        assert!(seen.insert(code), "{code} is used twice");
    }
    assert_eq!((count, seen.len()), (21, 21));
}

#[test]
fn a_project_error_keeps_its_first_code() {
    let error = engine_project::Error::new("project.file.io", "missing");
    assert_eq!(LightmapToolError::from(error).code(), "project.file.io");
    let empty = engine_project::Error {
        diagnostics: Vec::new(),
    };
    assert_eq!(LightmapToolError::from(empty).code(), "lightmap.project");
}

#[test]
fn messages_name_the_entities() {
    let error = LightmapToolError::AtmosphereUnsupported {
        cameras: vec![text("a"), text("b")],
    };
    assert_eq!(
        error.to_string(),
        "cameras whose atmosphere is out of range: a, b"
    );
    let error = LightmapToolError::CameraConflict {
        camera: text("b"),
        asset: text("other"),
        target: text("gi"),
    };
    assert_eq!(
        error.to_string(),
        "camera b uses other, but the bake targets gi"
    );
}

/// A record with a value in every field; `hash` tells records apart.
fn record(hash: &str) -> BakeRecord {
    BakeRecord {
        version: 1,
        baker: text("engine-lightmap 0.1.0"),
        baked_lights: None,
        scene: "scenes/main.json".into(),
        asset: text("lightmaps-main-01234567"),
        created_asset: true,
        input_hash: text(hash),
        exposure: 0.1,
        noise: 0.0125,
        payloads: vec![PayloadRecord {
            file: text("lm-0123456789abcdef-0.rgb32f"),
            size: [512, 256],
            hash: text("ff"),
        }],
        bindings: BTreeMap::from([(
            text("floor"),
            json!({"version": 1, "lightmap": 0, "scale": [0.5, 0.25], "offset": [0.0, 0.5], "mode": "replace"}),
        )]),
        cameras: BTreeMap::from([(text("camera"), text("lightmaps-main-01234567"))]),
        prior: PriorState {
            lightmaps: Some(json!([])),
            bindings: BTreeMap::from([
                (text("floor"), None),
                (text("wall"), Some(json!({"version": 1, "lightmap": 2}))),
            ]),
            cameras: BTreeMap::from([(text("camera"), None), (text("second"), Some(text("gi")))]),
        },
    }
}

fn pending() -> PendingRecord {
    PendingRecord {
        old: Some(record("old")),
        abandoned: vec![record("first"), record("second")],
        new: Some(record("new")),
    }
}

#[test]
fn records_survive_a_round_trip() {
    let finished = record("aa");
    let json = serde_json::to_string_pretty(&finished).unwrap();
    assert_eq!(serde_json::from_str::<BakeRecord>(&json).unwrap(), finished);

    let publishing = pending();
    let clearing = PendingRecord {
        new: None,
        abandoned: Vec::new(),
        ..pending()
    };
    for record in [publishing, clearing] {
        let json = serde_json::to_string(&record).unwrap();
        assert_eq!(
            serde_json::from_str::<PendingRecord>(&json).unwrap(),
            record
        );
    }
}

#[test]
fn the_field_names_on_disk_are_fixed() {
    let value = serde_json::to_value(record("aa")).unwrap();
    let mut names: Vec<&str> = value
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    let mut expected = [
        "version",
        "baker",
        "scene",
        "asset",
        "created_asset",
        "input_hash",
        "exposure",
        "noise",
        "payloads",
        "bindings",
        "cameras",
        "prior",
    ];
    expected.sort_unstable();
    names.sort_unstable();
    assert_eq!(names, expected);
    // Absent prior values stay visible, so that `clear` can remove the field again.
    assert_eq!(value["prior"]["bindings"]["floor"], Value::Null);
    assert_eq!(value["prior"]["cameras"]["second"], "gi");
}

#[test]
fn records_reject_unknown_fields_at_every_level() {
    let finished = serde_json::to_value(record("aa")).unwrap();
    for place in ["", "/payloads/0", "/prior"] {
        let mut value = finished.clone();
        value.pointer_mut(place).unwrap()["extra"] = json!(1);
        let error = serde_json::from_value::<BakeRecord>(value).unwrap_err();
        assert!(error.to_string().contains("extra"), "{place}: {error}");
    }
    let publishing = serde_json::to_value(pending()).unwrap();
    for place in ["", "/old", "/abandoned/1", "/new/payloads/0", "/new/prior"] {
        let mut value = publishing.clone();
        value.pointer_mut(place).unwrap()["extra"] = json!(1);
        let error = serde_json::from_value::<PendingRecord>(value).unwrap_err();
        assert!(error.to_string().contains("extra"), "{place}: {error}");
    }
}

#[test]
fn states_are_reported_in_snake_case() {
    let states = [
        (BakeState::Missing, "missing"),
        (BakeState::Fresh, "fresh"),
        (BakeState::Stale, "stale"),
        (BakeState::Incomplete, "incomplete"),
        (BakeState::Supplied, "supplied"),
    ];
    for (state, name) in states {
        assert_eq!(serde_json::to_value(state).unwrap(), name);
    }
}
