use super::*;

/// A decision admitted by the host. Kept out of guest and model payloads.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DecisionRecord {
    /// Actual published implementation.
    pub key: ImplementationKey,
    /// Catalog revision at dispatch.
    pub revision: ContentDigest,
    /// Service and decision publishers in invocation order.
    pub path: Vec<PackageId>,
}

#[derive(Default)]
struct Usage {
    calls: usize,
    bytes: usize,
    values: usize,
    records: Vec<(DecisionRecord, Weak<DecisionTurn>)>,
}

pub(in crate::extensions) struct DecisionBudget {
    nonce: uuid::Uuid,
    usage: Mutex<Usage>,
}

impl Default for DecisionBudget {
    fn default() -> Self {
        Self {
            nonce: uuid::Uuid::new_v4(),
            usage: Mutex::default(),
        }
    }
}

fn expansion(value: &serde_json::Value) -> usize {
    1 + match value {
        serde_json::Value::Object(map) => map.values().map(expansion).sum::<usize>(),
        serde_json::Value::Array(items) => items.iter().map(expansion).sum(),
        _ => 0,
    }
}

impl DecisionBudget {
    pub(in crate::extensions) fn trace(&self) -> Vec<DecisionRecord> {
        self.usage
            .lock()
            .expect("decision usage")
            .records
            .iter()
            .map(|(r, _)| r.clone())
            .collect()
    }

    pub(super) fn dispatch(
        &self,
        record: DecisionRecord,
        turn: &Arc<DecisionTurn>,
        start: impl FnOnce() -> ContractResult<guest::PendingGuestCall>,
    ) -> ContractResult<guest::PendingGuestCall> {
        // Keep trace order stable even if the worker starts a child immediately.
        let mut usage = self.usage.lock().expect("decision usage");
        let pending = start()?;
        usage.records.push((record, Arc::downgrade(turn)));
        Ok(pending)
    }

    pub(in crate::extensions::service) fn timeout(&self, mut error: Box<Diagnostic>) -> Box<Diagnostic> {
        let usage = self.usage.lock().expect("decision usage");
        if let Some(turn) = usage
            .records
            .iter()
            .filter_map(|(_, live)| live.upgrade())
            .filter(|t| {
                t.path.starts_with(&error.details.dependency_chain)
                    && Instant::now() >= t.deadline
                    && !t.cancelled.load(Ordering::Acquire)
            })
            .max_by_key(|t| t.path.len())
        {
            error.details.dependency_chain = turn.path.clone();
            error.package = Some(turn.provider.identity().selection.package.clone());
            error.declaration = Some(turn.exact.implementation.to_string());
        }
        error
    }

    pub(super) fn charge(&self, key: &ContractKey, call: bool, bytes: &[u8]) -> ContractResult<()> {
        let mut usage = self.usage.lock().expect("decision usage");
        usage.calls += usize::from(call);
        usage.bytes += bytes.len();
        if usage.bytes <= 2 * 1024 * 1024 && usage.calls <= 64 {
            usage.values += serde_json::from_slice(bytes).map(|v| expansion(&v)).unwrap_or_default();
            if usage.values <= 65536 {
                return Ok(());
            }
        }
        Err(published_error(
            key,
            DiagnosticCode::Deferred,
            "cumulative decision call, byte or expansion budget exceeded",
        ))
    }

    pub(in crate::extensions) fn validate(
        &self,
        registry: &RegistrySnapshot,
        key: &ContractKey,
        implementation: &QualifiedId,
        choices: &[ChildChoice],
    ) -> ContractResult<()> {
        if choices.is_empty() {
            return Ok(());
        }
        let mut stack = vec![(
            ImplementationKey {
                contract: key.clone(),
                implementation: implementation.clone(),
            },
            choices,
            0,
        )];
        let mut count = 0;
        while let Some((parent, choices, depth)) = stack.pop() {
            let mut used = BTreeSet::new();
            for choice in choices {
                count += 1;
                if count > 32 || depth >= MAX_NESTED_CALLS || !used.insert(&choice.input) {
                    return Err(published_error(
                        key,
                        DiagnosticCode::InvalidPayload,
                        "too many or duplicate child choices",
                    ));
                }
                let selected = self.lookup(registry, &parent, &choice.input, &choice.handle)?;
                stack.push((selected, &choice.children, depth + 1));
            }
        }
        Ok(())
    }

    pub(super) fn lookup(
        &self,
        registry: &RegistrySnapshot,
        parent: &ImplementationKey,
        input: &LocalId,
        handle: &ContentDigest,
    ) -> ContractResult<ImplementationKey> {
        self.list(registry, parent, input)?
            .into_iter()
            .find(|(_, entry)| &entry.handle == handle)
            .map(|(key, _)| key)
            .ok_or_else(|| {
                published_error(
                    &parent.contract,
                    DiagnosticCode::Unavailable,
                    &format!("selected provider for '{input}' is unavailable, refresh the catalog and select it again"),
                )
            })
    }

    fn list(
        &self,
        registry: &RegistrySnapshot,
        parent: &ImplementationKey,
        input: &LocalId,
    ) -> ContractResult<Vec<(ImplementationKey, ChildOption)>> {
        let (binding, _) = registry
            .guest_binding(&parent.contract, &parent.implementation)
            .ok_or_else(|| route_unavailable(&parent.contract))?;
        let child = declared(binding, input.as_str())?;
        let provider = registry
            .lease(&binding.package.package)
            .ok_or_else(|| route_unavailable(&parent.contract))?;
        let entries = registry.provider_catalog(&provider, &child.contract)?;
        Ok(entries
            .into_iter()
            .map(|entry| {
                let key = ImplementationKey {
                    contract: entry.contract,
                    implementation: entry.implementation,
                };
                let handle = ContentDigest::hash(
                    &serde_json::to_vec(&(self.nonce, parent, provider.identity(), input, &entry.revision))
                        .expect("child identity"),
                );
                let choice =
                    ContentDigest::hash(&serde_json::to_vec(&(parent, input, &key)).expect("child picker identity"));
                (
                    key,
                    ChildOption {
                        handle,
                        choice: Some(choice),
                        catalog_revision: Some(entry.revision),
                        version: entry.version,
                        child_inputs: entry.child_inputs,
                        descriptor: entry.descriptor,
                    },
                )
            })
            .collect())
    }

    pub(super) fn catalog(
        &self,
        registry: &RegistrySnapshot,
        parent: &ImplementationKey,
        input: &LocalId,
        selection: ChildCatalog<'_>,
    ) -> ContractResult<Vec<u8>> {
        let options: Vec<_> = self
            .list(registry, parent, input)?
            .into_iter()
            .filter_map(|(_, mut entry)| match selection {
                ChildCatalog::Picker => Some(entry),
                ChildCatalog::Provider(only) if only.is_none_or(|id| id == &entry.handle) => {
                    entry.choice = None;
                    entry.catalog_revision = None;
                    Some(entry)
                }
                ChildCatalog::Provider(_) => None,
            })
            .collect();
        let data = serde_json::to_vec(&options).expect("serializable child catalog");
        self.charge(&parent.contract, true, &data)?;
        Ok(data)
    }
}

pub(super) enum ChildCatalog<'a> {
    Picker,
    Provider(Option<&'a ContentDigest>),
}

pub(super) fn declared<'a>(binding: &'a ResolvedContribution, input: &str) -> ContractResult<&'a ChildDecision> {
    binding
        .declaration
        .children
        .iter()
        .find(|child| child.input.as_str() == input)
        .ok_or_else(|| {
            published_error(
                &binding.key.contract,
                DiagnosticCode::PermissionDenied,
                "undeclared child input",
            )
        })
}

pub(in crate::extensions::service) fn options(
    frame: &ServiceFrame,
    key: &str,
    implementation: &str,
    input: &str,
    path: &[u8],
) -> ContractResult<Vec<u8>> {
    frame.check()?;
    let invalid = || {
        Box::new(Diagnostic::new(
            DiagnosticPhase::Invoke,
            DiagnosticCode::InvalidPayload,
            "invalid child selector",
        ))
    };
    let mut parent = ImplementationKey {
        contract: key.parse().map_err(|_| invalid())?,
        implementation: implementation.parse().map_err(|_| invalid())?,
    };
    let path: Vec<ChildChoice> = serde_json::from_slice(path).map_err(|_| invalid())?;
    if path.len() >= MAX_NESTED_CALLS || path.iter().any(|c| !c.children.is_empty()) {
        return Err(invalid());
    }
    let registry = live_registry(&frame.registry, &parent.contract)?;
    registry
        .resolve_decision_for(&frame.handle.publisher, &parent.contract)?
        .ok_or_else(|| route_unavailable(&parent.contract))?;
    for step in path {
        parent = frame.budget.lookup(&registry, &parent, &step.input, &step.handle)?;
    }
    let bytes = frame.budget.catalog(
        &registry,
        &parent,
        &input.parse().map_err(|_| invalid())?,
        ChildCatalog::Picker,
    )?;
    frame.check()?;
    Ok(bytes)
}
