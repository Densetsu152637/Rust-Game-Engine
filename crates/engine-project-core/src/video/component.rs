//! The authored `engine.VideoPlayer` component.
use crate::{ComponentDescriptor, Error, Result, rendering3d::valid_stream_name};
use bevy_ecs::prelude::Component;
use serde::{Deserialize, Serialize};

/// Component name of [`VideoPlayerComponent`].
pub const VIDEO_PLAYER_COMPONENT: &str = "engine.VideoPlayer";
/// `engine.VideoPlayer`: plays a video asset into a texture stream.
#[derive(Component, Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields, rename_all = "camelCase")]
pub struct VideoPlayerComponent {
    /// Video asset ID.
    pub asset: String,
    /// Name of the texture stream to write.
    pub stream: String,
    /// Caption asset ID; empty for none.
    pub captions: String,
    /// Start playing on spawn.
    pub autoplay: bool,
}
impl Default for VideoPlayerComponent {
    fn default() -> Self {
        Self {
            asset: String::new(),
            stream: "video".into(),
            captions: String::new(),
            autoplay: true,
        }
    }
}
impl VideoPlayerComponent {
    /// Checks the stream name and asset IDs.
    ///
    /// # Errors
    /// Returns an error when one is invalid.
    pub fn validate(&self) -> Result<()> {
        if !valid_stream_name(&self.stream)
            || [&self.asset, &self.captions]
                .iter()
                .any(|s| s.len() > 256 || s.chars().any(char::is_control))
        {
            return Err(Error::new(
                "video.component",
                "Expected asset/caption IDs and a valid texture stream name",
            ));
        }
        Ok(())
    }
}
/// Component descriptor of [`VideoPlayerComponent`].
pub fn descriptor() -> ComponentDescriptor {
    ComponentDescriptor {
        name: VIDEO_PLAYER_COMPONENT.into(),
        version: 1,
        schema: serde_json::json!({"type":"object","additionalProperties":false,"properties":{"asset":{"type":"string","maxLength":256},"stream":{"type":"string","maxLength":64},"captions":{"type":"string","maxLength":256},"autoplay":{"type":"boolean"}}}),
        defaults: serde_json::json!({"asset":"","stream":"video","captions":"","autoplay":true}),
        requires: vec![],
        entity_references: vec![],
        data_only: false,
    }
}
