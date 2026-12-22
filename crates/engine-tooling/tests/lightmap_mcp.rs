//! `lightmap_inspect` and `lightmap_bake` over the stdio of the real `engine mcp`: gating, path
//! confinement, limits and the time limit.
#![cfg(feature = "lightmap")]

#[path = "support/lightmap.rs"]
mod support;

use serde_json::{Value, json};
use std::io::Write;
use std::process::{Command, Stdio};
use support::{SCENE, Start, TestProject};

/// Starts `engine mcp <root> <flags>`, sends the requests and returns the responses. Every line on
/// stdout must be a JSON-RPC message.
fn mcp(project: &TestProject, flags: &[&str], requests: &[(&str, Value)]) -> Vec<Value> {
    let mut child = Command::new(env!("CARGO_BIN_EXE_engine"))
        .arg("mcp")
        .arg(project.root())
        .args(flags)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    for (id, (method, params)) in requests.iter().enumerate() {
        let mut params = params.clone();
        params["_meta"] = json!({
            "io.modelcontextprotocol/protocolVersion": "2026-07-28",
            "io.modelcontextprotocol/clientCapabilities": {},
        });
        let request = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
        writeln!(stdin, "{request}").unwrap();
    }
    drop(stdin);
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success());
    let stdout = String::from_utf8(output.stdout).unwrap();
    let responses: Vec<Value> = stdout
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(responses.len(), requests.len(), "{stdout}");
    assert!(
        responses
            .iter()
            .all(|response| response["jsonrpc"] == "2.0")
    );
    responses
}

const WRITE: &[&str] = &["--allow-write"];

fn call(name: &str, arguments: Value) -> (&'static str, Value) {
    ("tools/call", json!({"name": name, "arguments": arguments}))
}

fn bake(arguments: Value) -> (&'static str, Value) {
    call("lightmap_bake", arguments)
}

fn inspect(arguments: Value) -> (&'static str, Value) {
    call("lightmap_inspect", arguments)
}

fn result(response: &Value) -> &Value {
    assert!(response.get("error").is_none(), "{response}");
    &response["result"]["structuredContent"]
}

fn code(response: &Value) -> &str {
    let result = result(response);
    assert_eq!(result["ok"], false, "{result}");
    result["error"]["code"].as_str().unwrap()
}

fn marked(start: Start) -> TestProject {
    let project = TestProject::new(start);
    project.edit_entity("floor", |floor| floor["LightmapStatic"] = json!({}));
    project
}

#[test]
fn the_bake_is_offered_only_with_write_access() {
    let project = marked(Start::Empty);
    let before = project.files();
    let requests = [("tools/list", json!({})), bake(json!({}))];
    let cases: [(&[&str], bool); 3] = [(&[], false), (&["--allow-exec"], false), (WRITE, true)];
    for (flags, listed) in cases {
        // The bake itself is only tried where it must be refused.
        let requests = &requests[..if listed { 1 } else { 2 }];
        let responses = mcp(&project, flags, requests);
        let tools = responses[0]["result"]["tools"].as_array().unwrap();
        let find = |name: &str| tools.iter().find(|tool| tool["name"] == name);
        let inspect = find("lightmap_inspect").unwrap();
        assert_eq!(inspect["annotations"]["readOnlyHint"], true);
        assert_eq!(find("lightmap_bake").is_some(), listed, "{flags:?}");
        if let Some(bake) = find("lightmap_bake") {
            assert_eq!(bake["annotations"]["readOnlyHint"], false);
            assert_eq!(bake["annotations"]["destructiveHint"], true);
            assert_eq!(bake["inputSchema"]["additionalProperties"], false);
            assert!(bake["outputSchema"].is_object());
        } else {
            let message = responses[1]["error"]["message"].as_str().unwrap();
            assert!(message.contains("write access"), "{message}");
        }
    }
    assert_eq!(project.files(), before);
    assert!(!project.root().join(".lightmap-bake.lock").exists());
}

#[test]
fn a_bake_and_an_inspection_report_the_same_state() {
    let project = marked(Start::Empty);
    let settings = json!({"preset": "draft", "scene": SCENE});
    let responses = mcp(
        &project,
        WRITE,
        &[
            inspect(settings.clone()),
            bake(settings.clone()),
            inspect(settings.clone()),
            bake(settings),
            // The startup scene, with other settings.
            inspect(json!({"preset": "draft", "density": 3.5})),
        ],
    );
    let [missing, baked, fresh, again, stale] = responses.as_slice() else {
        panic!("five responses");
    };
    assert_eq!(result(missing)["state"], "missing");
    let baked = result(baked);
    assert_eq!(baked["ok"], true, "{baked}");
    assert_eq!(
        (&baked["baked"], &baked["state"]),
        (&json!(true), &json!("fresh"))
    );
    assert_eq!(baked["state_before"], "missing");
    assert_eq!(baked["cameras_set"], json!(["camera", "second"]));
    assert_eq!(result(fresh)["state"], "fresh");
    assert_eq!(result(fresh)["record"], baked["record"]);
    assert_eq!(result(again)["baked"], false);
    assert_eq!(result(stale)["state"], "stale");
    let root = project.root().to_string_lossy();
    let root = root.trim_start_matches(r"\\?\").replace('\\', "/");
    for response in &responses {
        let text = response.to_string().replace(r"\\", "/");
        assert!(!text.contains(&root), "a host path leaked: {text}");
    }
    project.load();
    project.assert_bindings_have_maps();
}

#[test]
fn an_inspection_writes_nothing() {
    let project = marked(Start::Environment);
    let before = project.files();
    let responses = mcp(&project, &[], &[inspect(json!({}))]);
    assert_eq!(result(&responses[0])["state"], "missing");
    assert_eq!(project.files(), before);
    assert!(!project.root().join(".lightmap-bake.lock").exists());
}

#[test]
fn a_timeout_changes_no_file_and_the_session_goes_on() {
    let project = marked(Start::Empty);
    // Three regions of 768 x 768 texels with 16384 paths each: about 3e10 rays, far more than any
    // machine traces in a second.
    for entity in ["floor", "wall", "crate"] {
        project.edit_entity(entity, |mesh| {
            mesh["LightmapStatic"] = json!({"density": 3.0});
        });
    }
    let before = project.files();
    let responses = mcp(
        &project,
        WRITE,
        &[
            bake(json!({"density": 256, "samples": 16384, "bounces": 16, "timeout_s": 1})),
            inspect(json!({})),
        ],
    );
    assert_eq!(code(&responses[0]), "bake_timeout");
    let hint = &result(&responses[0])["error"]["hint"];
    assert!(hint.as_str().unwrap().contains("timeout_s"));
    assert_eq!(result(&responses[1])["state"], "missing");
    assert_eq!(project.files(), before);
}

#[test]
fn values_out_of_range_are_refused() {
    let project = marked(Start::Empty);
    let before = project.files();
    let refused = [
        json!({"timeout_s": 0}),
        json!({"timeout_s": 1801}),
        json!({"density": 0}),
        json!({"density": 256.5}),
        json!({"density": "8"}),
        json!({"samples": 3}),
        json!({"samples": 16386}),
        json!({"bounces": 17}),
        json!({"preset": "best"}),
        json!({"sky": "none"}),
        json!({"force": "yes"}),
        json!({"camera": 7}),
    ];
    let requests: Vec<_> = refused.iter().cloned().map(bake).collect();
    for (response, arguments) in mcp(&project, WRITE, &requests).iter().zip(&refused) {
        assert_eq!(code(response), "invalid_argument", "{arguments}");
    }
    assert_eq!(project.files(), before);
}

#[test]
fn every_path_stays_in_the_visible_project() {
    let project = marked(Start::Environment);
    let outside = project.outside().join("outside.json");
    std::fs::create_dir(project.root().join("target")).unwrap();
    let scene = project.read(SCENE);
    project.write("target/main.json", scene.to_string().as_bytes());
    let descriptor = project.read("gi.json");
    project.write("target/gi.json", descriptor.to_string().as_bytes());
    let check = |tool: fn(Value) -> (&'static str, Value), arguments: Value| {
        let before = project.files();
        let responses = mcp(&project, WRITE, &[tool(arguments.clone())]);
        assert_eq!(code(&responses[0]), "path_invalid", "{arguments}");
        assert_eq!(project.files(), before, "{arguments}");
    };
    for scene in [
        json!("../outside.json"),
        json!(outside.to_string_lossy()),
        json!("target/main.json"),
        json!("TARGET/main.json"),
        json!("scenes"),
        json!(""),
        json!(7),
    ] {
        check(bake, json!({"scene": scene}));
        check(inspect, json!({"scene": scene}));
    }
    // The manifest is untrusted too: a descriptor or a startup scene in a protected directory.
    project.edit("project.json", |manifest| {
        manifest["assets"][1]["path"] = json!("target/gi.json");
    });
    check(bake, json!({}));
    project.edit("project.json", |manifest| {
        manifest["assets"][1]["path"] = json!("gi.json");
        manifest["startup_scene"] = json!("target/main.json");
    });
    check(bake, json!({}));
    check(inspect, json!({}));
}
