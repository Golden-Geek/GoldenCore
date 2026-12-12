use std::{
    net::TcpListener,
    path::Path,
    sync::mpsc,
    thread::{self, JoinHandle},
    time::Duration,
};

use golden_engine::{
    app::{ProjectLifecycle, create_new_project_engine},
    application::ProductionRuntime,
    engine::Engine,
    extensions::ExtensionNode,
    node::{Node, NodeData, UserContainerRules},
    parameter::ParamValue,
};
use golden_extensions::ExtensionPackage;
use golden_protocol::{
    UiAck, UiEditIntent, UiExtensionPanelDescriptor, UiNodeDataDto, UiNodeDto, UiProjectPathDto, UiSessionResponse,
    UiSnapshot,
};
use golden_transport_server::{
    ExtensionHostConfig, UiAsset, UiServerConfig, UiServerShutdown, run_with_ui_server_config_and_ready,
};
use reqwest::blocking::Client;
use serde::{Serialize, de::DeserializeOwned};
use serde_json::{Value, json};

struct Tools(NodeData);

impl Tools {
    const NODE_TYPE: &str = "fixture.extension_tools";

    fn new() -> Self {
        Self(NodeData::new("Extension Tools".into()))
    }
}

impl Node for Tools {
    fn get_type(&self) -> &str {
        Self::NODE_TYPE
    }

    fn node_data(&self) -> &NodeData {
        &self.0
    }

    fn node_data_mut(&mut self) -> &mut NodeData {
        &mut self.0
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }

    fn user_container_rules(&self) -> Option<UserContainerRules> {
        Some(UserContainerRules::new(&[ExtensionNode::NODE_TYPE]))
    }

    fn project_create(node_type: &str) -> Option<Self> {
        (node_type == Self::NODE_TYPE).then(Self::new)
    }
}

golden_engine::define_node_enum!(
    enum ToolApp {
        Tools,
        ExtensionNode,
    }
);

impl ProjectLifecycle for ToolApp {
    fn create_project_root() -> Self {
        Tools::new().into()
    }
}

struct TestHost {
    client: Client,
    address: String,
    token: String,
    shutdown: UiServerShutdown,
    thread: Option<JoinHandle<std::io::Result<()>>>,
}

impl TestHost {
    fn start(extensions: ExtensionHostConfig) -> Self {
        Self::start_with_runtime(extensions).0
    }

    fn start_with_runtime(extensions: ExtensionHostConfig) -> (Self, ProductionRuntime<ToolApp>) {
        Self::start_with_engine(extensions, create_new_project_engine::<ToolApp>().unwrap())
    }

    fn start_with_engine(
        extensions: ExtensionHostConfig,
        engine: Engine<ToolApp>,
    ) -> (Self, ProductionRuntime<ToolApp>) {
        Self::start_with_frontend(extensions, engine, &[])
    }

    fn start_with_frontend(
        extensions: ExtensionHostConfig,
        engine: Engine<ToolApp>,
        frontend_assets: &'static [UiAsset],
    ) -> (Self, ProductionRuntime<ToolApp>) {
        let reserved = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = reserved.local_addr().unwrap().to_string();
        let shutdown = UiServerShutdown::default();
        let config = UiServerConfig {
            bind_addr: address.clone(),
            shutdown: Some(shutdown.clone()),
            extension_host: Some(extensions),
            frontend_assets,
            ..Default::default()
        };
        let (ready, wait) = mpsc::sync_channel(1);
        drop(reserved);
        let thread = thread::spawn(move || {
            run_with_ui_server_config_and_ready(engine, config, |runtime| {
                ready
                    .send(runtime)
                    .map_err(|_| std::io::Error::other("test host readiness receiver closed"))
            })
        });
        let mut host = Self {
            client: Client::builder()
                .timeout(Duration::from_secs(10))
                .no_proxy()
                .build()
                .unwrap(),
            address,
            token: String::new(),
            shutdown,
            thread: Some(thread),
        };
        let runtime = wait
            .recv_timeout(Duration::from_secs(10))
            .expect("headless host listener");
        let session: UiSessionResponse = host.post("session", &json!({}));
        host.token = session.token;
        (host, runtime)
    }

    fn post<R: DeserializeOwned>(&self, route: &str, body: &impl Serialize) -> R {
        let (status, text) = self.request(route, body, &self.token);
        assert!(status.is_success(), "{route}: {status} {text}");
        serde_json::from_str(&text).unwrap()
    }

    fn request(&self, route: &str, body: &impl Serialize, token: &str) -> (reqwest::StatusCode, String) {
        let request = self
            .client
            .post(format!("http://{}/api/ui/{route}", self.address))
            .header("Content-Type", "application/json")
            .body(serde_json::to_vec(body).unwrap());
        let request = if token.is_empty() {
            request
        } else {
            request.bearer_auth(token)
        };
        let response = request.send().unwrap();
        let status = response.status();
        let text = response.text().unwrap();
        (status, text)
    }

    fn snapshot(&self) -> UiSnapshot {
        self.post("snapshot", &json!({}))
    }

    fn edit(&self, intent: UiEditIntent) -> UiAck {
        let ack: UiAck = self.post("intent", &intent);
        assert!(ack.success, "{ack:?}");
        ack
    }

    fn stop(mut self) {
        self.shutdown.request();
        self.thread.take().unwrap().join().unwrap().unwrap();
    }
}

impl Drop for TestHost {
    fn drop(&mut self) {
        self.shutdown.request();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn manager(snapshot: &UiSnapshot) -> &UiNodeDto {
    snapshot
        .nodes
        .iter()
        .find(|node| node.node_type == Tools::NODE_TYPE)
        .unwrap()
}

fn counter_value(snapshot: &UiSnapshot) -> (&UiNodeDto, &ParamValue) {
    let node = snapshot
        .nodes
        .iter()
        .find(|node| node.decl_id.0 == "settings/count")
        .unwrap();
    let UiNodeDataDto::Parameter { param } = &node.data else {
        panic!("expected Count parameter")
    };
    (node, &param.value)
}

#[test]
fn installed_panels_serve_scoped_assets_to_sandboxed_frames() {
    let scratch = tempfile::tempdir().unwrap();
    let package = scratch.path().join("development");
    std::fs::create_dir(&package).unwrap();
    std::fs::write(
        package.join("extension.json"),
        serde_json::to_vec(&json!({
            "manifestVersion": 1,
            "id": "golden.test-tools",
            "name": "Golden Test Tools",
            "version": "1.0.0",
            "requires": { "golden.extensions.panels": 1 },
            "panels": [{ "id": "example", "label": "Example", "entry": "index.html" }]
        }))
        .unwrap(),
    )
    .unwrap();
    std::fs::write(
        package.join("index.html"),
        "<!doctype html><script type=module src=panel.js></script>",
    )
    .unwrap();
    std::fs::write(package.join("panel.js"), "document.title = 'Example';").unwrap();
    std::fs::write(package.join("other.html"), "<!doctype html><title>Other</title>").unwrap();
    let mut extensions = ExtensionHostConfig::new(scratch.path().join("installed"), Default::default());
    extensions.developer_directories.push(package);
    let host = TestHost::start(extensions);
    let base = format!("http://{}", host.address);
    let inventory = format!("{base}/api/ui/extension-panels");
    assert_eq!(host.client.get(&inventory).send().unwrap().status(), 401);
    let response = host
        .client
        .get(&inventory)
        .bearer_auth(&host.token)
        .send()
        .unwrap()
        .error_for_status()
        .unwrap()
        .text()
        .unwrap();
    let descriptors: Vec<UiExtensionPanelDescriptor> = serde_json::from_str(&response).unwrap();
    let [panel] = descriptors.as_slice() else {
        panic!("expected one installed panel, got {descriptors:?}");
    };
    assert_eq!(panel.id, "golden.test-tools:example");
    assert_eq!(panel.label, "Example");
    let (parent, _) = panel.path.rsplit_once('/').unwrap();
    let html = host.client.get(format!("{base}{}", panel.path)).send().unwrap();
    assert_eq!(html.status(), 200);
    assert_eq!(html.headers()["content-type"], "text/html; charset=utf-8");
    assert_eq!(html.headers()["referrer-policy"], "no-referrer");
    assert_eq!(html.headers()["cache-control"], "no-store");
    let policy = html.headers()["content-security-policy"].to_str().unwrap();
    assert!(policy.contains("sandbox allow-scripts"));
    assert!(policy.contains(&format!("connect-src {base}{parent}/;")));
    assert!(policy.contains(&format!("frame-ancestors {base}")));
    assert!(html.text().unwrap().contains("src=panel.js"));
    assert_eq!(
        host.client
            .get(format!("{base}{}", panel.path))
            .header("Sec-Fetch-Dest", "document")
            .send()
            .unwrap()
            .status(),
        403
    );

    let module = host
        .client
        .get(format!("{base}{parent}/panel.js"))
        .header("Origin", "null")
        .send()
        .unwrap();
    assert_eq!(module.status(), 200);
    assert_eq!(module.headers()["access-control-allow-origin"], "null");
    assert_eq!(module.headers()["content-type"], "text/javascript; charset=utf-8");
    assert_eq!(module.text().unwrap(), "document.title = 'Example';");
    assert_eq!(
        host.client
            .get(format!("{base}{parent}/other.html"))
            .send()
            .unwrap()
            .status(),
        404
    );
    assert_eq!(
        host.client
            .get(format!("{base}/extension-panels/unrecognized/index.html"))
            .send()
            .unwrap()
            .status(),
        404
    );
    assert_eq!(
        host.client
            .get(inventory)
            .bearer_auth(&host.token)
            .header("Origin", "null")
            .send()
            .unwrap()
            .status(),
        403
    );
    host.stop();
}

#[test]
fn installed_catalog_survives_new_and_open_and_missing_packages_preserve_the_project() {
    let scratch = tempfile::tempdir().unwrap();
    let example = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../engine/tests/fixtures/extension-counter");
    let archive = scratch.path().join("counter.golden-extension");
    ExtensionPackage::from_directory(&example)
        .unwrap()
        .write_archive(&archive)
        .unwrap();
    let mut extensions = ExtensionHostConfig::new(scratch.path().join("extensions"), Default::default());
    extensions
        .developer_directories
        .push(scratch.path().join("missing-dev-directory"));
    let installed = extensions.install(&archive).unwrap();

    let host = TestHost::start(extensions.clone());
    let snapshot = host.snapshot();
    let tool_box = manager(&snapshot);
    let entries = &tool_box.creatable_user_items;
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].node_type, "extension:golden.fixture:counter");
    let created = host
        .edit(UiEditIntent::CreateUserItem {
            parent: tool_box.node_id,
            node_type: entries[0].node_type.clone(),
            label: None,
            initial_params: Vec::new(),
        })
        .created_node
        .unwrap();
    let snapshot = host.snapshot();
    let extension = snapshot
        .nodes
        .iter()
        .find(|node| node.uuid == created.uuid)
        .and_then(|node| node.extension.as_ref())
        .unwrap();
    assert_eq!(extension.type_id, "golden.fixture:counter");
    assert_eq!(extension.schema_version, 1);
    assert!(extension.available);
    let (param, value) = counter_value(&snapshot);
    assert_eq!(value, &ParamValue::Int(1));
    host.edit(UiEditIntent::SetParam {
        node: param.node_id,
        value: ParamValue::Int(7),
        behaviour: Default::default(),
    });

    let path = scratch.path().join("with-counter.json");
    let saved: Value = host.post("project-save", &json!({ "path": path }));
    assert_eq!(saved["ok"], true);
    assert!(path.is_file());
    std::fs::rename(installed, scratch.path().join("offline")).unwrap();
    let _: Value = host.post("project-new", &json!({}));
    let new_snapshot = host.snapshot();
    assert_eq!(manager(&new_snapshot).creatable_user_items, *entries);
    assert!(new_snapshot.project_generation > snapshot.project_generation);
    assert!(new_snapshot.nodes.iter().all(|node| node.uuid != created.uuid));
    let _: UiProjectPathDto = host.post("project-load", &json!({ "path": path }));
    let restored = host.snapshot();
    assert!(restored.nodes.iter().any(|node| node.uuid == created.uuid));
    assert_eq!(counter_value(&restored).1, &ParamValue::Int(7));
    host.stop();

    let host = TestHost::start(extensions);
    assert!(manager(&host.snapshot()).creatable_user_items.is_empty());
    let _: UiProjectPathDto = host.post("project-load", &json!({ "path": path }));
    let offline = host.snapshot();
    let offline_extension = offline
        .nodes
        .iter()
        .find(|node| node.uuid == created.uuid)
        .and_then(|node| node.extension.as_ref())
        .unwrap();
    assert_eq!(offline_extension.type_id, "golden.fixture:counter");
    assert!(!offline_extension.available);
    assert_eq!(counter_value(&offline).1, &ParamValue::Int(7));
    assert!(manager(&offline).creatable_user_items.is_empty());
    host.stop();
}

#[cfg(feature = "extension-operations")]
fn operation_fixture_manifest() -> Value {
    json!({
        "manifestVersion": 1,
        "id": "golden.fixture",
        "name": "Headless Operation Fixture",
        "version": "1.0.0",
        "requires": { "golden.extensions": 1, "golden.extensions.operations": 1 },
        "operations": [
            { "id": "echo", "module": "operations.wasm", "entry": "echo" },
            { "id": "spin", "module": "operations.wasm", "entry": "spin" },
            { "id": "invalid_json", "module": "operations.wasm", "entry": "invalid_json" }
        ]
    })
}

#[cfg(feature = "extension-operations")]
fn install_operation_fixture(scratch: &Path) -> ExtensionHostConfig {
    let developer = scratch.join("developer");
    std::fs::create_dir(&developer).unwrap();
    install_operation_package(scratch, &developer, operation_fixture_manifest())
}

#[cfg(feature = "extension-operations")]
fn install_operation_package(scratch: &Path, developer: &Path, manifest: Value) -> ExtensionHostConfig {
    std::fs::write(developer.join("extension.json"), serde_json::to_vec(&manifest).unwrap()).unwrap();
    let module = wat::parse_str(include_str!(
        "../../../../golden_extension_runtime/tests/fixtures/operations.wat"
    ))
    .unwrap();
    std::fs::write(developer.join("operations.wasm"), module).unwrap();
    let archive = scratch.join("operations.golden-extension");
    ExtensionPackage::from_directory(developer)
        .unwrap()
        .write_archive(&archive)
        .unwrap();
    let extensions = ExtensionHostConfig::new(scratch.join("extensions"), Default::default());
    extensions.install(&archive).unwrap();
    extensions
}

#[cfg(feature = "extension-operations")]
#[test]
#[ignore = "requires the pinned npm dependencies and a Chromium browser"]
fn installed_extension_works_in_the_non_media_workbench() {
    fn collect_assets(directory: &Path, prefix: &str, assets: &mut Vec<UiAsset>) {
        for entry in std::fs::read_dir(directory).unwrap() {
            let entry = entry.unwrap();
            let name = entry.file_name().into_string().unwrap();
            let route = format!("{prefix}/{name}");
            if entry.file_type().unwrap().is_dir() {
                collect_assets(&entry.path(), &route, assets);
                continue;
            }
            let content_type = match route.rsplit_once('.').unwrap().1 {
                "html" => "text/html; charset=utf-8",
                "js" => "text/javascript; charset=utf-8",
                "css" => "text/css; charset=utf-8",
                "svg" => "image/svg+xml",
                "ttf" => "font/ttf",
                "woff2" => "font/woff2",
                extension => panic!("unsupported fixture asset {extension}"),
            };
            assets.push(UiAsset {
                path: route.leak(),
                content_type,
                bytes: std::fs::read(entry.path()).unwrap().leak(),
            });
        }
    }

    let scratch = tempfile::tempdir().unwrap();
    let runner = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../../packages/golden-ui/tests/browser/extension-workbench.mjs");
    assert!(
        std::process::Command::new("node")
            .arg(&runner)
            .arg("build")
            .arg(scratch.path())
            .status()
            .unwrap()
            .success()
    );

    let counter: Value = serde_json::from_str(include_str!(
        "../../../engine/tests/fixtures/extension-counter/extension.json"
    ))
    .unwrap();
    let mut manifest = operation_fixture_manifest();
    manifest["nodes"] = counter["nodes"].clone();
    manifest["nodes"][0]["fields"][0]["fields"]
        .as_array_mut()
        .unwrap()
        .push(json!({ "kind": "parameter", "id": "step", "label": "Step", "default": { "Int": 2 } }));
    manifest["requires"]["golden.extensions.panels"] = json!(1);
    manifest["panels"] = json!([{
        "id": "editor", "label": "Counter Editor", "entry": "index.html",
        "nodes": ["counter"], "operations": ["echo", "spin"]
    }]);
    let extensions = install_operation_package(scratch.path(), &scratch.path().join("extension-panel"), manifest);
    let mut assets = Vec::new();
    collect_assets(&scratch.path().join("extension-workbench"), "", &mut assets);
    let (host, _) = TestHost::start_with_frontend(
        extensions,
        create_new_project_engine::<ToolApp>().unwrap(),
        assets.leak(),
    );
    assert!(
        std::process::Command::new("node")
            .arg(runner)
            .arg("check")
            .arg(format!("http://{}", host.address))
            .status()
            .unwrap()
            .success()
    );
    host.stop();
}

#[test]
#[cfg(feature = "extension-operations")]
fn installed_operations_run_over_http_and_fence_replaced_projects() {
    use golden_engine::application::ExtensionDispatchError;
    use golden_protocol::{UiExtensionOperationRequest, UiExtensionOperationResult};
    use reqwest::StatusCode;

    let scratch = tempfile::tempdir().unwrap();
    let extensions = install_operation_fixture(scratch.path());
    let (host, runtime) = TestHost::start_with_runtime(extensions);
    let before = host.snapshot();
    let mut request = UiExtensionOperationRequest {
        project_generation: before.project_generation,
        operation: "golden.fixture:echo".into(),
        input: json!({ "count": 9, "samples": [1, 2, 3] }),
    };
    let (status, observer) = host.request("session", &json!({ "capabilities": { "observe": true } }), "");
    assert_eq!(status, StatusCode::OK);
    let observer: UiSessionResponse = serde_json::from_str(&observer).unwrap();
    assert_eq!(
        host.request("extension-operation", &request, &observer.token).0,
        StatusCode::FORBIDDEN
    );

    let reply: UiExtensionOperationResult = host.post("extension-operation", &request);
    assert_eq!(reply.project_generation, request.project_generation);
    assert_eq!(reply.value, request.input);
    assert_eq!(host.snapshot().history, before.history);

    request.operation = "golden.fixture:invalid_json".into();
    let (status, failure) = host.request("extension-operation", &request, &host.token);
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(failure.contains("output is not valid JSON"));

    request.operation = "golden.fixture:spin".into();
    let (status, failure) = host.request("extension-operation", &request, &host.token);
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(failure.contains("instruction budget"));

    request.operation = "golden.fixture:echo".into();
    let pending = runtime.start_extension_operation(request.clone()).unwrap();
    let _: Value = host.post("project-new", &json!({}));
    assert!(matches!(
        pending.wait(Duration::from_secs(3)),
        Err(ExtensionDispatchError::Retired)
    ));
    let (status, failure) = host.request("extension-operation", &request, &host.token);
    assert_eq!(status, StatusCode::CONFLICT);
    assert!(failure.contains("retired project"));
    request.project_generation = host.snapshot().project_generation;
    let reply: UiExtensionOperationResult = host.post("extension-operation", &request);
    assert_eq!(reply.value, request.input);
    host.stop();
}

#[test]
#[cfg(feature = "extension-operations")]
fn scripts_receive_completed_operations_and_guest_failures_without_a_panel() {
    use golden_engine::{
        parameter::Parameter,
        script::{ScriptNode, ScriptNodeConfig, ScriptSource},
    };

    let scratch = tempfile::tempdir().unwrap();
    let extensions = install_operation_fixture(scratch.path());
    let mut engine = create_new_project_engine::<ToolApp>().unwrap();
    for label in ["success", "failure"] {
        let param = Parameter::new(label, ParamValue::Str(String::new()), Default::default());
        engine.add_node(param.into(), Some(engine.root));
    }
    let source = r#"
        function init() {
            gc.invokeAppOperation('failure', 'golden.extensions', 'invoke', {
                operation: 'golden.fixture:spin', input: null
            });
        }
        function onAppOperationResult(reply) {
            local.getChild(reply.request_id).value = JSON.stringify(reply);
            if (reply.request_id === 'failure') {
                gc.invokeAppOperation('success', 'golden.extensions', 'invoke', {
                    operation: 'golden.fixture:echo', input: { count: 9 }
                });
            }
        }
    "#;
    let mut script = ScriptNode::new(
        "Operation caller",
        ScriptNodeConfig {
            source: ScriptSource::Inline { text: source.into() },
        },
    );
    script.budgets.max_wall_time_us_per_load = 1_000_000;
    script.budgets.max_wall_time_us_per_callback = 1_000_000;
    engine.add_node(script.into(), Some(engine.root));

    let (host, _) = TestHost::start_with_engine(extensions, engine);
    let deadline = std::time::Instant::now() + Duration::from_secs(8);
    let (success, failure) = loop {
        let snapshot = host.snapshot();
        let reply = |label| {
            let node = snapshot.nodes.iter().find(|node| node.decl_id.0 == label)?;
            let UiNodeDataDto::Parameter { param } = &node.data else {
                return None;
            };
            let ParamValue::Str(text) = &param.value else {
                return None;
            };
            serde_json::from_str::<Value>(text).ok()
        };
        if let (Some(success), Some(failure)) = (reply("success"), reply("failure")) {
            break (success, failure);
        }
        assert!(
            std::time::Instant::now() < deadline,
            "timed out waiting for script callbacks"
        );
        thread::sleep(Duration::from_millis(20));
    };
    assert_eq!(
        success,
        json!({ "status": "applied", "request_id": "success", "value": { "count": 9 } })
    );
    assert_eq!(failure["status"], "rejected");
    assert!(failure["message"].as_str().unwrap().contains("instruction budget"));
    host.stop();
}
