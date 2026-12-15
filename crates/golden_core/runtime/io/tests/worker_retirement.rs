use std::{num::NonZeroUsize, sync::mpsc, time::Duration};

use golden_io::{BoundedWorker, RetirementPool, WorkerLimits};

#[test]
fn cancellation_stops_admission_before_worker_resources_are_released() {
    let pool = RetirementPool::new(NonZeroUsize::MIN);
    let (release, wait) = mpsc::channel();
    let (entered, working) = mpsc::channel();
    let worker = BoundedWorker::<(), ()>::spawn(
        "retirement-fixture",
        &pool,
        WorkerLimits {
            command_items: 1,
            command_weight: 1,
            event_items: 1,
            event_weight: 1,
        },
        move |_worker| {
            entered.send(()).unwrap();
            let _ = wait.recv();
        },
    )
    .unwrap();
    working.recv_timeout(Duration::from_secs(2)).unwrap();
    worker.cancel();
    assert!(!worker.is_accepting_commands());
    assert!(!worker.wait_for_exit(Duration::ZERO));
    assert_eq!(pool.metrics().active, 1);
    assert!(pool.try_reserve().is_err());
    release.send(()).unwrap();
    assert!(worker.wait_for_exit(Duration::from_secs(2)));
    assert!(worker.is_finished());
    assert_eq!(pool.metrics().active, 0);
    assert!(pool.try_reserve().is_ok());
}
