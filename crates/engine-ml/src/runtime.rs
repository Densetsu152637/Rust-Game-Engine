//! Bounded worker-thread inference with non-blocking submit and poll.
use crate::{MlError, Model, Result, Tensor};
use std::{
    collections::BTreeMap,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc,
    },
    thread::{self, JoinHandle},
};

/// Which execution backends exist in this build.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BackendStatus {
    /// `true`: the tract CPU backend is always available.
    pub cpu_available: bool,
    /// `false`: there is no GPU backend.
    pub gpu_available: bool,
    /// Why GPU inference is unavailable.
    pub gpu_reason: &'static str,
}
/// The execution backends of this build: CPU only.
#[must_use]
pub fn backend_status() -> BackendStatus {
    BackendStatus {
        cpu_available: true,
        gpu_available: false,
        gpu_reason: "GPU inference is not implemented; tract CPU is the only execution backend",
    }
}
/// Worker and capacity settings for [`InferenceRuntime::new`].
#[derive(Clone, Copy, Debug)]
pub struct RuntimeConfig {
    /// Worker threads, `1..=32` (default 1).
    pub workers: usize,
    /// Most outstanding jobs, including unpolled completions, `1..=1024` (default 16).
    pub max_jobs: usize,
}
impl Default for RuntimeConfig {
    fn default() -> Self {
        Self {
            workers: 1,
            max_jobs: 16,
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
/// Process-wide unique identifier, including across runtime replacement.
pub struct JobId(u64);
static NEXT_JOB_ID: AtomicU64 = AtomicU64::new(0);
fn fresh_job_id() -> Result<JobId> {
    next_job_id(&NEXT_JOB_ID)
}
/// Takes the next identifier from `counter`; fails once it would wrap.
fn next_job_id(counter: &AtomicU64) -> Result<JobId> {
    counter
        .try_update(Ordering::Relaxed, Ordering::Relaxed, |next| {
            next.checked_add(1)
        })
        .map(JobId)
        .map_err(|_| MlError::JobIdsExhausted)
}
/// The outcome of one submitted job, delivered once by [`InferenceRuntime::poll`].
#[derive(Debug)]
pub struct Completion {
    /// The job's identifier, as returned by [`InferenceRuntime::submit`].
    pub id: JobId,
    /// The outputs, or why the job failed or was cancelled.
    pub result: Result<Vec<Tensor>>,
}
struct Job {
    model: Arc<Model>,
    inputs: Vec<Tensor>,
    cancelled: Arc<AtomicBool>,
    result: mpsc::Sender<Result<Vec<Tensor>>>,
}
struct Pending {
    cancelled: Arc<AtomicBool>,
    result: mpsc::Receiver<Result<Vec<Tensor>>>,
}
/// Bounded outstanding jobs, including unpolled completions. Drop cancels queued jobs
/// and joins workers; a running tract call cannot be forcibly interrupted.
pub struct InferenceRuntime {
    sender: Option<mpsc::SyncSender<Job>>,
    workers: Vec<JoinHandle<()>>,
    jobs: BTreeMap<JobId, Pending>,
    max_jobs: usize,
}
/// Runs `inference`, turning a panic into [`MlError::InferencePanicked`].
fn run_guarded(inference: impl FnOnce() -> Result<Vec<Tensor>>) -> Result<Vec<Tensor>> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(inference))
        .unwrap_or(Err(MlError::InferencePanicked))
}
/// [`MlError::ThreadSpawn`] for a worker thread the OS refused to start.
fn spawn_error(error: std::io::Error) -> MlError {
    MlError::ThreadSpawn(error.to_string())
}
/// Receives jobs until the queue closes or its lock is poisoned.
fn worker_loop(receiver: &Mutex<mpsc::Receiver<Job>>) {
    loop {
        let job = match receiver.lock() {
            Ok(receiver) => receiver.recv(),
            Err(_) => return,
        };
        let Ok(job) = job else { return };
        let result = if job.cancelled.load(Ordering::Acquire) {
            Err(MlError::Cancelled)
        } else {
            run_guarded(|| job.model.run(&job.inputs))
        };
        let _ = job.result.send(result);
    }
}
impl InferenceRuntime {
    /// Starts `config.workers` worker threads named `engine-ml-<index>`.
    ///
    /// # Errors
    ///
    /// [`MlError::InvalidConfig`] when `workers` is outside `1..=32` or `max_jobs`
    /// outside `1..=1024`, and [`MlError::ThreadSpawn`] when a worker thread cannot be
    /// started (the threads already started are joined when the error drops the
    /// partial runtime).
    pub fn new(config: RuntimeConfig) -> Result<Self> {
        if !(1..=32).contains(&config.workers) || !(1..=1024).contains(&config.max_jobs) {
            return Err(MlError::InvalidConfig);
        }
        let (sender, receiver) = mpsc::sync_channel::<Job>(config.max_jobs);
        let receiver = Arc::new(Mutex::new(receiver));
        let mut runtime = Self {
            sender: Some(sender),
            workers: Vec::new(),
            jobs: BTreeMap::new(),
            max_jobs: config.max_jobs,
        };
        for index in 0..config.workers {
            let receiver = receiver.clone();
            let worker = thread::Builder::new()
                .name(format!("engine-ml-{index}"))
                .spawn(move || worker_loop(&receiver))
                .map_err(spawn_error)?;
            runtime.workers.push(worker);
        }
        Ok(runtime)
    }
    /// Queues `inputs` for `model` and returns the job's process-wide unique id.
    ///
    /// # Errors
    ///
    /// * [`MlError::QueueFull`] when `max_jobs` jobs are outstanding (poll first).
    /// * [`MlError::InputCount`] or [`MlError::InputMismatch`] when `inputs` do not match
    ///   the model.
    /// * [`MlError::JobIdsExhausted`] when the process has used every job id.
    /// * [`MlError::RuntimeClosed`] or [`MlError::QueueUnavailable`] when the worker
    ///   queue no longer accepts jobs.
    pub fn submit(&mut self, model: Arc<Model>, inputs: Vec<Tensor>) -> Result<JobId> {
        if self.jobs.len() >= self.max_jobs {
            return Err(MlError::QueueFull);
        }
        model.validate_inputs(&inputs)?;
        let id = fresh_job_id()?;
        let (result, receiver) = mpsc::channel();
        let cancelled = Arc::new(AtomicBool::new(false));
        let job = Job {
            model,
            inputs,
            cancelled: cancelled.clone(),
            result,
        };
        self.sender
            .as_ref()
            .ok_or(MlError::RuntimeClosed)?
            .try_send(job)
            .map_err(|_| MlError::QueueUnavailable)?;
        self.jobs.insert(
            id,
            Pending {
                cancelled,
                result: receiver,
            },
        );
        Ok(id)
    }
    /// Cancellation is idempotent until completion is polled. Capacity remains reserved
    /// until the worker acknowledges the job, including when inference is already running.
    ///
    /// # Errors
    ///
    /// [`MlError::UnknownJob`] when `id` was not submitted to this runtime or its
    /// completion was already polled.
    pub fn cancel(&mut self, id: JobId) -> Result<()> {
        let job = self.jobs.get(&id).ok_or(MlError::UnknownJob)?;
        job.cancelled.store(true, Ordering::Release);
        Ok(())
    }
    /// Returns one completion without waiting. Each job is delivered exactly once.
    pub fn poll(&mut self) -> Option<Completion> {
        let completed = self
            .jobs
            .iter()
            .find_map(|(id, job)| match job.result.try_recv() {
                Ok(result) => Some((*id, result)),
                Err(mpsc::TryRecvError::Disconnected) => {
                    Some((*id, Err(MlError::WorkerDisconnected)))
                }
                Err(mpsc::TryRecvError::Empty) => None,
            });
        let (id, mut result) = completed?;
        let job = self.jobs.remove(&id)?;
        if job.cancelled.load(Ordering::Acquire) {
            result = Err(MlError::Cancelled);
        }
        Some(Completion { id, result })
    }
    /// Jobs submitted and not yet polled, including finished ones.
    pub fn outstanding(&self) -> usize {
        self.jobs.len()
    }
}
impl Drop for InferenceRuntime {
    fn drop(&mut self) {
        for job in self.jobs.values() {
            job.cancelled.store(true, Ordering::Release);
        }
        self.sender.take();
        for worker in self.workers.drain(..) {
            let _ = worker.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{LoadOptions, fixtures};

    fn model() -> Arc<Model> {
        Arc::new(Model::load(&fixtures::double_row(), LoadOptions::default()).unwrap())
    }
    fn input() -> Vec<Tensor> {
        vec![Tensor::row(&[1.0, 2.0, 3.0]).unwrap()]
    }
    /// A runtime without workers whose queue is `sender`.
    fn bare(sender: Option<mpsc::SyncSender<Job>>) -> InferenceRuntime {
        InferenceRuntime {
            sender,
            workers: Vec::new(),
            jobs: BTreeMap::new(),
            max_jobs: 4,
        }
    }

    #[test]
    fn job_ids_fail_instead_of_wrapping() {
        let counter = AtomicU64::new(u64::MAX - 1);
        assert_eq!(next_job_id(&counter), Ok(JobId(u64::MAX - 1)));
        assert_eq!(next_job_id(&counter), Err(MlError::JobIdsExhausted));
        assert_eq!(counter.load(Ordering::Relaxed), u64::MAX);
    }

    #[test]
    fn a_panicking_inference_becomes_an_error() {
        let result = run_guarded(|| panic!("tract bug"));
        assert!(matches!(result, Err(MlError::InferencePanicked)));
        assert!(run_guarded(|| Ok(Vec::new())).is_ok());
    }

    #[test]
    fn thread_spawn_failures_keep_the_os_reason() {
        let error = spawn_error(std::io::Error::other("no more threads"));
        assert!(matches!(error, MlError::ThreadSpawn(_)));
        assert_eq!(error.message(), "no more threads");
    }

    #[test]
    fn a_closed_runtime_rejects_jobs() {
        let mut runtime = bare(None);
        assert!(matches!(
            runtime.submit(model(), input()),
            Err(MlError::RuntimeClosed)
        ));
        assert_eq!(runtime.outstanding(), 0);
    }

    #[test]
    fn a_queue_without_workers_rejects_jobs() {
        let (sender, receiver) = mpsc::sync_channel(4);
        drop(receiver);
        let mut runtime = bare(Some(sender));
        assert!(matches!(
            runtime.submit(model(), input()),
            Err(MlError::QueueUnavailable)
        ));
        assert_eq!(runtime.outstanding(), 0);
    }

    #[test]
    fn a_job_dropped_by_its_worker_reports_disconnection() {
        let (sender, receiver) = mpsc::sync_channel(4);
        let mut runtime = bare(Some(sender));
        let id = runtime.submit(model(), input()).unwrap();
        assert!(runtime.poll().is_none());
        // Stand in for a worker that takes the job and exits without answering.
        drop(receiver.recv().unwrap());
        let done = runtime.poll().unwrap();
        assert_eq!(done.id, id);
        assert!(matches!(done.result, Err(MlError::WorkerDisconnected)));
        assert_eq!(runtime.outstanding(), 0);
    }
}
