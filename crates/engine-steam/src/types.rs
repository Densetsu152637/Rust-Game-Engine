//! Plain data types shared by every backend.

use std::collections::BTreeMap;
use std::path::PathBuf;

use crate::error::UnavailableReason;

/// Steam application id.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct AppId(pub u32);

/// 64-bit SteamID.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct SteamId(pub u64);

/// The signed-in Steam user.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SteamUser {
    /// The user's SteamID.
    pub id: SteamId,
    /// Persona name.
    pub name: String,
}

/// Availability of Steam to the running game.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SteamStatus {
    /// Built without the `steam` feature.
    NotCompiled,
    /// Compiled in, but no Steam client is running.
    NotRunning,
    /// The client is running but initialisation failed.
    InitFailed(String),
    /// Steam is initialised.
    Ready {
        /// The running app.
        app_id: AppId,
        /// The signed-in user.
        user: SteamUser,
    },
}

impl SteamStatus {
    /// True when Steam calls can succeed.
    pub fn is_ready(&self) -> bool {
        matches!(self, Self::Ready { .. })
    }

    /// The unavailability reason, or `None` when ready.
    pub fn unavailable_reason(&self) -> Option<UnavailableReason> {
        match self {
            Self::NotCompiled => Some(UnavailableReason::NotCompiled),
            Self::NotRunning => Some(UnavailableReason::NotRunning),
            Self::InitFailed(why) => Some(UnavailableReason::InitFailed(why.clone())),
            Self::Ready { .. } => None,
        }
    }
}

/// An auth session ticket for identity proof to a peer or server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuthTicket {
    /// Backend handle used to cancel the ticket.
    pub handle: u32,
    /// Ticket bytes to send to the verifier.
    pub data: Vec<u8>,
}

/// A stat value.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum StatValue {
    /// An integer stat.
    Int(i32),
    /// A float stat.
    Float(f32),
}

/// Lobby identifier.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct LobbyId(pub u64);

/// Lobby visibility.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LobbyVisibility {
    /// Joinable by invitation only.
    Private,
    /// Joinable by friends and invitees.
    FriendsOnly,
    /// Listed and joinable by anyone.
    Public,
    /// Listed but not shown to friends.
    Invisible,
}

/// Filters for a lobby search.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LobbyFilter {
    /// Metadata keys that must equal the given values.
    pub string_equals: Vec<(String, String)>,
    /// Maximum results; `0` means the backend default.
    pub max_results: u32,
    /// Only lobbies with at least this many free slots (`0` ignores the slot count).
    pub open_slots: u32,
}

/// Snapshot of a lobby.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LobbyInfo {
    /// The lobby.
    pub id: LobbyId,
    /// Current owner.
    pub owner: SteamId,
    /// Current members.
    pub members: Vec<SteamId>,
    /// Member limit.
    pub max_members: u32,
    /// Metadata.
    pub data: BTreeMap<String, String>,
}

/// Workshop item identifier.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct WorkshopItemId(pub u64);

/// A Workshop item installed on disk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstalledItem {
    /// The item.
    pub id: WorkshopItemId,
    /// Install folder.
    pub path: PathBuf,
    /// Size on disk.
    pub size_bytes: u64,
    /// Install time in Unix seconds, as Steam reports it.
    pub timestamp: u32,
    /// Steam has a newer version waiting to be downloaded.
    pub needs_update: bool,
}

/// Steam Input controller handle.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ControllerId(pub u64);

/// A physical control Steam Input maps an action to (a Steam `EInputActionOrigin` value).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ActionOrigin(pub u32);

/// Whether an action is a button-like (digital) or stick/trigger-like (analog) action.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InputActionKind {
    /// A button-like action.
    Digital,
    /// A stick or trigger action.
    Analog,
}

/// State of a digital action on one controller.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DigitalActionState {
    /// Whether the action is held.
    pub down: bool,
    /// False when the action is not part of the controller's active action set.
    pub active: bool,
}

/// State of an analog action on one controller. Steam reports `y` positive up/forward.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct AnalogActionState {
    /// Horizontal value.
    pub x: f32,
    /// Vertical value.
    pub y: f32,
    /// False when the action is not part of the active action set.
    pub active: bool,
}

/// Display data for an action origin.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActionGlyph {
    /// The physical control.
    pub origin: ActionOrigin,
    /// Localised origin name such as "Button A".
    pub name: String,
    /// Path to a glyph image supplied by Steam (empty when Steam has none).
    pub glyph_path: String,
}

/// Events drained from Steam once per tick.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub enum SteamEvent {
    /// Availability changed.
    StatusChanged(SteamStatus),
    /// Steam asks the game to exit.
    ShutdownRequested,
    /// The overlay opened (`true`) or closed.
    OverlayToggled(bool),
    /// A user's persona (name, avatar, state) changed; the signed-in user only.
    PersonaChanged(SteamId),
    /// Connection to the Steam servers was gained (`true`) or lost (`false`).
    ConnectionChanged {
        /// Whether the Steam servers are reachable.
        connected: bool,
    },
    /// An achievement was unlocked, by name.
    AchievementUnlocked(String),
    /// The signed-in user stats and achievements arrived from Steam.
    StatsReceived,
    /// Stats were persisted.
    StatsStored,
    /// A save slot differs between local and cloud with the same version and time.
    CloudConflict {
        /// The slot.
        name: String,
    },
    /// A Steam Cloud sync of a save slot failed (the local save is unaffected).
    CloudSyncFailed {
        /// The slot.
        slot: String,
        /// The failure message.
        message: String,
    },
    /// A lobby was created.
    LobbyCreated(LobbyId),
    /// A lobby was joined.
    LobbyJoined(LobbyId),
    /// A user joined a lobby.
    LobbyMemberJoined {
        /// The lobby.
        lobby: LobbyId,
        /// The user.
        user: SteamId,
    },
    /// A user left a lobby.
    LobbyMemberLeft {
        /// The lobby.
        lobby: LobbyId,
        /// The user.
        user: SteamId,
    },
    /// A Workshop item is installed and up to date.
    WorkshopItemInstalled(WorkshopItemId),
    /// A controller appeared.
    ControllerConnected(ControllerId),
    /// A controller went away.
    ControllerDisconnected(ControllerId),
}
