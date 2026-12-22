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
    /// The host's render thread, the second frame thread.
    Render,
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
    /// There is one main thread and one render thread: registering a new one replaces the
    /// previous one (each `Runtime::start` registers the thread that started it).
    pub(crate) fn register_current(&self, kind: PoolKind) {
        let id = std::thread::current().id();
        let mut threads = self.threads.lock().unwrap_or_else(PoisonError::into_inner);
        let frame_thread = matches!(kind, PoolKind::Main | PoolKind::Render);
        if frame_thread {
            threads.retain(|thread| thread.kind != kind || thread.id == id);
        }
        if threads
            .iter()
            .any(|thread| thread.id == id && thread.kind == kind)
        {
            return;
        }
        let os = OsThread::current()
            .map_err(|error| tracing::debug!("{kind:?} thread not reachable: {error}"))
            .ok();
        if !frame_thread {
            MEMBERSHIP.with(|membership| membership.set(Some((self.id, kind))));
        }
        threads.push(Arc::new(Registered {
            kind,
            id,
            os,
            hint: AtomicUsize::new(NO_HINT),
        }));
    }

    /// Forget the calling thread's `kind` registration. A thread that ends must not stay
    /// listed: Linux reuses its id, and the controller would restrict a stranger.
    pub(crate) fn unregister_current(&self, kind: PoolKind) {
        let id = std::thread::current().id();
        self.threads
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .retain(|thread| thread.kind != kind || thread.id != id);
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_main_thread_replaces_the_previous_one() {
        let registry = Arc::new(Registry::new());
        let first = {
            let registry = Arc::clone(&registry);
            std::thread::spawn(move || {
                registry.register_current(PoolKind::Main);
                std::thread::current().id()
            })
            .join()
            .unwrap()
        };
        registry.register_current(PoolKind::Main);
        registry.register_current(PoolKind::Main);
        let mains: Vec<ThreadId> = registry
            .snapshot()
            .iter()
            .filter(|thread| thread.kind == PoolKind::Main)
            .map(|thread| thread.id)
            .collect();
        assert_eq!(mains, vec![std::thread::current().id()]);
        assert_ne!(mains[0], first);
    }

    #[test]
    fn the_render_thread_is_listed_beside_the_main_thread_until_it_leaves() {
        let registry = Registry::new();
        registry.register_current(PoolKind::Main);
        registry.register_current(PoolKind::Render);
        let kinds = |registry: &Registry| -> Vec<PoolKind> {
            registry.snapshot().iter().map(|t| t.kind).collect()
        };
        assert_eq!(kinds(&registry), [PoolKind::Main, PoolKind::Render]);
        registry.unregister_current(PoolKind::Render);
        assert_eq!(kinds(&registry), [PoolKind::Main]);
    }
}
