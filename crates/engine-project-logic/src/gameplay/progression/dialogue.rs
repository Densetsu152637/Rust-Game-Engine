//! Conversations: the dialogue natives and the host the conversation graph runs against.
use super::{
    EVENT_DIALOGUE_CHOICES, EVENT_DIALOGUE_ENDED, EVENT_DIALOGUE_LINE, Outcome, Progression,
    ProgressionError, authored, inventory::inv_add, push, quests::start_quest_in, run, with_prog,
};
use bevy_ecs::prelude::*;
use engine_gameplay::{
    dialogue::{Conversation, DialogueError, DialogueHost, Output},
    quest::QuestState,
};
use serde_json::{Value, json};

struct WorldHost<'a> {
    world: &'a mut World,
    p: &'a mut Progression,
    player: Entity,
    npc: Entity,
}

impl DialogueHost for WorldHost<'_> {
    fn quest_state(&mut self, quest: &str) -> QuestState {
        self.p
            .quests
            .get(&self.player)
            .map_or(QuestState::Inactive, |s| s.log.state(quest))
    }
    fn has_item(&mut self, item: &str, count: u32) -> bool {
        self.p
            .inv
            .get(&self.player)
            .is_some_and(|s| s.container.has(item, count))
    }
    fn emit_event(&mut self, name: &str, payload: &Value) {
        push(self.p, name, Some(self.npc), self.player, payload.clone());
    }
    fn start_quest(&mut self, quest: &str) {
        let _ = start_quest_in(self.world, self.p, self.player, quest);
    }
    fn give_item(&mut self, item: &str, count: u32) {
        let _ = inv_add(self.world, self.p, self.player, item, count, 0);
    }
}

fn present(world: &World, p: &mut Progression, npc: Entity, player: Entity, output: &Output) {
    let who = json!({"npc":authored(world, npc),"player":authored(world, player)});
    let (name, mut payload) = match output {
        Output::Line {
            speaker,
            text,
            node,
        } => (
            EVENT_DIALOGUE_LINE,
            json!({"speaker":speaker,"text":text,"node":node}),
        ),
        Output::Choices {
            prompt,
            options,
            node,
        } => (
            EVENT_DIALOGUE_CHOICES,
            json!({"prompt":prompt,"options":options,"node":node}),
        ),
        Output::Ended { reason } => (EVENT_DIALOGUE_ENDED, json!({"reason":reason})),
        // An output kind this version does not publish.
        _ => {
            p.dropped_events += 1;
            return;
        }
    };
    for key in ["npc", "player"] {
        payload[key] = who[key].clone();
    }
    push(p, name, Some(npc), player, payload);
}

/// Runs one conversation call: takes the conversation out of the service so the host can
/// change inventories and quests, then puts it back (unless it ended).
pub(super) fn converse(
    world: &mut World,
    p: &mut Progression,
    npc: Entity,
    call: impl FnOnce(
        &mut Conversation,
        &mut dyn DialogueHost,
    ) -> std::result::Result<Output, DialogueError>,
) -> Outcome<Output> {
    let state = p
        .convs
        .get_mut(&npc)
        .ok_or(ProgressionError::NoConversation)?;
    let (player, mut conversation) = state
        .active
        .take()
        .ok_or(ProgressionError::NoConversation)?;
    let result = {
        let mut host = WorldHost {
            world,
            p,
            player,
            npc,
        };
        call(&mut conversation, &mut host)
    };
    let state = p
        .convs
        .get_mut(&npc)
        .ok_or(ProgressionError::NoConversation)?;
    match result {
        Ok(output) => {
            if !matches!(output, Output::Ended { .. }) {
                state.active = Some((player, conversation));
            }
            present(world, p, npc, player, &output);
            Ok(output)
        }
        Err(error) => {
            state.active = Some((player, conversation));
            Err(error.into())
        }
    }
}

pub(super) fn start_dialogue_in(
    world: &mut World,
    p: &mut Progression,
    npc: Entity,
    player: Entity,
) -> Outcome<Output> {
    let state = p
        .convs
        .get_mut(&npc)
        .ok_or(ProgressionError::NoConversation)?;
    state.active = Some((player, Conversation::new(state.dialogue.clone())));
    converse(world, p, npc, |c, host| c.begin(host))
}

/// Starts a conversation between `npc` (which carries the dialogue) and `player` (whose
/// quests and inventory it tests and changes). Replaces a conversation in progress.
///
/// # Errors
/// [`ProgressionError::Unavailable`] without a project runtime,
/// [`ProgressionError::NoConversation`] when `npc` is no dialogue participant, and
/// [`ProgressionError::Dialogue`] when the conversation cannot begin.
pub fn start_dialogue(world: &mut World, npc: Entity, player: Entity) -> Outcome<Output> {
    run(world, |w, p| start_dialogue_in(w, p, npc, player))
}

/// Continues after a line.
///
/// # Errors
/// [`ProgressionError::Unavailable`], [`ProgressionError::NoConversation`] when no
/// conversation is running, and [`ProgressionError::Dialogue`], for example when it is not
/// waiting on a line.
pub fn advance_dialogue(world: &mut World, npc: Entity) -> Outcome<Output> {
    run(world, |w, p| converse(w, p, npc, |c, host| c.advance(host)))
}

/// Picks an offered option.
///
/// # Errors
/// [`ProgressionError::Unavailable`], [`ProgressionError::NoConversation`] when no
/// conversation is running, and [`ProgressionError::Dialogue`] when it is not waiting on
/// a choice or the index was not offered.
pub fn select_choice(world: &mut World, npc: Entity, index: usize) -> Outcome<Output> {
    run(world, |w, p| {
        converse(w, p, npc, |c, host| c.select(index, host))
    })
}

/// Drops a conversation without running its end.
pub fn end_dialogue(world: &mut World, npc: Entity) -> bool {
    with_prog(world, |_, p| {
        p.convs
            .get_mut(&npc)
            .is_some_and(|s| s.active.take().is_some())
    })
    .unwrap_or(false)
}
