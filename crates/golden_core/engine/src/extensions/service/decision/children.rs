use super::*;

pub(super) struct Children(pub(super) Arc<DecisionTurn>);

impl Children {
    fn reject(&self, error: Box<Diagnostic>) -> Vec<u8> {
        let error = self.0.annotate(error);
        *self.0.failure.lock().expect("child failure") = Some(error.clone());
        wire_error(error)
    }

    fn input(&self, name: &str) -> ContractResult<(Arc<RegistrySnapshot>, LocalId, Option<&ChildChoice>)> {
        let turn = &self.0;
        let registry = turn.check()?;
        let (binding, _) = registry
            .guest_binding(&turn.exact.contract, &turn.exact.implementation)
            .ok_or_else(|| route_unavailable(&turn.exact.contract))?;
        let input = options::declared(binding, name)?.input.clone();
        let choice = turn.selected.iter().find(|c| c.input == input);
        Ok((registry, input, choice))
    }

    fn invoke(&self, name: &str, handle: Option<&str>, input: Vec<u8>) -> ContractResult<PendingDecision> {
        let turn = &self.0;
        let (registry, slot, choice) = self.input(name)?;
        let handle = handle.and_then(|s| s.parse::<ContentDigest>().ok()).ok_or_else(|| {
            published_error(
                &turn.exact.contract,
                DiagnosticCode::InvalidPayload,
                "expected a scoped child handle",
            )
        })?;
        if choice.is_some_and(|c| c.handle != handle) || (choice.is_none() && turn.parent.handle.generation.is_some()) {
            return Err(published_error(
                &turn.exact.contract,
                DiagnosticCode::PermissionDenied,
                "child was not selected for this input",
            ));
        }
        let child = turn.parent.budget.lookup(&registry, &turn.exact, &slot, &handle)?;
        let mut call = dispatch(
            &turn.parent,
            Some(turn.clone()),
            child.contract,
            Some(child.implementation),
            input,
            choice.map_or(&[], |c| &c.children),
        )?;
        call.slot = Some(slot);
        Ok(call)
    }
}

impl BehaviorServiceHost for Children {
    fn is_composite(&self) -> bool {
        true
    }

    fn child_error(&self) -> Option<Vec<u8>> {
        self.0.failure.lock().expect("child failure").clone().map(wire_error)
    }

    fn selected_child(&self, name: &str) -> BehaviorServiceReply {
        let (_, _, choice) = self.input(name).map_err(|error| self.reject(error))?;
        Ok(serde_json::to_vec(&choice.map(|c| &c.handle)).expect("child handle"))
    }

    fn feature_catalog(&self, name: &str) -> BehaviorServiceReply {
        let (registry, input, choice) = self.input(name).map_err(|error| self.reject(error))?;
        if choice.is_none() && self.0.parent.handle.generation.is_some() {
            return Ok(b"[]".to_vec());
        }
        self.0
            .parent
            .budget
            .catalog(
                &registry,
                &self.0.exact,
                &input,
                options::ChildCatalog::Provider(choice.map(|c| &c.handle)),
            )
            .map_err(|error| self.reject(error))
    }

    fn start_decision(
        &self,
        name: &str,
        handle: Option<&str>,
        input: Vec<u8>,
    ) -> Result<Box<dyn PendingBehaviorService>, Vec<u8>> {
        self.invoke(name, handle, input)
            .map(|call| Box::new(call) as Box<dyn PendingBehaviorService>)
            .map_err(|error| self.reject(error))
    }

    fn feature_candidates(&self, _: &str) -> BehaviorServiceReply {
        Err(wire_error(ai::restricted()))
    }
    fn resolve(&self, _: &str, _: &str) -> Result<Option<BehaviorServiceHandle>, Vec<u8>> {
        Err(wire_error(ai::restricted()))
    }
    fn start(&self, _: &BehaviorServiceHandle, _: Vec<u8>) -> Result<Box<dyn PendingBehaviorService>, Vec<u8>> {
        Err(wire_error(ai::restricted()))
    }
    fn is_cancelled(&self) -> bool {
        self.0.check().is_err()
    }
}
