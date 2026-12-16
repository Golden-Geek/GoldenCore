use std::{
    collections::BTreeMap,
    fmt::Write,
    fs::{self, OpenOptions},
    io::{self, Read, Write as _},
    path::Path,
};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use ts_rs::TS;

use crate::{
    ContentDigest, ContractAvailability, ContractDescriptor, ContractResult, ExecutionClass, HostDescription,
    PackageArtifact, PackageId, PackageVersion, SchemaDocument, SchemaLimits, ServiceDescriptor,
    canonical::canonical_serialized, diagnostic::invalid_contract, payload::decode_bounded_json,
};

mod wasm;

/// Portable definitions from an immutable publisher archive.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PublisherDescription {
    pub sdk_abi: u32,
    pub package: PackageId,
    pub name: String,
    pub version: PackageVersion,
    pub digest: ContentDigest,
    pub contracts: Vec<ContractDescriptor>,
    pub services: Vec<ServiceDescriptor>,
}

/// The authoring files produced from checked host or publisher declarations.
pub struct SdkExport {
    files: BTreeMap<&'static str, Vec<u8>>,
}

impl HostDescription {
    /// Reads an offline export without accepting duplicate JSON keys or consulting local state.
    pub fn read(reader: impl Read) -> ContractResult<Self> {
        const MAX_EXPORT_BYTES: usize = 64 * 1024 * 1024;
        let mut bytes = Vec::new();
        reader
            .take(MAX_EXPORT_BYTES as u64 + 1)
            .read_to_end(&mut bytes)
            .map_err(|error| invalid_contract("", format!("could not read host export: {error}")))?;
        if bytes.len() > MAX_EXPORT_BYTES {
            return Err(invalid_contract("", "host export exceeds its byte limit"));
        }
        let description: Self = decode_bounded_json(&bytes, 64, MAX_EXPORT_BYTES / 4)
            .and_then(serde_json::from_value)
            .map_err(|error| invalid_contract("", format!("invalid host export: {error}")))?;
        description.check()?;
        Ok(description)
    }
}

impl SdkExport {
    /// Exports the actual host signature and platform availability.
    pub fn host(host: &HostDescription) -> ContractResult<Self> {
        let metadata = host.canonical_bytes()?;
        let reference = format!(
            "# {id} extension contracts\n\nHost build `{build}` and SDK ABI {abi}.\n\nSee `sdk.json` for platform, execution classes, permissions and limits.\n",
            id = host.id,
            build = markdown_literal(&host.build),
            abi = host.sdk_abi,
        );
        Self::render(
            ("sdk.json", metadata),
            reference,
            host.contracts
                .iter()
                .map(|contract| (&contract.descriptor, &contract.availability)),
            &[],
            host.limits,
        )
    }

    /// Exports only definitions owned by this exact publisher. Behavior stays in the archive.
    pub fn publisher(artifact: &PackageArtifact) -> ContractResult<Self> {
        let manifest = artifact.manifest();
        let mut description = PublisherDescription {
            sdk_abi: manifest.sdk_abi,
            package: manifest.id.clone(),
            name: manifest.name.clone(),
            version: manifest.version.clone(),
            digest: artifact.digest(),
            contracts: manifest.publishes.clone(),
            services: manifest.publishes_services.clone(),
        };
        description.contracts.sort_by(|left, right| left.key.cmp(&right.key));
        description.services.sort_by(|left, right| left.key.cmp(&right.key));
        for service in &mut description.services {
            service.methods.sort_by(|left, right| left.id.cmp(&right.id));
        }
        let metadata = canonical_serialized(&description)?;
        let reference = format!(
            "# {} extension contracts\n\nRelease `{}`, archive `{}` and SDK ABI {}.\n\nSee `publisher.json` for the published feature and service definitions.\n",
            description.package, description.version, description.digest, description.sdk_abi,
        );
        Self::render(
            ("publisher.json", metadata),
            reference,
            description
                .contracts
                .iter()
                .map(|contract| (contract, &ContractAvailability::Available)),
            &description.services,
            SchemaLimits::default(),
        )
    }

    pub fn file(&self, name: &str) -> Option<&[u8]> {
        self.files.get(name).map(Vec::as_slice)
    }

    /// Creates a new directory and removes files created by this call if writing fails.
    pub fn write_to(&self, destination: &Path) -> io::Result<()> {
        fs::create_dir(destination)?;
        let mut created = Vec::new();
        let result = (|| {
            for (name, bytes) in &self.files {
                let path = destination.join(name);
                let mut file = OpenOptions::new().create_new(true).write(true).open(&path)?;
                created.push(path);
                file.write_all(bytes)?;
                file.sync_all()?;
            }
            Ok(())
        })();
        if result.is_err() {
            for path in created {
                let _ = fs::remove_file(path);
            }
            let _ = fs::remove_dir(destination);
        }
        result
    }

    fn render<'a>(
        metadata: (&'static str, Vec<u8>),
        mut reference: String,
        features: impl IntoIterator<Item = (&'a ContractDescriptor, &'a ContractAvailability)>,
        services: &[ServiceDescriptor],
        limits: SchemaLimits,
    ) -> ContractResult<Self> {
        let mut features: Vec<_> = features.into_iter().collect();
        features.sort_by(|(left, _), (right, _)| left.key.cmp(&right.key));
        let mut export = Reference::default();
        let mut guest = wasm::GuestKit::default();
        for (index, (descriptor, availability)) in features.into_iter().enumerate() {
            export.feature(index, descriptor, availability, limits)?;
            if descriptor.classes.contains(&ExecutionClass::Wasm)
                && matches!(availability, ContractAvailability::Available)
            {
                guest.add(descriptor);
            }
        }
        for (index, descriptor) in services.iter().enumerate() {
            export.service(index, descriptor, limits)?;
        }
        reference.push_str(
            "\nUse `contracts.d.ts` with `@golden/sdk`. The data-only samples in `examples.json` fit their schemas.\n\nSome schemas require live authority or larger payloads than these examples provide.\n",
        );
        reference.push_str(&export.documentation);
        let declarations = format!(
            "// Generated by Golden Extensions.\nexport {{}};\n{}\ndeclare module \"@golden/sdk\" {{\n    interface FeatureContracts {{\n{}    }}\n    interface ServiceContracts {{\n{}    }}\n}}\n",
            export.aliases, export.features, export.services,
        );
        let examples = serde_json::json!({"features": export.feature_examples, "services": export.service_examples});
        let mut files: BTreeMap<_, _> = [
            metadata,
            ("contracts.d.ts", declarations.into_bytes()),
            ("examples.json", crate::canonical_bytes(&examples)?),
        ]
        .into();
        if let Some((source, instructions)) = guest.render() {
            files.insert("wasm_guest.rs", source.into_bytes());
            files.insert("wasm_guest_Cargo.toml", wasm::CARGO_TEMPLATE.as_bytes().to_vec());
            reference.push_str(&instructions);
        }
        files.insert("REFERENCE.md", reference.into_bytes());
        Ok(Self { files })
    }
}

#[derive(Default)]
struct Reference {
    aliases: String,
    features: String,
    services: String,
    documentation: String,
    feature_examples: BTreeMap<String, Map<String, Value>>,
    service_examples: BTreeMap<String, BTreeMap<String, Map<String, Value>>>,
}

impl Reference {
    fn feature(
        &mut self,
        index: usize,
        descriptor: &ContractDescriptor,
        availability: &ContractAvailability,
        limits: SchemaLimits,
    ) -> ContractResult<()> {
        let key = descriptor.key.to_string();
        let mut example = Map::new();
        let input = self.schema(
            &descriptor.input,
            limits,
            &format!("Feature{index}Input"),
            "input",
            &mut example,
        )?;
        let output = self.schema(
            &descriptor.output,
            limits,
            &format!("Feature{index}Output"),
            "output",
            &mut example,
        )?;
        let contribution = descriptor
            .contribution
            .as_ref()
            .map(|schema| {
                self.schema(
                    schema,
                    limits,
                    &format!("Feature{index}Contribution"),
                    "contribution",
                    &mut example,
                )
            })
            .transpose()?
            .unwrap_or_else(|| "never".into());
        let status = match availability {
            ContractAvailability::Available => "available",
            ContractAvailability::Unavailable { .. } => "unavailable",
        };
        let participation = serde_json::to_value(&descriptor.participation).expect("serializable participation");
        let participation = participation
            .as_array()
            .expect("participation list")
            .iter()
            .map(Value::to_string)
            .collect::<Vec<_>>()
            .join(" | ");
        let _ = writeln!(
            self.features,
            "        {key:?}: {{ input: {input}; output: {output}; contribution: {contribution}; availability: {status:?}; participation: {participation} }};"
        );
        if !example.is_empty() {
            self.feature_examples.insert(key.clone(), example);
        }
        let _ = writeln!(
            self.documentation,
            "\n## `{key}`\n\nOwner `{}`, minor {} and status `{status}`.\n",
            descriptor.owner, descriptor.minor,
        );
        if let ContractAvailability::Unavailable { reason } = availability {
            for line in reason.lines() {
                let _ = writeln!(self.documentation, "    {line}");
            }
            self.documentation.push('\n');
        }
        for line in descriptor.documentation.lines() {
            let _ = writeln!(self.documentation, "    {line}");
        }
        Ok(())
    }

    fn service(&mut self, index: usize, descriptor: &ServiceDescriptor, limits: SchemaLimits) -> ContractResult<()> {
        let key = descriptor.key.to_string();
        let _ = writeln!(self.services, "        {key:?}: {{");
        let _ = writeln!(
            self.documentation,
            "\n## `{key}`\n\nPublisher `{}`, minor {}.\n",
            descriptor.owner, descriptor.minor,
        );
        let mut examples = BTreeMap::new();
        for (method_index, method) in descriptor.methods.iter().enumerate() {
            let id = method.id.to_string();
            let mut example = Map::new();
            let prefix = format!("Service{index}Method{method_index}");
            let input = self.schema(&method.input, limits, &format!("{prefix}Input"), "input", &mut example)?;
            let output = self.schema(
                &method.output,
                limits,
                &format!("{prefix}Output"),
                "output",
                &mut example,
            )?;
            let scope = method.scope.as_str();
            let _ = writeln!(
                self.services,
                "            {id:?}: {{ input: {input}; output: {output}; scope: {scope:?} }};"
            );
            let _ = writeln!(self.documentation, "- `{id}` uses Service scope `{scope}`.");
            if !example.is_empty() {
                examples.insert(id, example);
            }
        }
        self.services.push_str("        };\n");
        if !examples.is_empty() {
            self.service_examples.insert(key, examples);
        }
        Ok(())
    }

    fn schema(
        &mut self,
        schema: &SchemaDocument,
        limits: SchemaLimits,
        types_name: &str,
        label: &str,
        example: &mut Map<String, Value>,
    ) -> ContractResult<String> {
        let compiled = schema.clone().compile_with_limits(limits)?;
        let (root, definitions) = compiled.sdk_types(types_name);
        self.aliases.push_str(&definitions);
        if let Some(value) = compiled.sdk_example() {
            example.insert(label.into(), value);
        }
        Ok(root)
    }
}

fn markdown_literal(value: &str) -> String {
    value.replace(['\n', '\r', '`'], " ")
}
