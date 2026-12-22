//! The authored inventory, quest log and dialogue components.
#[doc(hidden)]
pub mod component;

pub use component::{
    DIALOGUE_PARTICIPANT, DialogueParticipantComponent, INVENTORY, InitialItem, InventoryComponent,
    QUEST_LOG, QuestLogComponent, descriptors, validate_scene,
};
