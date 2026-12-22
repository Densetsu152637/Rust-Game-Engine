//! Deterministic event inputs for bounded runs. IDs resolve in the active scene
//! immediately before the requested zero-based tick, never during file parsing.
use crate::{Error, EventLimits, Result, runtime::RuntimeHost};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{fs::File, io::Read, path::Path};

/// Largest schedule in bytes of JSON.
pub const MAX_SCHEDULE_BYTES: usize = 1024 * 1024;
/// Most events one schedule or trace holds.
pub const MAX_SCHEDULE_EVENTS: usize = 4096;

/// An event to deliver at a given tick.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct ScheduledEvent {
    /// Zero-based tick of delivery.
    pub tick: u64,
    /// Event name.
    pub name: String,
    /// Stable ID of the source entity.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    /// Stable ID of the target entity.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
    /// JSON payload.
    #[serde(default)]
    pub payload: Value,
}
/// Ordered JSON array. Equal-tick entries retain their authored FIFO order.
/// Constructors reject out-of-order ticks rather than silently reordering input.
#[derive(Clone, Debug, Default, Serialize)]
#[serde(transparent)]
pub struct EventSchedule(Vec<ScheduledEvent>);
impl EventSchedule {
    /// A schedule of `events`.
    ///
    /// # Errors
    ///
    /// `event.schedule.invalid` when there are too many events (overall or in one tick), ticks
    /// decrease, a name or entity ID is invalid, or a size limit is exceeded.
    pub fn new(events: Vec<ScheduledEvent>) -> Result<Self> {
        if events.len() > MAX_SCHEDULE_EVENTS {
            return Err(invalid("Schedule exceeds 4096 events"));
        }
        let mut tick = None;
        let mut per_tick = 0;
        for event in &events {
            if tick.is_some_and(|previous| event.tick < previous) {
                return Err(invalid("Schedule ticks must be nondecreasing"));
            }
            if tick == Some(event.tick) {
                per_tick += 1;
            } else {
                per_tick = 1;
            }
            tick = Some(event.tick);
            if per_tick > EventLimits::default().queued {
                return Err(invalid("Schedule exceeds 1024 events in one tick"));
            }
            let valid = |name: &str, max| {
                !name.is_empty() && name.len() <= max && !name.chars().any(char::is_control)
            };
            if !valid(&event.name, 128)
                || [&event.source, &event.target]
                    .into_iter()
                    .flatten()
                    .any(|id| !valid(id, 256))
            {
                return Err(invalid("Invalid event name or stable entity ID"));
            }
            check_size(&event.payload, EventLimits::default().payload_bytes)?;
        }
        check_size(&events, MAX_SCHEDULE_BYTES)?;
        Ok(Self(events))
    }
    /// Parses a schedule from a JSON array.
    ///
    /// # Errors
    ///
    /// `event.schedule.invalid` above 1 MiB or as in [`Self::new`];
    /// `project.document.malformed` for bad JSON.
    pub fn from_json(bytes: &[u8]) -> Result<Self> {
        if bytes.len() > MAX_SCHEDULE_BYTES {
            return Err(invalid("Schedule exceeds 1 MiB"));
        }
        Self::new(serde_json::from_slice(bytes)?)
    }
    /// Reads a schedule file.
    ///
    /// # Errors
    ///
    /// `project.file.io` when the file cannot be read, and the errors of [`Self::from_json`].
    pub fn load(path: &Path) -> Result<Self> {
        let mut bytes = Vec::new();
        File::open(path)?
            .take(MAX_SCHEDULE_BYTES as u64 + 1)
            .read_to_end(&mut bytes)?;
        Self::from_json(&bytes).map_err(|error| error.at(path, "$"))
    }
    /// Checks that every event falls inside a run of `ticks` ticks.
    ///
    /// # Errors
    ///
    /// `event.schedule.invalid` when an event's tick is `ticks` or later.
    pub fn validate_run(&self, ticks: u64) -> Result<()> {
        if self.0.last().is_some_and(|event| event.tick >= ticks) {
            return Err(invalid("Scheduled event tick is outside bounded run"));
        }
        Ok(())
    }
    /// Whether there are no events.
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
    /// All events in order.
    pub fn entries(&self) -> &[ScheduledEvent] {
        &self.0
    }
    /// The events of `tick`, in authored order.
    pub fn at_tick(&self, tick: u64) -> &[ScheduledEvent] {
        let start = self.0.partition_point(|event| event.tick < tick);
        let end = self.0.partition_point(|event| event.tick <= tick);
        &self.0[start..end]
    }
}
fn invalid(message: &str) -> Error {
    Error::new("event.schedule.invalid", message)
}
fn check_size(value: &impl Serialize, limit: usize) -> Result<usize> {
    struct LimitWriter(usize);
    impl std::io::Write for LimitWriter {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            if bytes.len() > self.0 {
                return Err(std::io::Error::other("event JSON size limit exceeded"));
            }
            self.0 -= bytes.len();
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let mut writer = LimitWriter(limit);
    serde_json::to_writer(&mut writer, value)
        .map_err(|_| invalid("Event JSON size limit exceeded"))?;
    Ok(limit - writer.0)
}

/// Bounded chronological history of actual deliveries, including script/collision
/// events. After either cap is reached, collection stops but the saturating total
/// count continues. Serialized record bytes are capped at 1 MiB and 4096 records.
#[derive(Default, Serialize)]
pub struct EventTrace {
    /// Recorded deliveries, in order.
    pub events: Vec<ScheduledEvent>,
    /// Deliveries seen, including those past the caps (saturating).
    pub count: u64,
    /// Whether recording stopped at a cap.
    pub truncated: bool,
    #[serde(skip)]
    bytes: usize,
}
impl EventTrace {
    /// Appends the events the runtime delivered in `tick`.
    pub fn capture(&mut self, runtime: &impl RuntimeHost, tick: u64) {
        #[derive(Serialize)]
        struct Borrowed<'a> {
            tick: u64,
            #[serde(flatten)]
            event: &'a crate::events::EventRecord,
        }
        for event in crate::events::delivered_records(runtime.world()) {
            self.count = self.count.saturating_add(1);
            if self.truncated {
                continue;
            }
            if self.events.len() >= MAX_SCHEDULE_EVENTS {
                self.truncated = true;
                continue;
            }
            match check_size(
                &Borrowed { tick, event },
                MAX_SCHEDULE_BYTES.saturating_sub(self.bytes),
            ) {
                Ok(size) => {
                    self.bytes += size;
                    self.events.push(ScheduledEvent {
                        tick,
                        name: event.name.clone(),
                        source: event.source.clone(),
                        target: event.target.clone(),
                        payload: event.payload.clone(),
                    });
                }
                Err(_) => self.truncated = true,
            }
        }
    }
}
