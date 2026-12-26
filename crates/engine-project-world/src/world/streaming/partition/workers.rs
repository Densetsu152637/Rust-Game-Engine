//! Ranked cell requests share the process I/O pool. Each generation owns its result.
use super::StreamingRuntime;
use super::decode::{Outcome, Pending, READ_WINDOW, Reservation, Source};
use crate::rendering3d::{Camera3D, Projection3D};
use crate::runtime::ProjectResource;
use bevy_ecs::prelude::*;
use engine_cpu::io::{self, IoError, Priority};
use engine_streaming::{CellId, Grid, GridPlane};
use glam::DVec3;
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

const PARALLEL_READERS: usize = 4;

#[derive(Default)]
pub(super) enum Job {
    #[default]
    Pending,
    Running(io::Job<Result<Pending, String>>),
    Decoding(Pending),
    Ready(Box<Outcome>),
}

impl Job {
    pub(super) fn inline(scene: Outcome) -> Self {
        Self::Ready(Box::new(scene))
    }

    pub(super) fn collect(&mut self) {
        if matches!(self, Self::Running(_) | Self::Decoding(_))
            && let Some(outcome) = self.take()
        {
            *self = Self::inline(outcome);
        }
    }

    pub(super) fn take(&mut self) -> Option<Outcome> {
        match self {
            Self::Pending => None,
            Self::Running(task) => match task.try_take()? {
                Ok(Ok(pending)) => {
                    *self = Self::Decoding(pending);
                    self.take()
                }
                Ok(Err(error)) => Some(Err(error)),
                Err(error) => Some(Err(error.to_string())),
            },
            Self::Decoding(pending) => pending.take(),
            Self::Ready(_) => match std::mem::take(self) {
                Self::Ready(scene) => Some(*scene),
                _ => unreachable!(),
            },
        }
    }
}

/// Each outstanding operation holds one sender reference until it exits, even
/// if its partition has disappeared. No messages are sent on this channel.
pub(super) struct Readers {
    active: Arc<mpsc::SyncSender<()>>,
    drained: Mutex<mpsc::Receiver<()>>,
}

impl Default for Readers {
    fn default() -> Self {
        let (sender, receiver) = mpsc::sync_channel(1);
        Self {
            active: Arc::new(sender),
            drained: Mutex::new(receiver),
        }
    }
}

impl Readers {
    pub(super) fn shutdown(self) -> crate::Result<()> {
        drop(self.active);
        let receiver = self.drained.into_inner().unwrap_or_else(|e| e.into_inner());
        match receiver.recv_timeout(Duration::from_secs(5)) {
            Err(mpsc::RecvTimeoutError::Disconnected) => Ok(()),
            _ => Err(crate::Error::new(
                "streaming.shutdown",
                "reads still active",
            )),
        }
    }

    fn submit(
        &self,
        priority: Priority,
        read: impl FnOnce() -> Result<Source, String> + Send + 'static,
    ) -> Result<Job, IoError> {
        let reservation = Reservation::acquire(priority)?;
        let active = self.active.clone();
        io::try_submit(priority, READ_WINDOW, move || {
            Pending::start(read()?, reservation, active)
        })
        .map(Job::Running)
    }
}

pub(super) struct View {
    eye: DVec3,
    forward: DVec3,
    near: f64,
    far: f64,
}

impl View {
    #[cfg(test)]
    pub(super) fn looking_down_z() -> Self {
        Self {
            eye: DVec3::ZERO,
            forward: DVec3::NEG_Z,
            near: 0.1,
            far: 100.0,
        }
    }

    // Conservative depth test. At pre-simulation there is no final viewport or occlusion
    // information. Infinite columns project without a depth bound for tilted cameras.
    pub(super) fn reaches(&self, grid: &Grid, id: CellId) -> bool {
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

pub(super) fn views(world: &mut World) -> Vec<View> {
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
pub(super) fn dispatch(world: &World, runtime: &mut StreamingRuntime, cameras: &[View]) {
    let parallel = world.contains_resource::<super::super::ParallelStreaming>();
    let limit = if parallel { PARALLEL_READERS } else { 1 };
    let mut queue = Vec::new();
    for (name, partition) in &runtime.partitions {
        for (id, job) in &partition.running {
            if !matches!(job, Job::Pending) {
                continue;
            }
            let Some(rank) = partition.streamer.rank(*id) else {
                continue;
            };
            queue.push((rank, *id, name.clone()));
        }
    }
    queue.sort_unstable();
    for (rank, id, name) in queue {
        if Arc::strong_count(&runtime.readers.active) > limit {
            break;
        }
        let Some(partition) = runtime.partitions.get_mut(&name) else {
            continue;
        };
        let Some(job) = partition.running.get_mut(&id) else {
            continue;
        };
        let grid = partition.streamer.grid();
        let visible = cameras.is_empty() || cameras.iter().any(|camera| camera.reaches(grid, id));
        let priority = if visible || rank.priority() == i64::MAX {
            Priority::Urgent
        } else {
            Priority::Background
        };
        let root = world.resource::<ProjectResource>().0.root.clone();
        let file = partition.cells[&id].file.clone();
        let read = move || Source::read(&root, file.into());
        match runtime.readers.submit(priority, read) {
            Ok(task) => *job = task,
            Err(IoError::Busy) => continue,
            Err(error) => *job = Job::inline(Err(error.to_string())),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc::channel;

    #[test]
    fn shutdown_during_io_discards_the_result_and_exits() {
        let readers = Readers::default();
        let (started, observed) = channel();
        let (resume, wait) = channel();
        let mut job = readers
            .submit(Priority::Urgent, move || {
                started.send(()).unwrap();
                wait.recv().unwrap();
                Err("stale".into())
            })
            .unwrap();
        observed.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(job.take().is_none());
        job = Job::inline(Err("replacement".into()));
        resume.send(()).unwrap();
        readers.shutdown().unwrap();
        assert_eq!(job.take().unwrap().err().as_deref(), Some("replacement"));
    }

    #[test]
    fn depth_priority_includes_straddling_cells_and_excludes_behind_camera() {
        let view = View::looking_down_z();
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
        let readers = Readers::default();
        let mut job = readers
            .submit(Priority::Urgent, || panic!("failed read"))
            .unwrap();
        readers.shutdown().unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        loop {
            if let Some(scene) = job.take() {
                assert_eq!(scene.err(), Some(IoError::Panicked.to_string()));
                break;
            }
            assert!(std::time::Instant::now() < deadline);
            std::thread::yield_now();
        }
    }
}
