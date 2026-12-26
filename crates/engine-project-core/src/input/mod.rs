//! Stable binding tokens are independent of native window or gamepad integer codes.
use crate::{Error, Result};
use bevy_ecs::prelude::Resource;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
mod bindings;
mod devices;
mod mapper;
mod sources;
mod xr;

pub use bindings::*;
pub use devices::*;
pub use mapper::*;
pub use sources::*;
pub use xr::*;

/// Action name to the binding tokens that drive it.
pub type BindingMap = BTreeMap<String, Vec<String>>;

/// A pointer sample in the 3D camera's output viewport, in physical pixels.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq)]
pub struct ViewportPointer {
    /// Unclamped `[x, y]` from the top left, with y increasing downwards.
    pub position: [f32; 2],
    /// Output `[width, height]` in physical pixels.
    pub size: [u32; 2],
}

/// The state of every input action for one tick.
#[derive(Clone, Debug, Serialize, Deserialize, Resource, PartialEq)]
#[serde(default)]
pub struct ActionFrame {
    /// Device or binding lifecycle cancellation, distinct from a normal release.
    pub cancelled: BTreeSet<String>,
    /// Actions that became held this tick.
    pub pressed: BTreeSet<String>,
    /// Actions currently held.
    pub held: BTreeSet<String>,
    /// Actions that stopped being held this tick.
    pub released: BTreeSet<String>,
    /// Analogue value of each action.
    pub values: BTreeMap<String, f32>,
    /// Pointer position in logical 2D pixels.
    pub pointer: [f32; 2],
    /// Desktop pointer for 3D picking, absent without a valid viewport sample.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pointer_3d: Option<ViewportPointer>,
    /// Scroll wheel movement this tick.
    pub wheel: [f32; 2],
    /// Whether the window has input focus.
    pub focused: bool,
}
impl Default for ActionFrame {
    fn default() -> Self {
        Self {
            cancelled: BTreeSet::new(),
            pressed: BTreeSet::new(),
            held: BTreeSet::new(),
            released: BTreeSet::new(),
            values: BTreeMap::new(),
            pointer: [0.0; 2],
            pointer_3d: None,
            wheel: [0.0; 2],
            focused: true,
        }
    }
}
impl ActionFrame {
    /// Whether `action` became held this tick.
    pub fn pressed(&self, action: &str) -> bool {
        self.pressed.contains(action)
    }
    /// Whether `action` is held.
    pub fn held(&self, action: &str) -> bool {
        self.held.contains(action)
    }
    /// Whether `action` was released this tick.
    pub fn released(&self, action: &str) -> bool {
        self.released.contains(action)
    }
    /// The analogue value of `action`, or `0.0`.
    pub fn value(&self, action: &str) -> f32 {
        self.values.get(action).copied().unwrap_or(0.0)
    }
}
/// The name scripts and native code use for [`ActionFrame`].
pub type InputSnapshot = ActionFrame;
/// Raw device state for one sample, fed to [`ActionMapper::sample`].
#[derive(Clone, Debug)]
pub struct RawInput {
    /// Binding tokens that are currently down.
    pub down: BTreeSet<String>,
    /// Gamepad axis values by axis name.
    pub axes: BTreeMap<String, f32>,
    /// Pointer position.
    pub pointer: [f32; 2],
    /// Scroll wheel movement.
    pub wheel: [f32; 2],
    /// Whether the window has input focus.
    pub focused: bool,
    /// Whether a gamepad is connected.
    pub gamepad_connected: bool,
}
impl Default for RawInput {
    fn default() -> Self {
        Self {
            down: BTreeSet::new(),
            axes: BTreeMap::new(),
            pointer: [0.0; 2],
            wheel: [0.0; 2],
            focused: true,
            gamepad_connected: false,
        }
    }
}
/// Injected actions are one-tick pulses. Physical holds remain held until release.
pub fn merge_input(
    physical: &ActionFrame,
    injected: &BTreeSet<String>,
    previous: &mut BTreeSet<String>,
) -> ActionFrame {
    let mut result = physical.clone();
    result.held.extend(injected.iter().cloned());
    result.pressed = result.held.difference(previous).cloned().collect();
    result.released = previous.difference(&result.held).cloned().collect();
    for name in injected {
        result.values.insert(name.clone(), 1.0);
    }
    *previous = result.held.clone();
    result
}
