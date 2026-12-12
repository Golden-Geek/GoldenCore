//! Detached, typed collection rows inserted through the ordinary project edit journal.
use super::{ExtensionNode, ExtensionNodeAvailability, field_node};
use crate::{
    edit::{Edit, NodeTree},
    engine::Engine,
    node::{DeclId, Folder, Node},
    parameter::Parameter,
    ui_sync::{UiAppendExtensionRecord, UiExtensionRecord},
};
use golden_extensions::{NodeField, split_qualified_id};
use serde_json::Value;

/// App-operation namespace for Golden extension records.
pub const RECORDS_NAMESPACE: &str = "golden.extensions";
/// App operation that appends one typed record to a declared collection.
pub const APPEND_RECORD_OPERATION: &str = "append-record";

const MAX_APPENDED_NODES: usize = 8192;

pub(crate) fn append_record<T: Node>(engine: &mut Engine<T>, payload: Value) -> Result<Value, String> {
    let UiAppendExtensionRecord {
        target,
        collection,
        record,
    } = serde_json::from_value(payload).map_err(|error| error.to_string())?;
    let target = engine.node_id_by_uuid(target).ok_or("extension target is missing")?;
    let node = engine
        .nodes
        .get(target)
        .and_then(|node| node.as_any().downcast_ref::<ExtensionNode>())
        .ok_or("record target is not an extension node")?;
    let identity = node.identity().ok_or("extension target has no identity")?;
    let discovery = engine.extension_discovery().ok_or("extensions are unavailable")?;
    if identity.availability(discovery) != ExtensionNodeAvailability::Available {
        return Err("extension target schema is unavailable".into());
    }
    let (package, node_type) = split_qualified_id(&identity.id).ok_or("invalid extension identity")?;
    let schema = discovery
        .get(package)
        .and_then(|package| package.manifest().nodes.iter().find(|schema| schema.id == node_type))
        .ok_or("extension target schema is missing")?;

    let (parent, field) = collection_field(engine, target, &schema.fields, &collection)?;
    let NodeField::Collection {
        row_label,
        max_rows,
        fields,
        ..
    } = field
    else {
        return Err("a record can only be appended to a declared collection".into());
    };
    let folder = engine
        .nodes
        .get(parent)
        .ok_or("extension collection folder is missing")?;
    let mut next = folder.node_data().first_child;
    let mut count = 0;
    while let Some(child) = next {
        count += 1;
        if count >= usize::from(*max_rows) {
            return Err("extension collection is full".into());
        }
        next = engine
            .nodes
            .get(child)
            .ok_or("extension collection row is missing")?
            .node_data()
            .next_sibling;
    }
    let mut remaining = MAX_APPENDED_NODES;
    let tree = record_tree(row_label, fields, record, &mut remaining)?;
    let uuid = tree.node.node_data().meta.uuid;
    engine.edits.push(Edit::AddNodeTree {
        parent,
        prev_sibling: folder.node_data().last_child,
        tree,
    });
    Ok(serde_json::json!({ "uuid": uuid }))
}

fn collection_field<'a, T: Node>(
    engine: &Engine<T>,
    mut parent: crate::node::NodeId,
    mut fields: &'a [NodeField],
    path: &str,
) -> Result<(crate::node::NodeId, &'a NodeField), String> {
    let mut end = 0;
    for segment in path.split('/') {
        end += segment.len();
        let declaration = &path[..end];
        let field = fields
            .iter()
            .find(|field| match field {
                NodeField::Folder { id, .. } | NodeField::Collection { id, .. } => id == segment,
                NodeField::Parameter { .. } => false,
            })
            .ok_or("unknown extension collection")?;
        let mut candidate = engine.nodes.get(parent).and_then(|node| node.node_data().first_child);
        parent = loop {
            let child = candidate.ok_or("extension collection folder is missing")?;
            let node = engine.nodes.get(child).ok_or("extension collection child is missing")?;
            if node.node_data().meta.decl_id.0 == declaration && node.as_any().is::<Folder>() {
                break child;
            }
            candidate = node.node_data().next_sibling;
        };
        if end == path.len() {
            return Ok((parent, field));
        }
        let NodeField::Folder { fields: children, .. } = field else {
            return Err("the collection path must be relative to the extension root".into());
        };
        fields = children;
        end += 1;
    }
    Err("unknown extension collection".into())
}

fn record_tree(
    label: &str,
    fields: &[NodeField],
    mut record: UiExtensionRecord,
    remaining: &mut usize,
) -> Result<NodeTree, String> {
    reserve(remaining, 1)?;
    let mut folder = Folder::new_schema_owned(label);
    let meta = &mut folder.node_data_mut().meta;
    // The sparse codec matches declared siblings by identity. Every authored row,
    // including rows with only defaults, needs a distinct declaration.
    meta.decl_id = DeclId(format!("record:{}", meta.uuid.0));
    let mut tree = NodeTree::new(folder);
    tree.children = record_fields(fields, "", &mut record, remaining)?;
    if !record.values.is_empty() || !record.collections.is_empty() {
        return Err("extension record contains undeclared fields".into());
    }
    Ok(tree)
}

fn record_fields(
    fields: &[NodeField],
    prefix: &str,
    record: &mut UiExtensionRecord,
    remaining: &mut usize,
) -> Result<Vec<NodeTree>, String> {
    reserve(remaining, fields.len())?;
    fields
        .iter()
        .map(|field| {
            let mut tree = field_node(field, prefix);
            let path = tree.node.node_data().meta.decl_id.0.clone();
            match field {
                NodeField::Folder { fields, .. } => {
                    tree.children = record_fields(fields, &format!("{path}/"), record, remaining)?;
                }
                NodeField::Collection {
                    row_label,
                    max_rows,
                    fields,
                    ..
                } => {
                    if let Some(rows) = record.collections.remove(&path) {
                        if rows.len() > usize::from(*max_rows) {
                            return Err(format!("extension collection '{path}' exceeds its row limit"));
                        }
                        tree.children = rows
                            .into_iter()
                            .map(|row| record_tree(row_label, fields, row, remaining))
                            .collect::<Result<_, _>>()?;
                    }
                }
                NodeField::Parameter {
                    default, constraints, ..
                } => {
                    if let Some(value) = record.values.remove(&path) {
                        if std::mem::discriminant(&value) != std::mem::discriminant(default) {
                            return Err(format!("invalid value type for extension field '{path}'"));
                        }
                        let parameter = tree
                            .node
                            .as_any_mut()
                            .downcast_mut::<Parameter>()
                            .ok_or("extension field is not a parameter")?;
                        parameter.value = constraints
                            .normalize_ref(&value)
                            .map_err(|error| format!("invalid extension field '{path}': {error}"))?
                            .into_owned();
                    }
                }
            }
            Ok(tree)
        })
        .collect()
}

fn reserve(remaining: &mut usize, count: usize) -> Result<(), String> {
    *remaining = remaining
        .checked_sub(count)
        .ok_or("extension record exceeds the node budget")?;
    Ok(())
}
