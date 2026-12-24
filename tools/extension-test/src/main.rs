use std::{
    collections::{BTreeMap, BTreeSet},
    env,
    ffi::OsString,
    fs::File,
    io::{self, Read},
    process::ExitCode,
    time::Duration,
};

use golden_extensions::{
    ArchiveLimits, ContractDescriptor, ContractKey, ContractResult, Contribution, Diagnostic, DiagnosticCode,
    DiagnosticPhase, ExecutionClass, HostDescription, LocalId, MAX_REGISTRATIONS, ModifierStage, PackageArtifact,
    PackageId, PackageManifest, PackageRevision, Participation, ReferenceUse, SchemaLimits, resolve_bundle_source,
};
use golden_io::WorkerCancellation;
use golden_script::{
    BehaviorError, BehaviorServiceHandle, BehaviorServiceHost, BehaviorServiceReply, PendingBehaviorService,
    QuickJsBehavior,
};
use serde::Deserialize;
use serde_json::{Value, json};

const MAX_CASE_BYTES: u64 = 1024 * 1024;
const MAX_CASES: usize = 64;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Case {
    id: LocalId,
    contribution: LocalId,
    input: Value,
    expect: Value,
}

fn main() -> ExitCode {
    let args: Vec<_> = env::args_os().skip(1).collect();
    match run(&args) {
        Ok(report) => {
            println!("{report}");
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("{}", json!({"diagnostic": error}));
            ExitCode::from(2)
        }
    }
}

fn run(args: &[OsString]) -> ContractResult<Value> {
    let [package, host, dependencies @ ..] = args else {
        return Err(issue(
            DiagnosticCode::InvalidPayload,
            "pass an archive, host SDK and selected dependencies",
        ));
    };
    if dependencies.len() > MAX_REGISTRATIONS {
        return Err(issue(DiagnosticCode::InvalidPayload, "too many selected dependencies"));
    }
    let host = HostDescription::read(open(host)?)?;
    let artifact = PackageArtifact::read(open(package)?, ArchiveLimits::default())?;
    let mut selected = BTreeMap::new();
    for path in dependencies {
        let dependency = PackageArtifact::read(open(path)?, ArchiveLimits::default())?;
        if selected
            .insert(dependency.manifest().id.clone(), dependency.revision())
            .is_some()
        {
            return Err(issue(
                DiagnosticCode::Conflict,
                "more than one selected revision of a dependency",
            ));
        }
    }
    let compatibility = artifact.offline_compatibility(&host, &selected)?;
    if let Some(failure) = compatibility.diagnostics.into_iter().find(|item| item.blocking) {
        return Err(Box::new(failure.diagnostic));
    }
    let cases = cases(io::stdin().lock())?;
    let manifest = artifact.manifest();
    let (path, source) = manifest
        .behavior
        .as_ref()
        .and_then(|path| artifact.file(path.as_str()).map(|source| (path, source)))
        .ok_or_else(|| issue(DiagnosticCode::Unavailable, "this package has no behavior to test"))?;
    let source_map = artifact.bundle_source_map(path);
    let (features, services) = manifest.behavior_bindings();
    let mut passed = Vec::new();
    for case in cases {
        let result = (|| {
            let contribution = manifest
                .contributes
                .iter()
                .find(|entry| entry.id == case.contribution)
                .ok_or_else(|| issue(DiagnosticCode::Unavailable, "no matching contribution"))?;
            if compatibility.unavailable_contributions.contains(&contribution.id) {
                return Err(issue(
                    DiagnosticCode::Unavailable,
                    "the selected host cannot bind this contribution",
                ));
            }
            let descriptor = feature_descriptor(manifest, &host, &selected, &contribution.key()).ok_or_else(|| {
                issue(
                    DiagnosticCode::Unavailable,
                    "the checked contract definition is missing",
                )
            })?;
            let guest = QuickJsBehavior::activate_composites_for_author_test(
                source,
                features.clone(),
                manifest.composite_bindings(),
                services.clone(),
                WorkerCancellation::default(),
            )
            .map_err(|error| guest_error(DiagnosticPhase::Prepare, error, source_map))?;
            invoke(&guest, contribution, descriptor, host.limits, &case, source_map)
        })()
        .map_err(|mut diagnostic| {
            diagnostic.package = Some(manifest.id.clone());
            diagnostic.declaration = Some(case.id.to_string());
            diagnostic
        })?;
        passed.push(json!({"id": case.id, "contribution": case.contribution, "actual": result}));
    }
    Ok(json!({
        "package": manifest.id,
        "digest": artifact.digest(),
        "tests": passed,
        "clock": "2000-01-01T00:00:00Z",
    }))
}

fn feature_descriptor<'a>(
    manifest: &'a PackageManifest,
    host: &'a HostDescription,
    selected: &'a BTreeMap<PackageId, PackageRevision>,
    key: &ContractKey,
) -> Option<&'a ContractDescriptor> {
    if let Some(descriptor) = manifest.publishes.iter().find(|descriptor| descriptor.key == *key) {
        return Some(descriptor);
    }
    let requirement = manifest
        .requires
        .iter()
        .chain(&manifest.optional)
        .find(|requirement| requirement.key() == *key)?;
    if let Some(owner) = &requirement.owner {
        return selected
            .get(owner)?
            .manifest()
            .publishes
            .iter()
            .find(|descriptor| descriptor.key == *key);
    }
    host.contracts
        .iter()
        .map(|contract| &contract.descriptor)
        .find(|descriptor| descriptor.key == *key)
}

fn cases(reader: impl Read) -> ContractResult<Vec<Case>> {
    let mut bytes = Vec::new();
    reader
        .take(MAX_CASE_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| issue(DiagnosticCode::InvalidPayload, error.to_string()))?;
    if bytes.len() as u64 > MAX_CASE_BYTES {
        return Err(issue(
            DiagnosticCode::InvalidPayload,
            "author cases exceed the byte budget",
        ));
    }
    let cases: Vec<Case> =
        serde_json::from_slice(&bytes).map_err(|error| issue(DiagnosticCode::InvalidPayload, error.to_string()))?;
    if cases.is_empty() || cases.len() > MAX_CASES {
        return Err(issue(
            DiagnosticCode::InvalidPayload,
            "supply between one and 64 author cases",
        ));
    }
    if cases.iter().map(|case| &case.id).collect::<BTreeSet<_>>().len() != cases.len() {
        return Err(issue(DiagnosticCode::Conflict, "author case IDs must be unique"));
    }
    Ok(cases)
}

// Isolated author cases exercise the local baseline with no installed children.
struct Isolated;
impl BehaviorServiceHost for Isolated {
    fn is_composite(&self) -> bool {
        true
    }
    fn feature_candidates(&self, _: &str) -> BehaviorServiceReply {
        Ok(b"[]".to_vec())
    }
    fn feature_catalog(&self, _: &str) -> BehaviorServiceReply {
        Ok(b"[]".to_vec())
    }
    fn resolve(&self, _: &str, _: &str) -> Result<Option<BehaviorServiceHandle>, Vec<u8>> {
        Err(b"null".to_vec())
    }
    fn start(&self, _: &BehaviorServiceHandle, _: Vec<u8>) -> Result<Box<dyn PendingBehaviorService>, Vec<u8>> {
        Err(b"null".to_vec())
    }
    fn is_cancelled(&self) -> bool {
        false
    }
}

fn invoke(
    guest: &QuickJsBehavior,
    contribution: &Contribution,
    contract: &ContractDescriptor,
    limits: SchemaLimits,
    case: &Case,
    source_map: Option<&[u8]>,
) -> ContractResult<Value> {
    let handler = contribution
        .handler
        .as_ref()
        .filter(|_| contribution.execution_class() == Some(ExecutionClass::QuickJs))
        .ok_or_else(|| issue(DiagnosticCode::Unsupported, "author cases require a QuickJS binding"))?;
    let (input, output) = match (contribution.kind, contribution.stage) {
        (Participation::Provide | Participation::Replace, _) => (&contract.input, &contract.output),
        (Participation::Modify, Some(ModifierStage::Input)) => (&contract.input, &contract.input),
        (Participation::Modify, Some(ModifierStage::Output)) => (&contract.output, &contract.output),
        _ => {
            return Err(issue(
                DiagnosticCode::Unsupported,
                "author cases require a decision or modifier",
            ));
        }
    };
    let input = input.clone().compile_with_limits(limits)?;
    let output = output.clone().compile_with_limits(limits)?;
    input.validate_scoped(&case.input, require_data)?;
    let bytes = golden_extensions::canonical_bytes(&case.input)?;
    if bytes.len() > contract.budget.max_input_bytes as usize {
        return Err(issue(
            DiagnosticCode::InvalidPayload,
            "case input exceeds the contract budget",
        ));
    }
    let limit = contract.budget.max_output_bytes as usize;
    let timeout = Duration::from_millis(u64::from(contract.budget.timeout_ms));
    let actual = if contribution.children.is_empty() {
        guest.invoke(handler.as_str(), &bytes, limit, timeout)
    } else {
        guest.invoke_service(
            handler.as_str(),
            &bytes,
            limit,
            std::time::Instant::now() + timeout,
            std::sync::Arc::new(Isolated),
        )
    }
    .map_err(|error| guest_error(DiagnosticPhase::Invoke, error, source_map))?;
    let actual = output.decode_scoped(&actual, require_data)?;
    if actual != case.expect {
        return Err(issue(
            DiagnosticCode::Rejected,
            format!("case {} expected {} and received {}", case.id, case.expect, actual),
        ));
    }
    Ok(actual)
}

fn require_data(_: ReferenceUse<'_>) -> Result<(), String> {
    Err("isolated author cases cannot use live references or resources".into())
}

fn open(path: &OsString) -> ContractResult<File> {
    File::open(path).map_err(|error| {
        issue(
            DiagnosticCode::Unavailable,
            format!("could not open test input: {error}"),
        )
    })
}

fn guest_error(phase: DiagnosticPhase, error: BehaviorError, source_map: Option<&[u8]>) -> Box<Diagnostic> {
    let source = match error {
        BehaviorError::GuestException { line, column } => {
            source_map.and_then(|map| resolve_bundle_source(map, line, column))
        }
        _ => None,
    };
    let (code, message) = match error {
        BehaviorError::Bindings(message) => (DiagnosticCode::InvalidPackage, message),
        BehaviorError::InvalidResult => (
            DiagnosticCode::InvalidPayload,
            "guest did not return bounded JSON".into(),
        ),
        BehaviorError::Timeout | BehaviorError::RequestTimeout => {
            (DiagnosticCode::Timeout, "guest exceeded its test budget".into())
        }
        BehaviorError::Cancelled | BehaviorError::RequestCancelled => {
            (DiagnosticCode::Cancelled, "guest test was cancelled".into())
        }
        BehaviorError::GuestFault | BehaviorError::GuestException { .. } => (
            DiagnosticCode::GuestFault,
            "guest failed in the bounded test runtime".into(),
        ),
    };
    let mut diagnostic = Diagnostic::new(phase, code, message);
    diagnostic.details.source = source;
    Box::new(diagnostic)
}

fn issue(code: DiagnosticCode, message: impl Into<String>) -> Box<Diagnostic> {
    Box::new(Diagnostic::new(DiagnosticPhase::Invoke, code, message))
}
