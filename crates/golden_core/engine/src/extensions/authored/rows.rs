use std::collections::BTreeMap;

use crate::{
    edit::{Edit, UserItemTreeInsertion},
    node::NodeUuid,
    parameter::ParameterEventBehaviour,
};

use super::*;

/// Values keyed by the direct declarations of an authored row or folder.
pub type AuthoredRowValues = BTreeMap<LocalId, AuthoredFieldValue>;

/// An initializer for an ordinary typed parameter, folder, or ordered collection.
/// Omitted fields keep their declared defaults.
pub enum AuthoredFieldValue {
    /// An exact parameter value. References to live project nodes are set after attachment.
    Parameter(ParamValue),
    /// Initializers for a declared fixed group.
    Folder(AuthoredRowValues),
    /// Initializers for each row in the authored order.
    Collection(Vec<AuthoredRowValues>),
}

impl<T: Node> Engine<T> {
    /// Build a detached instance of an installed schema. The caller chooses the
    /// identity from its owning binding, never from untrusted proposal data.
    pub fn prepare_authored_instance(
        &self,
        identity: &AuthoredTypeIdentity,
        values: AuthoredRowValues,
    ) -> Result<NodeTree, String> {
        let registry = self.extension_registry().ok_or("Extension registry unavailable")?;
        let owner: PackageId = identity.id.owner().as_str().parse().map_err(|_| "Invalid package")?;
        registry
            .lease(&owner)
            .ok_or("Extension unavailable")?
            .check()
            .map_err(|e| e.to_string())?;
        let definition = registry
            .authored
            .get(&identity.id)
            .filter(|definition| definition.identity() == identity)
            .ok_or("The installed schema differs from the binding")?;
        let mut tree = definition.instantiate();
        initialize(
            definition,
            &mut tree,
            &definition.declaration().fields,
            &mut Vec::new(),
            values,
        )?;
        Ok(tree)
    }

    /// Prepare a sparse patch in an app-owned atomic transaction. Omitted
    /// parameters and folders retain their identities. Supplied variable
    /// collections get fresh rows, including their declared defaults.
    /// No edit enters the engine queue if any initializer is rejected.
    pub fn prepare_authored_patch(&self, root: NodeId, values: AuthoredRowValues) -> Result<Vec<Edit>, String> {
        self.authored_extension_lease(root).map_err(|e| e.to_string())?;
        let mut edits = Vec::new();
        let mut params = Vec::new();
        self.plan_fields(root, values, &mut params, &mut edits)?;
        if !params.is_empty() {
            edits.push(Edit::SetParamsAtomic {
                values: params,
                behaviour: ParameterEventBehaviour::Append,
            });
        }
        Ok(edits)
    }

    fn plan_fields(
        &self,
        root: NodeId,
        values: AuthoredRowValues,
        params: &mut Vec<(NodeId, ParamValue)>,
        edits: &mut Vec<Edit>,
    ) -> Result<(), String> {
        for (id, value) in values {
            let child = children(self, root)
                .find(|n| n.node_data().meta.decl_id.0.as_str() == id.as_str())
                .ok_or_else(|| format!("Missing authored field '{id}'"))?;
            match value {
                AuthoredFieldValue::Parameter(value) => {
                    let parameter = child
                        .as_any()
                        .downcast_ref::<Parameter>()
                        .ok_or_else(|| format!("Expected parameter '{id}'"))?;
                    check_parameter(&id, &parameter.value, &value)?;
                    if child.engine_prepare_param_value(value.clone())? != value {
                        return Err(format!("Field '{id}' requires normalization"));
                    }
                    params.push((child.id(), value));
                }
                AuthoredFieldValue::Folder(values)
                    if ordinary_group(child, child.node_data().meta.can_be_disabled)
                        .is_some_and(|group| group.authored_rows().is_none()) =>
                {
                    self.plan_fields(child.id(), values, params, edits)?;
                }
                AuthoredFieldValue::Collection(values) => {
                    let parent = child.id();
                    let collection = self
                        .checked_authored_collection(parent, "ReplaceAuthoredCollection")
                        .map_err(|e| e.to_string())?;
                    let (min, max) = (collection.min as usize, collection.max as usize);
                    if !(min..=max).contains(&values.len()) || min == max {
                        return Err(format!(
                            "Replacing '{id}' requires a variable collection and {min}..={max} rows"
                        ));
                    }
                    let mut path = collection.scope.path.clone();
                    let mut rows = Vec::with_capacity(values.len());
                    for (i, values) in values.into_iter().enumerate() {
                        let mut row = collection.definition.row_tree(
                            &format!("Row {}", i + 1),
                            &collection.scope,
                            collection.fields,
                            &mut path,
                            collection.row_can_be_disabled,
                        );
                        initialize(collection.definition, &mut row, collection.fields, &mut path, values)?;
                        rows.push(UserItemTreeInsertion::new(parent, row));
                    }
                    // Keep the row count inside the schema bounds at every
                    // step, even when replacing a full collection at capacity.
                    let old = children(self, parent).map(|child| child.id()).collect::<Vec<_>>();
                    let mut count = old.len();
                    let mut rows = rows.into_iter();
                    for node in old {
                        if count == min {
                            let items = rows.by_ref().take(max - min).collect::<Vec<_>>();
                            count += items.len();
                            edits.push(Edit::AddUserItemTrees { items });
                        }
                        edits.push(Edit::RemoveNode { node });
                        count -= 1;
                    }
                    if rows.len() > 0 {
                        edits.push(Edit::AddUserItemTrees { items: rows.collect() });
                    }
                }
                _ => return Err(format!("Expected folder '{id}'")),
            }
        }
        Ok(())
    }

    fn checked_authored_collection(
        &self,
        parent: NodeId,
        operation: &'static str,
    ) -> Result<LiveCollection<'_>, EngineEditError> {
        let unavailable = |reason| collection_error(0, operation, parent, reason);
        let collection = self
            .extension_registry()
            .and_then(|registry| self.live_collection(parent, registry))
            .ok_or_else(|| unavailable("the collection's extension definition is unavailable"))?;
        if !collection.definition.matches(self, collection.root) {
            return Err(unavailable("the current fields differ from the authored schema"));
        }
        Ok(collection)
    }

    pub(super) fn prepare_authored_row(
        &self,
        parent: NodeId,
        label: &str,
        values: AuthoredRowValues,
        operation: &'static str,
    ) -> Result<NodeTree, EngineEditError> {
        let collection = self.checked_authored_collection(parent, operation)?;
        if children(self, parent).take(collection.max as usize).count() >= collection.max as usize {
            return Err(collection_error(
                0,
                operation,
                parent,
                "the authored collection has reached its row limit",
            ));
        }
        let mut path = collection.scope.path.clone();
        let mut tree = collection.definition.row_tree(
            label,
            &collection.scope,
            collection.fields,
            &mut path,
            collection.row_can_be_disabled,
        );
        initialize(collection.definition, &mut tree, collection.fields, &mut path, values)
            .map_err(|message| collection_error(0, operation, parent, &message))?;
        Ok(tree)
    }

    /// Prepares one append for an app-owned edit transaction. Every nested initializer is
    /// validated before the returned forest can be inserted or published.
    pub fn prepare_authored_collection_append(
        &self,
        parent: NodeId,
        label: &str,
        values: AuthoredRowValues,
    ) -> Result<(NodeUuid, Edit), EngineEditError> {
        let tree = self.prepare_authored_row(parent, label, values, "AppendAuthoredCollectionRow")?;
        let uuid = tree.node.node_data().meta.uuid;
        Ok((
            uuid,
            Edit::AddUserItemTree {
                tree,
                parent,
                prev_sibling: self.nodes.get(parent).and_then(|node| node.node_data().last_child),
            },
        ))
    }

    /// Prepares all removals for one app-owned clear transaction, preserving schema minimums.
    pub fn prepare_authored_collection_clear(&self, parent: NodeId) -> Result<Vec<Edit>, EngineEditError> {
        const OPERATION: &str = "ClearAuthoredCollection";
        let collection = self.checked_authored_collection(parent, OPERATION)?;
        if collection.min != 0 {
            return Err(collection_error(
                0,
                OPERATION,
                parent,
                "the authored collection requires a minimum row count",
            ));
        }
        Ok(children(self, parent)
            .map(|child| Edit::RemoveNode { node: child.id() })
            .collect())
    }
}

fn check_parameter(id: &LocalId, default: &ParamValue, value: &ParamValue) -> Result<(), String> {
    if discriminant(default) != discriminant(value)
        || matches!(value, ParamValue::Trigger())
        || matches!(value, ParamValue::Reference(reference) if !reference.is_empty())
    {
        return Err(format!("field '{id}' requires an exact detached parameter value"));
    }
    Ok(())
}

fn initialize(
    definition: &PreparedAuthoredType,
    tree: &mut NodeTree,
    fields: &[AuthoredField],
    path: &mut Vec<LocalId>,
    values: AuthoredRowValues,
) -> Result<(), String> {
    for (id, value) in values {
        let Some((index, field)) = fields.iter().enumerate().find(|(_, field)| field.id == id) else {
            return Err(format!("unknown authored field '{id}'"));
        };
        let child = &mut tree.children[index];
        path.push(id.clone());
        match (&field.definition, value) {
            (AuthoredDefinition::Parameter { default, .. }, AuthoredFieldValue::Parameter(value)) => {
                check_parameter(&id, default, &value)?;
                let accepted = child.node.engine_prepare_param_value(value.clone())?;
                if accepted != value {
                    return Err(format!("field '{id}' requires normalization"));
                }
                child
                    .node
                    .engine_set_param_value(accepted)
                    .ok_or_else(|| format!("field '{id}' is not a parameter"))?;
            }
            (AuthoredDefinition::Folder { fields, .. }, AuthoredFieldValue::Folder(values)) => {
                initialize(definition, child, fields, path, values)?;
            }
            (
                AuthoredDefinition::Collection {
                    min_rows,
                    max_rows,
                    row_can_be_disabled,
                    fields,
                    ..
                },
                AuthoredFieldValue::Collection(values),
            ) => {
                if !(*min_rows as usize..=*max_rows as usize).contains(&values.len()) {
                    return Err(format!("collection '{id}' requires {min_rows}..={max_rows} rows"));
                }
                let scope = definition.scope(path);
                let rows = values
                    .into_iter()
                    .enumerate()
                    .map(|(index, values)| {
                        let mut row = definition.row_tree(
                            &format!("Row {}", index + 1),
                            &scope,
                            fields,
                            path,
                            row_can_be_disabled.unwrap_or(false),
                        );
                        initialize(definition, &mut row, fields, path, values)?;
                        Ok(row)
                    })
                    .collect::<Result<Vec<_>, String>>()?;
                child.children = rows;
            }
            _ => return Err(format!("initializer does not match authored field '{id}'")),
        }
        path.pop();
    }
    Ok(())
}
