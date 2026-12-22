//! Captions and subtitles (`docs/accessibility.md#captions-and-subtitles`).
//!
//! * [`CaptionTrack`] is the `caption_track` asset: speakers and timed cues,
//!   loaded with bounds and typed `captions.*` errors ([`load_caption_track`]).
//!   [`import::import_captions`] converts WebVTT and SRT text into one.
//! * [`Captions`] is the runtime resource: play tracks at an offset, seek, stop,
//!   push ad-hoc cues, and read the cues active at the current time. The
//!   authored component is [`CaptionPlayer`] (`engine.CaptionPlayer`).
//! * The cues are presented as a generated `UiRoot` on [`CAPTION_LAYER`] by
//!   [`present`], which applies the player's caption preferences from
//!   `engine.AccessibilitySettings`.
pub(crate) mod component;
pub mod import;
mod player;
mod present;
pub(crate) mod track;

pub use component::{CAPTION_PLAYER_COMPONENT, CaptionPlayer, descriptor, validate_component};
pub use player::{
    ActiveCue, AdHocCue, CaptionClock, CaptionEvent, CaptionStyle, Captions, PlayOptions,
    PlaybackId, PlaybackInfo,
};
pub use present::{
    CAPTION_LAYER, CAPTION_ROOT_ID, CaptionSettings, build_root, cue_markup, visible,
};
pub(crate) use present::{register, tick};
pub use track::{
    CAPTION_TRACK_KIND, CaptionCategory, CaptionCue, CaptionSpeaker, CaptionTrack,
    MAX_CAPTION_CUES, MAX_CAPTION_FILE_BYTES, MAX_CAPTION_LINES, MAX_CAPTION_SPEAKERS,
    MAX_CAPTION_TEXT, MAX_CAPTION_TIME, load_caption_track, parse_caption_track,
};
use track::{invalid, validate_cue_text};
