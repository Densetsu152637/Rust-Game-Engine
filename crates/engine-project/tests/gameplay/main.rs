//! Gameplay services, scripting, events, input devices, XR and ML, one module per subject.

mod gameplay_abilities;
mod input_devices;
mod meta;
#[cfg(not(target_arch = "wasm32"))]
mod ml;
mod parity;
mod progression;
mod scheduled_events;
mod scripting;
#[cfg(feature = "text-scripting")]
mod text_scripting;
#[cfg(not(feature = "text-scripting"))]
mod text_scripting_off;
mod xr;
