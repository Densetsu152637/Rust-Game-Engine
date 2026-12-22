//! Typed errors for definition validation and for actor and registry changes.
//!
//! Every type displays the full problem as one line and converts into a `String` with that
//! text, so callers that carry messages keep working.
use crate::ability::ActorId;
use crate::ability::defs::{DOCUMENT_VERSION, MAX_ABILITIES, MAX_ATTRIBUTE_SETS, MAX_EFFECTS};
use crate::ability::{MAX_ACTORS, MAX_LOOSE_TAGS};
use crate::inventory::{MAX_EQUIPMENT_SLOTS, MAX_ITEMS, MAX_SLOTS};
use crate::quest::MAX_QUESTS;

/// Why a gameplay definition document was rejected.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum DefinitionError {
    /// The bytes are not a definition document.
    #[error(transparent)]
    Json(#[from] serde_json::Error),
    /// The document has a version other than [`DOCUMENT_VERSION`].
    #[error("gameplay definitions version must be {}", DOCUMENT_VERSION)]
    Version,
    /// Too many attribute sets, effects or abilities.
    #[error(
        "at most {} attribute sets, {} effects and {} abilities",
        MAX_ATTRIBUTE_SETS,
        MAX_EFFECTS,
        MAX_ABILITIES
    )]
    TooMany,
    /// The item definitions are invalid.
    #[error(transparent)]
    Items(#[from] ItemError),
    /// An item equips an effect the document does not define.
    #[error("item {item}: unknown equip_effect {effect:?}")]
    UnknownEquipEffect {
        /// Item id.
        item: String,
        /// The missing effect.
        effect: String,
    },
    /// The quest definitions are invalid.
    #[error(transparent)]
    Quests(#[from] QuestDefError),
    /// An attribute set is invalid.
    #[error("{reason}")]
    AttributeSet {
        /// Set name.
        name: String,
        /// The problem, naming the set.
        reason: String,
    },
    /// An attribute is invalid.
    #[error("{reason}")]
    Attribute {
        /// Attribute name.
        name: String,
        /// The problem, naming the attribute.
        reason: String,
    },
    /// An effect is invalid.
    #[error("{reason}")]
    Effect {
        /// Effect name.
        name: String,
        /// The problem, naming the effect.
        reason: String,
    },
    /// An ability is invalid.
    #[error("{reason}")]
    Ability {
        /// Ability name.
        name: String,
        /// The problem, naming the ability.
        reason: String,
    },
}

/// Why item definitions were rejected.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum ItemError {
    /// More than [`MAX_ITEMS`] definitions.
    #[error("more than {} items", MAX_ITEMS)]
    TooMany,
    /// One definition is invalid.
    #[error("{reason}")]
    Invalid {
        /// Item id.
        item: String,
        /// The problem, naming the item.
        reason: String,
    },
}

/// Why container limits are out of range.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum CapacityError {
    /// The slot count is 0 or above [`MAX_SLOTS`].
    #[error("slots must be 1..={}", MAX_SLOTS)]
    Slots,
    /// The weight limit is negative, too large or not finite.
    #[error("max_weight must be 0..=1e9")]
    MaxWeight,
}

/// Why an equipment set was rejected.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum EquipmentError {
    /// More than [`MAX_EQUIPMENT_SLOTS`] slots.
    #[error("more than {} equipment slots", MAX_EQUIPMENT_SLOTS)]
    TooManySlots,
    /// A slot name or tag is invalid, or the name is repeated.
    #[error("equipment slot {name:?} is invalid or repeated")]
    InvalidSlot {
        /// Slot name.
        name: String,
    },
}

/// Why quest definitions were rejected.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum QuestDefError {
    /// More than [`MAX_QUESTS`] quests.
    #[error("more than {} quests", MAX_QUESTS)]
    TooMany,
    /// A quest id is invalid or repeated.
    #[error("quest id {quest:?} is invalid or repeated")]
    InvalidId {
        /// Quest id.
        quest: String,
    },
    /// One quest is invalid.
    #[error("{reason}")]
    Invalid {
        /// Quest id.
        quest: String,
        /// The problem, naming the quest.
        reason: String,
    },
    /// The prerequisites of a quest lead back to it.
    #[error("quest {quest}: prerequisites form a cycle")]
    Cycle {
        /// Quest id.
        quest: String,
    },
}

/// Why an actor could not be added or changed. Nothing changed.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum ActorError {
    /// The id is taken.
    #[error("actor {actor} already exists")]
    AlreadyExists {
        /// The actor.
        actor: ActorId,
    },
    /// The system already holds [`MAX_ACTORS`] actors.
    #[error("at most {} actors", MAX_ACTORS)]
    TooManyActors,
    /// The initial state has more than [`MAX_LOOSE_TAGS`] tags.
    #[error("at most {} tags", MAX_LOOSE_TAGS)]
    TooManyTags,
    /// No attribute set has that name.
    #[error("unknown attribute set {name:?}")]
    UnknownSet {
        /// Set name.
        name: String,
    },
    /// The initial state names a set twice.
    #[error("attribute set {name:?} is listed twice")]
    DuplicateSet {
        /// Set name.
        name: String,
    },
    /// An initial value names an attribute outside the actor's sets.
    #[error("attribute {name:?} is not in the actor's sets")]
    UnknownAttribute {
        /// Attribute name.
        name: String,
    },
    /// An initial value is not finite.
    #[error("attribute {name:?} must be finite")]
    NonFiniteAttribute {
        /// Attribute name.
        name: String,
    },
    /// The ability does not exist, or its level is 0.
    #[error("unknown ability {name:?} or level 0")]
    UnknownAbility {
        /// Ability name.
        name: String,
    },
    /// The tag is not a valid tag.
    #[error("invalid tag {tag:?}")]
    InvalidTag {
        /// The tag.
        tag: String,
    },
    /// No actor has that id.
    #[error("unknown actor {actor}")]
    UnknownActor {
        /// The actor.
        actor: ActorId,
    },
    /// The actor already holds [`MAX_LOOSE_TAGS`] distinct loose tags.
    #[error("at most {} loose tags", MAX_LOOSE_TAGS)]
    TooManyLooseTags,
}

/// Why a native behaviour could not be registered.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum RegisterError {
    /// The name is empty or longer than 128 bytes.
    #[error("ability behaviour names are 1-128 characters")]
    NameLength,
    /// The name is taken.
    #[error("ability behaviour {name:?} is already registered")]
    Duplicate {
        /// The name.
        name: String,
    },
}

macro_rules! into_message {
    ($($error:ty),+) => {$(
        impl From<$error> for String {
            fn from(error: $error) -> Self {
                error.to_string()
            }
        }
    )+};
}

into_message!(
    DefinitionError,
    ItemError,
    CapacityError,
    EquipmentError,
    QuestDefError,
    ActorError,
    RegisterError
);
