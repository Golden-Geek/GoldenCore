use super::*;
use crate::extensions::published::{decode_data, encode_data, published_error};

mod children;
mod options;
use children::Children;
pub(in crate::extensions) use options::DecisionBudget;
pub use options::DecisionRecord;
pub(super) use options::options;

pub(super) fn start(
    parent: &Arc<ServiceFrame>,
    key: &str,
    implementation: Option<&str>,
    input: Vec<u8>,
    selections: &[ChildChoice],
) -> ContractResult<PendingDecision> {
    parent.check()?;
    let key = key.parse().map_err(|_| {
        Box::new(Diagnostic::new(
            DiagnosticPhase::Invoke,
            DiagnosticCode::InvalidPayload,
            "invalid published decision key",
        ))
    })?;
    let requested = implementation
        .map(str::parse)
        .transpose()
        .map_err(|_| published_error(&key, DiagnosticCode::InvalidPayload, "invalid implementation key"))?;
    let result = dispatch(parent, None, key, requested, input, selections);
    if let Err(error) = &result {
        *parent.failure.lock().expect("decision failure") = Some(error.clone());
    }
    result
}

fn dispatch(
    parent: &Arc<ServiceFrame>,
    outer: Option<Arc<DecisionTurn>>,
    key: ContractKey,
    requested: Option<QualifiedId>,
    input: Vec<u8>,
    selections: &[ChildChoice],
) -> ContractResult<PendingDecision> {
    let caller = outer.as_ref().map_or(&parent.handle.publisher, |turn| &turn.provider);
    let registry = if let Some(turn) = &outer {
        turn.check()?
    } else {
        live_registry(&parent.registry, &key)?
    };
    let handle = registry
        .resolve_decision_for(caller, &key)?
        .ok_or_else(|| route_unavailable(&key))?;
    let (descriptor, schema) = registry.published_entry(&handle)?;
    if descriptor.participation.contains(&Participation::Modify) {
        return Err(published_error(
            &key,
            DiagnosticCode::Unsupported,
            "decisions with project modifiers require a project-scoped caller",
        ));
    }
    let budget = descriptor.budget;
    let deadline = outer
        .as_ref()
        .map_or(parent.deadline, |t| t.deadline)
        .min(guest::request_deadline(budget));
    let choice = registry.published_choice(descriptor, request(&requested));
    let implementation = choice.effective.as_ref().ok_or_else(|| route_unavailable(&key))?;
    let (binding, worker) = registry
        .guest_binding(&key, implementation)
        .ok_or_else(|| route_unavailable(&key))?;
    let provider = registry
        .lease(&binding.package.package)
        .expect("active contribution has a lease");
    let mut path = if let Some(turn) = &outer {
        turn.path.clone()
    } else {
        let mut current = Some(parent.as_ref());
        let mut path = Vec::new();
        while let Some(frame) = current {
            path.push(frame.handle.publisher.identity().selection.package.clone());
            current = frame.parent.as_deref();
        }
        path.reverse();
        path
    };
    let id = binding.package.package.clone();
    let repeated = path.contains(&id);
    path.push(id);
    if repeated || path.len() > MAX_NESTED_CALLS + 1 {
        let mut error = published_error(
            &key,
            DiagnosticCode::Cycle,
            if repeated {
                "nested call would reenter an active generation"
            } else {
                "nested call limit reached"
            },
        );
        error.details.dependency_chain = path;
        return Err(error);
    }
    let admission_error = |mut error: Box<Diagnostic>| {
        error.details.dependency_chain = path.clone();
        error
    };
    parent.budget.charge(&key, true, &input).map_err(admission_error)?;
    if outer.is_none() {
        parent
            .budget
            .validate(&registry, &key, implementation, selections)
            .map_err(admission_error)?;
    }
    let input = if schema.wire.0.is_packed() {
        // A JSON number and its separator can take more space than an i32, u32 or f64.
        let json_limit = 4 * budget.max_input_bytes.min(MAX_PACKED_BYTES) as usize + 2;
        if input.len() > json_limit {
            return Err(published_error(
                &key,
                DiagnosticCode::InvalidPayload,
                "packed decision JSON exceeds the feature budget",
            ));
        }
        let numbers: Vec<serde_json::Number> = serde_json::from_slice(&input)
            .map_err(|_| published_error(&key, DiagnosticCode::InvalidPayload, "expected a JSON array of numbers"))?;
        let value = serde_json::Value::Array(numbers.into_iter().map(serde_json::Value::Number).collect());
        schema
            .wire
            .0
            .encode_packed(&value, budget.max_input_bytes)
            .map_err(|error| annotate_guest_error(binding, error))?
    } else {
        input
    };
    let input = prepare_guest_input(binding, &schema.wire.0, Cow::Owned(input), decode_data, budget)
        .map_err(admission_error)?;
    let caller = caller
        .reserve_request(input.len() + budget.max_output_bytes as usize)
        .map_err(admission_error)?;
    let record = DecisionRecord {
        path: path.clone(),
        key: binding.key.clone(),
        revision: registry.provider_revision(&handle, binding),
    };
    let composite = !binding.declaration.children.is_empty();
    let turn = Arc::new(DecisionTurn {
        path,
        outer,
        exact: binding.key.clone(),
        snapshot: composite.then(|| Arc::downgrade(&registry)),
        selected: selections.to_vec(),
        completed: Mutex::default(),
        failure: Mutex::default(),
        parent: parent.clone(),
        handle,
        provider,
        choice,
        deadline,
        cancelled: AtomicBool::new(false),
    });
    turn.check()?;
    let pending = parent
        .budget
        .dispatch(record, &turn, || {
            worker.start_decision(&binding.declaration, input, budget, deadline, Some(turn.clone()))
        })
        .map_err(|error| turn.annotate(annotate_guest_error(binding, error)))?;
    Ok(PendingDecision {
        slot: None,
        pending,
        turn,
        _caller: caller,
    })
}

fn request(requested: &Option<QualifiedId>) -> ChoiceRequest<'_> {
    requested
        .as_ref()
        .map_or(ChoiceRequest::Selected(None), ChoiceRequest::Keyed)
}

fn route_unavailable(key: &ContractKey) -> Box<Diagnostic> {
    published_error(
        key,
        DiagnosticCode::Unavailable,
        "requested published implementation is unavailable",
    )
}

struct DecisionTurn {
    outer: Option<Arc<DecisionTurn>>,
    exact: ImplementationKey,
    path: Vec<PackageId>,
    snapshot: Option<Weak<RegistrySnapshot>>,
    selected: Vec<ChildChoice>,
    completed: Mutex<BTreeSet<LocalId>>,
    failure: Mutex<Option<Box<Diagnostic>>>,
    parent: Arc<ServiceFrame>,
    handle: PublishedDecision,
    provider: ExtensionLease,
    choice: DecisionChoice,
    deadline: Instant,
    cancelled: AtomicBool,
}

impl guest::DecisionAdmission for DecisionTurn {
    fn admit(&self) -> ContractResult<()> {
        self.check().map(drop)
    }

    fn children(self: Arc<Self>) -> Arc<dyn BehaviorServiceHost> {
        Arc::new(Children(self))
    }

    fn fault(&self, error: &Diagnostic) {
        let issue = self.annotate(Box::new(error.clone()));
        let mut current = self.outer.as_ref();
        while let Some(outer) = current {
            *outer.failure.lock().expect("child failure") = Some(issue.clone());
            current = outer.outer.as_ref();
        }
        *self.parent.failure.lock().expect("decision failure") = Some(issue);
    }
}

impl DecisionTurn {
    fn annotate(&self, mut error: Box<Diagnostic>) -> Box<Diagnostic> {
        if error.details.dependency_chain.is_empty() {
            error.details.dependency_chain = self.path.clone();
            error.package = Some(self.provider.identity().selection.package.clone());
            error.declaration = Some(self.exact.implementation.to_string());
        }
        error
    }

    fn fail(&self, error: Box<Diagnostic>) -> Vec<u8> {
        let mut error = self.annotate(error);
        if error.code == DiagnosticCode::Timeout {
            error = self
                .failure
                .lock()
                .expect("child failure")
                .clone()
                .unwrap_or_else(|| self.parent.budget.timeout(error));
        }
        let target = self.outer.as_ref().map_or(&self.parent.failure, |t| &t.failure);
        *target.lock().expect("child failure") = Some(error.clone());
        wire_error(error)
    }

    fn check(&self) -> ContractResult<Arc<RegistrySnapshot>> {
        if let Some(error) = self.failure.lock().expect("child failure").clone() {
            return Err(error);
        }
        self.parent.check()?;
        let key = &self.handle.key;
        if self.cancelled.load(Ordering::Acquire) {
            return Err(published_error(
                key,
                DiagnosticCode::Cancelled,
                "decision caller stopped waiting",
            ));
        }
        if Instant::now() >= self.deadline {
            return Err(published_error(
                key,
                DiagnosticCode::Timeout,
                "published decision deadline elapsed",
            ));
        }
        let live = if let Some(outer) = &self.outer {
            outer.check()?
        } else {
            live_registry(&self.parent.registry, key)?
        };
        if self
            .snapshot
            .as_ref()
            .is_some_and(|s| !s.ptr_eq(&Arc::downgrade(&live)))
        {
            if let Some(error) = self.failure.lock().expect("child failure").clone() {
                return Err(error);
            }
            return Err(published_error(
                key,
                DiagnosticCode::StaleGeneration,
                "composite catalog changed",
            ));
        }
        let (descriptor, _) = live.published_entry(&self.handle)?;
        live.current_published_package(&self.provider, key)?;
        if live.published_choice(descriptor, request(&self.choice.requested)) != self.choice {
            return Err(published_error(
                key,
                DiagnosticCode::StaleGeneration,
                "published decision route changed",
            ));
        }
        Ok(live)
    }
}

pub(super) struct PendingDecision {
    slot: Option<LocalId>,
    pending: guest::PendingGuestCall,
    turn: Arc<DecisionTurn>,
    _caller: guest::QuotaPermit,
}

impl PendingBehaviorService for PendingDecision {
    fn receive(&mut self, timeout: Duration) -> Option<BehaviorServiceReply> {
        if let Err(error) = self.turn.check()
            && !self.pending.caused_fault()
        {
            return Some(Err(self.turn.fail(error)));
        }
        self.pending
            .receive(timeout)
            .map(|result| self.finish(result).map_err(|error| self.turn.fail(error)))
    }

    fn validate_reply(&self) -> Result<(), Vec<u8>> {
        self.turn.check().map(drop).map_err(|error| self.turn.fail(error))
    }
}

impl PendingDecision {
    fn finish(&self, result: ContractResult<Vec<u8>>) -> ContractResult<Vec<u8>> {
        let output = result?;
        let live = self.turn.check()?;
        let completed = self.turn.completed.lock().expect("completed inputs");
        if self
            .turn
            .selected
            .iter()
            .any(|choice| !completed.contains(&choice.input))
        {
            return Err(published_error(
                &self.turn.handle.key,
                DiagnosticCode::Rejected,
                "provider did not use the explicitly selected child",
            ));
        }
        let (descriptor, schema) = live.published_entry(&self.turn.handle)?;
        let key = &descriptor.key;
        let implementation = self.turn.choice.effective.as_ref().expect("admitted decision route");
        let (binding, _) = live
            .guest_binding(key, implementation)
            .ok_or_else(|| route_unavailable(key))?;

        let value = decode_guest_output(
            binding,
            &schema.wire.1,
            &output,
            decode_data,
            descriptor.budget,
            self.turn.deadline,
        )?;
        let bytes = encode_data(key, &value)?;
        self.turn.parent.budget.charge(key, false, &bytes)?;
        if let (Some(outer), Some(slot)) = (&self.turn.outer, &self.slot) {
            outer.completed.lock().expect("completed inputs").insert(slot.clone());
        }
        Ok(bytes)
    }
}

impl Drop for PendingDecision {
    fn drop(&mut self) {
        if Instant::now() >= self.turn.deadline
            && let Some(parent) = &self.turn.outer
        {
            let mut issue = parent.failure.lock().expect("child failure");
            issue.get_or_insert_with(|| {
                self.turn.annotate(published_error(
                    &self.turn.handle.key,
                    DiagnosticCode::Timeout,
                    "child decision deadline elapsed",
                ))
            });
        }
        self.turn.cancelled.store(true, Ordering::Release);
    }
}
