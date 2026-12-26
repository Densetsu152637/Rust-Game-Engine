//! Process-local coverage for bootstrap and a one-thread planned I/O pool.
use bevy_tasks::{ComputeTaskPool, IoTaskPool, TaskPoolBuilder};
use engine_cpu::io::{CLASS_BYTES, IoError, Priority, run, try_submit};
use std::sync::mpsc;
use std::time::Duration;

const TIMEOUT: Duration = Duration::from_secs(10);

fn check_progress() {
    let compute = ComputeTaskPool::get_or_init(|| TaskPoolBuilder::new().num_threads(1).build());
    let (entered, started) = mpsc::channel();
    let (send, receive) = mpsc::channel();
    let (release, gate) = mpsc::channel();
    let task = try_submit(Priority::Background, CLASS_BYTES, move || {
        entered.send(()).unwrap();
        gate.recv_timeout(TIMEOUT).unwrap();
    })
    .unwrap();
    started.recv_timeout(TIMEOUT).unwrap();
    compute
        .spawn(async move { send.send(42).unwrap() })
        .detach();
    assert_eq!(receive.recv_timeout(TIMEOUT).unwrap(), 42);
    release.send(()).unwrap();
    // This single admitted background job remains charged until collection.
    let mut task = task;
    let deadline = std::time::Instant::now() + TIMEOUT;
    loop {
        if let Some(result) = task.try_take() {
            result.unwrap();
            break;
        }
        assert!(std::time::Instant::now() < deadline);
        std::thread::yield_now();
    }
}

#[test]
fn bootstrap_and_serial_io_leave_compute_free_and_charge_uncollected_results() {
    check_progress();
    assert!(IoTaskPool::try_get().is_none());
    IoTaskPool::get_or_init(|| TaskPoolBuilder::new().num_threads(1).build());
    check_progress();
    let (finished, response) = mpsc::channel();
    IoTaskPool::get()
        .spawn(async move {
            let result = run(Priority::Urgent, 1, || 42);
            finished.send(result).unwrap();
        })
        .detach();
    assert_eq!(response.recv_timeout(TIMEOUT).unwrap(), Ok(42));
    let (send, receive) = mpsc::channel();
    let pending = try_submit(Priority::Urgent, CLASS_BYTES, move || {
        send.send(()).unwrap();
        vec![42; 1024]
    })
    .unwrap();
    receive.recv_timeout(TIMEOUT).unwrap();
    // On one worker, completion of a second task proves the first has finished.
    let (done, barrier) = mpsc::channel();
    IoTaskPool::get()
        .spawn(async move { done.send(()).unwrap() })
        .detach();
    barrier.recv_timeout(TIMEOUT).unwrap();
    assert!(matches!(
        try_submit(Priority::Urgent, 1, || ()),
        Err(IoError::Busy)
    ));
    drop(pending);
    let result = run(Priority::Urgent, CLASS_BYTES, || {
        run(Priority::Urgent, 1, || 42)
    });
    assert_eq!(result, Ok(Ok(42)));
}
