use std::{
    collections::BTreeMap,
    env,
    ffi::OsString,
    fs::File,
    io::{self, Write},
    path::{Path, PathBuf},
    process::ExitCode,
};

use golden_extensions::{
    ArchiveLimits, ContractResult, Diagnostic, DiagnosticCode, DiagnosticPhase, HostDescription, MAX_REGISTRATIONS,
    PackageArtifact, PackageFormat, PackageId, PackageRevision, SdkExport,
};
use serde_json::{Value, json};

const USAGE: &str = concat!(
    "Golden extension archive and SDK backend\n",
    "  host-sdk HOST OUTPUT-DIRECTORY\n",
    "  starter-sdk HOST PACKAGE OUTPUT-DIRECTORY\n",
    "  publisher-sdk ARCHIVE OUTPUT-DIRECTORY [--host HOST] [--dependency ARCHIVE ...]\n",
    "  inspect ARCHIVE [--host HOST] [--dependency ARCHIVE ...]\n",
    "  validate ARCHIVE [--host HOST] [--dependency ARCHIVE ...]\n",
    "  pack OUTPUT [--host HOST] [--dependency ARCHIVE ...]   (compiler payload on stdin)\n",
    "  publish ARCHIVE OUTPUT [--host HOST] [--dependency ARCHIVE ...]\n",
);

fn main() -> ExitCode {
    let args: Vec<_> = env::args_os().skip(1).collect();
    if matches!(args.as_slice(), [flag] if flag == "--help" || flag == "-h") {
        print!("{USAGE}");
        return ExitCode::SUCCESS;
    }
    match run(&args) {
        Ok((result, compatible)) => {
            println!("{result}");
            if compatible {
                ExitCode::SUCCESS
            } else {
                ExitCode::from(2)
            }
        }
        Err(error) => {
            eprintln!("{}", json!({"diagnostic": error}));
            ExitCode::from(2)
        }
    }
}

fn run(args: &[OsString]) -> ContractResult<(Value, bool)> {
    let [command, rest @ ..] = args else {
        return Err(usage("an operation is required"));
    };
    match (command.to_str(), rest) {
        (Some("host-sdk"), [source, output]) => {
            let host = HostDescription::read(open(source)?)?;
            host_sdk(&host, output)
        }
        (Some("starter-sdk"), [source, package, output]) => {
            let host = HostDescription::read(open(source)?)?;
            let id: PackageId = package
                .to_str()
                .ok_or_else(|| usage("package ID must be UTF-8"))?
                .parse()
                .map_err(|error: golden_extensions::InvalidIdentity| usage(&error.to_string()))?;
            for namespace in [&host.id, &"golden".parse().expect("valid reserved namespace")] {
                id.check_external(namespace)
                    .map_err(|error| diagnostic(DiagnosticCode::Conflict, error.to_string()))?;
            }
            host_sdk(&host, output)
        }
        (Some("publisher-sdk"), [source, output, options @ ..]) => {
            let artifact = PackageArtifact::read(open(source)?, ArchiveLimits::default())?;
            let inputs = Inputs::parse(options)?;
            let mut result = json!({"digest": artifact.digest()});
            if inputs.host.is_some() {
                let (report, compatible) = inputs.report(&artifact)?;
                if !compatible {
                    return Ok((report, false));
                }
                result["hostDigest"] = report["hostDigest"].clone();
                result["selectedDependencies"] = report["selectedDependencies"].clone();
            }
            export(SdkExport::publisher(&artifact)?, output)?;
            Ok((result, true))
        }
        (Some(command @ ("inspect" | "validate" | "pack")), [file, options @ ..]) => {
            let limits = ArchiveLimits::default();
            let artifact = if command == "pack" {
                PackageArtifact::pack_compiler_output(io::stdin().lock(), limits)?
            } else {
                PackageArtifact::read(open(file)?, limits)?
            };
            let (report, compatible) = Inputs::parse(options)?.report(&artifact)?;
            if command == "pack" && compatible {
                publish(&artifact, Path::new(file), limits)?;
            }
            Ok((report, command == "inspect" || compatible))
        }
        (Some("publish"), [source, output, options @ ..]) => {
            let limits = ArchiveLimits::default();
            let artifact = PackageArtifact::read(open(source)?, limits)?;
            let (report, compatible) = Inputs::parse(options)?.report(&artifact)?;
            if compatible {
                publish(&artifact, Path::new(output), limits)?;
            }
            Ok((report, compatible))
        }
        _ => Err(usage("unknown operation or arguments")),
    }
}

fn host_sdk(host: &HostDescription, output: &OsString) -> ContractResult<(Value, bool)> {
    export(SdkExport::host(host)?, output)?;
    Ok((
        json!({
            "hostDigest": host.digest()?,
            "sdkAbi": host.sdk_abi,
            "archiveLimits": ArchiveLimits::default(),
            "packageFormat": PackageFormat::GoldenPackage1,
        }),
        true,
    ))
}

#[derive(Default)]
struct Inputs {
    host: Option<HostDescription>,
    dependencies: BTreeMap<PackageId, PackageRevision>,
}

impl Inputs {
    fn parse(args: &[OsString]) -> ContractResult<Self> {
        let mut host_file = None;
        let mut dependency_files = Vec::new();
        let mut args = args.iter();
        while let Some(flag) = args.next() {
            let path = args.next().ok_or_else(|| usage("options require a path"))?;
            match flag.to_str() {
                Some("--host") if host_file.is_none() => host_file = Some(path),
                Some("--dependency") if dependency_files.len() < MAX_REGISTRATIONS => dependency_files.push(path),
                Some("--dependency") => return Err(usage("too many selected dependencies")),
                _ => return Err(usage("unknown option or repeated --host")),
            }
        }
        let host = host_file.map(|file| HostDescription::read(open(file)?)).transpose()?;
        if host.is_none() && !dependency_files.is_empty() {
            return Err(usage("selected dependencies require --host"));
        }
        let mut result = Self {
            host,
            dependencies: BTreeMap::new(),
        };
        for path in dependency_files {
            let artifact = PackageArtifact::read(open(path)?, ArchiveLimits::default())?;
            let id = artifact.manifest().id.clone();
            if result.dependencies.insert(id.clone(), artifact.revision()).is_some() {
                return Err(diagnostic(
                    DiagnosticCode::Conflict,
                    format!("more than one selected revision of {id}"),
                ));
            }
        }
        Ok(result)
    }

    fn report(&self, artifact: &PackageArtifact) -> ContractResult<(Value, bool)> {
        let compatibility = self
            .host
            .as_ref()
            .map(|host| artifact.offline_compatibility(host, &self.dependencies))
            .transpose()?;
        let compatible = compatibility.as_ref().is_none_or(|report| report.compatible);
        let host_digest = self.host.as_ref().map(HostDescription::digest).transpose()?;
        let selected_dependencies: Vec<_> = self
            .dependencies
            .iter()
            .map(
                |(id, revision)| json!({"id": id, "version": revision.manifest().version, "digest": revision.digest()}),
            )
            .collect();
        Ok((
            json!({
                "structure": "valid",
                "inspection": artifact.inspection(),
                "hostDigest": host_digest,
                "selectedDependencies": selected_dependencies,
                "compatibility": compatibility,
                "preparation": "unverified",
            }),
            compatible,
        ))
    }
}

fn export(export: SdkExport, output: &OsString) -> ContractResult<()> {
    export
        .write_to(Path::new(output))
        .map_err(|error| io_error("write SDK", error))
}

fn open(path: &OsString) -> ContractResult<File> {
    File::open(PathBuf::from(path)).map_err(|error| io_error("open input", error))
}

fn publish(artifact: &PackageArtifact, output: &Path, limits: ArchiveLimits) -> ContractResult<()> {
    let parent = output
        .parent()
        .filter(|path| !path.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let mut temporary = tempfile::NamedTempFile::new_in(parent).map_err(|error| io_error("stage archive", error))?;
    temporary
        .write_all(artifact.archive_bytes())
        .map_err(|error| io_error("write archive", error))?;
    temporary
        .as_file()
        .sync_all()
        .map_err(|error| io_error("sync archive", error))?;
    let reopened = temporary.reopen().map_err(|error| io_error("reopen archive", error))?;
    if PackageArtifact::read(reopened, limits)?.digest() != artifact.digest() {
        return Err(diagnostic(
            DiagnosticCode::InvalidPackage,
            "staged archive differs from compiled bytes",
        ));
    }
    temporary
        .persist(output)
        .map_err(|error| io_error("publish archive", error.error))?;
    Ok(())
}

fn usage(message: &str) -> Box<Diagnostic> {
    let mut error = diagnostic(DiagnosticCode::InvalidPayload, message);
    error.details.recovery = Some("Run golden_extension_archive --help for the supported arguments.".into());
    error
}

fn io_error(action: &str, error: io::Error) -> Box<Diagnostic> {
    diagnostic(DiagnosticCode::Rejected, format!("could not {action}: {error}"))
}

fn diagnostic(code: DiagnosticCode, message: impl Into<String>) -> Box<Diagnostic> {
    Box::new(Diagnostic::new(DiagnosticPhase::Inspect, code, message))
}
