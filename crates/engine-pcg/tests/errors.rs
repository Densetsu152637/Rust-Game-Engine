//! Pins every `PcgError` variant to an input that reaches its code path, and checks that the
//! diagnostic carriers are standard errors.
use engine_pcg::{
    Diagnostic, Graph, NodeDefinition, NodeError, Outputs, ParamSpec, PcgError, PortSpec, PortType,
    Registry, RunError,
};
use serde_json::json;
use std::collections::BTreeMap;

fn definition(kind: &str) -> NodeDefinition {
    NodeDefinition {
        kind: kind.into(),
        title: "Test".into(),
        doc: "Test node.".into(),
        inputs: vec![PortSpec::required("points", PortType::Points)],
        outputs: vec![PortSpec::required("points", PortType::Points)],
        params: vec![ParamSpec::float("radius", 1.0, 0.0, 10.0)],
    }
}

fn noop(_: &engine_pcg::NodeContext<'_>) -> Result<Outputs, NodeError> {
    Ok(BTreeMap::new())
}

#[test]
fn empty_kind_name_is_invalid_kind() {
    let mut registry = Registry::empty();
    let error = registry.register(definition(""), noop).unwrap_err();
    assert!(matches!(error, PcgError::InvalidKind { .. }), "{error}");
    let long = "k".repeat(65);
    let error = registry.register(definition(&long), noop).unwrap_err();
    assert!(matches!(error, PcgError::InvalidKind { ref kind } if *kind == long));
    assert!(registry.definitions().next().is_none());
}

#[test]
fn registering_a_kind_twice_is_duplicate_kind() {
    let mut registry = Registry::builtin();
    let error = registry.register(definition("spawner"), noop).unwrap_err();
    assert!(
        matches!(error, PcgError::DuplicateKind { ref kind } if kind == "spawner"),
        "{error}"
    );
}

#[test]
fn repeated_port_name_is_duplicate_port() {
    let mut registry = Registry::empty();
    let mut def = definition("pair");
    def.inputs
        .push(PortSpec::optional("points", PortType::Points));
    let error = registry.register(def, noop).unwrap_err();
    assert!(
        matches!(error, PcgError::DuplicatePort { ref port, .. } if port == "points"),
        "{error}"
    );
}

#[test]
fn default_outside_its_range_is_invalid_default() {
    let mut registry = Registry::empty();
    let mut def = definition("bad_default");
    def.params = vec![ParamSpec::float("radius", 50.0, 0.0, 10.0)];
    let error = registry.register(def, noop).unwrap_err();
    assert!(
        matches!(error, PcgError::InvalidDefault { ref param, .. } if param == "radius"),
        "{error}"
    );
    // Entry lists are exempt: their empty default forces nodes to set them.
    let mut def = definition("entries");
    def.params = vec![ParamSpec::entries("entries")];
    assert!(registry.register(def, noop).is_ok());
}

#[test]
fn out_of_range_value_is_invalid_param() {
    let spec = ParamSpec::int("count", 1, 0, 10);
    let error = spec.check(&json!(11)).unwrap_err();
    assert!(matches!(error, PcgError::InvalidParam { .. }), "{error}");
    assert_eq!(error.to_string(), "11 is outside 0..=10");
    assert!(matches!(
        spec.check(&json!("ten")),
        Err(PcgError::InvalidParam { .. })
    ));
    assert!(spec.check(&json!(10)).is_ok());
}

#[test]
fn diagnostic_carriers_are_std_errors() {
    fn is_error<E: std::error::Error + Send + Sync + 'static>(_: &E) {}
    let diagnostic = Graph::from_json(r#"{"version": 9}"#).unwrap_err();
    is_error(&diagnostic);
    assert_eq!(diagnostic.code, "pcg.graph.version");
    let run = RunError {
        diagnostics: vec![
            Diagnostic::new("pcg.a", "first").at_node("n").at_port("p"),
            Diagnostic::new("pcg.b", "second").at_node("m"),
        ],
    };
    is_error(&run);
    assert_eq!(run.to_string(), "pcg.a [n.p]: first; pcg.b [m]: second");
    let node = NodeError::failed("broken");
    is_error(&node);
    assert_eq!(node.to_string(), "pcg.node.failed: broken");
}
