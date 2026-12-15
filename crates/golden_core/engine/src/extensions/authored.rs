use std::{mem::discriminant, sync::Arc};

use super::{
    AuthoredDefinition, AuthoredField, AuthoredType, AuthoredTypeIdentity, ContractResult, Diagnostic, DiagnosticCode,
    DiagnosticPhase, ExtensionLease, PackageId,
};
use crate::{
    blueprints::{BlueprintDecl, BlueprintId},
    edit::NodeTree,
    engine::Engine,
    node::{DeclId, Folder, Node, NodeId, NodeUserPermissions},
    parameter::{ParamValue, Parameter, ParameterChangeCheck},
};

/// Item kind accepted by application containers that host generic authored extension objects.
pub const AUTHORED_ITEM_KIND: &str = "golden.extension.authored";

pub(crate) struct PreparedAuthoredType {
    definition: AuthoredType,
    pub(crate) identity: AuthoredTypeIdentity,
}

impl PreparedAuthoredType {
    pub(crate) fn new(definition: &AuthoredType) -> ContractResult<Self> {
        let identity = definition.identity()?;
        validate_defaults(&definition.fields)?;
        Ok(Self {
            definition: definition.clone(),
            identity,
        })
    }

    fn root(&self) -> Folder {
        let mut root = Folder::new_authored(&self.definition.label, self.identity.clone());
        root.node_data_mut().meta.description = description(&self.definition.help);
        root
    }

    pub(crate) fn catalog_entry<T: Node + From<Folder>>(self: &Arc<Self>) -> BlueprintDecl<T> {
        let factory = Arc::clone(self);
        let mut entry = BlueprintDecl::new(
            BlueprintId::new(format!("extensions::authored::{}", self.identity.id)),
            self.definition.label.clone(),
            AUTHORED_ITEM_KIND,
            move || factory.root().into(),
        );
        entry.authored = Some(self.clone());
        entry
    }

    pub(crate) fn instantiate(&self) -> NodeTree {
        let mut tree = NodeTree::new(self.root());
        tree.children = self.definition.fields.iter().map(field_tree).collect();
        tree
    }

    fn matches<T: Node>(&self, engine: &Engine<T>, root: NodeId) -> bool {
        fields_match(engine, root, &self.definition.fields)
    }
}

fn field_tree(field: &AuthoredField) -> NodeTree {
    let mut tree = match &field.definition {
        AuthoredDefinition::Parameter { default, constraints } => {
            let mut parameter = Parameter::new(&field.label, default.clone(), ParameterChangeCheck::ValueChange);
            parameter.constraints = constraints.clone();
            NodeTree::new(parameter)
        }
        AuthoredDefinition::Folder {
            can_be_disabled,
            fields,
        } => {
            let mut folder = Folder::new_schema_owned(&field.label);
            folder.node_data_mut().meta.can_be_disabled = *can_be_disabled;
            folder_tree(folder, fields)
        }
        AuthoredDefinition::Collection { min_rows, fields, .. } => {
            let mut collection = NodeTree::new(Folder::new_schema_owned(&field.label));
            collection.children = (1..=*min_rows)
                .map(|index| folder_tree(Folder::new_schema_owned(format!("Row {index}")), fields))
                .collect();
            collection
        }
    };
    let meta = &mut tree.node.node_data_mut().meta;
    meta.decl_id = DeclId(field.id.to_string().into());
    meta.description = description(&field.help);
    meta.user_permissions = NodeUserPermissions::none();
    tree
}

fn folder_tree(folder: Folder, fields: &[AuthoredField]) -> NodeTree {
    let mut tree = NodeTree::new(folder);
    tree.children = fields.iter().map(field_tree).collect();
    tree
}

fn description(help: &str) -> Option<String> {
    (!help.is_empty()).then(|| help.to_owned())
}

fn validate_defaults(fields: &[AuthoredField]) -> ContractResult<()> {
    for field in fields {
        match &field.definition {
            AuthoredDefinition::Parameter {
                default: ParamValue::Reference(reference),
                ..
            } if !reference.is_empty() => {
                let mut diagnostic = Diagnostic::new(
                    DiagnosticPhase::Prepare,
                    DiagnosticCode::InvalidContract,
                    "an authored reference default cannot name a project object",
                );
                diagnostic.declaration = Some(field.id.to_string());
                return Err(Box::new(diagnostic));
            }
            AuthoredDefinition::Folder { fields, .. } | AuthoredDefinition::Collection { fields, .. } => {
                validate_defaults(fields)?;
            }
            AuthoredDefinition::Parameter { .. } => {}
        }
    }
    Ok(())
}

fn children<T: Node>(engine: &Engine<T>, parent: NodeId) -> impl Iterator<Item = &T> {
    let first = engine.nodes.get(parent).and_then(|entry| entry.node_data().first_child);
    std::iter::successors(first, |id| engine.nodes.get(*id)?.node_data().next_sibling)
        .filter_map(|id| engine.nodes.get(id))
}

fn fields_match<T: Node>(engine: &Engine<T>, parent: NodeId, fields: &[AuthoredField]) -> bool {
    let mut declared = fields.iter();
    for node in children(engine, parent) {
        let id = node.node_data().meta.decl_id.0.as_str();
        let Some(field) = declared.find(|field| field.required || field.id.as_str() == id) else {
            return false;
        };
        if field.id.as_str() != id || !field_matches(engine, node, &field.definition) {
            return false;
        }
    }
    !declared.any(|field| field.required)
}

fn field_matches<T: Node>(engine: &Engine<T>, node: &T, definition: &AuthoredDefinition) -> bool {
    let data = node.node_data();
    match definition {
        AuthoredDefinition::Parameter { default, constraints } => {
            node.as_any().downcast_ref::<Parameter>().is_some_and(|parameter| {
                discriminant(&parameter.value) == discriminant(default) && &parameter.constraints == constraints
            })
        }
        AuthoredDefinition::Folder {
            can_be_disabled,
            fields,
        } => ordinary_group(node, Some(*can_be_disabled)) && fields_match(engine, data.id, fields),
        AuthoredDefinition::Collection {
            min_rows,
            max_rows,
            fields,
        } => {
            if !ordinary_group(node, Some(false)) {
                return false;
            }
            let mut rows = 0;
            for row in children(engine, data.id) {
                if rows == *max_rows
                    || !ordinary_group(row, Some(false))
                    || !fields_match(engine, row.node_data().id, fields)
                {
                    return false;
                }
                rows += 1;
            }
            rows >= *min_rows
        }
    }
}

fn ordinary_group(node: &impl Node, can_be_disabled: Option<bool>) -> bool {
    node.as_any()
        .downcast_ref::<Folder>()
        .is_some_and(|folder| folder.authored_type().is_none())
        && can_be_disabled.is_none_or(|expected| node.node_data().meta.can_be_disabled == expected)
}

impl<T: Node> Engine<T> {
    /// Reads the persisted type identity of an authored extension object.
    pub fn authored_extension_type(&self, root: NodeId) -> Option<&AuthoredTypeIdentity> {
        self.nodes.get(root)?.as_any().downcast_ref::<Folder>()?.authored_type()
    }

    /// Checks the exact definition and returns the live generation owning the object.
    pub fn authored_extension_lease(&self, root: NodeId) -> ContractResult<ExtensionLease> {
        let identity = self.authored_extension_type(root).ok_or_else(|| {
            Box::new(Diagnostic::new(
                DiagnosticPhase::Invoke,
                DiagnosticCode::Unavailable,
                "target is not an authored extension object",
            ))
        })?;
        let package: PackageId = identity.id.owner().as_str().parse().map_err(|error| {
            Box::new(Diagnostic::new(
                DiagnosticPhase::Invoke,
                DiagnosticCode::InvalidContract,
                format!("{error}"),
            ))
        })?;
        let unavailable = |reason| {
            let mut diagnostic = Diagnostic::new(DiagnosticPhase::Invoke, DiagnosticCode::Unavailable, reason);
            diagnostic.package = Some(package.clone());
            diagnostic.declaration = Some(identity.id.to_string());
            Box::new(diagnostic)
        };
        let registry = self
            .extension_registry()
            .ok_or_else(|| unavailable("extension registry is unavailable"))?;
        let definition = registry
            .authored
            .get(&identity.id)
            .ok_or_else(|| unavailable("extension definition is unavailable"))?;
        if definition.identity != *identity {
            return Err(unavailable("the active definition has a different authored schema"));
        }
        if !definition.matches(self, root) {
            return Err(unavailable("the saved fields differ from the authored schema"));
        }
        let lease = registry
            .lease(&package)
            .ok_or_else(|| unavailable("extension package is unavailable"))?;
        lease.check()?;
        Ok(lease)
    }
}
