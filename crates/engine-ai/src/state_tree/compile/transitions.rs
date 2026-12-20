//! Compiling transitions.
use super::{Builder, Target, TransitionDef, Trigger, params_of, st_codes};
use crate::behavior_tree::compile::{Params, valid_event_name};
use engine_graph::GraphDiagnostic;
use serde_json::Value;

impl Builder<'_> {
    pub(super) fn transition(&mut self, id: &str, owner: usize) -> Option<TransitionDef> {
        let node = self.index.node(id)?;
        let p = params_of(node)?;
        let parsed = self.try_transition(&p, owner);
        self.keep(parsed)
    }

    pub(super) fn try_transition(
        &mut self,
        p: &Params<'_>,
        owner: usize,
    ) -> Result<TransitionDef, GraphDiagnostic> {
        let trigger = match p.str("trigger")? {
            "on_succeeded" => Trigger::Succeeded,
            "on_failed" => Trigger::Failed,
            "on_tick" => Trigger::Tick,
            "on_event" => Trigger::Event,
            _ => Trigger::Completed,
        };
        let event = p.json("event").and_then(Value::as_str);
        match (trigger, event) {
            (Trigger::Event, None) => {
                return Err(GraphDiagnostic::new(
                    st_codes::TRIGGER_EVENT,
                    p.path("event"),
                    "on_event needs an event name",
                ));
            }
            (Trigger::Event, Some(name)) if !valid_event_name(name) => {
                return Err(GraphDiagnostic::new(
                    st_codes::EVENT_NAME,
                    p.path("event"),
                    "event names are 1-128 characters without control characters",
                ));
            }
            (Trigger::Event, Some(_)) => {}
            (_, Some(_)) => {
                return Err(GraphDiagnostic::new(
                    st_codes::TRIGGER_EVENT,
                    p.path("event"),
                    "an event name is only valid with on_event",
                ));
            }
            (_, None) => {}
        }
        let state_ref = p.json("state").and_then(Value::as_str).map(str::to_owned);
        let target_name = p.str("target")?;
        let target = match target_name {
            "state" => {
                if state_ref.is_none() {
                    return Err(GraphDiagnostic::new(
                        st_codes::TARGET_INVALID,
                        p.path("state"),
                        "target state needs the id of the state to go to",
                    ));
                }
                // Resolved once every state is known.
                Target::Parent
            }
            other => {
                if state_ref.is_some() {
                    return Err(GraphDiagnostic::new(
                        st_codes::TARGET_INVALID,
                        p.path("state"),
                        format!("a state id is only valid with target state, not {other:?}"),
                    ));
                }
                match other {
                    "parent" => Target::Parent,
                    "next_sibling" => Target::NextSibling,
                    "succeeded" => Target::Succeeded,
                    _ => Target::Failed,
                }
            }
        };
        if let Some(name) = event {
            self.trigger_events.insert(name.to_owned());
        }
        Ok(TransitionDef {
            id: p.id.to_owned(),
            owner,
            trigger,
            event: event.map(str::to_owned),
            target,
            state_ref,
            priority: p.u64("priority")? as u32,
            delay: p.f64("delay")?,
            variance: p.f64("delay_variance")?,
            conditions: self.conditions(p.id),
        })
    }
}
