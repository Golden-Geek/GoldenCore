use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use super::{
    ApplicationError, Engine, EngineTime, ProductionRuntime, ProductionState, ProjectGeneration, ProjectLifecycle,
};
use crate::engine::{CausalBranch, NodeAttachment, ReactionRoute};
use crate::events::EventKind;
use crate::extensions::{
    ContractKey, Diagnostic, DiagnosticCode, DiagnosticPhase, ExtensionLease, LocalId, PermissionKind, QualifiedId,
    ResolvedPackage, WireCounter,
};
use crate::node::{DeclId, Node, NodeUuid};
use crate::parameter::ParamValue;

const MAX_FIELDS: usize = 32;
const MAX_CHILDREN_SCANNED: usize = 4_096;
const MAX_EVENTS_SCANNED: usize = 8_192;
const MAX_CHANGES: usize = 64;
const MAX_BYTES: usize = 256 * 1024;

/// Target type selected by host policy for a project observation permission.
pub enum ExtensionObservationTarget {
    /// Application or Golden node type.
    Native(String),
    /// Qualified type with a compatible live authored definition.
    Authored(QualifiedId),
}

/// Host policy for reading and subscribing to typed fields on one live instance.
pub struct ExtensionObservationScope {
    /// Feature the package must publish or consume through an admitted binding.
    pub feature: ContractKey,
    /// Exact node type permitted by the scope.
    pub target_type: ExtensionObservationTarget,
    /// Direct parameter declaration IDs visible in this scope.
    pub fields: HashSet<DeclId>,
}

/// Scoped initial state captured together with its event replay boundary.
pub struct ExtensionObservationSnapshot {
    /// Authored document revision represented by the snapshot.
    pub document_revision: u64,
    /// Project lifetime containing the observed instance.
    pub project_generation: ProjectGeneration,
    /// Dispatch registry visible at capture.
    pub registry_epoch: WireCounter,
    /// Most recent committed event represented by the snapshot.
    pub watermark: Option<EngineTime>,
    /// Values of the requested fields, keyed by their declaration IDs.
    pub values: HashMap<DeclId, ParamValue>,
}

/// Direct producer of a parameter change, without identifiers outside the granted scope.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ExtensionObservationSource {
    /// No producing node was attributed to this change.
    Unattributed,
    /// The observed target produced this change.
    Target,
    /// One of the visible fields produced this change.
    Field(DeclId),
    /// A node outside the observation's visible fields produced the change.
    OtherNode,
}

/// A committed parameter change within the approved target and fields.
pub struct ExtensionParameterChange {
    /// Logical event time, ordered within the project lifetime.
    pub at: EngineTime,
    /// Stable declaration ID of the parameter.
    pub field: DeclId,
    /// Direct source of this edit as recorded by the engine.
    pub source: ExtensionObservationSource,
    /// Previous parameter value.
    pub old_value: ParamValue,
    /// New parameter value.
    pub new_value: ParamValue,
    /// Opaque host authority for reacting to this particular change.
    pub cause: ExtensionObservationCause,
}

/// A cause received through a scoped subscription. Its owner and route are fixed by the host.
#[derive(Clone)]
pub struct ExtensionObservationCause {
    binding: Arc<ObservationBinding>,
    branch: CausalBranch,
}

impl ExtensionObservationCause {
    /// Logical time of the original committed event within this project.
    pub fn root_event(&self) -> EngineTime {
        self.branch.root_event()
    }

    /// Number of observation reactions between this event and its root.
    pub fn hops(&self) -> usize {
        self.branch.hops()
    }

    pub(super) fn admit_reaction<T: ProjectLifecycle>(
        &self,
        state: &ProductionState<T>,
        key: &ContractKey,
        target: NodeUuid,
    ) -> Result<CausalBranch, ApplicationError> {
        self.reaction_targets(state, key, target)?;
        self.branch
            .admit(ReactionRoute {
                package: self.binding.owner.identity().selection.package.clone(),
                scope: self.binding.scope.clone(),
                target,
            })
            .map_err(ApplicationError::Extension)
    }

    pub(super) fn reaction_targets<T: ProjectLifecycle>(
        &self,
        state: &ProductionState<T>,
        key: &ContractKey,
        target: NodeUuid,
    ) -> Result<HashSet<NodeUuid>, ApplicationError> {
        let binding = &self.binding;
        let (policy, active) = check_binding(state, binding)?;
        if target != binding.target_uuid || key != &policy.feature {
            return Err(reject(
                DiagnosticCode::PermissionDenied,
                "reaction is outside its target or feature",
            ));
        }
        for kind in [
            PermissionKind::Command,
            PermissionKind::ProjectWrite,
            PermissionKind::AutonomousBehavior,
        ] {
            if !has_grant(active, &binding.scope, kind) {
                return Err(reject(
                    DiagnosticCode::PermissionDenied,
                    "reaction requires command, write and autonomous grants",
                ));
            }
        }
        let allowed = T::extension_reaction_fields(&binding.scope);
        let targets = binding
            .fields
            .iter()
            .filter(|field| allowed.contains(&field.name))
            .map(|field| field.uuid)
            .collect::<HashSet<_>>();
        if targets.is_empty() {
            return Err(reject(
                DiagnosticCode::PermissionDenied,
                "host does not grant writes to these observed fields",
            ));
        }
        Ok(targets)
    }
}

/// Ordered bounded page of committed changes for one subscription.
pub struct ExtensionObservationBatch {
    /// Last scanned commit event, including events outside this scope.
    pub watermark: Option<EngineTime>,
    /// Whether another page was already available at capture.
    pub has_more: bool,
    /// Matching parameter changes, in commit order.
    pub changes: Vec<ExtensionParameterChange>,
}

/// A native host-owned subscription. The package and attachment are fixed at admission.
pub struct ExtensionObservation {
    binding: Arc<ObservationBinding>,
    watermark: Option<EngineTime>,
}

#[derive(Clone)]
struct ObservationBinding {
    owner: ExtensionLease,
    scope: LocalId,
    project_generation: ProjectGeneration,
    target_uuid: NodeUuid,
    target: NodeAttachment,
    fields: Vec<ObservedField>,
}

#[derive(Clone)]
struct ObservedField {
    name: DeclId,
    uuid: NodeUuid,
    attachment: NodeAttachment,
}

impl<T: ProjectLifecycle> ProductionRuntime<T> {
    /// Captures an approved package's initial state and creates a subscription in one actor turn.
    /// The native dispatcher supplies the package lease. A guest cannot name a different caller.
    pub fn open_extension_observation(
        &self,
        owner: &ExtensionLease,
        scope: LocalId,
        target_uuid: NodeUuid,
        fields: Vec<DeclId>,
    ) -> Result<(ExtensionObservation, ExtensionObservationSnapshot), ApplicationError> {
        if fields.is_empty() || fields.len() > MAX_FIELDS || fields.iter().any(|field| field.0.len() > 128) {
            return Err(reject(DiagnosticCode::InvalidPayload, "invalid observation fields"));
        }
        let fields = fields.into_iter().collect::<HashSet<_>>();
        let owner = owner.clone();
        self.inner
            .control
            .handle()
            .call(move |state| {
                let (policy, _) = authorize(state, &owner, &scope, target_uuid)?;
                if !fields.is_subset(&policy.fields) {
                    return Err(reject(
                        DiagnosticCode::PermissionDenied,
                        "scope does not grant these fields",
                    ));
                }
                let target = state
                    .engine
                    .node_attachment(target_uuid)
                    .expect("authorized target exists");
                let fields = bind_fields(&state.engine, target, &fields)?;
                let binding = ObservationBinding {
                    owner,
                    scope,
                    project_generation: state.project_generation(),
                    target_uuid,
                    target,
                    fields,
                };
                let snapshot = snapshot(state, &binding)?;
                Ok((
                    ExtensionObservation {
                        binding: Arc::new(binding),
                        watermark: snapshot.watermark,
                    },
                    snapshot,
                ))
            })?
            .output
    }

    /// Reads the next ordered page. A lost replay window requires a new snapshot before deltas resume.
    pub fn poll_extension_observation(
        &self,
        subscription: &mut ExtensionObservation,
    ) -> Result<ExtensionObservationBatch, ApplicationError> {
        let binding = subscription.binding.clone();
        let from = subscription.watermark;
        let events = self
            .inner
            .control
            .handle()
            .call(move |state| {
                check_binding(state, &binding)?;
                replay(&mut state.engine, &binding, from)
            })?
            .output?;
        subscription.watermark = events.watermark;
        Ok(events)
    }

    /// Recovers a missed replay window while the original package and attachment remain live.
    pub fn resnapshot_extension_observation(
        &self,
        subscription: &mut ExtensionObservation,
    ) -> Result<ExtensionObservationSnapshot, ApplicationError> {
        let binding = subscription.binding.clone();
        let snapshot = self
            .inner
            .control
            .handle()
            .call(move |state| {
                check_binding(state, &binding)?;
                snapshot(state, &binding)
            })?
            .output?;
        subscription.watermark = snapshot.watermark;
        Ok(snapshot)
    }
}

fn authorize<'a, T: ProjectLifecycle>(
    state: &'a ProductionState<T>,
    owner: &ExtensionLease,
    scope: &LocalId,
    target_uuid: NodeUuid,
) -> Result<(ExtensionObservationScope, &'a ResolvedPackage), ApplicationError> {
    owner.check().map_err(ApplicationError::Extension)?;
    let engine = &state.engine;
    let package = &owner.identity().selection.package;
    let registry = engine
        .extension_registry()
        .ok_or_else(|| reject(DiagnosticCode::Unavailable, "no extension registry"))?;
    if !registry.lease(package).is_some_and(|active| active.same(owner)) {
        return Err(reject(DiagnosticCode::StaleGeneration, "observation owner has retired"));
    }
    if registry.guests.get(package).is_some_and(|worker| !worker.is_live()) {
        return Err(reject(
            DiagnosticCode::Unavailable,
            "observation owner's behavior is unavailable",
        ));
    }
    let plan = registry.plan().expect("active extension lease has a resolution plan");
    let active = plan.active.get(package).expect("active extension lease has a package");
    let policy = T::extension_observation_scope(scope).ok_or_else(|| {
        reject(
            DiagnosticCode::PermissionDenied,
            "host does not provide this observation scope",
        )
    })?;
    let owns_feature = plan
        .feature(&policy.feature)
        .is_some_and(|feature| feature.publisher.as_ref() == Some(&active.selection));
    let bound_feature = active
        .feature_binding(&policy.feature)
        .is_some_and(|binding| binding.target.is_some());
    if !(owns_feature || bound_feature)
        || !has_grant(active, scope, PermissionKind::ProjectRead)
        || !has_grant(active, scope, PermissionKind::ProjectObserve)
    {
        return Err(reject(
            DiagnosticCode::PermissionDenied,
            "package lacks the feature binding or observation grants",
        ));
    }
    if state.project_pause_error().is_some() {
        return Err(reject(DiagnosticCode::Unavailable, "project runtime is paused"));
    }
    let node = engine
        .node_id_by_uuid(target_uuid)
        .filter(|node| engine.is_descendant_of(*node, engine.root) && engine.is_effectively_enabled(*node))
        .ok_or_else(|| reject(DiagnosticCode::StaleTarget, "observation target is absent or inactive"))?;
    let authored = engine.authored_extension_type(node);
    let matches_type = match &policy.target_type {
        ExtensionObservationTarget::Native(expected) => {
            authored.is_none() && engine.nodes.get(node).is_some_and(|node| node.get_type() == expected)
        }
        ExtensionObservationTarget::Authored(expected) => authored.is_some_and(|identity| &identity.id == expected),
    };
    if !matches_type {
        return Err(reject(
            DiagnosticCode::PermissionDenied,
            "scope does not grant this target type",
        ));
    }
    if authored.is_some() {
        engine
            .authored_extension_lease(node)
            .map_err(ApplicationError::Extension)?;
    }
    Ok((policy, active))
}

fn has_grant(active: &ResolvedPackage, scope: &LocalId, kind: PermissionKind) -> bool {
    active
        .grants
        .iter()
        .any(|grant| grant.kind == kind && &grant.scope == scope)
}

fn bind_fields<T: Node>(
    engine: &Engine<T>,
    target: NodeAttachment,
    requested: &HashSet<DeclId>,
) -> Result<Vec<ObservedField>, ApplicationError> {
    let mut fields = HashSet::new();
    let mut bound = Vec::with_capacity(requested.len());
    let mut child = engine
        .nodes
        .get(target.node)
        .and_then(|node| node.node_data().first_child);
    for _ in 0..MAX_CHILDREN_SCANNED {
        let Some(node) = child.and_then(|id| engine.nodes.get(id)) else {
            break;
        };
        let data = node.node_data();
        let name = &data.meta.decl_id;
        child = data.next_sibling;
        if requested.contains(name) {
            if !fields.insert(name) {
                return Err(reject(DiagnosticCode::InvalidPayload, "observation field is ambiguous"));
            }
            let uuid = data.meta.uuid;
            let attachment = engine
                .node_attachment(uuid)
                .filter(|attachment| attachment.node == data.id)
                .ok_or_else(|| reject(DiagnosticCode::StaleTarget, "observation field is detached"))?;
            bound.push(ObservedField {
                name: name.clone(),
                uuid,
                attachment,
            });
        }
    }
    if child.is_some() {
        return Err(reject(
            DiagnosticCode::Busy,
            "target exceeds the observation field search limit",
        ));
    }
    if bound.len() != requested.len() {
        return Err(reject(
            DiagnosticCode::StaleTarget,
            "a requested observation field is absent",
        ));
    }
    Ok(bound)
}

fn check_binding<'a, T: ProjectLifecycle>(
    state: &'a ProductionState<T>,
    binding: &ObservationBinding,
) -> Result<(ExtensionObservationScope, &'a ResolvedPackage), ApplicationError> {
    if state.project_generation() != binding.project_generation {
        return Err(reject(DiagnosticCode::StaleProject, "observation project was replaced"));
    }
    let (policy, active) = authorize(state, &binding.owner, &binding.scope, binding.target_uuid)?;
    let engine = &state.engine;
    if engine.node_attachment(binding.target_uuid) != Some(binding.target) {
        return Err(reject(DiagnosticCode::StaleTarget, "observation target was reattached"));
    }
    for field in &binding.fields {
        if !policy.fields.contains(&field.name) {
            return Err(reject(
                DiagnosticCode::PermissionDenied,
                "scope no longer grants this field",
            ));
        }
        let attached = engine.node_attachment(field.uuid) == Some(field.attachment)
            && engine.nodes.get(field.attachment.node).is_some_and(|node| {
                let data = node.node_data();
                data.parent == Some(binding.target.node) && data.meta.decl_id == field.name
            });
        if !attached {
            return Err(reject(
                DiagnosticCode::StaleTarget,
                "observation field was detached or moved",
            ));
        }
    }
    Ok((policy, active))
}

fn snapshot<T: ProjectLifecycle>(
    state: &ProductionState<T>,
    binding: &ObservationBinding,
) -> Result<ExtensionObservationSnapshot, ApplicationError> {
    let engine = &state.engine;
    let mut bytes = 0usize;
    let mut values = HashMap::with_capacity(binding.fields.len());
    for field in &binding.fields {
        let value = engine
            .nodes
            .get(field.attachment.node)
            .and_then(Node::engine_param_snapshot)
            .ok_or_else(|| {
                reject(
                    DiagnosticCode::InvalidPayload,
                    "observation fields must be typed parameters",
                )
            })?
            .value;
        bytes = bytes.saturating_add(value.retained_bytes());
        if bytes > MAX_BYTES {
            return Err(reject(
                DiagnosticCode::InvalidPayload,
                "observation snapshot exceeds the byte limit",
            ));
        }
        values.insert(field.name.clone(), without_reference_hints(value));
    }
    Ok(ExtensionObservationSnapshot {
        document_revision: engine.current_history_state_id(),
        project_generation: state.project_generation(),
        registry_epoch: engine.extension_registry().expect("authorized registry exists").epoch(),
        watermark: engine
            .ui_event_log()
            .last()
            .map(|event| event.time)
            .or(engine.ui_event_log_evicted_through()),
        values,
    })
}

fn replay<T: Node>(
    engine: &mut Engine<T>,
    binding: &Arc<ObservationBinding>,
    from: Option<EngineTime>,
) -> Result<ExtensionObservationBatch, ApplicationError> {
    if engine
        .ui_event_log_evicted_through()
        .is_some_and(|evicted| from.is_none_or(|from| from < evicted))
    {
        return Err(reject(
            DiagnosticCode::RevisionConflict,
            "observation replay gap requires a new snapshot",
        ));
    }
    let (events, causes) = engine.extension_replay(from);
    let package = &binding.owner.identity().selection.package;
    let mut watermark = from;
    let mut changes = Vec::new();
    let mut bytes = 0usize;
    for event in events.iter().take(MAX_EVENTS_SCANNED) {
        if causes.produced_by(event.time, package) {
            watermark = Some(event.time);
            continue;
        }
        if let EventKind::ParamChanged {
            param,
            source,
            old_value,
            new_value,
        } = &event.kind
            && let Some(field) = binding.fields.iter().find(|field| field.attachment.node == *param)
        {
            let weight = old_value.retained_bytes().saturating_add(new_value.retained_bytes());
            if weight > MAX_BYTES {
                return Err(reject(
                    DiagnosticCode::RevisionConflict,
                    "observation event exceeds the replay limit and requires a new snapshot",
                ));
            }
            if changes.len() == MAX_CHANGES || bytes.saturating_add(weight) > MAX_BYTES {
                break;
            }
            let source = match source {
                None => ExtensionObservationSource::Unattributed,
                Some(node) if *node == binding.target.node => ExtensionObservationSource::Target,
                Some(node) => binding
                    .fields
                    .iter()
                    .find(|field| field.attachment.node == *node)
                    .map_or(ExtensionObservationSource::OtherNode, |field| {
                        ExtensionObservationSource::Field(field.name.clone())
                    }),
            };
            bytes += weight;
            changes.push(ExtensionParameterChange {
                at: event.time,
                field: field.name.clone(),
                source,
                old_value: without_reference_hints(old_value.clone()),
                new_value: without_reference_hints(new_value.clone()),
                cause: ExtensionObservationCause {
                    binding: binding.clone(),
                    branch: causes.cause_at(event.time),
                },
            });
        }
        watermark = Some(event.time);
    }
    let has_more = events.last().is_some_and(|event| Some(event.time) != watermark);
    Ok(ExtensionObservationBatch {
        watermark,
        has_more,
        changes,
    })
}

fn without_reference_hints(mut value: ParamValue) -> ParamValue {
    if let ParamValue::Reference(reference) = &mut value {
        reference.cached_id = None;
        reference.cached_name = None;
        reference.relative_path_from_root.clear();
    }
    value
}

fn reject(code: DiagnosticCode, message: &str) -> ApplicationError {
    ApplicationError::Extension(Box::new(Diagnostic::new(DiagnosticPhase::Invoke, code, message)))
}
