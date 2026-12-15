use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use ts_rs::TS;
use uuid::Uuid;

use crate::{
    ContractDescriptor, ContractKey, ContractResult, Diagnostic, DiagnosticCode, DiagnosticPhase, ImplementationKey,
    ModifierStage, Participation, QualifiedId, SelectionScope,
};

use super::{ResolutionPlan, graph};

#[derive(Clone, Copy, Debug)]
pub enum ChoiceRequest<'a> {
    Keyed(&'a QualifiedId),
    Selected(Option<&'a QualifiedId>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub enum ChoiceStatus {
    Keyed,
    Selected,
    Default,
    Fallback,
    Unavailable,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct DecisionChoice {
    pub requested: Option<QualifiedId>,
    pub effective: Option<QualifiedId>,
    pub status: ChoiceStatus,
}

impl ChoiceRequest<'_> {
    fn requested(self) -> Option<QualifiedId> {
        match self {
            Self::Keyed(id) | Self::Selected(Some(id)) => Some(id.clone()),
            Self::Selected(None) => None,
        }
    }

    fn unavailable(self) -> DecisionChoice {
        DecisionChoice {
            requested: self.requested(),
            effective: None,
            status: ChoiceStatus::Unavailable,
        }
    }
}

/// Resolves one route before invocation. The lookup returns whether an available
/// implementation is built in. A handler's error is outside selection policy.
pub fn resolve_implementation(
    descriptor: &ContractDescriptor,
    request: ChoiceRequest<'_>,
    lookup: impl Fn(&QualifiedId) -> Option<bool>,
) -> DecisionChoice {
    let default = descriptor.default_implementation.as_ref();
    let (effective, status) = match request {
        ChoiceRequest::Keyed(id) if lookup(id).is_some() => (Some(id), ChoiceStatus::Keyed),
        ChoiceRequest::Selected(Some(id)) if descriptor.selection != SelectionScope::None && lookup(id).is_some() => {
            (Some(id), ChoiceStatus::Selected)
        }
        ChoiceRequest::Selected(None) if default.is_some_and(|id| lookup(id).is_some()) => {
            (default, ChoiceStatus::Default)
        }
        ChoiceRequest::Selected(Some(_))
            if descriptor.allows_builtin_fallback() && default.is_some_and(|id| lookup(id) == Some(true)) =>
        {
            (default, ChoiceStatus::Fallback)
        }
        _ => return request.unavailable(),
    };
    DecisionChoice {
        requested: request.requested(),
        effective: effective.cloned(),
        status,
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ModifierSelection {
    pub contract: ContractKey,
    pub stage: ModifierStage,
    pub scope: ModifierScope,
    pub enabled: BTreeSet<QualifiedId>,
    pub user_order: Vec<QualifiedId>,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, TS)]
#[serde(tag = "kind", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum ModifierScope {
    Project,
    Item { target: Uuid },
    Editor { editor: QualifiedId },
}

impl ModifierScope {
    fn matches(&self, scope: SelectionScope) -> bool {
        match self {
            Self::Project => scope == SelectionScope::Project,
            Self::Item { target } => scope == SelectionScope::Item && !target.is_nil(),
            Self::Editor { .. } => scope == SelectionScope::Editor,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct ModifierChain {
    pub contract: ContractKey,
    pub stage: ModifierStage,
    pub scope: ModifierScope,
    pub ordered: Vec<QualifiedId>,
}

impl ResolutionPlan {
    pub fn choice(&self, key: &ContractKey, request: ChoiceRequest<'_>) -> DecisionChoice {
        let Some(feature) = self.feature(key) else {
            return request.unavailable();
        };
        resolve_implementation(&feature.descriptor, request, |implementation| {
            if feature.builtins.contains(implementation) {
                return Some(true);
            }
            self.contributions
                .iter()
                .any(|entry| {
                    &entry.key.contract == key
                        && &entry.key.implementation == implementation
                        && matches!(entry.declaration.kind, Participation::Provide | Participation::Replace)
                })
                .then_some(false)
        })
    }

    /// Validates and orders the explicitly enabled entries in one decision stage.
    pub fn order_modifiers(&self, selection: &ModifierSelection) -> ContractResult<ModifierChain> {
        let Some(feature) = self.feature(&selection.contract) else {
            return Err(order_error(
                selection,
                DiagnosticCode::Unavailable,
                "modifier feature is unavailable",
            ));
        };
        if !selection.scope.matches(feature.descriptor.selection) {
            return Err(order_error(
                selection,
                DiagnosticCode::InvalidContract,
                "modifier selection is outside the feature's declared scope",
            ));
        }
        let mut rank = BTreeMap::new();
        for (index, id) in selection.user_order.iter().enumerate() {
            if rank.insert(id, index).is_some() {
                return Err(order_error(
                    selection,
                    DiagnosticCode::Conflict,
                    "duplicate entry in user modifier order",
                ));
            }
        }
        let mut edges: graph::Graph<_> = selection
            .enabled
            .iter()
            .cloned()
            .map(|id| (id, BTreeSet::new()))
            .collect();
        let available: BTreeMap<_, _> = self
            .contributions
            .iter()
            .filter(|entry| {
                entry.key.contract == selection.contract
                    && entry.declaration.kind == Participation::Modify
                    && entry.declaration.stage == Some(selection.stage)
            })
            .map(|entry| (&entry.key.implementation, &entry.declaration))
            .collect();
        for id in &selection.enabled {
            let entry = available.get(id).ok_or_else(|| {
                let mut error = order_error(
                    selection,
                    DiagnosticCode::Unavailable,
                    format!("enabled modifier {id} is unavailable"),
                );
                error.details.affected_choices.push(modifier_key(selection, id));
                error
            })?;
            for (before, references) in [(true, &entry.before), (false, &entry.after)] {
                for reference in references {
                    if !edges.contains_key(&reference.implementation) {
                        if reference.optional {
                            continue;
                        }
                        let mut error = order_error(
                            selection,
                            DiagnosticCode::DependencyMissing,
                            format!(
                                "modifier {id} requires {} in the same enabled stage",
                                reference.implementation
                            ),
                        );
                        error.details.affected_choices = vec![
                            modifier_key(selection, id),
                            modifier_key(selection, &reference.implementation),
                        ];
                        return Err(error);
                    }
                    let (consumer, provider) = if before {
                        (&reference.implementation, id)
                    } else {
                        (id, &reference.implementation)
                    };
                    edges
                        .get_mut(consumer)
                        .expect("enabled modifier exists")
                        .insert(provider.clone());
                }
            }
        }
        let Some(ordered) = graph::order(&edges, |id| rank.get(id).copied().unwrap_or(usize::MAX)) else {
            let component = graph::cycles(&edges).into_iter().next().expect("cyclic modifier graph");
            let path = graph::cycle_path(&edges, &component, component.first().expect("cycle has a member"));
            let mut diagnostic = order_error(
                selection,
                DiagnosticCode::Cycle,
                format!("modifier order contains a cycle through {}", display_path(&path)),
            );
            diagnostic.details.affected_choices = path.iter().map(|id| modifier_key(selection, id)).collect();
            return Err(diagnostic);
        };
        Ok(ModifierChain {
            contract: selection.contract.clone(),
            stage: selection.stage,
            scope: selection.scope.clone(),
            ordered,
        })
    }
}

fn modifier_key(selection: &ModifierSelection, implementation: &QualifiedId) -> ImplementationKey {
    ImplementationKey {
        contract: selection.contract.clone(),
        implementation: implementation.clone(),
    }
}

fn order_error(selection: &ModifierSelection, code: DiagnosticCode, message: impl Into<String>) -> Box<Diagnostic> {
    let mut diagnostic = Diagnostic::new(DiagnosticPhase::Resolve, code, message).at("/modifiers");
    diagnostic.declaration = Some(selection.contract.to_string());
    diagnostic.details.recovery = Some("Review the enabled modifiers and their ordering references.".into());
    Box::new(diagnostic)
}

pub(super) fn display_path<T: std::fmt::Display>(path: &[T]) -> String {
    path.iter().map(ToString::to_string).collect::<Vec<_>>().join(" -> ")
}
