//! The threads `engine-cpu` built or was started on, recorded at spawn so the
//! adaptive controller can reach them later: their pool, std id and [`OsThread`].

use crate::os_thread::OsThread;
use std::{
    cell::Cell,
    sync::{
        Arc, Mutex, OnceLock, PoisonError,
        atomic::{AtomicUsize, Ordering},
    },
    thread::ThreadId,
};

/// Which task pool a registered thread works for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PoolKind {
    /// `ComputeTaskPool`: the frame's parallel work.
    Compute,
    /// `AsyncComputeTaskPool`: background work.
    AsyncCompute,
    /// `IoTaskPool`: background IO.
    Io,
    /// The thread that ran start-up (the frame loop).
    Main,
}

impl PoolKind {
    /// The pool kind for a pool label used by `pools.rs`.
    pub(crate) fn from_label(label: &str) -> Self {
        match label {
            "async compute" => Self::AsyncCompute,
            "io" => Self::Io,
            _ => Self::Compute,
        }
    }

    /// IO and async compute: the background the controller measures.
    pub(crate) fn is_background(self) -> bool {
        matches!(self, Self::AsyncCompute | Self::Io)
    }
}

/// No ideal-CPU hint recorded yet.
pub(crate) const NO_HINT: usize = usize::MAX;

/// One registered thread.
pub(crate) struct Registered {
    pub(crate) kind: PoolKind,
    pub(crate) id: ThreadId,
    /// `None` when the OS gave no cross-thread identity (then it is never touched).
    pub(crate) os: Option<OsThread>,
    /// The last ideal CPU hinted to the OS ([`NO_HINT`]: none).
    pub(crate) hint: AtomicUsize,
}

/// A set of registered threads. The process-global pools use [`Registry::global`];
/// tests build their own around a private pool.
pub(crate) struct Registry {
    id: usize,
    threads: Mutex<Vec<Arc<Registered>>>,
}

static NEXT_REGISTRY: AtomicUsize = AtomicUsize::new(1);

thread_local! {
    /// The registry and pool the current thread was registered with.
    static MEMBERSHIP: Cell<Option<(usize, PoolKind)>> = const { Cell::new(None) };
}

impl Registry {
    pub(crate) fn new() -> Self {
        Self {
            id: NEXT_REGISTRY.fetch_add(1, Ordering::Relaxed),
            threads: Mutex::new(Vec::new()),
        }
    }

    /// The registry of the process-global task pools.
    pub(crate) fn global() -> &'static Self {
        static GLOBAL: OnceLock<Registry> = OnceLock::new();
        GLOBAL.get_or_init(Self::new)
    }

    /// Record the calling thread as a `kind` thread (once per thread and kind).
    pub(crate) fn register_current(&self, kind: PoolKind) {
        let id = std::thread::current().id();
        let mut threads = self.threads.lock().unwrap_or_else(PoisonError::into_inner);
        if threads
            .iter()
            .any(|thread| thread.id == id && thread.kind == kind)
        {
            return;
        }
        let os = OsThread::current()
            .map_err(|error| tracing::debug!("{kind:?} thread not reachable: {error}"))
            .ok();
        if kind != PoolKind::Main {
            MEMBERSHIP.with(|membership| membership.set(Some((self.id, kind))));
        }
        threads.push(Arc::new(Registered {
            kind,
            id,
            os,
            hint: AtomicUsize::new(NO_HINT),
        }));
    }

    /// Whether the calling thread is a `kind` worker of this registry.
    pub(crate) fn is_current(&self, kind: PoolKind) -> bool {
        MEMBERSHIP.with(Cell::get) == Some((self.id, kind))
    }

    /// The registered threads, in registration order.
    pub(crate) fn snapshot(&self) -> Vec<Arc<Registered>> {
        self.threads
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}
