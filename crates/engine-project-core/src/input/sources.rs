//! Native peripheral contracts. Samples are complete state, never unbounded event queues.
use super::*;

/// Most input sources that may be registered.
pub const MAX_INPUT_DEVICES: usize = 32;
/// Most controls one device may declare.
pub const MAX_DEVICE_CONTROLS: usize = 128;

/// What kind of value a device control reports.
#[non_exhaustive]
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum ControlKind {
    /// An on/off control, on above 0.5.
    Button,
    /// A signed analogue axis.
    Axis {
        /// Magnitude up to which the axis reads zero, in `[0, 1)`.
        deadzone: f32,
    },
}
impl ControlKind {
    pub(super) fn normalized(&self, value: f32) -> f32 {
        match self {
            Self::Button => {
                if value > 0.5 {
                    1.0
                } else {
                    0.0
                }
            }
            Self::Axis { deadzone } => {
                value.signum() * ((value.abs() - deadzone) / (1.0 - deadzone)).clamp(0.0, 1.0)
            }
        }
    }
}
/// The static description of an input device.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct DeviceDescriptor {
    /// Stable application-selected ID; reconnecting hardware retains this ID.
    pub id: String,
    /// Human-readable name.
    pub label: String,
    /// Controls by name.
    pub controls: BTreeMap<String, ControlKind>,
}
pub(super) fn valid_name(name: &str) -> bool {
    !name.is_empty() && name.len() <= 256 && !name.chars().any(char::is_control)
}
impl DeviceDescriptor {
    pub(super) fn validate(&self) -> Result<()> {
        if !valid_name(&self.id)
            || !valid_name(&self.label)
            || self.controls.is_empty()
            || self.controls.len() > MAX_DEVICE_CONTROLS
        {
            return Err(Error::new(
                "input.device.invalid",
                "Device requires bounded names and 1..128 controls",
            ));
        }
        for (name, kind) in &self.controls {
            if !valid_name(name)
                || matches!(kind, ControlKind::Axis { deadzone } if !deadzone.is_finite() || !(0.0..1.0).contains(deadzone))
            {
                return Err(Error::new(
                    "input.control.invalid",
                    "Control requires bounded name and finite deadzone in [0,1)",
                ));
            }
        }
        Ok(())
    }
}

/// The complete state of a device at one poll.
#[derive(Clone, Debug, Default)]
pub struct DeviceSample {
    connected: bool,
    values: BTreeMap<String, f32>,
}
impl DeviceSample {
    /// An empty sample of a connected device.
    #[must_use]
    pub fn connected() -> Self {
        Self {
            connected: true,
            ..Default::default()
        }
    }
    /// A sample of a disconnected device.
    #[must_use]
    pub fn disconnected() -> Self {
        Self::default()
    }
    /// Values are signed [-1,1]; omitted controls are neutral. Nonfinite input is rejected.
    ///
    /// # Errors
    ///
    /// `input.sample.invalid` for a non-finite value, a bad control name or more than 128
    /// controls.
    pub fn set(&mut self, control: impl Into<String>, value: f32) -> Result<()> {
        let control = control.into();
        if !valid_name(&control)
            || !value.is_finite()
            || (!self.values.contains_key(&control) && self.values.len() >= MAX_DEVICE_CONTROLS)
        {
            return Err(Error::new(
                "input.sample.invalid",
                "Sample requires finite values and at most 128 bounded control names",
            ));
        }
        self.values.insert(control, value.clamp(-1.0, 1.0));
        Ok(())
    }
    pub(super) fn validate(&self, descriptor: &DeviceDescriptor) -> Result<()> {
        if self
            .values
            .keys()
            .any(|name| !descriptor.controls.contains_key(name))
        {
            return Err(Error::new(
                "input.control.unknown",
                "Sample contains an undeclared control",
            ));
        }
        Ok(())
    }
    pub(super) fn into_parts(self) -> (bool, BTreeMap<String, f32>) {
        (self.connected, self.values)
    }
}

/// A native adapter is polled once per Runtime tick, including headless ticks.
/// Implementations must be nonblocking. The engine bounds samples, not time spent
/// inside native driver code. Returned failures disconnect that source for the tick
/// and remain visible in InputDevices::snapshot; native panics are not caught.
pub trait InputSource: Send + Sync + 'static {
    /// The device's description, read once at registration.
    fn descriptor(&self) -> DeviceDescriptor;
    /// Reads the current state of the device.
    ///
    /// # Errors
    ///
    /// Any adapter failure; the source then reads as disconnected for the tick.
    fn poll(&mut self) -> Result<DeviceSample>;
}

/// Which sign of a control's value drives an action.
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum AxisDirection {
    /// Positive values.
    #[default]
    Positive,
    /// Negative values; not valid for buttons.
    Negative,
}
/// Binds one device control to an action.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ControlBinding {
    /// Device ID.
    pub device: String,
    /// Control name on that device.
    pub control: String,
    /// Which sign of the control's value counts.
    #[serde(default)]
    pub direction: AxisDirection,
}
/// Action name to the device controls that drive it.
pub type DeviceBindings = BTreeMap<String, Vec<ControlBinding>>;
/// How a held control drives its action.
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ActionBehavior {
    /// Held while the control is held.
    #[default]
    Hold,
    /// Each press toggles the action.
    Toggle,
}

/// A registered device and its last poll result.
#[derive(Clone, Debug, Serialize)]
pub struct DeviceStatus {
    /// The device's description.
    pub descriptor: DeviceDescriptor,
    /// Whether the last poll reported it connected.
    pub connected: bool,
    /// Why the last poll failed, if it did.
    pub error: Option<String>,
}
/// A read-only view of the registered devices and their mappings.
#[derive(Clone, Debug, Serialize)]
pub struct InputDevicesSnapshot {
    /// The registered devices.
    pub devices: Vec<DeviceStatus>,
    /// The device bindings.
    pub bindings: DeviceBindings,
    /// Actions with a non-default behaviour.
    pub behaviors: BTreeMap<String, ActionBehavior>,
}
