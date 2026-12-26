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
pub(super) const GENERATION_INSPECTION_METHOD: &str = "inspect-generation";
pub(super) const GENERATION_REFINEMENT_METHOD: &str = "refine-generation";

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

/// Local, single-use guard for a reviewed action. The host can inspect the
/// shortlist before dispatch. Retaining it never keeps retired workers alive.
pub struct ReviewedServiceSession {
    pub(super) scope: Arc<RouteScope>,
    key: ContractKey,
    request: Vec<u8>,
    input_digest: ContentDigest,
    dispatch: Dispatch,
    state: ReviewState,
    _permit: QuotaPermit,
}

/// The declared read-only methods for a local review. Both must use the
/// same service scope as `preflight`.
#[derive(Clone, Debug)]
pub struct ReviewedServiceMethods {
    /// Produces the proposal from the frozen preflight request.
    pub action: LocalId,
    /// Optionally inspects the staged result before Apply is permitted.
    pub inspection: Option<LocalId>,
}

enum Dispatch {
    Generation {
        inspection: Option<LocalId>,
        refinement: Option<LocalId>,
    },
    Local(ReviewedServiceMethods),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ReviewState {
    Pending,
    AwaitingInspection,
    RefinedInspection,
    Complete,
}

/// Cancels transport, worker admission and Apply without granting dispatch.
#[derive(Clone)]
pub struct ReviewedServiceCancellation(Weak<RouteScope>);

impl ReviewedServiceCancellation {
    /// Stop this review, including any pending transport.
    pub fn cancel(&self) {
        if let Some(scope) = self.0.upgrade() {
            scope.cancelled.store(true, Ordering::Release);
        }
    }
}

impl ReviewedServiceSession {
    /// True when this generation is ready for its optional local refinement pass.
    pub fn can_refine_generation(&self) -> bool {
        self.state == ReviewState::AwaitingInspection
            && matches!(
                self.dispatch,
                Dispatch::Generation {
                    refinement: Some(_),
                    ..
                }
            )
    }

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
    pub fn cancellation(&self) -> ReviewedServiceCancellation {
        ReviewedServiceCancellation(Arc::downgrade(&self.scope))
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
        if self.state != ReviewState::Complete || self.scope.project != project || self.scope.history != history {
            return Err(stale());
        }
        Ok(())
    }
}

impl Drop for ReviewedServiceSession {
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
        "This action requires a reviewed handle for this contract.",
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
            return Err(error(DiagnosticCode::Cancelled, "Review cancelled."));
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
        self.preflight_route_session(
            lease,
            key,
            input,
            Dispatch::Generation {
                inspection: None,
                refinement: None,
            },
        )
        .await
    }

    /// Freeze a package-authored shortlist for a local action. The request
    /// stays in the host and the session requires no AI generation scope.
    pub async fn preflight_reviewed_service(
        &self,
        lease: &ExtensionLease,
        key: &ContractKey,
        methods: ReviewedServiceMethods,
        input: &[u8],
    ) -> ContractResult<ReviewedServiceSession> {
        if methods.action.as_str() == "preflight"
            || methods
                .inspection
                .as_ref()
                .is_some_and(|inspection| *inspection == methods.action || inspection.as_str() == "preflight")
        {
            return Err(reviewed_service_required());
        }
        self.preflight_route_session(lease, key, input, Dispatch::Local(methods))
            .await
    }

    async fn preflight_route_session(
        &self,
        lease: &ExtensionLease,
        key: &ContractKey,
        input: &[u8],
        mut dispatch: Dispatch,
    ) -> ContractResult<ReviewedServiceSession> {
        let invalid: fn() -> Box<Diagnostic> = match &dispatch {
            Dispatch::Generation { .. } => unsupported,
            Dispatch::Local(_) => reviewed_service_required,
        };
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
            .ok_or_else(invalid)?;
        let method = |name: &str| {
            service
                .descriptor
                .methods
                .iter()
                .find(|m| m.id.as_str() == name)
                .ok_or_else(invalid)
        };
        let preflight = method("preflight")?;
        let action = method(match &dispatch {
            Dispatch::Generation { .. } => "prepare",
            Dispatch::Local(methods) => methods.action.as_str(),
        })?;
        if preflight.scope != action.scope {
            return Err(invalid());
        }
        let validate_inspection = |id: &LocalId| {
            if method(id.as_str())?.scope != action.scope {
                return Err(invalid());
            }
            self.resolve_published_service_method(lease, key, id)?
                .ok_or_else(invalid)?;
            Ok(())
        };
        match &mut dispatch {
            Dispatch::Generation { inspection, refinement } => {
                let declared = |name| {
                    service
                        .descriptor
                        .methods
                        .iter()
                        .find(|method| method.id.as_str() == name)
                        .map(|method| method.id.clone())
                };
                *inspection = declared(GENERATION_INSPECTION_METHOD);
                *refinement = declared(GENERATION_REFINEMENT_METHOD);
                if inspection.is_none() && refinement.is_some() {
                    return Err(invalid());
                }
                for id in inspection.iter().chain(refinement.iter()) {
                    validate_inspection(id)?;
                }
            }
            Dispatch::Local(methods) => {
                self.resolve_published_service_method(lease, key, &action.id)?
                    .ok_or_else(invalid)?;
                if let Some(id) = &methods.inspection {
                    validate_inspection(id)?;
                }
            }
        }
        let mut start = self
            .resolve_published_service_method(lease, key, &preflight.id)?
            .ok_or_else(invalid)?;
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
        if request.len() > action.budget.max_input_bytes as usize {
            return Err(error(
                DiagnosticCode::InvalidPayload,
                "Preflight request exceeds the action budget.",
            ));
        }
        action
            .input
            .clone()
            .compile_with_limits(limits)?
            .decode_scoped(&request, |_| Err("The reviewed context accepts data only.".into()))?;
        scope.routes.set(routes).expect("one preflight per scope");
        let session = ReviewedServiceSession {
            scope,
            key: key.clone(),
            input_digest: ContentDigest::hash(&input),
            request,
            dispatch,
            state: ReviewState::Pending,
            _permit: permit,
        };
        self.check_reviewed_service(&session)?;
        Ok(session)
    }

    /// Recheck a preview without consuming its single commit.
    pub fn check_generation(&self, session: &GenerationSession) -> ContractResult<()> {
        self.check_reviewed_service(session)
    }

    /// Recheck the project capture and the exact installed routes without committing.
    pub fn check_reviewed_service(&self, session: &ReviewedServiceSession) -> ContractResult<()> {
        let history = self.history_state().map_err(|_| stale())?;
        if history.active_edit_session
            || history.current_history_state_id != session.scope.history
            || self.current_project_generation() != session.scope.project
        {
            return Err(stale());
        }
        session.scope.check(&self.extension_registry())
    }

    /// Run the approved local action with its frozen request and feature handles.
    /// A declared inspection must succeed before the session can be applied.
    pub async fn run_reviewed_service(&self, session: &mut ReviewedServiceSession) -> ContractResult<Value> {
        let Dispatch::Local(methods) = &session.dispatch else {
            return Err(reviewed_service_required());
        };
        if session.state != ReviewState::Pending {
            return Err(stale());
        }
        let output = self
            .call_reviewed_service(session, &methods.action, session.request())
            .await?;
        session.state = if methods.inspection.is_some() {
            ReviewState::AwaitingInspection
        } else {
            ReviewState::Complete
        };
        Ok(output)
    }

    /// Inspect host-supplied observations after staging the local action.
    /// The inspection has the same frozen routes and accepts schema-checked data.
    pub async fn inspect_reviewed_service(
        &self,
        session: &mut ReviewedServiceSession,
        input: &[u8],
    ) -> ContractResult<Value> {
        let Dispatch::Local(ReviewedServiceMethods {
            inspection: Some(method),
            ..
        }) = &session.dispatch
        else {
            return Err(reviewed_service_required());
        };
        self.finish_inspection(session, method.clone(), input).await
    }

    /// Inspect local observations of a generated draft with the exact service,
    /// granted scope and provider shortlist captured by preflight.
    /// A declared inspection must succeed before the generation can be applied.
    pub async fn inspect_generation(&self, session: &mut GenerationSession, input: &[u8]) -> ContractResult<Value> {
        let Dispatch::Generation {
            inspection: Some(method),
            ..
        } = &session.dispatch
        else {
            return Err(unsupported());
        };
        self.finish_inspection(session, method.clone(), input).await
    }

    /// Ask the publisher for optional refinements to a staged observation set.
    /// This read-only pass can run once before final inspection.
    pub async fn refine_generation(&self, session: &mut GenerationSession, input: &[u8]) -> ContractResult<Value> {
        let Dispatch::Generation {
            refinement: Some(method),
            ..
        } = &session.dispatch
        else {
            return Err(unsupported());
        };
        if !session.can_refine_generation() {
            return Err(stale());
        }
        let output = self.call_reviewed_service(session, method, input).await?;
        session.state = ReviewState::RefinedInspection;
        Ok(output)
    }

    async fn finish_inspection(
        &self,
        session: &mut ReviewedServiceSession,
        method: LocalId,
        input: &[u8],
    ) -> ContractResult<Value> {
        if !matches!(
            session.state,
            ReviewState::AwaitingInspection | ReviewState::RefinedInspection
        ) {
            return Err(stale());
        }
        let output = self.call_reviewed_service(session, &method, input).await?;
        session.state = ReviewState::Complete;
        Ok(output)
    }

    async fn call_reviewed_service(
        &self,
        session: &ReviewedServiceSession,
        method: &LocalId,
        input: &[u8],
    ) -> ContractResult<Value> {
        self.check_reviewed_service(session)?;
        let mut action = self
            .resolve_published_service_method(&session.scope.caller, &session.key, method)?
            .ok_or_else(reviewed_service_required)?;
        action.generation = Some(session.scope.clone());
        let result = self.start_published_service_method(&action, input)?.receive().await?;
        self.check_reviewed_service(session)?;
        Ok(result)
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
        let Dispatch::Generation { inspection, .. } = &session.dispatch else {
            return Err(unsupported());
        };
        let inspect = inspection.is_some();
        session.state = ReviewState::Pending;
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
        session.state = if inspect {
            ReviewState::AwaitingInspection
        } else {
            ReviewState::Complete
        };
        Ok(output)
    }
}

fn reviewed_service_required() -> Box<Diagnostic> {
    error(
        DiagnosticCode::InvalidContract,
        "Expected distinct methods of a package-owned read-only reviewed service with a shared scope.",
    )
}
