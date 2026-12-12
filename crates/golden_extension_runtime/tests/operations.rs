use std::{
    fs,
    num::NonZeroUsize,
    sync::{Arc, mpsc},
    time::Duration,
};

use golden_extension_runtime::{
    MAX_OPERATION_BYTES, OperationError, OperationReply, OperationRequest, OperationWorker,
};
use golden_extensions::{ExtensionDiscovery, ExtensionStore, HostCapabilities};
use golden_io::{RetirementPool, RevisionSource, WorkerNotifier};

struct Fixture {
    worker: OperationWorker,
    project: RevisionSource,
    wake: mpsc::Receiver<()>,
    lifetimes: RetirementPool,
}

impl Fixture {
    fn new() -> Self {
        let files = tempfile::tempdir().unwrap();
        let developer = files.path().join("developer");
        fs::create_dir(&developer).unwrap();
        fs::write(
            developer.join("extension.json"),
            include_str!("fixtures/extension.json"),
        )
        .unwrap();
        for (path, source) in [
            ("operations.wasm", include_str!("fixtures/operations.wat")),
            ("imports.wasm", "(module (import \"host\" \"call\" (func)))"),
            ("invalid.wasm", "(module)"),
        ] {
            fs::write(developer.join(path), wat::parse_str(source).unwrap()).unwrap();
        }
        let store = ExtensionStore::new(files.path().join("installed"));
        let discovery = store.discover(&capabilities(), &[developer]).unwrap();
        Self::start(discovery)
    }

    fn start(discovery: ExtensionDiscovery) -> Self {
        assert!(discovery.issues.is_empty(), "{:?}", discovery.issues);
        let (notify, wake) = mpsc::channel();
        let lifetimes = RetirementPool::new(NonZeroUsize::MIN);
        let worker = OperationWorker::start(
            Arc::new(discovery),
            &lifetimes,
            WorkerNotifier::new(move || {
                let _ = notify.send(());
            }),
        )
        .unwrap();
        Self {
            worker,
            project: RevisionSource::default(),
            wake,
            lifetimes,
        }
    }

    fn request(&self, request_id: u64, operation: String, input: Vec<u8>) -> Result<(), OperationError> {
        let reader = self.project.reader();
        self.worker.submit(OperationRequest {
            request_id,
            operation,
            input,
            project: reader.guard_at(reader.current()),
        })
    }

    fn submit(&self, request_id: u64, entry: &str, input: Vec<u8>) -> Result<(), OperationError> {
        self.request(request_id, format!("golden.fixture:{entry}"), input)
    }

    fn next_reply(&self) -> OperationReply {
        self.wake.recv_timeout(Duration::from_secs(30)).unwrap();
        let mut replies = Vec::new();
        self.worker.drain(&mut replies, NonZeroUsize::MIN);
        replies.pop().expect("reply published before notification")
    }

    fn invoke(&self, entry: &str, input: Vec<u8>) -> Result<Vec<u8>, OperationError> {
        self.submit(5, entry, input).unwrap();
        let reply = self.next_reply();
        assert_eq!(reply.request_id, 5);
        reply.into_result()
    }
}

fn capabilities() -> HostCapabilities {
    HostCapabilities {
        apis: [
            ("golden.extensions".into(), 1),
            ("golden.extensions.operations".into(), 1),
        ]
        .into(),
        ..Default::default()
    }
}

#[test]
fn worker_exchanges_ordered_bytes_and_reports_unavailable_operations() {
    let fixture = Fixture::new();
    fixture.submit(1, "echo", b"{\"count\":8}".to_vec()).unwrap();
    fixture.submit(2, "echo", vec![7, 0, 9]).unwrap();
    let first = fixture.next_reply();
    let second = fixture.next_reply();
    assert_eq!(first.request_id, 1);
    assert_eq!(first.into_result().unwrap(), b"{\"count\":8}");
    assert_eq!(second.request_id, 2);
    assert_eq!(second.into_result().unwrap(), [7, 0, 9]);
    assert_eq!(
        fixture.invoke("missing", Vec::new()),
        Err(OperationError::Unavailable("golden.fixture:missing".into()))
    );
    assert_eq!(
        fixture.submit(3, "echo", vec![0; MAX_OPERATION_BYTES + 1]),
        Err(OperationError::InputTooLarge)
    );
    assert_eq!(
        fixture.submit(4, "echo", Vec::with_capacity(9 * MAX_OPERATION_BYTES)),
        Err(OperationError::Busy)
    );
    drop(fixture.worker);
    assert!(fixture.lifetimes.wait_for_idle(Duration::from_secs(2)));
}

#[test]
fn hung_or_invalid_guest_cannot_hold_the_worker() {
    let fixture = Fixture::new();
    assert_eq!(fixture.invoke("spin", Vec::new()), Err(OperationError::Fuel));
    assert!(matches!(
        fixture.invoke("grow", Vec::new()),
        Err(OperationError::Trap(_))
    ));
    assert_eq!(
        fixture.invoke("oversize", Vec::new()),
        Err(OperationError::OutputTooLarge)
    );
    assert!(matches!(
        fixture.invoke("out_of_bounds", Vec::new()),
        Err(OperationError::Abi(_))
    ));
    assert_eq!(fixture.invoke("imports", Vec::new()), Err(OperationError::Imports));
    assert!(matches!(
        fixture.invoke("invalid", Vec::new()),
        Err(OperationError::Abi(_))
    ));
    assert_eq!(fixture.invoke("echo", vec![42]).unwrap(), [42]);
}

#[test]
fn project_replacement_invalidates_already_published_replies() {
    let fixture = Fixture::new();
    fixture.submit(8, "echo", b"old".to_vec()).unwrap();
    let reply = fixture.next_reply();
    fixture.project.advance();
    assert!(!reply.project().is_current());
    assert_eq!(reply.into_result(), Err(OperationError::Retired));
    assert_eq!(fixture.invoke("echo", b"new".to_vec()).unwrap(), b"new");
}

#[test]
#[ignore = "build and pack the Rust guest with the wasm32-unknown-unknown target first"]
fn packed_rust_starter_runs_through_the_worker() {
    let archive = std::path::PathBuf::from(
        std::env::var_os("GOLDEN_OPERATION_STARTER_ARCHIVE").expect("path to the packed Rust starter"),
    );
    let files = tempfile::tempdir().unwrap();
    let store = ExtensionStore::new(files.path());
    store.install(&archive, &capabilities()).unwrap();
    let fixture = Fixture::start(store.discover(&capabilities(), &[]).unwrap());
    for (input, expected) in [(b"41".as_slice(), b"42".as_slice()), (b"\"invalid\"", b"null")] {
        fixture
            .request(7, "example.operations:increment".into(), input.to_vec())
            .unwrap();
        assert_eq!(fixture.next_reply().into_result().unwrap(), expected);
    }
}
