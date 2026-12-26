//! Polled gamepad state.

use crate::error::{Error, Result};
use bevy_ecs::prelude::Resource;
use engine_project::input::RawInput;
use std::collections::BTreeSet;

/// Windowed game resource with controller slots local to the current session.
#[derive(Default, Resource)]
pub struct Controllers {
    connected: Vec<(usize, String)>,
    active: Option<usize>,
    requested: Option<usize>,
    blocked: BTreeSet<String>,
}

impl Controllers {
    /// Connected slot IDs and display names from the latest input poll.
    pub fn connected(&self) -> &[(usize, String)] {
        &self.connected
    }

    /// Slot supplying input, including during a one-tick switch boundary.
    pub fn active(&self) -> Option<usize> {
        self.active
    }

    /// Queue a selection for the next tick. Returns false for an unknown slot.
    #[must_use]
    pub fn select(&mut self, slot: usize) -> bool {
        if !self.contains(slot) {
            return false;
        }
        self.requested = Some(slot);
        true
    }

    fn contains(&self, slot: usize) -> bool {
        self.connected.iter().any(|(id, _)| *id == slot)
    }

    fn update(&mut self, lost: bool, raw: &mut RawInput) {
        let previous = self.active;
        self.active = self
            .requested
            .take()
            .filter(|slot| self.contains(*slot))
            .or_else(|| previous.filter(|slot| self.contains(*slot)))
            .or_else(|| self.connected.first().map(|(slot, _)| *slot));
        raw.down.retain(|k| !k.starts_with("Gamepad:"));
        raw.axes.clear();
        raw.gamepad_connected = !lost && stable_selection(previous, self.active);
    }

    // Also hide held buttons from raw remapping capture, which bypasses ActionMapper.
    fn filter_buttons(&mut self, raw: &mut RawInput, newly_connected: bool) {
        if newly_connected {
            self.blocked = raw
                .down
                .iter()
                .filter(|token| token.starts_with("Gamepad:"))
                .cloned()
                .collect();
        }
        self.blocked.retain(|token| raw.down.contains(token));
        raw.down.retain(|token| !self.blocked.contains(token));
    }
}

fn stable_selection<T: PartialEq>(previous: Option<T>, selected: Option<T>) -> bool {
    selected.is_some() && (previous.is_none() || previous == selected)
}

pub(crate) struct Gamepads {
    gilrs: gilrs::Gilrs,
    initialized: bool,
}
impl Gamepads {
    /// Open the platform's gamepad backend.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Invalid`] if the gamepad backend fails to initialize.
    pub fn new() -> Result<Self> {
        Ok(Self {
            gilrs: gilrs::Gilrs::new()
                .map_err(|e| Error::Invalid(format!("gamepad initialization: {e}")))?,
            initialized: false,
        })
    }
    /// Poll pending gamepad events and write the active controller's state into `raw`.
    pub fn sample(&mut self, raw: &mut RawInput, controllers: &mut Controllers) {
        let mut refresh = !self.initialized;
        let mut lost = false;
        while let Some(event) = self.gilrs.next_event() {
            match event.event {
                gilrs::EventType::Disconnected => {
                    // The same slot may already be reconnected by the end of this poll.
                    lost |= controllers.active == Some(usize::from(event.id));
                    refresh = true;
                }
                gilrs::EventType::Connected => refresh = true,
                _ => {}
            }
        }
        if refresh {
            controllers.connected = self
                .gilrs
                .gamepads()
                .map(|(id, pad)| (usize::from(id), pad.name().to_owned()))
                .collect();
            self.initialized = true;
        }
        let was_connected = raw.gamepad_connected;
        controllers.update(lost, raw);
        if !raw.gamepad_connected {
            return;
        }
        let Some((_, pad)) = self
            .gilrs
            .gamepads()
            .find(|(id, _)| Some(usize::from(*id)) == controllers.active)
        else {
            raw.gamepad_connected = false;
            return;
        };
        read_pad(raw, pad);
        controllers.filter_buttons(raw, !was_connected);
    }
}

fn read_pad(raw: &mut RawInput, pad: gilrs::Gamepad<'_>) {
    for (button, name) in [
        (gilrs::Button::South, "A"),
        (gilrs::Button::East, "B"),
        (gilrs::Button::West, "X"),
        (gilrs::Button::North, "Y"),
        (gilrs::Button::LeftTrigger, "LeftBumper"),
        (gilrs::Button::RightTrigger, "RightBumper"),
        (gilrs::Button::LeftTrigger2, "LeftTrigger"),
        (gilrs::Button::RightTrigger2, "RightTrigger"),
        (gilrs::Button::Select, "Back"),
        (gilrs::Button::Start, "Start"),
        (gilrs::Button::Mode, "Guide"),
        (gilrs::Button::LeftThumb, "LeftThumb"),
        (gilrs::Button::RightThumb, "RightThumb"),
        (gilrs::Button::DPadUp, "DpadUp"),
        (gilrs::Button::DPadDown, "DpadDown"),
        (gilrs::Button::DPadLeft, "DpadLeft"),
        (gilrs::Button::DPadRight, "DpadRight"),
    ] {
        if pad.is_pressed(button) {
            raw.down.insert(format!("Gamepad:{name}"));
        }
    }
    for (axis, name) in [
        (gilrs::Axis::LeftStickX, "LeftX"),
        (gilrs::Axis::LeftStickY, "LeftY"),
        (gilrs::Axis::RightStickX, "RightX"),
        (gilrs::Axis::RightStickY, "RightY"),
    ] {
        raw.axes.insert(name.into(), pad.value(axis));
    }
    // The binding mapper treats triggers as analog axes, including digital
    // controllers whose trigger values only report zero and one.
    for (button, name) in [
        (gilrs::Button::LeftTrigger2, "LeftTrigger"),
        (gilrs::Button::RightTrigger2, "RightTrigger"),
    ] {
        raw.axes.insert(
            name.into(),
            pad.button_data(button).map_or(0.0, |data| data.value()),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use engine_project::input::{ActionBehavior, ActionMapper, InputDevices};
    use std::collections::BTreeMap;

    fn poll(controllers: &mut Controllers, raw: &mut RawInput, lost: bool, held: bool) {
        let connected = raw.gamepad_connected;
        controllers.update(lost, raw);
        if raw.gamepad_connected {
            if held {
                raw.down.insert("Gamepad:A".into());
            }
            controllers.filter_buttons(raw, !connected);
        }
    }

    #[test]
    fn manual_selection_unplug_and_same_slot_reconnect_require_release() {
        let mut controllers = Controllers {
            connected: vec![(1, "Pad".into()), (3, "Pad".into())],
            ..Default::default()
        };
        let mut raw = RawInput::default();
        raw.down.insert("Key:W".into());
        poll(&mut controllers, &mut raw, false, false);
        assert_eq!(controllers.active(), Some(1));
        assert!(!controllers.select(2));
        assert!(controllers.select(3));
        poll(&mut controllers, &mut raw, false, true);
        assert!(!raw.gamepad_connected);
        assert_eq!(controllers.active(), Some(3));
        for _ in 0..2 {
            poll(&mut controllers, &mut raw, false, true);
            assert!(raw.gamepad_connected);
            assert!(!raw.down.contains("Gamepad:A"));
        }
        poll(&mut controllers, &mut raw, false, false);
        poll(&mut controllers, &mut raw, false, true);
        assert!(raw.down.contains("Gamepad:A"));

        poll(&mut controllers, &mut raw, true, true);
        assert!(!raw.gamepad_connected);
        poll(&mut controllers, &mut raw, false, true);
        assert!(!raw.down.contains("Gamepad:A"));

        controllers.connected.clear();
        poll(&mut controllers, &mut raw, true, false);
        assert_eq!(controllers.active(), None);
        controllers.connected.push((1, "Pad".into()));
        poll(&mut controllers, &mut raw, false, true);
        assert_eq!(controllers.active(), Some(1));
        assert!(!raw.down.contains("Gamepad:A"));
        assert!(raw.down.contains("Key:W"));
    }

    #[test]
    fn selected_controller_replacement_cancels_and_quarantines_until_neutral() {
        let mut mapper =
            ActionMapper::new(BTreeMap::from([("jump".into(), vec!["Gamepad:A".into()])])).unwrap();
        let mut devices = InputDevices::default();
        devices
            .set_behavior("jump", ActionBehavior::Toggle)
            .unwrap();
        let mut raw = RawInput {
            gamepad_connected: stable_selection(None, Some(1_u32)),
            ..Default::default()
        };
        devices.poll_and_merge(mapper.sample(&raw));
        raw.down.insert("Gamepad:A".into());
        assert!(devices.poll_and_merge(mapper.sample(&raw)).pressed("jump"));
        // The replacement is already connected and held, but must not inherit the latch.
        raw.gamepad_connected = stable_selection(Some(1), Some(2));
        assert!(devices.poll_and_merge(mapper.sample(&raw)).released("jump"));
        raw.gamepad_connected = stable_selection(Some(2), Some(2));
        assert!(!devices.poll_and_merge(mapper.sample(&raw)).held("jump"));
        raw.down.clear();
        devices.poll_and_merge(mapper.sample(&raw));
        raw.down.insert("Gamepad:A".into());
        assert!(devices.poll_and_merge(mapper.sample(&raw)).pressed("jump"));
    }
}
