use super::*;
use engine_graph::{GraphDocument, GraphEdge, GraphKind, NodeTypeRegistry, PortDef, PortType};

const STALE: &str = "test /nodes/removed: stale";

fn connected_session() -> GraphSession {
    let registry = NodeTypeRegistry::new().with(
        NodeTypeDef::new("pass", "task", "Pass")
            .port(PortDef::input("in", PortType::Float))
            .port(PortDef::output("out", PortType::Float)),
    );
    let mut doc = GraphDocument::new("test");
    for index in 0..=30 {
        let id = format!("node_{index}");
        doc.nodes.push(GraphNode {
            id: id.as_str().into(),
            node_type: "pass".into(),
            params: Default::default(),
            ports: vec![],
            position: Some([index as f32 * 300.0, 0.0]),
        });
        if index > 0 {
            doc.edges.push(GraphEdge {
                from: PortRef::new(&format!("node_{}", index - 1), "out"),
                to: PortRef::new(&id, "in"),
            });
        }
    }
    GraphSession::new(doc, GraphKind::new("test", "Test", registry)).unwrap()
}

struct Harness {
    canvas: GraphCanvas,
    session: GraphSession,
    ctx: egui::Context,
    time: f64,
}

impl Harness {
    fn new() -> Self {
        let mut harness = Self {
            canvas: GraphCanvas {
                error: vec![
                    GraphDiagnostic::new("test", "/nodes/node_30/params/a", "live"),
                    GraphDiagnostic::new("test", "/nodes/removed", "stale"),
                ],
                ..Default::default()
            },
            session: connected_session(),
            ctx: egui::Context::default(),
            time: 0.0,
        };
        harness.click("Diagnostics (2)");
        harness.click("test /nodes/node_30/params/a: live");
        assert_eq!(harness.canvas.selected().unwrap().as_str(), "node_30");
        harness
    }

    fn frame(&mut self, events: Vec<egui::Event>) -> egui::FullOutput {
        self.time += 0.25;
        let mut output = self.ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1280.0, 800.0))),
                events,
                time: Some(self.time),
                ..Default::default()
            },
            |ui| {
                egui::CentralPanel::default()
                    .show(ui, |ui| self.canvas.show(ui, &mut self.session));
            },
        );
        output.textures_delta.clear();
        output
    }

    fn text(&mut self, label: &str) -> Pos2 {
        self.frame(vec![]);
        self.frame(vec![])
            .shapes
            .iter()
            .find_map(|shape| match &shape.shape {
                egui::epaint::Shape::Text(t) if t.galley.job.text == label => {
                    Some(t.pos + t.galley.size() / 2.0)
                }
                _ => None,
            })
            .unwrap_or_else(|| panic!("Missing {label}"))
    }

    fn click(&mut self, label: &str) {
        let pos = self.text(label);
        for pressed in [true, false] {
            self.frame(vec![
                egui::Event::PointerMoved(pos),
                egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: Default::default(),
                },
            ]);
        }
    }

    fn viewport(&mut self) -> Rect {
        self.frame(vec![])
            .shapes
            .iter()
            .find_map(|shape| match &shape.shape {
                egui::epaint::Shape::Rect(r) if r.fill == Color32::from_rgb(23, 26, 32) => {
                    Some(r.rect.intersect(shape.clip_rect))
                }
                _ => None,
            })
            .unwrap()
    }
}

#[test]
fn diagnostic_centers_visible_node_below_thirty_connections() {
    let mut h = Harness::new();
    let viewport = h.viewport();
    assert!(viewport.bottom() <= 800.0);
    assert!(viewport.height() >= 250.0);
    let header = h.text("node_30: pass");
    let node = h
        .frame(vec![])
        .shapes
        .iter()
        .find_map(|shape| match &shape.shape {
            egui::epaint::Shape::Rect(r) if r.fill == Color32::from_rgb(45, 51, 63) => {
                r.rect.contains(header).then_some(r.rect)
            }
            _ => None,
        })
        .unwrap();
    assert!(node.center().distance(viewport.center()) < 1.0);
    assert!(viewport.contains_rect(node));
    let pan = h.canvas.pan;
    h.click(STALE);
    assert_eq!(h.canvas.selected().unwrap().as_str(), "node_30");
    assert_eq!(h.canvas.pan, pan);
    assert!(!h.session.is_dirty());
    assert!(!h.session.can_undo());
}

#[test]
fn stale_diagnostic_over_hidden_header_and_ports_cannot_interact_with_canvas() {
    let mut h = Harness::new();
    let offset = h.text(STALE) - h.viewport().min;
    // Pan node_0 under the stale row, first its header, then its output and input.
    for point in [
        Vec2::new(95.0, 15.0),
        Vec2::new(190.0, 67.5),
        Vec2::new(0.0, 42.5),
    ] {
        let pan = offset - point;
        h.canvas.pan = pan;
        let pending = PortRef::new("node_30", "out");
        h.canvas.wire = Some(pending.clone());
        h.click(STALE);
        assert_eq!(h.canvas.selected().unwrap().as_str(), "node_30");
        assert_eq!(h.canvas.pan, pan);
        assert_eq!(h.canvas.wire.as_ref(), Some(&pending));
        assert!(!h.session.is_dirty());
    }
}
