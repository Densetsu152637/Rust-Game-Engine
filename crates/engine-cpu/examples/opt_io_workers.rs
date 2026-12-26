//! Compare unreserved Bevy reads with bounded admission on the same two workers.
use bevy_tasks::{IoTaskPool, TaskPoolBuilder};
use engine_cpu::io::{Job, Priority, try_submit};
use engine_replay::{Conditions, Sample, Variant, compare};
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant, SystemTime};

const SEED: u64 = 37;
const VISIBLE: u64 = 4096;

struct Fixture(PathBuf);

impl Drop for Fixture {
    fn drop(&mut self) {
        if let Err(error) = fs::remove_file(&self.0) {
            eprintln!("fixture cleanup failed: {error}");
        }
    }
}

fn fixture(bytes: u64) -> std::io::Result<Fixture> {
    let stamp = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map_err(std::io::Error::other)?
        .as_nanos();
    let path = std::env::temp_dir().join(format!("disk-{}-{stamp}", std::process::id()));
    let mut file = File::create_new(&path)?;
    let fixture = Fixture(path);
    let data: Vec<_> = (0..bytes).map(|i| (i * SEED) as u8).collect();
    file.write_all(&data)?;
    file.sync_all()?;
    Ok(fixture)
}

fn read(path: &Path, bytes: u64) -> u64 {
    let mut data = vec![0; bytes as usize];
    File::open(path).unwrap().read_exact(&mut data).unwrap();
    data.into_iter().map(u64::from).sum()
}

fn baseline(path: Arc<Fixture>, bytes: u64) -> (u64, Duration) {
    let (send, receive) = mpsc::channel();
    for _ in 0..2 {
        let file = path.clone();
        let done = send.clone();
        IoTaskPool::get()
            .spawn(async move { done.send(read(&file.0, bytes)).unwrap() })
            .detach();
    }
    let (visible, ready) = mpsc::channel();
    let start = Instant::now();
    IoTaskPool::get()
        .spawn(async move {
            let delay = start.elapsed();
            visible.send((read(&path.0, VISIBLE), delay)).unwrap();
        })
        .detach();
    let (sum, delay) = ready.recv().unwrap();
    (
        sum + receive.recv().unwrap() + receive.recv().unwrap(),
        delay,
    )
}

fn finish<T>(mut task: Job<T>) -> T {
    loop {
        if let Some(result) = task.try_take() {
            return result.unwrap();
        }
        std::thread::yield_now();
    }
}

fn candidate(path: Arc<Fixture>, bytes: u64) -> (u64, Duration) {
    let file = path.clone();
    let bulk = try_submit(Priority::Background, bytes, move || {
        read(&file.0, bytes) + read(&file.0, bytes)
    })
    .unwrap();
    let start = Instant::now();
    let visible = try_submit(Priority::Urgent, VISIBLE, move || {
        let delay = start.elapsed();
        (read(&path.0, VISIBLE), delay)
    })
    .unwrap();
    let (sum, delay) = finish(visible);
    (sum + finish(bulk), delay)
}

fn main() -> Result<(), String> {
    let full = std::env::args().any(|arg| arg == "--full");
    let (bytes, frames) = if full { (8 << 20, 60) } else { (64 << 10, 5) };
    IoTaskPool::get_or_init(|| TaskPoolBuilder::new().num_threads(2).build());
    let mut conditions = Conditions::new("two bulk reads plus one visible", SEED, [0; 2], "none");
    conditions.device = std::env::var("REPLAY_CPU").ok();
    let delays = Arc::new(Mutex::new(Vec::new()));
    let report = compare(conditions, frames, |variant| {
        let file = Arc::new(fixture(bytes).expect("create replay file"));
        let delays = delays.clone();
        move |frame| {
            let (sum, delay) = match variant {
                Variant::Baseline => baseline(file.clone(), bytes),
                Variant::Candidate => candidate(file.clone(), bytes),
            };
            assert_eq!(sum, (bytes * 2 + VISIBLE) / 256 * 32640);
            delays
                .lock()
                .unwrap()
                .push((variant, frame, delay.as_nanos()));
            Sample {
                state: sum,
                work: Some(bytes * 2 + VISIBLE),
                ..Sample::default()
            }
        }
    })?;
    let output = serde_json::json!({
        "comparison": report,
        "urgent_start_ns_including_warmup": &*delays.lock().unwrap(),
    });
    println!("{output}");
    Ok(())
}
