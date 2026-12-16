#![cfg(feature = "wasm-extensions")]

use std::{fs, path::Path, process::Command};

use golden_core::{
    app::{ProjectLifecycle, create_new_project_engine},
    application::ProductionRuntime,
    extensions::{
        ArchiveLimits, ChoiceRequest, DiagnosticCode, ExtensionChange, MAX_PACKED_BYTES, PackageArtifact,
        PackageManifest, PackageStore, SdkExport,
    },
    ui_sync::UiProjectFileSpec,
};
use serde_json::{Value, json};

golden_core::define_node_enum!(
    enum WasmApp {}
);
impl ProjectLifecycle for WasmApp {}

const OWNER: &str = "studio.wasm";
const BULK: &str = "studio.wasm.bulk@1";
const RECORD: &str = "studio.wasm.record@1";

fn manifest() -> PackageManifest {
    let array = json!({"root":{"kind":"packedArray","element":"u32","minItems":1,"maxItems":262144}});
    let record = json!({"root":{"kind":"record","fields":[
        {"name":"z","schema":{"kind":"number"}},
        {"name":"a","schema":{"kind":"named","id":"samples"}}
    ]},"definitions":[{"id":"samples","schema":{"kind":"list","maxItems":5,"item":{"kind":"number"}}}]});
    let contract = |key, input: &Value, bytes| {
        json!({
            "owner": OWNER, "key": key, "minor": 0, "documentation":"Transform bounded test samples.",
            "input": input, "output": input, "participation":["provide"], "cardinality":"single",
            "selection":"project", "classes":["wasm"],
            "budget":{"maxInputBytes":bytes,"maxOutputBytes":bytes,"timeoutMs":1000},
            "permissions":[], "fallback":"rejectInvocation", "preparation":"prepare", "retirement":"cancel"
        })
    };
    serde_json::from_value(json!({
        "format":"golden.package/1", "sdkAbi":1, "id":OWNER, "name":"Wasm fixture", "version":"1.0.0",
        "publishes":[contract(BULK, &array, MAX_PACKED_BYTES), contract(RECORD, &record, 1024)],
        "contributes":[
            {"id":"bulk","contract":"studio.wasm.bulk","major":1,"kind":"provide","execution":"wasm","wasm":"bulk.wasm"},
            {"id":"record","contract":"studio.wasm.record","major":1,"kind":"provide","execution":"wasm","wasm":"record.wasm"}
        ],
    })).unwrap()
}

fn host(profile: &Path) -> ProductionRuntime<WasmApp> {
    ProductionRuntime::with_extension_store(
        create_new_project_engine::<WasmApp>().unwrap(),
        UiProjectFileSpec::default(),
        Some(PackageStore::open(profile, ArchiveLimits::default()).unwrap()),
    )
    .unwrap()
}

fn stage(runtime: &ProductionRuntime<WasmApp>, archive: &[u8]) {
    let manager = runtime.extensions();
    let selection = manager.stage(archive.to_vec()).unwrap();
    manager.apply(ExtensionChange::Enable { selection }).unwrap();
}

#[test]
fn malformed_packed_and_structured_spans_are_rejected_after_worker_execution() {
    let module = |source: &str, span: u64| {
        wat::parse_str(format!(
            r#"(module (memory (export "memory") 1) {source}
                (func (export "alloc") (param i32) (result i32) i32.const 0)
                (func (export "run") (param i32 i32) (result i64) i64.const {span}))"#
        ))
        .unwrap()
    };
    let noncanonical = r#"{"z":6,"a":[]}"#;
    let data = format!("(data (i32.const 128) {noncanonical:?})");
    let artifact = PackageArtifact::pack(
        manifest(),
        [
            ("bulk.wasm".parse().unwrap(), module("", 3)),
            (
                "record.wasm".parse().unwrap(),
                module(&data, (128 << 32) | noncanonical.len() as u64),
            ),
        ]
        .into(),
        ArchiveLimits::default(),
    )
    .unwrap();
    let profile = tempfile::tempdir().unwrap();
    let runtime = host(profile.path());
    stage(&runtime, artifact.archive_bytes());
    let lease = runtime.extension_registry().lease(&OWNER.parse().unwrap()).unwrap();
    let invoke = |key: &str, provider: &str, data: &[u8]| {
        let route = runtime
            .resolve_published_decision(&lease, &key.parse().unwrap())
            .unwrap()
            .unwrap();
        runtime.invoke_published_decision(&route, ChoiceRequest::Keyed(&provider.parse().unwrap()), data)
    };
    for (key, provider, data, message) in [
        (BULK, "studio.wasm:bulk", &[0, 0, 0][..], "partial numeric element"),
        (BULK, "studio.wasm:bulk", &[0, 0, 0, 0][..], "partial numeric element"),
        (
            RECORD,
            "studio.wasm:record",
            br#"{"z":4,"a":[]}"#.as_slice(),
            "canonical JSON",
        ),
    ] {
        let error = invoke(key, provider, data).err().unwrap();
        assert_eq!(error.code, DiagnosticCode::InvalidPayload);
        assert!(error.message.contains(message), "{}", error.message);
    }
}

#[test]
#[ignore = "requires wasm32-unknown-unknown, Node and the installed author tool dependencies"]
fn generated_guests_are_built_packed_and_run_by_the_production_host() {
    let scratch = tempfile::tempdir().unwrap();
    let root = scratch.path();
    let profile = root.join("profile");
    let runtime = host(&profile);
    let sdk = root.join("sdk");
    let placeholder = PackageArtifact::pack(
        manifest(),
        [
            ("bulk.wasm".parse().unwrap(), vec![0]),
            ("record.wasm".parse().unwrap(), vec![0]),
        ]
        .into(),
        ArchiveLimits::default(),
    )
    .unwrap();
    SdkExport::publisher(&placeholder).unwrap().write_to(&sdk).unwrap();
    let project = root.join("extension");
    fs::create_dir(&project).unwrap();
    fs::write(
        project.join("extension.ts"),
        include_str!("fixtures/wasm_guest/extension.ts"),
    )
    .unwrap();
    fs::write(
        root.join("host.json"),
        runtime.extension_registry().description().canonical_bytes().unwrap(),
    )
    .unwrap();
    for (name, source) in [
        ("bulk", include_str!("fixtures/wasm_guest/bulk.rs")),
        ("record", include_str!("fixtures/wasm_guest/record.rs")),
    ] {
        let guest = root.join(name);
        fs::create_dir(&guest).unwrap();
        fs::copy(sdk.join("wasm_guest.rs"), guest.join("wasm_guest.rs")).unwrap();
        fs::copy(sdk.join("wasm_guest_Cargo.toml"), guest.join("Cargo.toml")).unwrap();
        fs::write(guest.join("guest.rs"), source).unwrap();
        let cargo = |args: &[&str]| {
            run(Command::new(env!("CARGO"))
                .args(args)
                .current_dir(&guest)
                .env("CARGO_TARGET_DIR", root.join("target")));
        };
        cargo(&["generate-lockfile", "--offline"]);
        cargo(&[
            "build",
            "--locked",
            "--offline",
            "--release",
            "--target",
            "wasm32-unknown-unknown",
        ]);
        fs::copy(
            root.join("target/wasm32-unknown-unknown/release/golden_extension_guest.wasm"),
            project.join(format!("{name}.wasm")),
        )
        .unwrap();
    }
    let golden = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let native = std::env::var_os("GOLDEN_EXTENSION_ARCHIVE").expect("path to the locked archive backend build");
    let archive = root.join("extension.golden-extension");
    run(Command::new("node")
        .arg(golden.join("packages/golden-extension-tool/cli.mjs"))
        .arg("pack")
        .arg(&project)
        .arg("--out")
        .arg(&archive)
        .arg("--host")
        .arg(root.join("host.json"))
        .arg("--json")
        .env("GOLDEN_EXTENSION_ARCHIVE", native));
    stage(&runtime, &fs::read(archive).unwrap());

    let lease = runtime.extension_registry().lease(&OWNER.parse().unwrap()).unwrap();
    let invoke = |key: &str, provider: &str, data: &[u8]| {
        let route = runtime
            .resolve_published_decision(&lease, &key.parse().unwrap())
            .unwrap()
            .unwrap();
        runtime.invoke_published_decision(&route, ChoiceRequest::Keyed(&provider.parse().unwrap()), data)
    };
    let trap = invoke(BULK, "studio.wasm:bulk", &7_u32.to_le_bytes()).err().unwrap();
    assert_eq!(trap.code, DiagnosticCode::GuestFault);
    // This call exceeds Golden's structured control byte and value limits.
    let input: Vec<u8> = (0..70_000u32).flat_map(u32::to_le_bytes).collect();
    let bulk = invoke(BULK, "studio.wasm:bulk", &input).unwrap();
    let values = bulk.output.as_array().unwrap();
    assert_eq!(values.len(), 70_000);
    assert!(
        values
            .iter()
            .zip(0..70_000u32)
            .all(|(value, index)| value.as_u64() == Some(u64::from(index * 2)))
    );
    let record = invoke(RECORD, "studio.wasm:record", br#"{ "z": 4.0, "a": [1.5, 2.5] }"#).unwrap();
    assert_eq!(record.output, json!({"a":[3,5],"z":8}));
    runtime
        .extensions()
        .apply(ExtensionChange::Disable {
            package: OWNER.parse().unwrap(),
        })
        .unwrap();
    assert!(runtime.extension_registry().lease(&OWNER.parse().unwrap()).is_none());
}

fn run(command: &mut Command) {
    let result = command.output().unwrap();
    assert!(
        result.status.success(),
        "{command:?}\n{}\n{}",
        String::from_utf8_lossy(&result.stdout),
        String::from_utf8_lossy(&result.stderr)
    );
}
