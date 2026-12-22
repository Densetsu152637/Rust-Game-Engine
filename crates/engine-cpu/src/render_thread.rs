//! Placement of the host's render thread: the second frame thread, on the same cores as
//! the main thread (`docs/threading.md`, Render thread).

use crate::{
    adaptive,
    pin::apply_pin,
    plan::Pin,
    registry::{PoolKind, Registry},
};
use std::sync::{Mutex, PoisonError};

/// The render-thread restriction of the last plan start-up resolved. A plain value behind
/// a lock that is only held to copy it in or out.
static PIN: Mutex<Option<Pin>> = Mutex::new(None);

/// Remember the restriction for the render thread the host starts later.
pub(crate) fn set_pin(pin: Option<Pin>) {
    *PIN.lock().unwrap_or_else(PoisonError::into_inner) = pin;
}

/// Keeps the calling thread registered as the render thread; dropping it (on that thread,
/// which the type cannot leave) ends the registration.
#[must_use = "dropping it ends the registration"]
#[derive(Debug)]
pub struct RenderThreadPlacement {
    /// Ties the guard to its thread: a raw pointer is not `Send`.
    _thread: std::marker::PhantomData<*const ()>,
}

impl Drop for RenderThreadPlacement {
    fn drop(&mut self) {
        Registry::global().unregister_current(PoolKind::Render);
    }
}

/// Make the calling thread the process's render thread: apply the restriction planned by
/// [`crate::start_up_with_render_thread`] and register it with the adaptive controller.
/// Without such a plan the thread stays unrestricted. A refused restriction is logged.
pub fn enter_render_thread() -> RenderThreadPlacement {
    Registry::global().register_current(PoolKind::Render);
    let pin = PIN.lock().unwrap_or_else(PoisonError::into_inner).clone();
    if let Some(pin) = pin.filter(|pin| *pin != Pin::Free) {
        match apply_pin(&pin) {
            Ok(mechanism) => tracing::info!("render thread {pin} via {mechanism:?}"),
            Err(error) => tracing::warn!("render thread not restricted: {error}"),
        }
    }
    adaptive::place_render_thread();
    RenderThreadPlacement {
        _thread: std::marker::PhantomData,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn listed() -> bool {
        let id = std::thread::current().id();
        Registry::global()
            .snapshot()
            .iter()
            .any(|thread| thread.kind == PoolKind::Render && thread.id == id)
    }

    #[test]
    fn the_guard_registers_its_thread_and_unregisters_it_on_drop() {
        // Its own thread: the registration is per thread, and one test may not see
        // another's.
        std::thread::spawn(|| {
            let placement = enter_render_thread();
            assert!(listed());
            drop(placement);
            assert!(!listed());
        })
        .join()
        .unwrap();
    }
}
