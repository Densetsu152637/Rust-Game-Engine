//! One mailbox per reader. The main thread owns the priority queue and never waits for I/O.
use super::StreamingRuntime;
use crate::Scene;
use crate::rendering3d::{Camera3D, Projection3D};
use crate::runtime::ProjectResource;
use bevy_ecs::prelude::*;
use engine_streaming::{CellId, Grid, GridPlane};
use glam::DVec3;
use std::cmp::Reverse;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{SyncSender, sync_channel};
use std::sync::{Arc, OnceLock};

type Outcome = Result<Scene, String>;
type Task = Box<dyn FnOnce() + Send>;
const PARALLEL_READERS: usize = 4;

/// Each submission gets a fresh destination. Removing the job invalidates its weak sender,
/// including when the same cell or partition is immediately requested again.
#[derive(Default)]
pub(super) struct Job {
    submitted: bool,
    result: Arc<OnceLock<Outcome>>,
}

impl Job {
    pub(super) fn inline(scene: Outcome) -> Self {
        Self {
            submitted: true,
            result: Arc::new(OnceLock::from(scene)),
        }
    }

    fn task(&mut self, read: impl FnOnce() -> Outcome + Send + 'static) -> Task {
        self.submitted = true;
        let target = Arc::downgrade(&self.result);
        Box::new(move || {
            if target.strong_count() == 0 {
                return;
            }
            let scene = catch_unwind(AssertUnwindSafe(read))
                .unwrap_or_else(|_| Err("cell reader panicked".into()));
            if let Some(result) = target.upgrade() {
                let _ = result.set(scene);
            }
        })
    }

    pub(super) fn take(&mut self) -> Option<Outcome> {
        // Exclusive access also proves the worker has released this generation.
        Arc::get_mut(&mut self.result)?.take()
    }
}

struct Reader {
    busy: Arc<AtomicBool>,
    sender: SyncSender<Task>,
    handle: std::thread::JoinHandle<()>,
}

impl Reader {
    fn start() -> std::io::Result<Self> {
        let (sender, receiver) = sync_channel::<Task>(1);
        let busy = Arc::new(AtomicBool::new(false));
        let working = busy.clone();
        // Dropping the only sender wakes an idle reader. A read already inside load_scene
        // may finish, but has no world reference and cannot publish after cancellation.
        let handle = std::thread::Builder::new()
            .name("engine-streaming".into())
            .spawn(move || {
                while let Ok(task) = receiver.recv() {
                    task();
                    working.store(false, Ordering::Release);
                }
            })?;
        Ok(Self {
            busy,
            sender,
            handle,
        })
    }

    fn submit(&self, job: &mut Job, read: impl FnOnce() -> Outcome + Send + 'static) {
        self.busy.store(true, Ordering::Release);
        if self.sender.try_send(job.task(read)).is_err() {
            self.busy.store(false, Ordering::Release);
            *job = Job::inline(Err("cell reader unavailable".into()));
        }
    }
}

#[derive(Default)]
pub(super) struct Readers(Vec<Reader>);

impl Readers {
    /// Only explicit shutdown waits for outstanding reads. Normal ticks and partition
    /// teardown drop jobs without joining readers.
    pub(super) fn shutdown(self) -> crate::Result<()> {
        let mut result = Ok(());
        for reader in self.0 {
            drop(reader.sender);
            if reader.handle.join().is_err() {
                result = Err(crate::Error::new("streaming.shutdown", "reader panicked"));
            }
        }
        result
    }

    fn available(&mut self, limit: usize) -> std::io::Result<Option<&Reader>> {
        if let Some(index) = self
            .0
            .iter()
            .take(limit)
            .position(|reader| !reader.busy.load(Ordering::Acquire))
        {
            return Ok(self.0.get(index));
        }
        if self.0.len() >= limit {
            return Ok(None);
        }
        self.0.push(Reader::start()?);
        Ok(self.0.last())
    }
}

struct View {
    eye: DVec3,
    forward: DVec3,
    near: f64,
    far: f64,
}

impl View {
    // Conservative depth test. At pre-simulation there is no final viewport or occlusion
    // information. Infinite columns project without a depth bound for tilted cameras.
    fn reaches(&self, grid: &Grid, id: CellId) -> bool {
        let half = grid.cell_size() * 0.5;
        let mut center = DVec3::from_array(grid.origin(id.key)) + DVec3::splat(half);
        if grid.plane() == GridPlane::Xz {
            if self.forward.y != 0.0 {
                return true;
            }
            center.y = self.eye.y;
        }
        let depth = (center - self.eye).dot(self.forward);
        let extent = self.forward.abs().element_sum() * half;
        depth + extent >= self.near && depth - extent <= self.far
    }
}

fn views(world: &mut World) -> Vec<View> {
    let origin = DVec3::from_array(super::origin_of(world));
    world
        .query::<(Entity, &Camera3D)>()
        .iter(world)
        .filter(|(_, camera)| camera.active)
        .filter_map(|(entity, camera)| {
            let pose = crate::transforms::world_transform(world, entity).ok()?;
            let [x, y, z, _] = pose.matrix[2];
            let forward = -DVec3::from_array([x, y, z].map(f64::from)).try_normalize()?;
            let (near, far) = match &camera.projection {
                Projection3D::Perspective { near, far, .. }
                | Projection3D::Orthographic { near, far, .. } => (*near, *far),
            };
            Some(View {
                eye: origin + DVec3::from_array(pose.position().map(f64::from)),
                forward,
                near: f64::from(near),
                far: f64::from(far),
            })
        })
        .collect()
}

/// Re-rank pending work across partitions after every cancellation and source change.
pub(super) fn dispatch(world: &mut World, runtime: &mut StreamingRuntime) {
    let parallel = world.contains_resource::<super::super::ParallelStreaming>();
    let limit = if parallel { PARALLEL_READERS } else { 1 };
    let mut queue = Vec::new();
    let mut cameras = None;
    for (name, partition) in &runtime.partitions {
        for (id, job) in &partition.running {
            if job.submitted {
                continue;
            }
            let Some(rank) = partition.streamer.rank(*id) else {
                continue;
            };
            let visible = parallel
                && cameras
                    .get_or_insert_with(|| views(world))
                    .iter()
                    .any(|view| view.reaches(partition.streamer.grid(), *id));
            let order = (Reverse(rank.priority()), !visible, rank, *id);
            queue.push((order, name.clone()));
        }
    }
    queue.sort_unstable();
    for ((_, _, _, id), name) in queue {
        let Some(partition) = runtime.partitions.get_mut(&name) else {
            continue;
        };
        let Some(job) = partition.running.get_mut(&id) else {
            continue;
        };
        match runtime.readers.available(limit) {
            Ok(Some(reader)) => {
                let root = world.resource::<ProjectResource>().0.root.clone();
                let file = partition.cells[&id].file.clone();
                reader.submit(job, move || super::load::read_cell(&root, &file));
            }
            Ok(None) => break,
            Err(error) => {
                *job = Job::inline(Err(format!("could not start cell reader: {error}")));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc::channel;

    #[test]
    fn cancelled_before_pickup_skips_the_read_and_cannot_replace_a_retry() {
        let mut job = Job::default();
        let (started, observed) = channel();
        let stale = job.task(move || {
            started.send(()).unwrap();
            Err("stale".into())
        });
        job = Job::inline(Err("replacement".into()));
        stale();
        assert!(observed.try_recv().is_err());
        assert_eq!(job.take().unwrap().err().as_deref(), Some("replacement"));
    }

    #[test]
    fn shutdown_during_io_discards_the_result_and_exits() {
        let mut readers = Readers::default();
        let mut job = Job::default();
        let target = Arc::downgrade(&job.result);
        let (started, observed) = channel();
        let (resume, wait) = channel();
        let reader = readers.available(1).unwrap().unwrap();
        reader.submit(&mut job, move || {
            started.send(()).unwrap();
            wait.recv().unwrap();
            Err("stale".into())
        });
        observed.recv().unwrap();
        assert!(readers.available(1).unwrap().is_none());
        assert!(job.take().is_none());
        drop(job);
        resume.send(()).unwrap();
        readers.shutdown().unwrap();
        assert!(target.upgrade().is_none());
    }

    #[test]
    fn depth_priority_includes_straddling_cells_and_excludes_behind_camera() {
        let view = View {
            eye: DVec3::ZERO,
            forward: DVec3::NEG_Z,
            near: 0.1,
            far: 100.0,
        };
        let grid = Grid::new(64.0, GridPlane::Xz).unwrap();
        let mut id = CellId::default();
        assert!(!view.reaches(&grid, id));
        id.key.0[2] = -2;
        assert!(view.reaches(&grid, id));
        id.key.0[2] = -3;
        assert!(!view.reaches(&grid, id));
    }

    #[test]
    fn panic_becomes_a_cell_failure() {
        let mut job = Job::default();
        let task = job.task(|| panic!("failed read"));
        task();
        let error = job.take().unwrap().err().unwrap();
        assert_eq!(error, "cell reader panicked");
    }
}
