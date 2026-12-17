use std::collections::BTreeMap;

use crate::{edit::Edit, node::NodeUuid};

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
        let mut tree = collection
            .definition
            .row_tree(label, &collection.scope, collection.fields, &mut path);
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
                if discriminant(default) != discriminant(&value)
                    || matches!(&value, ParamValue::Trigger())
                    || matches!(&value, ParamValue::Reference(reference) if !reference.is_empty())
                {
                    return Err(format!("field '{id}' requires an exact detached parameter value"));
                }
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
                    fields,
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
                        let mut row = definition.row_tree(&format!("Row {}", index + 1), &scope, fields, path);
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
