use super::*;
use crate::{
    app::ProjectGeneration,
    extensions::{ContentDigest, LocalId, QualifiedId, RegistrySnapshot, canonical_bytes, guest::QuotaPermit},
};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{
        Arc, Mutex, OnceLock, Weak,
        atomic::{AtomicBool, Ordering},
    },
    time::Instant,
};

const MAX_ROUTES: usize = 32;
const SESSION_LIFETIME: Duration = Duration::from_secs(15 * 60);

/// A package-selected handle checked against one exact catalog entry.
#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ApprovedRoute {
    /// Short alias scoped to this request.
    pub handle: LocalId,
    /// Publisher-qualified contract key and major.
    pub contract: ContractKey,
    /// Exact provider, with no fallback.
    pub implementation: QualifiedId,
    /// Opaque catalog revision returned during preflight.
    pub revision: ContentDigest,
    /// Opaque selections for declared inputs of this provider.
    #[serde(default)]
    pub children: Vec<crate::extensions::ChildChoice>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Selection {
    routes: Vec<ApprovedRoute>,
    request: Value,
}

/// Local, single-use guard. The host can inspect the shortlist before approving
/// a dispatch. Retaining it never keeps the registry or retired workers alive.
pub struct GenerationSession {
    pub(super) scope: Arc<RouteScope>,
    key: ContractKey,
    request: Vec<u8>,
    input_digest: ContentDigest,
    completed: bool,
    _permit: QuotaPermit,
}

/// Cancels transport, worker admission and Apply without granting dispatch.
#[derive(Clone)]
pub struct GenerationCancellation(Weak<RouteScope>);

impl GenerationCancellation {
    /// Stop this generation, including any pending transport.
    pub fn cancel(&self) {
        if let Some(scope) = self.0.upgrade() {
            scope.cancelled.store(true, Ordering::Release);
        }
    }
}

impl GenerationSession {
    /// Project generation and history state captured before preflight. Compare
    /// both when joining this session to previously captured application data.
    pub fn origin(&self) -> (ProjectGeneration, u64) {
        (self.scope.project, self.scope.history)
    }

    /// Actual decision routes, including nested providers, across all attempts.
    pub fn decision_trace(&self) -> Vec<crate::extensions::DecisionRecord> {
        self.scope.budget.trace()
    }

    /// A cancellation handle that can be shared with a local review window.
    pub fn cancellation(&self) -> GenerationCancellation {
        GenerationCancellation(Arc::downgrade(&self.scope))
    }

    /// Validated shortlist in alias order.
    pub fn routes(&self) -> impl Iterator<Item = &ApprovedRoute> {
        self.scope.routes.get().expect("completed preflight").values()
    }

    /// Choices dispatched across all attempts, in alias order.
    pub fn used_routes(&self) -> Vec<ApprovedRoute> {
        let used = self.scope.used.lock().expect("route trace poisoned");
        self.routes().filter(|r| used.contains(&r.handle)).cloned().collect()
    }

    /// Canonical, schema-checked local request given to prepare and compose.
    pub fn request(&self) -> &[u8] {
        &self.request
    }

    /// Digest of the normalized, original preflight input.
    pub fn input_digest(&self) -> ContentDigest {
        self.input_digest
    }

    pub(crate) fn check_apply(
        &self,
        registry: &RegistrySnapshot,
        project: ProjectGeneration,
        history: u64,
    ) -> ContractResult<()> {
        self.scope.check(registry)?;
        if !self.completed || self.scope.project != project || self.scope.history != history {
            return Err(stale());
        }
        Ok(())
    }
}

impl Drop for GenerationSession {
    fn drop(&mut self) {
        self.scope.cancelled.store(true, Ordering::Release);
    }
}

pub(in crate::extensions) struct RouteScope {
    pub(in crate::extensions) budget: Arc<crate::extensions::service::DecisionBudget>,
    caller: ExtensionLease,
    registry: Weak<RegistrySnapshot>,
    project: ProjectGeneration,
    history: u64,
    deadline: Instant,
    routes: OnceLock<BTreeMap<LocalId, ApprovedRoute>>,
    used: Mutex<BTreeSet<LocalId>>,
    cancelled: AtomicBool,
}

pub(in crate::extensions) fn restricted() -> Box<Diagnostic> {
    error(
        DiagnosticCode::PermissionDenied,
        "Generation requires a reviewed handle for this contract.",
    )
}

fn stale() -> Box<Diagnostic> {
    let mut issue = error(
        DiagnosticCode::StaleRoute,
        "This preview is no longer current. Rebuild the proposal.",
    );
    issue.details.recovery = Some("Rebuild the proposal with the current project and available providers.".into());
    issue
}

impl RouteScope {
    pub(in crate::extensions) fn preflight(&self) -> bool {
        self.routes.get().is_none()
    }

    pub(in crate::extensions) fn approved(&self, key: &str, alias: &str) -> ContractResult<&ApprovedRoute> {
        let handle = alias.parse::<LocalId>().map_err(|_| restricted())?;
        self.routes
            .get()
            .and_then(|routes| routes.get(&handle))
            .filter(|route| route.contract.to_string() == key)
            .ok_or_else(restricted)
    }

    pub(in crate::extensions) fn record(&self, route: &ApprovedRoute) {
        self.used
            .lock()
            .expect("route trace poisoned")
            .insert(route.handle.clone());
    }

    pub(in crate::extensions) fn check(&self, registry: &RegistrySnapshot) -> ContractResult<()> {
        if self.cancelled.load(Ordering::Acquire) {
            return Err(error(DiagnosticCode::Cancelled, "Generation cancelled."));
        }
        // Snapshot identity fences the actual bindings, contract schemas, all
        // effective grants and every artifact, including same-version rebuilds.
        if Instant::now() >= self.deadline || !std::ptr::eq(self.registry.as_ptr(), registry) || !self.caller.is_live()
        {
            return Err(stale());
        }
        if let Some(routes) = self.routes.get() {
            for route in routes.values() {
                if registry.guest_binding(&route.contract, &route.implementation).is_none() {
                    return Err(stale());
                }
            }
        }
        Ok(())
    }
}

impl<T: ProjectLifecycle> ProductionRuntime<T> {
    /// Run only the publisher's read-only shortlist method. No model dispatch.
    pub async fn preflight_generation(
        &self,
        lease: &ExtensionLease,
        key: &ContractKey,
        input: &[u8],
    ) -> ContractResult<GenerationSession> {
        let permit = self.reserve_generation()?;
        let registry = self.extension_registry();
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
        let method = |name| {
            service
                .descriptor
                .methods
                .iter()
                .find(|m| m.id.as_str() == name)
                .ok_or_else(unsupported)
        };
        let preflight = method("preflight")?;
        let prepare = method("prepare")?;
        if preflight.scope != prepare.scope {
            return Err(unsupported());
        }
        let mut start = self
            .resolve_published_service_method(lease, key, &preflight.id)?
            .ok_or_else(unsupported)?;
        let project = self.current_project_generation();
        let history = self.history_state().map_err(|_| stale())?;
        if history.active_edit_session || input.len() > preflight.budget.max_input_bytes as usize {
            return Err(error(
                DiagnosticCode::Rejected,
                "Finish active edits and use a bounded preflight request.",
            ));
        }
        let limits = registry.description().limits;
        let normalized = preflight
            .input
            .clone()
            .compile_with_limits(limits)?
            .decode_scoped(input, |_| Err("Preflight accepts data only.".into()))?;
        let input = canonical_bytes(&normalized)?;
        let scope = Arc::new(RouteScope {
            budget: Arc::default(),
            caller: lease.clone(),
            registry: Arc::downgrade(&registry),
            project,
            history: history.current_history_state_id,
            deadline: Instant::now() + SESSION_LIFETIME,
            routes: OnceLock::new(),
            used: Mutex::default(),
            cancelled: AtomicBool::new(false),
        });
        start.generation = Some(scope.clone());
        let reply = self.start_published_service_method(&start, &input)?.receive().await?;
        let selection: Selection = serde_json::from_value(reply).map_err(|_| {
            error(
                DiagnosticCode::InvalidPayload,
                "Preflight must return a local request and an array of routes.",
            )
        })?;
        if selection.routes.len() > MAX_ROUTES {
            return Err(error(DiagnosticCode::InvalidPayload, "Too many preflight routes."));
        }
        let mut routes = BTreeMap::new();
        let mut by_contract = BTreeMap::<_, Vec<_>>::new();
        for route in selection.routes {
            if route.handle.as_str().len() > 32 || routes.insert(route.handle.clone(), route.clone()).is_some() {
                return Err(error(
                    DiagnosticCode::InvalidPayload,
                    "Use distinct short preflight handles.",
                ));
            }
            by_contract.entry(route.contract.clone()).or_default().push(route);
        }
        for (contract, choices) in by_contract {
            let entries = registry.provider_catalog(lease, &contract)?;
            for route in choices {
                if !entries
                    .iter()
                    .any(|entry| entry.implementation == route.implementation && entry.revision == route.revision)
                {
                    return Err(stale());
                }
                scope
                    .budget
                    .validate(&registry, &contract, &route.implementation, &route.children)?;
            }
        }
        let request = canonical_bytes(&selection.request)?;
        if request.len() > prepare.budget.max_input_bytes as usize {
            return Err(error(
                DiagnosticCode::InvalidPayload,
                "Preflight request exceeds the prepare budget.",
            ));
        }
        prepare
            .input
            .clone()
            .compile_with_limits(limits)?
            .decode_scoped(&request, |_| Err("Generation context accepts data only.".into()))?;
        scope.routes.set(routes).expect("one preflight per scope");
        let session = GenerationSession {
            scope,
            key: key.clone(),
            input_digest: ContentDigest::hash(&input),
            request,
            completed: false,
            _permit: permit,
        };
        self.check_generation(&session)?;
        Ok(session)
    }

    /// Recheck a preview without consuming its single commit.
    pub fn check_generation(&self, session: &GenerationSession) -> ContractResult<()> {
        let history = self.history_state().map_err(|_| stale())?;
        if history.active_edit_session
            || history.current_history_state_id != session.scope.history
            || self.current_project_generation() != session.scope.project
        {
            return Err(stale());
        }
        session.scope.check(&self.extension_registry())
    }

    /// Authorize dispatch or retry against the same reviewed context.
    pub async fn generate_approved<'a, F, R>(
        &self,
        session: &mut GenerationSession,
        images: &'a [Vec<u8>],
        send: F,
    ) -> ContractResult<Generation>
    where
        F: FnOnce(Request, &'a [Vec<u8>], SchemaDocument) -> R,
        R: Future<Output = ContractResult<(String, Usage)>>,
    {
        session.completed = false;
        self.check_generation(session)?;
        let output = self
            .dispatch_generation(
                &session.scope.caller,
                &session.key,
                &session.request,
                images,
                Some(&session.scope),
                send,
            )
            .await?;
        self.check_generation(session)?;
        session.completed = true;
        Ok(output)
    }
}
