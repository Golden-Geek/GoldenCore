use super::*;
use crate::extensions::published::{decode_data, encode_data, published_error};

pub(super) fn start(
    parent: &Arc<ServiceFrame>,
    key: &str,
    implementation: Option<&str>,
    input: Vec<u8>,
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
    let registry = live_registry(&parent.registry, &key)?;
    let handle = registry
        .resolve_decision_for(&parent.handle.publisher, &key)?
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
    let deadline = parent.deadline.min(guest::request_deadline(budget));
    let choice = registry.published_choice(descriptor, request(&requested));
    let implementation = choice.effective.as_ref().ok_or_else(|| route_unavailable(&key))?;
    let (binding, worker) = registry
        .guest_binding(&key, implementation)
        .ok_or_else(|| route_unavailable(&key))?;
    let provider = registry
        .lease(&binding.package.package)
        .expect("active contribution has a lease");
    parent.check_nested_route(&key, &provider)?;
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
    let input = prepare_guest_input(binding, &schema.wire.0, Cow::Owned(input), decode_data, budget)?;
    let caller = parent
        .handle
        .publisher
        .reserve_request(input.len() + budget.max_output_bytes as usize)?;
    let turn = Arc::new(DecisionTurn {
        parent: parent.clone(),
        handle,
        provider,
        choice,
        deadline,
        cancelled: AtomicBool::new(false),
    });
    turn.check()?;
    let admission = turn.clone();
    let pending = worker
        .start_decision(
            &binding.declaration,
            input,
            budget,
            deadline,
            Some(Arc::new(move || admission.check().map(drop))),
        )
        .map_err(|error| annotate_guest_error(binding, error))?;
    Ok(PendingDecision {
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
    parent: Arc<ServiceFrame>,
    handle: PublishedDecision,
    provider: ExtensionLease,
    choice: DecisionChoice,
    deadline: Instant,
    cancelled: AtomicBool,
}

impl DecisionTurn {
    fn check(&self) -> ContractResult<Arc<RegistrySnapshot>> {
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
        let live = live_registry(&self.parent.registry, key)?;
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
    pending: guest::PendingGuestCall,
    turn: Arc<DecisionTurn>,
    _caller: guest::QuotaPermit,
}

impl PendingBehaviorService for PendingDecision {
    fn receive(&mut self, timeout: Duration) -> Option<BehaviorServiceReply> {
        if let Err(error) = self.turn.check() {
            return Some(Err(wire_error(error)));
        }
        self.pending
            .receive(timeout)
            .map(|result| self.finish(result).map_err(wire_error))
    }

    fn validate_reply(&self) -> Result<(), Vec<u8>> {
        self.turn.check().map(drop).map_err(wire_error)
    }
}

impl PendingDecision {
    fn finish(&self, result: ContractResult<Vec<u8>>) -> ContractResult<Vec<u8>> {
        let live = self.turn.check()?;
        let (descriptor, schema) = live.published_entry(&self.turn.handle)?;
        let key = &descriptor.key;
        let implementation = self.turn.choice.effective.as_ref().expect("admitted decision route");
        let (binding, _) = live
            .guest_binding(key, implementation)
            .ok_or_else(|| route_unavailable(key))?;
        let output = result.map_err(|error| annotate_guest_error(binding, error))?;
        let value = decode_guest_output(
            binding,
            &schema.wire.1,
            &output,
            decode_data,
            descriptor.budget,
            self.turn.deadline,
        )?;
        encode_data(key, &value)
    }
}

impl Drop for PendingDecision {
    fn drop(&mut self) {
        self.turn.cancelled.store(true, Ordering::Release);
    }
}
