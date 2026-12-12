//! Adapters from package contributions to the ordinary Golden node catalog.

use std::any::Any;

use golden_extensions::{ExtensionDiscovery, NodeContribution, NodeField, qualified_id, split_qualified_id};
use serde::{Deserialize, Serialize};

use crate::{
    edit::NodeTree,
    node::{DeclId, Folder, Node, NodeData, UserContainerRules, UserCreatableItem},
    parameter::Parameter,
};

mod records;

pub(crate) use records::append_record;
pub use records::{APPEND_RECORD_OPERATION, RECORDS_NAMESPACE};

const CATALOG_PREFIX: &str = "extension:";

/// Persisted identity of an authored extension node.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ExtensionNodeIdentity {
    /// Full package and contribution ID.
    pub id: String,
    /// Version of the node schema used to create its child fields.
    pub schema_version: u32,
}

/// Availability of the runtime definition for a persisted node.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExtensionNodeAvailability {
    /// The installed contribution matches the authored schema.
    Available,
    /// Discovery did not activate the required package.
    MissingPackage,
    /// The package is active but no longer declares this node.
    MissingNodeType,
    /// The current package declares this node with a different schema version.
    IncompatibleSchema {
        /// Schema version currently provided by the installed package.
        installed: u32,
    },
}

impl ExtensionNodeIdentity {
    /// Resolve against the active catalog without changing the saved document.
    pub fn availability(&self, discovery: &ExtensionDiscovery) -> ExtensionNodeAvailability {
        let Some((package, contribution)) = split_qualified_id(&self.id) else {
            return ExtensionNodeAvailability::MissingNodeType;
        };
        let Some(package) = discovery.get(package) else {
            return ExtensionNodeAvailability::MissingPackage;
        };
        let Some(node) = package.manifest().nodes.iter().find(|node| node.id == contribution) else {
            return ExtensionNodeAvailability::MissingNodeType;
        };
        if node.schema_version == self.schema_version {
            ExtensionNodeAvailability::Available
        } else {
            ExtensionNodeAvailability::IncompatibleSchema {
                installed: node.schema_version,
            }
        }
    }
}

/// Opt-in app node variant for installed, declarative node types.
///
/// The project codec always understands this wrapper and its standard Golden children.
/// Package discovery is required to create new instances or run their contributions.
pub struct ExtensionNode {
    data: NodeData,
    identity: Option<ExtensionNodeIdentity>,
}

impl ExtensionNode {
    /// Shared runtime node type. A package's qualified type ID is stored in the wrapper.
    pub const NODE_TYPE: &str = "golden.extension.node";

    fn new(label: String, identity: Option<ExtensionNodeIdentity>) -> Self {
        let mut data = NodeData::new(label);
        data.meta.can_be_disabled = false;
        Self { data, identity }
    }

    /// Identity of a created or decoded node.
    pub fn identity(&self) -> Option<&ExtensionNodeIdentity> {
        self.identity.as_ref()
    }

    /// Catalog entries for app containers that accept extension-authored nodes.
    pub fn catalog_items(discovery: &ExtensionDiscovery) -> Vec<UserCreatableItem> {
        discovery
            .packages()
            .flat_map(|package| {
                let manifest = package.manifest();
                manifest.nodes.iter().map(|node| {
                    let id = qualified_id(&manifest.id, &node.id);
                    UserCreatableItem::new(format!("{CATALOG_PREFIX}{id}"), Self::NODE_TYPE, &node.label)
                })
            })
            .collect()
    }

    /// Create a detached instance for the specified Add Item catalog entry.
    pub fn create_catalog_item(discovery: &ExtensionDiscovery, catalog_id: &str) -> Option<NodeTree> {
        let id = catalog_id.strip_prefix(CATALOG_PREFIX)?;
        let (package, contribution) = split_qualified_id(id)?;
        let manifest = discovery.get(package)?.manifest();
        let definition = manifest.nodes.iter().find(|node| node.id == contribution)?;
        let identity = ExtensionNodeIdentity {
            id: id.into(),
            schema_version: definition.schema_version,
        };
        Some(Self::create_tree(definition, identity))
    }

    fn create_tree(definition: &NodeContribution, identity: ExtensionNodeIdentity) -> NodeTree {
        let mut tree = NodeTree::new(Self::new(definition.label.clone(), Some(identity)));
        tree.children = definition.fields.iter().map(|field| field_tree(field, "")).collect();
        tree
    }
}

fn field_tree(field: &NodeField, prefix: &str) -> NodeTree {
    let mut tree = field_node(field, prefix);
    if let NodeField::Folder { id, fields, .. } = field {
        let child_prefix = format!("{prefix}{id}/");
        tree.children = fields.iter().map(|field| field_tree(field, &child_prefix)).collect();
    }
    tree
}

fn field_node(field: &NodeField, prefix: &str) -> NodeTree {
    match field {
        NodeField::Folder { id, label, .. } | NodeField::Collection { id, label, .. } => {
            let mut folder = Folder::new_schema_owned(label);
            folder.node_data_mut().meta.decl_id = DeclId(format!("{prefix}{id}"));
            NodeTree::new(folder)
        }
        NodeField::Parameter {
            id,
            label,
            default,
            constraints,
        } => {
            let mut parameter = Parameter::new(label, default.clone(), Default::default());
            parameter.node_data_mut().meta.decl_id = DeclId(format!("{prefix}{id}"));
            parameter.constraints = constraints.as_ref().clone();
            NodeTree::new(parameter)
        }
    }
}

impl Node for ExtensionNode {
    fn node_data(&self) -> &NodeData {
        &self.data
    }

    fn node_data_mut(&mut self) -> &mut NodeData {
        &mut self.data
    }

    fn get_type(&self) -> &str {
        Self::NODE_TYPE
    }

    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }

    fn user_item_kind(&self) -> &str {
        Self::NODE_TYPE
    }

    fn user_container_rules(&self) -> Option<UserContainerRules> {
        Some(UserContainerRules::new(&[]))
    }

    fn project_create(node_type: &str) -> Option<Self> {
        (node_type == Self::NODE_TYPE).then(|| Self::new("Extension".into(), None))
    }

    fn project_encode_data(&self) -> Result<serde_json::Value, String> {
        serde_json::to_value(&self.identity).map_err(|error| error.to_string())
    }

    fn project_decode_data(&mut self, data: &serde_json::Value) -> Result<(), String> {
        let identity: ExtensionNodeIdentity =
            serde_json::from_value(data.clone()).map_err(|error| error.to_string())?;
        if split_qualified_id(&identity.id).is_none() || identity.schema_version == 0 {
            return Err("invalid persisted extension node identity".into());
        }
        self.identity = Some(identity);
        Ok(())
    }
}
