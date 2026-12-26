//! A trusted caller starts one generation. No model or credential is selected by guest code.
//! The short guest invocations release the package worker during the network round trip.
use std::time::Duration;

use serde::Deserialize;
use serde_json::{Value, json};

use super::{
    ContractKey, ContractResult, Diagnostic, DiagnosticCode, DiagnosticPhase, ExtensionLease, Field, PermissionKind,
    Schema, SchemaDocument, ServiceEffect, ServiceExecution,
};
use crate::{app::ProjectLifecycle, application::ProductionRuntime};

mod constraints;
mod provider;
pub use provider::{Connection, Provider};
mod session;
pub use session::{ApprovedRoute, ReviewedServiceCancellation, ReviewedServiceMethods, ReviewedServiceSession};
pub(super) use session::{RouteScope, restricted};

/// A reviewed route session used by structured generation.
pub type GenerationSession = ReviewedServiceSession;
/// Cancels a structured generation and expires its review.
pub type GenerationCancellation = ReviewedServiceCancellation;

pub use super::{AiGenerationReply as Generation, AiUsage as Usage};

/// The provider-facing part of a package's prepare result. Host controls stay local.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Prompt {
    /// Package-supplied instructions.
    pub instructions: String,
    /// User-selected context for this action.
    pub input: String,
}

/// Data a local host can pass to its provider after generation permission is checked.
pub struct Request {
    /// Text prepared by the admitted package.
    pub prompt: Prompt,
    /// A strict JSON schema derived from the selected finish method input.
    pub schema: Value,
}

fn error(code: DiagnosticCode, message: &'static str) -> Box<Diagnostic> {
    Box::new(Diagnostic::new(DiagnosticPhase::Invoke, code, message))
}

fn unsupported() -> Box<Diagnostic> {
    error(
        DiagnosticCode::InvalidContract,
        "Expected a package-owned read-only AI service with prepare and finish methods.",
    )
}

impl<T: ProjectLifecycle> ProductionRuntime<T> {
    /// Run one explicitly requested generation through the selected package's prepare/finish pair.
    /// Drop the future to cancel. The trusted caller supplies the host connection and limits concurrency.
    pub async fn generate_structured(
        &self,
        lease: &ExtensionLease,
        key: &ContractKey,
        input: &[u8],
        connection: &Connection,
    ) -> ContractResult<Generation> {
        self.generate_with(lease, key, input, |request| connection.send(request, &[]))
            .await
    }

    /// Use a trusted host adapter, for example a loopback model server. The adapter receives
    /// no host privileges from the package and must return the model JSON and token counts.
    pub async fn generate_with<F, R>(
        &self,
        lease: &ExtensionLease,
        key: &ContractKey,
        input: &[u8],
        send: F,
    ) -> ContractResult<Generation>
    where
        F: FnOnce(Request) -> R,
        R: Future<Output = ContractResult<(String, Usage)>>,
    {
        self.generate_with_images(lease, key, input, &[], |request, _| send(request))
            .await
    }

    /// Run a generation with host-approved review images. A package can further restrict
    /// attachments by returning the expected image count from prepare.
    pub async fn generate_with_images<'a, F, R>(
        &self,
        lease: &ExtensionLease,
        key: &ContractKey,
        input: &[u8],
        images: &'a [Vec<u8>],
        send: F,
    ) -> ContractResult<Generation>
    where
        F: FnOnce(Request, &'a [Vec<u8>]) -> R,
        R: Future<Output = ContractResult<(String, Usage)>>,
    {
        self.generate_with_schema(lease, key, input, images, |request, images, _| send(request, images))
            .await
    }

    /// Also provide the trusted transport with the selected result contract. This
    /// allows bounded local recovery before an invalid reply reaches a worker.
    pub async fn generate_with_schema<'a, F, R>(
        &self,
        lease: &ExtensionLease,
        key: &ContractKey,
        input: &[u8],
        images: &'a [Vec<u8>],
        send: F,
    ) -> ContractResult<Generation>
    where
        F: FnOnce(Request, &'a [Vec<u8>], SchemaDocument) -> R,
        R: Future<Output = ContractResult<(String, Usage)>>,
    {
        self.dispatch_generation(lease, key, input, images, None, send).await
    }

    async fn dispatch_generation<'a, F, R>(
        &self,
        lease: &ExtensionLease,
        key: &ContractKey,
        input: &[u8],
        images: &'a [Vec<u8>],
        scope: Option<&std::sync::Arc<RouteScope>>,
        send: F,
    ) -> ContractResult<Generation>
    where
        F: FnOnce(Request, &'a [Vec<u8>], SchemaDocument) -> R,
        R: Future<Output = ContractResult<(String, Usage)>>,
    {
        let project = self.current_project_generation();
        let registry = self.extension_registry();
        if let Some(scope) = scope {
            scope.check(&registry)?;
        }
        let package = registry.current_published_package(lease, key)?;
        let service = registry
            .plan()
            .and_then(|p| p.service(key))
            .filter(|service| {
                service.publisher == package.selection
                    && service.descriptor.execution == ServiceExecution::QuickJs
                    && service.descriptor.effect == ServiceEffect::ReadOnly
            })
            .ok_or_else(unsupported)?;
        let method = |id: &str| {
            service
                .descriptor
                .methods
                .iter()
                .find(|method| method.id.as_str() == id)
                .ok_or_else(unsupported)
        };
        let prepare = method("prepare")?;
        let finish = method("finish")?;
        if scope.is_none()
            && [
                "preflight",
                session::GENERATION_INSPECTION_METHOD,
                session::GENERATION_REFINEMENT_METHOD,
            ]
            .iter()
            .any(|id| method(id).is_ok())
        {
            return Err(restricted());
        }
        if prepare.scope != finish.scope
            || !package
                .grants
                .iter()
                .any(|grant| grant.kind == PermissionKind::AiGeneration && grant.scope == prepare.scope)
        {
            return Err(error(
                DiagnosticCode::PermissionDenied,
                "The AI generation scope has not been approved.",
            ));
        }
        let resolve = |method| {
            let mut handle = self
                .resolve_published_service_method(lease, key, method)?
                .ok_or_else(unsupported)?;
            handle.generation = scope.cloned();
            Ok::<_, Box<Diagnostic>>(handle)
        };
        let start = resolve(&prepare.id)?;
        let end = resolve(&finish.id)?;
        // Optional local post-processing has the same scope as the planner.
        // Only the validated finish result is paired with the original input.
        let compose = service
            .descriptor
            .methods
            .iter()
            .find(|method| method.id.as_str() == "compose-generation")
            .map(|method| {
                if method.scope != prepare.scope {
                    return Err(unsupported());
                }
                resolve(&method.id)
            })
            .transpose()?;
        let check = || {
            if let Some(scope) = scope {
                scope.check(&self.extension_registry())?;
            }
            lease.check()?;
            if self.current_project_generation() != project {
                return Err(error(
                    DiagnosticCode::StaleProject,
                    "The project changed during generation.",
                ));
            }
            Ok(())
        };
        let mut prepared = self.start_published_service_method(&start, input)?.receive().await?;
        if let Some(count) = prepared.as_object_mut().and_then(|record| record.remove("imageCount"))
            && (images.len() > 8 || count.as_u64() != Some(images.len() as u64))
        {
            return Err(error(
                DiagnosticCode::PermissionDenied,
                "Review images do not match the prepared generation request.",
            ));
        }
        // A planner may narrow or switch the response contract per invocation.
        // Resolve only published finish handlers of this same service. Never
        // accept a schema from the guest or pass this selector to a provider.
        let (finish, end) = match prepared
            .as_object_mut()
            .and_then(|record| record.remove("finishMethod"))
        {
            None => (finish, end),
            Some(Value::String(id)) if id == "finish" => (finish, end),
            Some(Value::String(id)) if id.starts_with("finish-") && id.len() > "finish-".len() => {
                let selected = method(&id)?;
                if selected.scope != prepare.scope {
                    return Err(error(
                        DiagnosticCode::PermissionDenied,
                        "The selected AI finish method must share the prepare scope.",
                    ));
                }
                (selected, resolve(&selected.id)?)
            }
            Some(_) => {
                return Err(error(
                    DiagnosticCode::InvalidPayload,
                    "Expected finish or a declared finish-variant method.",
                ));
            }
        };
        let mut document = finish.input.clone();
        let constrained = if let Some(value) = prepared
            .as_object_mut()
            .and_then(|record| record.remove("finishConstraints"))
        {
            constraints::narrow(&mut document, value)?;
            Some(document.clone().compile_with_limits(registry.description().limits)?)
        } else {
            None
        };
        // Transport and local decoding see the same narrowed contract as the
        // host. Service dispatch still validates the published method input.
        let schema = provider_schema::<false>(&document)?;
        let prompt: Prompt = serde_json::from_value(prepared).map_err(|_| {
            error(
                DiagnosticCode::InvalidPayload,
                "Expected instructions and input strings.",
            )
        })?;
        if prompt.input.trim().is_empty() {
            return Err(error(
                DiagnosticCode::InvalidPayload,
                "Enter a prompt before generating.",
            ));
        }
        check()?;
        let pending = send(Request { prompt, schema }, images, document);
        tokio::pin!(pending);
        let (text, usage) = loop {
            tokio::select! {
                result = &mut pending => break result?,
                _ = tokio::time::sleep(Duration::from_millis(50)) => check()?,
            }
        };
        check()?;
        if let Some(contract) = constrained {
            contract.decode(text.as_bytes())?;
        }
        // The standard guest wire decoder enforces the full Golden schema (including all limits)
        // before any model output can enter a package worker.
        let output = self
            .start_published_service_method(&end, text.as_bytes())?
            .receive()
            .await?;
        check()?;
        let output = if let Some(compose) = compose {
            let request: Value = serde_json::from_slice(input)
                .map_err(|_| error(DiagnosticCode::InvalidPayload, "Invalid generation request."))?;
            let payload = serde_json::to_vec(&json!({"request":request,"result":output}))
                .map_err(|_| error(DiagnosticCode::InvalidPayload, "Invalid composition input."))?;
            let composed = self
                .start_published_service_method(&compose, &payload)?
                .receive()
                .await?;
            check()?;
            composed
        } else {
            output
        };
        Ok(Generation { output, usage })
    }
}

// Use the common strict JSON schema subset. Keep Golden's byte, count and numeric bounds
// authoritative locally. No capability-bearing input can be synthesized by a provider.
impl Request {
    /// Add small array bounds for local constrained decoding. Keep the
    /// common cloud schema independent of backend-specific grammar support.
    pub fn with_local_bounds(mut self, document: &SchemaDocument) -> ContractResult<Self> {
        self.schema = provider_schema::<true>(document)?;
        Ok(self)
    }
}

fn provider_schema<const LOCAL: bool>(document: &SchemaDocument) -> ContractResult<Value> {
    fn invalid() -> Box<Diagnostic> {
        error(
            DiagnosticCode::InvalidContract,
            "AI results require a record with required, data-only fields.",
        )
    }
    fn record<const LOCAL: bool>(fields: &[Field], tag: Option<(&str, &str)>) -> ContractResult<Value> {
        let mut properties = serde_json::Map::new();
        if let Some((name, value)) = tag {
            properties.insert(name.to_owned(), json!({"type":"string","enum":[value]}));
        }
        for field in fields {
            if !field.required {
                return Err(invalid());
            }
            properties.insert(field.name.clone(), encode::<LOCAL>(&field.schema)?);
        }
        let required = properties.keys().collect::<Vec<_>>();
        Ok(json!({"type":"object", "properties":properties,"required":required,"additionalProperties":false}))
    }
    fn encode<const LOCAL: bool>(schema: &Schema) -> ContractResult<Value> {
        Ok(match schema {
            Schema::Boolean => json!({"type":"boolean"}),
            Schema::Integer { .. } => json!({"type":"integer"}),
            Schema::Number { .. } => json!({"type":"number"}),
            Schema::String { .. } | Schema::Uuid => json!({"type":"string"}),
            Schema::Enum { keys } => json!({"type":"string","enum":keys}),
            Schema::Record { fields } => record::<LOCAL>(fields, None)?,
            Schema::List {
                item,
                min_items,
                max_items,
            } => {
                let mut array = json!({"type":"array","items":encode::<LOCAL>(item)?});
                if LOCAL {
                    if *max_items <= 32 || (1..=32).contains(min_items) {
                        array["minItems"] = json!(min_items);
                    }
                    if *max_items <= 32 {
                        array["maxItems"] = json!(max_items);
                    }
                }
                array
            }
            Schema::TaggedUnion { tag, variants } => {
                let choices = variants
                    .iter()
                    .map(|v| record::<LOCAL>(&v.fields, Some((tag, v.id.as_str()))))
                    .collect::<ContractResult<Vec<_>>>()?;
                json!({"anyOf":choices})
            }
            Schema::Named { id } => json!({"$ref":format!("#/$defs/{id}")}),
            _ => return Err(invalid()),
        })
    }
    if !matches!(document.root, Schema::Record { .. }) {
        return Err(invalid());
    }
    let mut schema = encode::<LOCAL>(&document.root)?;
    for item in &document.definitions {
        schema["$defs"][item.id.as_str()] = encode::<LOCAL>(&item.schema)?;
    }
    Ok(schema)
}
