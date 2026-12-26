//! One process owns these Bevy globals, including the bootstrap transition.
use bevy_tasks::{ComputeTaskPool, IoTaskPool, TaskPoolBuilder};
use engine_cpu::io::{CLASS_BYTES, IoError, Job, Priority, run, try_submit};
use std::sync::mpsc;
use std::thread::{self, ThreadId};
use std::time::{Duration, Instant};

const TIMEOUT: Duration = Duration::from_secs(10);

fn stall(priority: Priority) -> (Job<ThreadId>, mpsc::Sender<()>, ThreadId) {
    let (entered, started) = mpsc::channel();
    let (release, gate) = mpsc::channel();
    let task = try_submit(priority, 1, move || {
        let id = thread::current().id();
        entered.send(id).unwrap();
        gate.recv_timeout(TIMEOUT).unwrap();
        id
    })
    .unwrap();
    (task, release, started.recv_timeout(TIMEOUT).unwrap())
}

fn finish<T>(mut task: Job<T>) -> T {
    let deadline = Instant::now() + TIMEOUT;
    loop {
        if let Some(result) = task.try_take() {
            return result.unwrap();
        }
        assert!(Instant::now() < deadline);
        thread::yield_now();
    }
}

fn check_compute() {
    let compute = ComputeTaskPool::get_or_init(|| TaskPoolBuilder::new().num_threads(1).build());
    let (send, receive) = mpsc::channel();
    compute
        .spawn(async move {
            send.send((0..1000).sum::<u64>()).unwrap();
        })
        .detach();
    assert_eq!(receive.recv_timeout(TIMEOUT).unwrap(), 499500);
}

#[test]
fn stalled_read_and_write_leave_compute_free_and_bound_the_queue() {
    let early = run(Priority::Urgent, 1, || thread::current().id()).unwrap();
    assert!(IoTaskPool::try_get().is_none());
    IoTaskPool::get_or_init(|| TaskPoolBuilder::new().num_threads(2).build());
    let (read, resume_read, first) = stall(Priority::Background);
    assert_ne!(first, early);
    assert!(matches!(
        try_submit(Priority::Background, 1, || ()),
        Err(IoError::Busy)
    ));
    let (write, resume_write, second) = stall(Priority::Urgent);
    assert_ne!(first, second);
    check_compute();
    assert!(matches!(
        try_submit(Priority::Urgent, CLASS_BYTES, || ()),
        Err(IoError::Busy)
    ));

    let (ran, observed) = mpsc::channel();
    let cancelled = try_submit(Priority::Urgent, 1, move || ran.send(())).unwrap();
    drop(cancelled);
    let queued: Vec<_> = (0..30)
        .map(|_| try_submit(Priority::Urgent, 1, || thread::current().id()).unwrap())
        .collect();
    assert!(matches!(
        try_submit(Priority::Urgent, 1, || ()),
        Err(IoError::Busy)
    ));
    check_compute();
    resume_read.send(()).unwrap();
    resume_write.send(()).unwrap();
    assert_eq!(finish(read), first);
    assert_eq!(finish(write), second);
    for task in queued {
        assert!([first, second].contains(&finish(task)));
    }
    assert_eq!(
        observed.recv_timeout(TIMEOUT),
        Err(mpsc::RecvTimeoutError::Disconnected)
    );
}
