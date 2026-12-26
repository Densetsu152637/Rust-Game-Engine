//! Runtime scene decoding. The disk worker hands off bytes and never waits for compute.
use crate::{Scene, SceneEntity, schema};
use bevy_tasks::{AsyncComputeTaskPool, TaskPool, TaskPoolBuilder};
use engine_cpu::io::{IoError, Priority};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock, mpsc};

pub(super) type Outcome = Result<Scene, String>;
pub(super) const MAX_ENTITIES: usize = 65_536;
const SOURCE_LIMIT: u64 = 16 * 1024 * 1024;
pub(super) const READ_WINDOW: u64 = SOURCE_LIMIT + 1;

// Estimate densely packed JSON at one value per two input bytes (e.g. 0,).
// This is a charge for admission only. The schema decides which scenes are valid.
const DECODE_WINDOW: u64 = 2 * READ_WINDOW
    + MAX_ENTITIES as u64 * size_of::<SceneEntity>() as u64
    + (SOURCE_LIMIT / 2) * size_of::<serde_json::Value>() as u64;
const DECODE_LIMIT: u64 = 4 * DECODE_WINDOW;
static RESERVED: AtomicU64 = AtomicU64::new(0);

pub(super) struct Reservation(());

impl Reservation {
    pub(super) fn acquire(priority: Priority) -> Result<Self, IoError> {
        let limit = match priority {
            Priority::Urgent => DECODE_LIMIT,
            Priority::Background => DECODE_LIMIT - DECODE_WINDOW,
        };
        if RESERVED.fetch_add(DECODE_WINDOW, Ordering::Relaxed) >= limit {
            RESERVED.fetch_sub(DECODE_WINDOW, Ordering::Relaxed);
            return Err(IoError::Busy);
        }
        Ok(Self(()))
    }
}

impl Drop for Reservation {
    fn drop(&mut self) {
        RESERVED.fetch_sub(DECODE_WINDOW, Ordering::Relaxed);
    }
}

pub(super) struct Source {
    file: PathBuf,
    bytes: Vec<u8>,
}

impl Source {
    pub(super) fn read(root: &Path, file: PathBuf) -> Result<Self, String> {
        let path = crate::confined_file(root, &file).map_err(|error| error.to_string())?;
        let bytes = schema::read_bounded(&path, SOURCE_LIMIT).map_err(|error| error.to_string())?;
        Ok(Self { file, bytes })
    }

    pub(super) fn parse(self) -> Outcome {
        check_entity_count(&self.bytes)?;
        schema::parse_scene(&self.file, &self.bytes).map_err(|error| error.to_string())
    }
}

// A scene's entity list is an array directly below the root. Count separators
// before serde allocates its Vec. Leave grammar and semantic checks to serde.
fn check_entity_count(bytes: &[u8]) -> Result<(), String> {
    if bytes.len() <= MAX_ENTITIES {
        return Ok(());
    }
    let mut quoted = false;
    let mut escaped = false;
    let mut depth = 0usize;
    let mut entries = 0;
    for &byte in bytes {
        if quoted {
            quoted = escaped || byte != b'"';
            escaped = !escaped && byte == b'\\';
            continue;
        }
        match byte {
            b'"' => quoted = true,
            b'[' | b'{' => {
                depth += 1;
                if depth == 2 {
                    entries = usize::from(byte == b'[');
                }
            }
            b']' | b'}' => depth = depth.saturating_sub(1),
            b',' if depth == 2 && entries > 0 => {
                entries += 1;
                if entries > MAX_ENTITIES {
                    return Err("scene entity capacity exceeded".into());
                }
            }
            _ => {}
        }
    }
    Ok(())
}

fn compute_pool() -> Option<&'static TaskPool> {
    static EARLY: OnceLock<Option<TaskPool>> = OnceLock::new();
    if let Some(pool) = AsyncComputeTaskPool::try_get() {
        return Some(pool);
    }
    EARLY
        .get_or_init(|| {
            std::panic::catch_unwind(|| {
                TaskPoolBuilder::new()
                    .num_threads(1)
                    .thread_name("bootstrap scene decode".into())
                    .build()
            })
            .ok()
        })
        .as_ref()
}

pub(super) struct Pending {
    result: Arc<OnceLock<Outcome>>,
    _reservation: Arc<Reservation>,
}

impl Pending {
    pub(super) fn start(
        source: Source,
        reservation: Reservation,
        active: Arc<mpsc::SyncSender<()>>,
    ) -> Result<Self, String> {
        let pool = compute_pool().ok_or("scene decoder unavailable")?;
        let result = Arc::new(OnceLock::new());
        let target = Arc::downgrade(&result);
        let reservation = Arc::new(reservation);
        let charge = reservation.clone();
        pool.spawn(async move {
            let _active = active;
            let _charge = charge;
            if target.strong_count() != 0 {
                let scene = std::panic::catch_unwind(|| source.parse())
                    .unwrap_or_else(|_| Err("scene decoder panicked".into()));
                if let Some(destination) = target.upgrade() {
                    let _ = destination.set(scene);
                }
            }
        })
        .detach();
        Ok(Self {
            result,
            _reservation: reservation,
        })
    }

    pub(super) fn take(&mut self) -> Option<Outcome> {
        let result = Arc::get_mut(&mut self.result)?;
        Some(
            result
                .take()
                .unwrap_or_else(|| Err("scene decoder stopped".into())),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn near_limit_document_ignores_quoted_delimiters_and_keeps_validation() {
        let mut bytes = br#"{"schema":1,"scene_id":"a[\",b","entities":[]}"#.to_vec();
        bytes.resize(SOURCE_LIMIT as usize, b' ');
        let source = Source {
            file: "valid.json".into(),
            bytes,
        };
        let (sender, receiver) = mpsc::sync_channel(1);
        let reservation = Reservation::acquire(Priority::Urgent).unwrap();
        let mut pending = Pending::start(source, reservation, Arc::new(sender)).unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        let scene = loop {
            if let Some(result) = pending.take() {
                break result.unwrap();
            }
            assert!(std::time::Instant::now() < deadline);
            std::thread::yield_now();
        };
        assert_eq!(
            receiver.recv_timeout(std::time::Duration::from_secs(5)),
            Err(mpsc::RecvTimeoutError::Disconnected)
        );
        assert_eq!(scene.source, Path::new("valid.json"));
        let invalid = Source {
            file: "invalid.json".into(),
            bytes: br#"{"schema":2,"scene_id":"a","entities":[]}"#.to_vec(),
        };
        assert!(invalid.parse().is_err());
    }

    #[test]
    fn over_limit_arrays_are_rejected_before_allocating_entities() {
        let mut data = String::from("{\"entities\":[{}");
        data.push_str(&",{}".repeat(MAX_ENTITIES - 1));
        assert!(check_entity_count(data.as_bytes()).is_ok());
        data.push_str(",{}]}");
        assert!(check_entity_count(data.as_bytes()).is_err());
    }

    #[test]
    fn dense_sprite_animation_matches_authoring() {
        let sprite = serde_json::json!({
            "id": "placeholder",
            "name": "sprite",
            "components": {
                "Transform": {"position": [0, 0, 0]},
                "SpriteRenderer": {
                    "texture": "atlas",
                    "frames": vec![[0, 0, 1, 1]; 4096]
                }
            }
        })
        .to_string();
        let mut document = String::from(r#"{"schema":1,"scene_id":"dense","entities":["#);
        for index in 0..210 {
            if index > 0 {
                document.push(',');
            }
            document.push_str(&sprite.replace("placeholder", &format!("sprite-{index}")));
        }
        document.push_str("]}");
        assert!(document.len() < 10 * 1024 * 1024);
        let source = Source {
            file: "dense.json".into(),
            bytes: document.into_bytes(),
        };
        let authored = schema::parse_scene(&source.file, &source.bytes).unwrap();
        assert_eq!(authored.entities.len(), 210);
        assert_eq!(source.parse().unwrap(), authored);
    }
}
