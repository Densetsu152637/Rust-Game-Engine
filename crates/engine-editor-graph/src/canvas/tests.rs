use super::*;
use engine_graph::{GraphDocument, GraphKind, NodeTypeRegistry};

#[test]
fn diagnostic_click_centers_live_node_and_ignores_stale_path() {
    let registry = NodeTypeRegistry::new().with(NodeTypeDef::new("wait", "task", "Wait"));
    let kind = GraphKind::new("test", "Test", registry);
    let mut session = GraphSession::new(GraphDocument::new("test"), kind).unwrap();
    session
        .apply(&[GraphEdit::AddNode {
            id: "target".into(),
            node_type: "wait".into(),
            params: Default::default(),
            position: Some([3000.0, 2000.0]),
            ports: None,
        }])
        .unwrap();
    let mut canvas = GraphCanvas {
        error: vec![
            GraphDiagnostic::new("test", "/nodes/target/params/a", "live"),
            GraphDiagnostic::new("test", "/nodes/removed", "stale"),
        ],
        ..Default::default()
    };
    let ctx = egui::Context::default();
    let mut time = 0.0;
    let mut frame = |canvas: &mut GraphCanvas, events| {
        time += 0.25;
        let mut output = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(900.0, 800.0))),
                events,
                time: Some(time),
                ..Default::default()
            },
            |ui| {
                egui::CentralPanel::default().show(ui, |ui| canvas.show(ui, &mut session));
            },
        );
        output.textures_delta.clear();
        output
    };
    let mut click = |canvas: &mut GraphCanvas, label: &str| {
        frame(canvas, vec![]);
        let pos = frame(canvas, vec![])
            .shapes
            .iter()
            .find_map(|shape| match &shape.shape {
                egui::epaint::Shape::Text(t) if t.galley.job.text == label => {
                    Some(t.pos + t.galley.size() / 2.0)
                }
                _ => None,
            })
            .unwrap_or_else(|| panic!("Missing {label}"));
        for pressed in [true, false] {
            frame(
                canvas,
                vec![
                    egui::Event::PointerMoved(pos),
                    egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: Default::default(),
                    },
                ],
            );
        }
    };
    click(&mut canvas, "Diagnostics (2)");
    click(&mut canvas, "test /nodes/target/params/a: live");
    assert_eq!(canvas.selected().unwrap().as_str(), "target");
    let pan = canvas.pan;
    click(&mut canvas, "test /nodes/removed: stale");
    assert_eq!(canvas.selected().unwrap().as_str(), "target");
    assert_eq!(canvas.pan, pan);
    let output = frame(&mut canvas, vec![]);
    let center = output
        .shapes
        .iter()
        .find_map(|shape| match &shape.shape {
            egui::epaint::Shape::Rect(r) if r.fill == Color32::from_rgb(23, 26, 32) => {
                Some(r.rect.size() / 2.0)
            }
            _ => None,
        })
        .unwrap();
    assert!((pan + Vec2::new(3095.0, 2027.5) - center).length() < 1.0);
    session.undo();
    assert!(session.document().nodes.is_empty());
}
