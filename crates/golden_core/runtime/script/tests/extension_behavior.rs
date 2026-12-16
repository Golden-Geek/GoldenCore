use std::{
    collections::BTreeSet,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};

use golden_io::WorkerCancellation;
use golden_script::{
    BehaviorError, BehaviorServiceHandle, BehaviorServiceHost, BehaviorServiceReply, PendingBehaviorService,
    QuickJsBehavior,
};

const DOUBLE: &[u8] = include_bytes!("../../../../golden_extensions/tests/fixtures/level-package/behavior.js");
const DEADLINE: Duration = Duration::from_secs(2);

fn activate(source: &[u8]) -> Result<QuickJsBehavior, BehaviorError> {
    QuickJsBehavior::activate(source, BTreeSet::from(["double".into()]), WorkerCancellation::default())
}

#[test]
fn plan_module_activates_and_returns_a_data_only_proposal() {
    let behavior = activate(DOUBLE).unwrap();
    assert_eq!(
        behavior.invoke("double", br#"{"value":3}"#, 1024, DEADLINE).unwrap(),
        br#"{"value":6}"#
    );

    let source = br#"
        let calls = 0;
        export default {
          activate(ctx) {
            if (typeof engine !== 'undefined' || typeof process !== 'undefined' ||
                typeof fetch !== 'undefined' || 'project' in ctx || 'edit' in ctx)
                throw new Error('unexpected host authority');
            ctx.features.bind('double', async ({value}) => ({value: value + ++calls}));
          }
        };
    "#;
    let first = activate(source).unwrap();
    let second = activate(source).unwrap();
    assert_eq!(
        first.invoke("double", br#"{"value":3}"#, 1024, DEADLINE).unwrap(),
        br#"{"value":4}"#
    );
    assert_eq!(
        first.invoke("double", br#"{"value":3}"#, 1024, DEADLINE).unwrap(),
        br#"{"value":5}"#
    );
    assert_eq!(
        second.invoke("double", br#"{"value":3}"#, 1024, DEADLINE).unwrap(),
        br#"{"value":4}"#
    );
}

#[test]
fn binding_errors_and_runaway_javascript_are_bounded() {
    for source in [
        "export default {activate(ctx){}}",
        "export default {activate(ctx){ctx.features.bind('double', x=>x); try{ctx.features.bind('double', x=>x)}catch{}}}",
        "export default {activate(ctx){ctx.features.bind('unlisted', x=>x)}}",
    ] {
        assert!(matches!(activate(source.as_bytes()), Err(BehaviorError::Bindings(_))));
    }

    let behavior =
        activate(b"export default {activate(ctx){ctx.features.bind('double',()=>{while(true){}})}}").unwrap();
    assert_eq!(
        behavior.invoke("double", b"null", 1024, DEADLINE),
        Err(BehaviorError::Timeout)
    );
    let behavior = activate(DOUBLE).unwrap();
    assert_eq!(
        behavior.invoke("double", br#"{"value":3}"#, 2, DEADLINE),
        Err(BehaviorError::InvalidResult)
    );
    assert_eq!(
        behavior.invoke("double", br#"{"value":3}"#, 1024, DEADLINE).unwrap(),
        br#"{"value":6}"#
    );
}

#[test]
fn reports_bundle_positions_without_reading_guest_accessors() {
    let source = br#"export default {activate(ctx) {
    throw new Error('activation failed');
}}"#;
    assert!(matches!(
        activate(source),
        Err(BehaviorError::GuestException { line: 2, .. })
    ));

    let source = br#"export default {activate(ctx) {
    ctx.features.bind('double', async () => {
        throw new Error('invocation failed');
    });
}}"#;
    let behavior = activate(source).unwrap();
    assert!(matches!(
        behavior.invoke("double", b"null", 1024, DEADLINE),
        Err(BehaviorError::GuestException { line: 3, .. })
    ));

    let source = br#"export default {activate(ctx) {
    ctx.features.bind('double', () => {
        const error = new Error();
        Object.defineProperty(error, 'stack', {get() { while (true) {} }});
        throw error;
    });
}}"#;
    let behavior = activate(source).unwrap();
    assert_eq!(
        behavior.invoke("double", b"null", 1024, DEADLINE),
        Err(BehaviorError::GuestFault)
    );
}

struct AwaitHost {
    parked: mpsc::Sender<()>,
    cancelled: AtomicBool,
    ready: Arc<AtomicBool>,
    dropped: Arc<AtomicBool>,
}

impl BehaviorServiceHost for AwaitHost {
    fn feature_candidates(&self, _: &str) -> BehaviorServiceReply {
        unreachable!("fixture only calls a service")
    }

    fn resolve(&self, _: &str, _: &str) -> Result<Option<BehaviorServiceHandle>, Vec<u8>> {
        Ok(Some(Box::new(())))
    }

    fn start(&self, _: &BehaviorServiceHandle, _: Vec<u8>) -> Result<Box<dyn PendingBehaviorService>, Vec<u8>> {
        Ok(Box::new(AwaitReply {
            parked: Some(self.parked.clone()),
            ready: self.ready.clone(),
            dropped: self.dropped.clone(),
        }))
    }

    fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Acquire)
    }
}

struct AwaitReply {
    parked: Option<mpsc::Sender<()>>,
    ready: Arc<AtomicBool>,
    dropped: Arc<AtomicBool>,
}

impl PendingBehaviorService for AwaitReply {
    fn receive(&mut self, timeout: Duration) -> Option<BehaviorServiceReply> {
        if self.ready.load(Ordering::Acquire) {
            return Some(Ok(b"42".to_vec()));
        }
        if let Some(parked) = self.parked.take() {
            parked.send(()).unwrap();
        }
        thread::sleep(timeout);
        None
    }

    fn validate_reply(&self) -> Result<(), Vec<u8>> {
        Ok(())
    }
}

impl Drop for AwaitReply {
    fn drop(&mut self) {
        self.dropped.store(true, Ordering::Release);
    }
}

#[test]
fn cancelled_service_wait_releases_pending_work_and_keeps_the_worker_usable() {
    let (parked, waiting) = mpsc::channel();
    let host = Arc::new(AwaitHost {
        parked,
        cancelled: AtomicBool::new(false),
        ready: Arc::default(),
        dropped: Arc::default(),
    });
    let worker_host = host.clone();
    let worker = thread::spawn(move || {
        let behavior = QuickJsBehavior::activate_with_services(
            b"export default {activate(ctx){ctx.services.bind('relay', async (value, {services}) => await services.resolve('key','method')(value))}}",
            BTreeSet::new(), BTreeSet::from(["relay".into()]), WorkerCancellation::default(),
        ).unwrap();
        let invoke = |deadline| behavior.invoke_service("relay", b"0", 8, deadline, worker_host.clone());
        assert_eq!(invoke(Instant::now() + DEADLINE), Err(BehaviorError::RequestCancelled));
        assert!(worker_host.dropped.load(Ordering::Acquire));
        worker_host.cancelled.store(false, Ordering::Release);
        assert_eq!(
            invoke(Instant::now() + Duration::from_millis(100)),
            Err(BehaviorError::RequestTimeout)
        );
        worker_host.ready.store(true, Ordering::Release);
        assert_eq!(invoke(Instant::now() + DEADLINE).unwrap(), b"42");
    });
    waiting.recv_timeout(DEADLINE).unwrap();
    host.cancelled.store(true, Ordering::Release);
    worker.join().unwrap();
}
