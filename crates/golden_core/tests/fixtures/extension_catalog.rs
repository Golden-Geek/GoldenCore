use std::{cell::RefCell, collections::BTreeMap};

use golden_core::{
    app::ProjectLifecycle,
    blueprints::BlueprintDecl,
    extensions::{
        AUTHORED_ITEM_KIND, ArchiveLimits, Cardinality, ContractDescriptor, ContractResult, Diagnostic, DiagnosticCode,
        DiagnosticPhase, ExecutionClass, ExtensionBuilder, FallbackPolicy, FeatureBudget, Field, PackageArtifact,
        Participation, PreparationPolicy, ResolvedContribution, RetirementPolicy, Schema, SchemaDocument,
        SelectionScope, extension_blueprint_id,
    },
    node::{Folder, Node, UserContainerRules},
};
use serde_json::json;

pub const CATALOG_TYPE: &str = "blueprint::extensions::fixture.folders:folder";

type PreflightHook = Box<dyn Fn(&ResolvedContribution) -> ContractResult<()>>;
thread_local! {
    static PREFLIGHT: RefCell<Option<PreflightHook>> = const { RefCell::new(None) };
}

pub fn with_preflight<R>(
    hook: impl Fn(&ResolvedContribution) -> ContractResult<()> + 'static,
    run: impl FnOnce() -> R,
) -> R {
    struct Reset;
    impl Drop for Reset {
        fn drop(&mut self) {
            PREFLIGHT.with(|slot| *slot.borrow_mut() = None);
        }
    }
    PREFLIGHT.with(|slot| *slot.borrow_mut() = Some(Box::new(hook)));
    let _reset = Reset;
    run()
}

#[golden_core::node("extension_catalog_root")]
pub struct Root {}

#[golden_core::node("extension_catalog_root", from_struct)]
impl Node for Root {
    fn user_container_rules(&self) -> Option<UserContainerRules> {
        Some(UserContainerRules::new(&["folder", AUTHORED_ITEM_KIND]))
    }
}

golden_core::define_node_enum!(
    pub enum CatalogNode {
        Root,
    }
);

impl ProjectLifecycle for CatalogNode {
    fn application_id() -> &'static str {
        "catalog"
    }

    fn create_project_root() -> Self {
        Root::new().into()
    }

    fn register_extensions(builder: &mut ExtensionBuilder<'_>) -> ContractResult<()> {
        let empty = SchemaDocument {
            root: Schema::Record { fields: Vec::new() },
            definitions: Vec::new(),
        };
        builder.catalog(ContractDescriptor {
            owner: "catalog".parse().unwrap(),
            key: "catalog.folders.item@1".parse().unwrap(),
            minor: 0,
            documentation: "Add a declarative folder template to the ordinary item catalog.".into(),
            input: empty.clone(),
            output: empty,
            contribution: Some(SchemaDocument {
                root: Schema::Record {
                    fields: vec![Field {
                        name: "label".into(),
                        required: true,
                        schema: Schema::String { max_bytes: 64 },
                    }],
                },
                definitions: Vec::new(),
            }),
            participation: [Participation::Contribute].into(),
            cardinality: Cardinality::Multiple,
            selection: SelectionScope::None,
            classes: [ExecutionClass::Rust].into(),
            budget: FeatureBudget {
                max_input_bytes: 1024,
                max_output_bytes: 1024,
                timeout_ms: 500,
            },
            permissions: Vec::new(),
            default_implementation: None,
            fallback: FallbackPolicy::RejectInvocation,
            preparation: PreparationPolicy::Prepare,
            retirement: RetirementPolicy::Cancel,
        })
    }

    fn prepare_extension_catalog(entry: &ResolvedContribution) -> ContractResult<BlueprintDecl<Self>> {
        PREFLIGHT.with(|slot| slot.borrow().as_ref().map_or(Ok(()), |hook| hook(entry)))?;
        let label = entry
            .declaration
            .data
            .as_ref()
            .and_then(|data| data["label"].as_str())
            .filter(|label| !label.trim().is_empty())
            .ok_or_else(|| {
                Box::new(Diagnostic::new(
                    DiagnosticPhase::Prepare,
                    DiagnosticCode::InvalidPayload,
                    "folder label is empty",
                ))
            })?;
        let owned_label = label.to_owned();
        Ok(BlueprintDecl::new(
            extension_blueprint_id(&entry.key.implementation),
            label,
            "folder",
            move || Folder::new(owned_label.clone()).into(),
        ))
    }
}

pub fn artifact(version: &str, label: &str) -> PackageArtifact {
    catalog_artifact("fixture.folders", version, label, None)
}

pub fn catalog_artifact(package: &str, version: &str, label: &str, provider: Option<&str>) -> PackageArtifact {
    let dependencies: Vec<_> = provider
        .into_iter()
        .map(|provider| json!({"id":provider, "range":"^1"}))
        .collect();
    let manifest = serde_json::from_value(json!({
        "format":"golden.package/1", "sdkAbi":1, "id":package,
        "name":"Folder contribution", "version":version,
        "dependencies": dependencies,
        "requires":[{"id":"catalog.folders.item","major":1}],
        "contributes":[{
            "id":"folder", "contract":"catalog.folders.item", "major":1,
            "kind":"contribute", "data":{"label":label}
        }]
    }))
    .unwrap();
    PackageArtifact::pack(manifest, BTreeMap::new(), ArchiveLimits::default()).unwrap()
}
