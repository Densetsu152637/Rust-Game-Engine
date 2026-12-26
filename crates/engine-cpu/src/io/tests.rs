use super::*;

#[test]
fn charges_are_checked_before_admission() {
    let lane = Credits::default();
    assert_eq!(lane.reserve(u64::MAX, 2), Err(IoError::TooLarge));
    lane.reserve(CLASS_BYTES - 1, 2).unwrap();
    assert_eq!(lane.reserve(2, 2), Err(IoError::Busy));
    lane.reserve(1, 2).unwrap();
    assert_eq!(lane.reserve(0, 2), Err(IoError::Busy));
    assert_eq!(lane.bytes.load(Ordering::Relaxed), CLASS_BYTES);
}

#[test]
fn nested_operations_share_a_worker_and_cannot_expand_the_window() {
    let result = run(Priority::Urgent, 10, || {
        let worker = std::thread::current().id();
        let nested = run(Priority::Background, 10, || std::thread::current().id());
        assert_eq!(nested, Ok(worker));
        assert_eq!(run(Priority::Urgent, 11, || ()), Err(IoError::TooLarge));
        assert_eq!(
            run(Priority::Urgent, 1, || panic!()),
            Err(IoError::Panicked)
        );
        run(Priority::Urgent, 10, || 42)
    });
    assert_eq!(result, Ok(Ok(42)));
}

#[test]
fn failures_are_distinct_from_worker_panics() {
    let error = run(Priority::Urgent, 0, || Err::<(), _>("short read"));
    assert_eq!(error, Ok(Err("short read")));
    assert_eq!(
        run(Priority::Urgent, 0, || panic!()),
        Err(IoError::Panicked)
    );
}
