use super::*;
use engine_project::{
    ActionFrame,
    ui_tree::{GameUi, UiAccessAction, UiImageFit, UiLength, UiNode, UiRoot, UiTree, UiWidget},
};

fn at(node: UiNode, x: f32, y: f32, w: f32, h: f32) -> UiNode {
    node.with_size(UiLength::Pixels(w), UiLength::Pixels(h))
        .with_style(|s| {
            s.offset = [x, y];
            s.padding = 0.0;
        })
}

fn root() -> UiRoot {
    let mut dialog = at(
        UiNode::dialog("confirm", "Quit?", vec!["Yes".into()]),
        0.0,
        0.0,
        200.0,
        100.0,
    );
    if let UiWidget::ModalDialog { open, .. } = &mut dialog.widget {
        *open = false;
    }
    UiRoot {
        tree: UiTree {
            nodes: vec![
                at(UiNode::label("title", "Settings"), 0.0, 0.0, 100.0, 20.0),
                at(UiNode::button("play", "Play", "go"), 10.0, 30.0, 80.0, 20.0),
                at(UiNode::toggle("mute", "Mute", true), 10.0, 60.0, 80.0, 20.0),
                at(
                    UiNode::slider("volume", 0.5, 0.0, 1.0, 0.25),
                    10.0,
                    90.0,
                    100.0,
                    20.0,
                )
                .with_access_label("Volume"),
                at(
                    UiNode::image("logo", "tex", UiImageFit::Stretch),
                    10.0,
                    120.0,
                    20.0,
                    20.0,
                ),
                dialog,
            ],
        },
        ..Default::default()
    }
}

fn tick(ui: &mut GameUi, roots: &mut [(String, UiRoot)], input: &ActionFrame) {
    ui.tick(roots, [640, 360], input).unwrap();
}

fn built() -> (GameUi, [(String, UiRoot); 1]) {
    let mut roots = [("hud".to_string(), root())];
    let mut ui = GameUi::default();
    ui.set_accessibility(true);
    tick(&mut ui, &mut roots, &ActionFrame::default());
    (ui, roots)
}

fn window() -> AccessWindow {
    AccessWindow {
        title: "Game".into(),
        transform: [2.0, 0.0, 0.0, 2.0, 10.0, 20.0],
    }
}

#[test]
fn every_neutral_role_maps_to_an_accesskit_role() {
    let roles = [
        (AccessRole::Window, Role::Window),
        (AccessRole::Group, Role::Group),
        (AccessRole::Label, Role::Label),
        (AccessRole::Heading, Role::Heading),
        (AccessRole::Image, Role::Image),
        (AccessRole::Button, Role::Button),
        (AccessRole::Link, Role::Link),
        (AccessRole::CheckBox, Role::CheckBox),
        (AccessRole::Switch, Role::Switch),
        (AccessRole::Slider, Role::Slider),
        (AccessRole::ProgressBar, Role::ProgressIndicator),
        (AccessRole::TextInput, Role::TextInput),
        (AccessRole::MultilineTextInput, Role::MultilineTextInput),
        (AccessRole::PasswordInput, Role::PasswordInput),
        (AccessRole::ComboBox, Role::ComboBox),
        (AccessRole::ListBox, Role::ListBox),
        (AccessRole::ListBoxOption, Role::ListBoxOption),
        (AccessRole::List, Role::List),
        (AccessRole::ListItem, Role::ListItem),
        (AccessRole::ScrollView, Role::ScrollView),
        (AccessRole::TabList, Role::TabList),
        (AccessRole::Tab, Role::Tab),
        (AccessRole::TabPanel, Role::TabPanel),
        (AccessRole::Dialog, Role::Dialog),
        (AccessRole::Alert, Role::Alert),
        (AccessRole::Status, Role::Status),
        (AccessRole::Region, Role::Region),
    ];
    for (neutral, expected) in roles {
        assert_eq!(access_role(neutral), expected, "{neutral:?}");
    }
}

#[test]
fn a_full_update_has_one_node_per_neutral_node_with_roles_and_focus() {
    let (ui, _roots) = built();
    let tree = ui.accessibility_tree().unwrap();
    let update = tree.diff(None);
    let ak = access_tree_update(&update, tree, &window(), false);
    // window, the root group, title, play, mute, volume, logo (the closed dialog is absent)
    assert_eq!(ak.nodes.len(), 7);
    assert_eq!(ak.nodes.len(), tree.len());
    assert_eq!(
        ak.tree.as_ref().unwrap().root,
        access_node_id(&AccessId::window())
    );
    assert_eq!(ak.tree_id, TreeId::ROOT);
    // No UI node has focus: the focus is the window.
    assert_eq!(ak.focus, access_node_id(&AccessId::window()));

    let by_id = |node: &str| {
        let id = access_node_id(&AccessId::node("hud", node));
        &ak.nodes.iter().find(|(i, _)| *i == id).unwrap().1
    };
    assert_eq!(by_id("title").role(), Role::Label);
    assert_eq!(by_id("title").value(), Some("Settings"));
    let play = by_id("play");
    assert_eq!((play.role(), play.label()), (Role::Button, Some("Play")));
    assert!(play.supports_action(Action::Click) && play.supports_action(Action::Focus));
    let mute = by_id("mute");
    assert_eq!(
        (mute.role(), mute.toggled()),
        (Role::CheckBox, Some(Toggled::True))
    );
    let volume = by_id("volume");
    assert_eq!(
        (volume.role(), volume.label()),
        (Role::Slider, Some("Volume"))
    );
    assert_eq!(volume.numeric_value(), Some(0.5));
    assert_eq!(
        (
            volume.min_numeric_value(),
            volume.max_numeric_value(),
            volume.numeric_value_step()
        ),
        (Some(0.0), Some(1.0), Some(0.25))
    );
    assert!(volume.supports_action(Action::Increment) && volume.supports_action(Action::SetValue));
    let bounds = volume.bounds().unwrap();
    assert_eq!(
        (bounds.x0, bounds.y0, bounds.x1, bounds.y1),
        (10.0, 90.0, 110.0, 110.0)
    );
    assert_eq!(by_id("logo").role(), Role::Image);

    // The window carries the title and the logical-to-window transform.
    let (_, root) = ak
        .nodes
        .iter()
        .find(|(i, _)| *i == access_node_id(&AccessId::window()))
        .unwrap();
    assert_eq!((root.role(), root.label()), (Role::Window, Some("Game")));
    assert_eq!(
        root.transform(),
        Some(&Affine::new([2.0, 0.0, 0.0, 2.0, 10.0, 20.0]))
    );
    assert_eq!(root.children().len(), 1);
    // The unnamed group of the UI root is a plain container.
    let group = ak
        .nodes
        .iter()
        .find(|(i, _)| *i == access_node_id(&AccessId::root_group("hud")))
        .unwrap();
    assert_eq!(group.1.role(), Role::GenericContainer);
    assert_eq!(group.1.children().len(), 5);
}

#[test]
fn focus_follows_the_ui_focus() {
    let (mut ui, mut roots) = built();
    let press = ActionFrame {
        pressed: ["ui_next".into()].into(),
        ..Default::default()
    };
    tick(&mut ui, &mut roots, &press);
    let tree = ui.accessibility_tree().unwrap();
    let ak = access_tree_update(&tree.diff(None), tree, &window(), false);
    assert_eq!(ak.focus, access_node_id(&AccessId::node("hud", "play")));
}

#[test]
fn an_incremental_update_carries_only_the_changed_node() {
    let (mut ui, mut roots) = built();
    let first = ui.accessibility_tree().unwrap().clone();
    ui.request_access(UiAccessRequest {
        target: AccessId::node("hud", "volume"),
        action: UiAccessAction::Increment,
    })
    .unwrap();
    tick(&mut ui, &mut roots, &ActionFrame::default());
    let tree = ui.accessibility_tree().unwrap();
    let update = tree.diff(Some(&first));
    let ak = access_tree_update(&update, tree, &window(), false);
    assert_eq!(ak.nodes.len(), 1, "only the slider changed");
    assert_eq!(
        ak.nodes[0].0,
        access_node_id(&AccessId::node("hud", "volume"))
    );
    assert_eq!(ak.nodes[0].1.numeric_value(), Some(0.75));
    assert!(
        ak.tree.is_none(),
        "tree info is sent once, with the full update"
    );
    assert_eq!(ak.focus, access_node_id(&AccessId::node("hud", "volume")));
    // A changed window title or transform refreshes the root as well.
    let with_root = access_tree_update(&update, tree, &window(), true);
    assert_eq!(with_root.nodes.len(), 2);
}

#[test]
fn platform_actions_become_ui_requests() {
    let (ui, _roots) = built();
    let tree = ui.accessibility_tree().unwrap();
    let target = |node: &str| access_node_id(&AccessId::node("hud", node));
    let request = |action, node: &str, data| ActionRequest {
        action,
        target_tree: TreeId::ROOT,
        target_node: target(node),
        data,
    };
    let convert = |r: ActionRequest| access_action_request(&r, tree);
    assert_eq!(
        convert(request(Action::Click, "play", None)),
        Some(UiAccessRequest {
            target: AccessId::node("hud", "play"),
            action: UiAccessAction::Click
        })
    );
    assert_eq!(
        convert(request(Action::Increment, "volume", None)).map(|r| r.action),
        Some(UiAccessAction::Increment)
    );
    assert_eq!(
        convert(request(
            Action::SetValue,
            "volume",
            Some(ActionData::NumericValue(0.25))
        ))
        .map(|r| r.action),
        Some(UiAccessAction::SetNumeric(0.25))
    );
    assert_eq!(
        convert(request(
            Action::SetValue,
            "title",
            Some(ActionData::Value("hi".into()))
        ))
        .map(|r| r.action),
        Some(UiAccessAction::SetText("hi".into()))
    );
    // Unsupported actions, unknown nodes and a SetValue without data are dropped.
    assert_eq!(
        convert(request(Action::ShowContextMenu, "play", None)),
        None
    );
    assert_eq!(convert(request(Action::SetValue, "volume", None)), None);
    assert_eq!(convert(request(Action::Click, "missing", None)), None);
}

#[test]
fn requests_round_trip_into_widget_events() {
    let (mut ui, mut roots) = built();
    let tree = ui.accessibility_tree().unwrap().clone();
    let click = ActionRequest {
        action: Action::Click,
        target_tree: TreeId::ROOT,
        target_node: access_node_id(&AccessId::node("hud", "play")),
        data: None,
    };
    ui.request_access(access_action_request(&click, &tree).unwrap())
        .unwrap();
    let events = ui
        .tick(&mut roots, [640, 360], &ActionFrame::default())
        .unwrap();
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].name, "ui.clicked");
    assert_eq!(events[0].action, "go");
}

mod selection;

#[test]
fn list_items_carry_their_position_and_the_container_the_set_size() {
    let nodes = vec![
        at(UiNode::list("list"), 0.0, 0.0, 100.0, 80.0),
        {
            let mut n = UiNode::label("a", "Alpha");
            n.parent = Some("list".into());
            n
        },
        {
            let mut n = UiNode::label("b", "Beta");
            n.parent = Some("list".into());
            n
        },
    ];
    let mut roots = [(
        "hud".to_string(),
        UiRoot {
            tree: UiTree { nodes },
            ..Default::default()
        },
    )];
    let mut ui = GameUi::default();
    ui.set_accessibility(true);
    tick(&mut ui, &mut roots, &ActionFrame::default());
    let tree = ui.accessibility_tree().unwrap();
    let list = access_node(tree.find("hud", "list").unwrap(), tree);
    assert_eq!((list.role(), list.size_of_set()), (Role::List, Some(2)));
    let beta = access_node(tree.find("hud", "b").unwrap(), tree);
    assert_eq!(
        (beta.role(), beta.position_in_set()),
        (Role::ListItem, Some(1))
    );
}

/// Opens a real window with the AccessKit adapter and serves a small UI for
/// a few seconds so a UI Automation client can inspect it. Run with
/// `cargo test -p engine-desktop --lib window_probe -- --ignored --nocapture`;
/// `ENGINE_A11Y_PROBE_SECS` sets how long the window stays (default 5).
/// The test prints the events it received from the platform.
#[cfg(windows)]
#[test]
#[ignore = "opens a window and needs a desktop session"]
#[allow(clippy::too_many_lines)] // One scripted GPU or window scenario.
fn window_probe_creates_the_adapter_and_serves_the_tree() {
    use bevy_ecs::world::World;
    use engine_project::Camera2D;
    use std::time::{Duration, Instant};
    use winit::{
        application::ApplicationHandler,
        dpi::PhysicalSize,
        event_loop::{ControlFlow, EventLoop},
        platform::windows::EventLoopBuilderExtWindows,
        window::WindowId,
    };

    struct Probe {
        window: Option<Window>,
        bridge: Option<AccessBridge>,
        world: World,
        roots: Vec<(String, UiRoot)>,
        started: Instant,
        duration: Duration,
        connected: bool,
        log: Vec<String>,
    }
    impl ApplicationHandler for Probe {
        fn resumed(&mut self, event_loop: &ActiveEventLoop) {
            let window = event_loop
                .create_window(
                    Window::default_attributes()
                        .with_title("engine-a11y-probe")
                        .with_inner_size(PhysicalSize::new(640, 360))
                        .with_visible(false),
                )
                .unwrap();
            self.bridge = Some(AccessBridge::new(event_loop, &window));
            window.set_visible(true);
            self.window = Some(window);
            self.started = Instant::now();
        }
        fn window_event(&mut self, event_loop: &ActiveEventLoop, _: WindowId, event: WindowEvent) {
            if let (Some(bridge), Some(window)) = (&mut self.bridge, &self.window) {
                bridge.handle(window, &event);
            }
            if matches!(event, WindowEvent::CloseRequested) {
                event_loop.exit();
            }
        }
        fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
            let Some(window) = &self.window else { return };
            let size = window.inner_size();
            let camera = CameraView::new(&Camera2D::default(), size.width, size.height).unwrap();
            let events = self
                .world
                .resource_mut::<GameUi>()
                .tick(&mut self.roots, [320, 180], &ActionFrame::default())
                .unwrap();
            for event in events {
                self.log
                    .push(format!("{} {} {}", event.name, event.node, event.value));
            }
            if let Some(bridge) = &mut self.bridge {
                bridge.sync(&mut self.world, &camera, "engine-a11y-probe");
                self.connected |= bridge.connected;
            }
            if self.started.elapsed() > self.duration {
                event_loop.exit();
            } else {
                event_loop.set_control_flow(ControlFlow::WaitUntil(
                    Instant::now() + Duration::from_millis(30),
                ));
            }
        }
    }

    let seconds: u64 = std::env::var("ENGINE_A11Y_PROBE_SECS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(5);
    let mut world = World::new();
    world.insert_resource(GameUi::default());
    world.insert_resource(AccessibilityControl::default());
    let mut probe = Probe {
        window: None,
        bridge: None,
        world,
        roots: vec![("hud".to_string(), root())],
        started: Instant::now(),
        duration: Duration::from_secs(seconds),
        connected: false,
        log: vec![],
    };
    let event_loop = EventLoop::builder().with_any_thread(true).build().unwrap();
    event_loop.run_app(&mut probe).unwrap();
    let status = probe
        .world
        .resource::<AccessibilityControl>()
        .bridge
        .clone();
    println!(
        "PROBE bridge status: {status:?}; assistive technology seen: {}",
        probe.connected
    );
    for line in &probe.log {
        println!("PROBE event: {line}");
    }
}
