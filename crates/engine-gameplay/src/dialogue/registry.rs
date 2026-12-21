//! Node types of the `dialogue` graph kind.
use super::node;
use engine_graph::{NodeTypeDef, NodeTypeRegistry, ParamDef, ParamType, PortDef, PortType};
use serde_json::json;

/// Node types in kind order: the conversation structure, then the actions.
pub(super) fn registry() -> NodeTypeRegistry {
    with_action_nodes(with_conversation_nodes(NodeTypeRegistry::new()))
}

fn flow_in() -> PortDef {
    PortDef::input("parent", PortType::Flow).required()
}

fn next() -> PortDef {
    PortDef::output("next", PortType::Flow).required()
}

fn text(description: &str) -> ParamDef {
    ParamDef::new("text", ParamType::String)
        .required()
        .max_len(128)
        .describe(description)
}

/// `start`, `line`, `choice` and `option`.
fn with_conversation_nodes(registry: NodeTypeRegistry) -> NodeTypeRegistry {
    let option_type = PortType::Custom("dlg.option".to_owned());
    registry
        .with(
            NodeTypeDef::new(node::START, "root", "Entry of the conversation.")
                .root()
                .port(next()),
        )
        .with(
            NodeTypeDef::new(
                node::LINE,
                "flow",
                "A spoken line; the conversation waits for advance.",
            )
            .port(flow_in())
            .port(next())
            .param(
                ParamDef::new("speaker", ParamType::String)
                    .max_len(64)
                    .describe("Speaker id (a participant name or role)."),
            )
            .param(text("Localisation key of the line.")),
        )
        .with(
            NodeTypeDef::new(
                node::CHOICE,
                "flow",
                "Offers the options whose conditions hold; the conversation waits for select.",
            )
            .port(flow_in())
            .port(
                PortDef::output("options", option_type.clone())
                    .multiple()
                    .describe("Options in offering order."),
            )
            .param(
                ParamDef::new("prompt", ParamType::String)
                    .max_len(128)
                    .describe("Optional localisation key shown with the choices."),
            ),
        )
        .with(
            NodeTypeDef::new(
                node::OPTION,
                "option",
                "One choice. Hidden when a condition fails.",
            )
            .port(PortDef::input("owner", option_type).required())
            .port(next())
            .param(text("Localisation key of the option."))
            .param(
                ParamDef::new("conditions", ParamType::Json)
                    .describe("Array of {type: variable|quest|item, ...}; all must hold."),
            ),
        )
}

/// `set_variable`, `emit_event`, `start_quest`, `give_item`, `jump` and `end`.
fn with_action_nodes(registry: NodeTypeRegistry) -> NodeTypeRegistry {
    registry
        .with(
            NodeTypeDef::new(
                node::SET_VARIABLE,
                "flow",
                "Writes a constant to a dialogue variable.",
            )
            .port(flow_in())
            .port(next())
            .param(ParamDef::new("key", ParamType::Variable).required())
            .param(ParamDef::new("value", ParamType::Json).required()),
        )
        .with(
            NodeTypeDef::new(
                node::EMIT_EVENT,
                "flow",
                "Emits an engine event at the conversation owner.",
            )
            .port(flow_in())
            .port(next())
            .param(
                ParamDef::new("event", ParamType::String)
                    .required()
                    .max_len(128),
            )
            .param(ParamDef::new("payload", ParamType::Json).describe("Optional JSON object.")),
        )
        .with(
            NodeTypeDef::new(
                node::START_QUEST,
                "flow",
                "Starts a quest of the owner (ignored when it cannot start).",
            )
            .port(flow_in())
            .port(next())
            .param(
                ParamDef::new("quest", ParamType::String)
                    .required()
                    .max_len(64),
            ),
        )
        .with(
            NodeTypeDef::new(
                node::GIVE_ITEM,
                "flow",
                "Adds items to the owner's inventory (skipped when they do not fit).",
            )
            .port(flow_in())
            .port(next())
            .param(
                ParamDef::new("item", ParamType::String)
                    .required()
                    .max_len(64),
            )
            .param(
                ParamDef::new("count", ParamType::Int)
                    .range(1.0, 100_000.0)
                    .default_value(json!(1)),
            ),
        )
        .with(
            NodeTypeDef::new(
                node::JUMP,
                "flow",
                "Continues at another node (a line, choice or action) by id.",
            )
            .port(flow_in())
            .param(
                ParamDef::new("target", ParamType::String)
                    .required()
                    .max_len(64),
            ),
        )
        .with(
            NodeTypeDef::new(node::END, "flow", "Ends the conversation.")
                .port(flow_in())
                .param(
                    ParamDef::new("reason", ParamType::String)
                        .max_len(64)
                        .describe("Reported with dialogue.ended."),
                ),
        )
}
