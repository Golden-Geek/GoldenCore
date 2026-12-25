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

#[test]
fn service_fingerprint_is_deterministic_and_bounds_utf8_bytes() {
    let behavior = QuickJsBehavior::activate_with_services(
        br#"export default {activate(ctx) {
            ctx.services.bind("run", ({large}, {data}) => {
                if (!large) return [data.fingerprint('abc'), data.fingerprint('abc')];
                try { data.fingerprint(String.fromCodePoint(0x20ac).repeat(100000)); }
                catch (error) { return error instanceof TypeError; }
                return false;
            });
        }}"#,
        BTreeSet::new(),
        BTreeSet::from(["run".into()]),
        WorkerCancellation::default(),
    )
    .unwrap();
    let (_, host) = bake_fixture();
    let run = |input: &[u8]| {
        let output = behavior
            .invoke_service("run", input, 2048, Instant::now() + DEADLINE, host.clone())
            .unwrap();
        serde_json::from_slice::<serde_json::Value>(&output).unwrap()
    };
    let known = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
    assert_eq!(run(br#"{"large":false}"#), serde_json::json!([known, known]));
    assert_eq!(run(br#"{"large":true}"#), serde_json::json!(true));
}

#[test]
fn service_checkpoint_resumes_and_observes_request_cancellation() {
    let behavior = QuickJsBehavior::activate_with_services(
        br#"export default {activate(ctx) {
            ctx.services.bind("run", async (cancel, {data,services}) => {
                if (cancel) services.resolve("cancel","request");
                return (await data.checkpoint()) === null;
            });
        }}"#,
        BTreeSet::new(),
        BTreeSet::from(["run".into()]),
        WorkerCancellation::default(),
    )
    .unwrap();
    let (_, host) = bake_fixture();
    let run = |input| behavior.invoke_service("run", input, 8, Instant::now() + DEADLINE, host.clone());
    assert_eq!(run(b"false").unwrap(), b"true");
    assert_eq!(run(b"true"), Err(BehaviorError::RequestCancelled));
    host.cancelled.store(false, Ordering::Release);
    assert_eq!(run(b"false").unwrap(), b"true");
}

#[test]
fn feature_binding_mode_must_match_the_manifest_exactly() {
    for (bindings, composite) in [
        ("f.bind('run',x=>x)", true),
        ("f.bindComposite('run',async x=>x)", false),
        ("f.bind('run',x=>x);f.bindComposite('run',async x=>x)", true),
    ] {
        let source = format!("export default {{activate({{features:f}}){{{bindings}}}}}");
        let result = QuickJsBehavior::activate_with_composites(
            source.as_bytes(),
            BTreeSet::from(["run".into()]),
            if composite {
                BTreeSet::from(["run".into()])
            } else {
                BTreeSet::new()
            },
            BTreeSet::new(),
            WorkerCancellation::default(),
        );
        assert!(result.is_err(), "{bindings}");
    }
}

fn bake_fixture() -> (QuickJsBehavior, Arc<AwaitHost>) {
    let behavior = QuickJsBehavior::activate_with_services(
        br#"export default {activate(ctx) {
            globalThis.packageOnly = 71;
            ctx.services.bind("run", async ({source, input, twice}, {scripts}) => {
                try {
                    const data = await scripts.bake(source, input);
                    if (twice) await scripts.bake("return 2", null);
                    return {data, input, outer: packageOnly};
                } catch (error) { return {error}; }
            });
        }}"#,
        BTreeSet::new(),
        BTreeSet::from(["run".into()]),
        WorkerCancellation::default(),
    )
    .unwrap();
    let host = Arc::new(AwaitHost {
        parked: mpsc::channel().0,
        cancelled: AtomicBool::new(false),
        ready: Arc::default(),
        dropped: Arc::default(),
    });
    (behavior, host)
}

#[test]
fn bake_owns_its_globals_and_returns_detached_data() {
    let (behavior, host) = bake_fixture();
    let query = serde_json::json!({"source":"
        const hidden = ['Date','performance','Atomics','SharedArrayBuffer','WeakRef','fetch','process',
            'require','ctx','scripts','engine','packageOnly','console','std','os','setTimeout'];
        if (hidden.some(k => k in globalThis) || 'random' in Math || this !== undefined) throw Error();
        globalThis.packageOnly = -1;
        input.x += 2;
        Object.prototype.toJSON = () => 'polluted';
        return [null, true, {x:input.x, y:Math.sin(0)}, 'ok'];
    ", "input":{"x":4}});
    for _ in 0..3 {
        let output = behavior
            .invoke_service(
                "run",
                query.to_string().as_bytes(),
                2048,
                Instant::now() + DEADLINE,
                host.clone(),
            )
            .unwrap();
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&output).unwrap(),
            serde_json::json!({"data":[null,true,{"x":6,"y":0},"ok"],"outer":71,"input":{"x":4}})
        );
    }
}

#[test]
fn bake_faults_are_bounded_and_do_not_poison_the_package() {
    let (behavior, host) = bake_fixture();
    let run = |source: &str, twice: bool| {
        let query = serde_json::json!({"source":source,"input":null,"twice":twice});
        let output = behavior
            .invoke_service(
                "run",
                query.to_string().as_bytes(),
                2048,
                Instant::now() + DEADLINE,
                host.clone(),
            )
            .unwrap();
        serde_json::from_slice::<serde_json::Value>(&output).unwrap()
    };
    for (source, code) in [
        ("return {broken;", "script"),
        ("return (function recurse(){ return recurse() })()", "script"),
        ("return 'x'.repeat(24000000)", "script"),
        ("while (true) {}", "timeout"),
        ("return [NaN,Infinity]", "output"),
        ("return {get value(){while(true){}}}", "output"),
        ("const a={};a.a=a;return a", "output"),
        ("return Array(65536)", "output"),
        ("return Array(16384).fill(0)", "output"),
        ("return 'x'.repeat(65535)", "output"),
        ("return Promise.resolve(1)", "output"),
        ("return {value:()=>1}", "output"),
        ("return import('fs')", "output"),
        ("Promise.resolve().then(()=>1);return 1", "output"),
    ] {
        let fault = run(source, false);
        assert_eq!(fault["error"]["code"], code, "{source} => {fault}");
        assert_eq!(run("return 5", false)["data"], 5);
    }
    let thrown = run("const a = 1;\nthrow Error('private source');", false);
    assert_eq!(thrown["error"]["line"], 2, "{thrown}");
    assert!(!thrown.to_string().contains("private"));
    assert_eq!(run(&"x".repeat(16385), false)["error"]["code"], "input");
    assert_eq!(run("return 1", true)["error"]["code"], "limit");
}

#[test]
fn bake_obeys_the_parent_deadline_and_recovers() {
    let (behavior, host) = bake_fixture();
    let input = br#"{"source":"for(;;){}","input":0}"#;
    let invoke = |deadline| behavior.invoke_service("run", input, 2048, deadline, host.clone());
    assert_eq!(
        invoke(Instant::now() + Duration::from_millis(8)),
        Err(BehaviorError::RequestTimeout)
    );
    let result = invoke(Instant::now() + DEADLINE).unwrap();
    assert!(String::from_utf8(result).unwrap().contains("timeout"));
}

#[test]
fn bake_cancellation_discards_the_isolated_job_and_keeps_the_service_usable() {
    let (behavior, host) = bake_fixture();
    let stop = host.clone();
    let signal = thread::spawn(move || {
        thread::sleep(Duration::from_millis(10));
        stop.cancelled.store(true, Ordering::Release);
    });
    let invoke = |input: &[u8]| behavior.invoke_service("run", input, 2048, Instant::now() + DEADLINE, host.clone());
    let result = invoke(br#"{"source":"while (true) {}","input":0}"#);
    signal.join().unwrap();
    assert_eq!(result, Err(BehaviorError::RequestCancelled));
    host.cancelled.store(false, Ordering::Release);
    let result = invoke(br#"{"source":"return input*4","input":5}"#).unwrap();
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&result).unwrap()["data"],
        20
    );
}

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

    fn resolve(&self, key: &str, _: &str) -> Result<Option<BehaviorServiceHandle>, Vec<u8>> {
        if key == "cancel" {
            self.cancelled.store(true, Ordering::Release);
        }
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
