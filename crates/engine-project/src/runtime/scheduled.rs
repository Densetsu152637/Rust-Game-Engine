//! Scheduled event input and delivered event records of a [`Runtime`].
use super::Runtime;
use crate::{EngineEvent, Error, Result, emit_events, scheduled_events::EventSchedule};

impl Runtime {
    /// Enqueue one complete scheduled tick before calling `tick`. Resolution and
    /// capacity checks are atomic with respect to enqueueing. This is deterministic
    /// input to this runtime, not a protocol for controlling a separate live process.
    ///
    /// # Errors
    ///
    /// `event.schedule.entity_missing` for a source or target that is not in the active scene,
    /// `event.capacity` when the queue has no room for the tick's events, `event.invalid` for a
    /// bad name or an oversized payload. Nothing is queued on failure.
    ///
    /// # Panics
    ///
    /// When the host removed a resource the runtime keeps in its world (see [`Runtime`]).
    pub fn enqueue_scheduled_events(&mut self, schedule: &EventSchedule, tick: u64) -> Result<()> {
        let mut events = Vec::new();
        for entry in schedule.at_tick(tick) {
            let resolve = |id: &Option<String>| -> Result<_> {
                id.as_ref()
                    .map(|id| {
                        self.entity(id).ok_or_else(|| {
                            Error::new(
                                "event.schedule.entity_missing",
                                format!(
                                    "Tick {tick}: entity {id:?} is absent from the active scene"
                                ),
                            )
                        })
                    })
                    .transpose()
            };
            events.push(EngineEvent {
                name: entry.name.clone(),
                source: resolve(&entry.source)?,
                target: resolve(&entry.target)?,
                payload: entry.payload.clone(),
            });
        }
        emit_events(self.app_mut().world_mut(), events)
    }
}
impl Runtime {
    /// Stable-ID delivery records for the most recently executed tick. Borrowing
    /// avoids copying large payloads when a host's trace has already reached its cap.
    pub fn delivered_events(&self) -> &[crate::events::EventRecord] {
        crate::events::delivered_records(self.app().world())
    }
}
