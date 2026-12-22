//! Caption tracks, the authored `engine.CaptionPlayer` component and caption settings.
#[doc(hidden)]
pub mod component;
#[doc(hidden)]
pub mod track;

pub use component::{
    CAPTION_PLAYER_COMPONENT, CaptionPlayer, CaptionSettings, descriptor, validate_component,
};
pub use track::{
    CAPTION_TRACK_KIND, CaptionCategory, CaptionCue, CaptionSpeaker, CaptionTrack,
    MAX_CAPTION_CUES, MAX_CAPTION_FILE_BYTES, MAX_CAPTION_LINES, MAX_CAPTION_SPEAKERS,
    MAX_CAPTION_TEXT, MAX_CAPTION_TIME, load_caption_track, parse_caption_track,
};
