use std::any::Any;

use super::{EventPropagation, FOLDER_NODE_TYPE, Node, NodeData, UserContainerRules, UserCreatableItem};
use crate::edit::NodeTree;
use crate::events::{Event, EventFrame};
use crate::extensions::{AUTHORED_ITEM_KIND, AUTHORED_ROW_KIND, AuthoredRows, AuthoredTypeIdentity};
use crate::presets::PresetCollection;

mod persistence;

/// Organizational node, either open to its owner's catalog or owned by a fixed schema.
pub struct Folder {
    node_data: NodeData,
    schema_owned: bool,
    accepts_authored_items: bool,
    preset_collection: Option<PresetCollection>,
    authored_type: Option<AuthoredTypeIdentity>,
    authored_rows: Option<AuthoredRows>,
}

impl Folder {
    /// Creates an ordinary folder that inherits its owning container's catalog.
    pub fn new(label: impl Into<String>) -> Self {
        let mut node_data = NodeData::new(label.into());
        node_data.meta.can_be_disabled = false;
        Self {
            node_data,
            schema_owned: false,
            accepts_authored_items: false,
            preset_collection: None,
            authored_type: None,
            authored_rows: None,
        }
    }

    /// Creates a fixed-schema folder that accepts no user-curated children.
    /// Params DSL declarations use this capability independently of labels or declaration ids.
    pub fn new_schema_owned(label: impl Into<String>) -> Self {
        Self {
            schema_owned: true,
            ..Self::new(label)
        }
    }

    pub(crate) fn new_preset_collection(label: &str, contents: PresetCollection) -> Self {
        Self {
            preset_collection: Some(contents),
            ..Self::new_schema_owned(label)
        }
    }

    pub(crate) fn new_authored(label: &str, identity: AuthoredTypeIdentity) -> Self {
        Self {
            authored_type: Some(identity),
            ..Self::new_schema_owned(label)
        }
    }

    /// Persistent type identity on a generic extension-authored root folder.
    pub fn authored_type(&self) -> Option<&AuthoredTypeIdentity> {
        self.authored_type.as_ref()
    }

    pub(crate) fn new_authored_rows(label: &str, rows: AuthoredRows) -> Self {
        Self {
            authored_rows: Some(rows),
            ..Self::new_schema_owned(label)
        }
    }

    pub(crate) fn authored_rows(&self) -> Option<&AuthoredRows> {
        self.authored_rows.as_ref()
    }

    pub(crate) fn is_schema_owned(&self) -> bool {
        self.schema_owned
    }

    pub(crate) fn close_user_item_catalog(&mut self) {
        self.schema_owned = true;
        self.accepts_authored_items = false;
    }

    /// Admits public extension blueprints into an ordinary organizational folder.
    pub fn allow_authored_items(&mut self) {
        if !self.schema_owned {
            self.accepts_authored_items = true;
        }
    }
}

impl Node for Folder {
    fn user_container_rules(&self) -> Option<UserContainerRules> {
        if matches!(self.authored_rows, Some(AuthoredRows::Collection { .. })) || self.can_parent_authored_rows() {
            return Some(UserContainerRules::new(&[AUTHORED_ROW_KIND]));
        }
        self.preset_collection
            .map(PresetCollection::rules)
            .or_else(|| self.schema_owned.then_some(UserContainerRules::new(&[])))
            .or_else(|| {
                self.accepts_authored_items
                    .then_some(UserContainerRules::new(&[AUTHORED_ITEM_KIND]))
            })
    }
    fn user_creatable_items(&self) -> Vec<UserCreatableItem> {
        self.preset_collection.map(PresetCollection::items).unwrap_or_default()
    }
    fn create_user_item_tree(&self, node_type: &str) -> Option<NodeTree> {
        self.preset_collection?.create(node_type)
    }
    fn node_data(&self) -> &NodeData {
        &self.node_data
    }
    fn node_data_mut(&mut self) -> &mut NodeData {
        &mut self.node_data
    }
    fn get_type(&self) -> &str {
        FOLDER_NODE_TYPE
    }
    fn user_item_kind(&self) -> &str {
        if self.authored_type.is_some() {
            AUTHORED_ITEM_KIND
        } else if matches!(self.authored_rows, Some(AuthoredRows::Row { .. })) {
            AUTHORED_ROW_KIND
        } else {
            FOLDER_NODE_TYPE
        }
    }
    fn type_description(&self) -> Option<&str> {
        Some("Organizational folder; schema-owned folders have a closed user-item catalog.")
    }
    fn as_any(&self) -> &dyn Any {
        self
    }
    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
    fn project_create(node_type: &str) -> Option<Self> {
        (node_type == FOLDER_NODE_TYPE).then(|| Self::new("Folder"))
    }
    fn project_encode_data(&self) -> Result<serde_json::Value, String> {
        persistence::encode(
            self.schema_owned,
            self.accepts_authored_items,
            self.preset_collection,
            self.authored_type.as_ref(),
            self.authored_rows.as_ref(),
        )
    }
    fn project_decode_data(&mut self, data: &serde_json::Value) -> Result<(), String> {
        (
            self.schema_owned,
            self.accepts_authored_items,
            self.preset_collection,
            self.authored_type,
            self.authored_rows,
        ) = persistence::decode(data)?;
        Ok(())
    }
    fn event_propagation(&self, _: &Event, _: u32) -> EventPropagation {
        EventPropagation::PassOn
    }
    fn inbox_requires_tree_snapshot(&self, _: &EventFrame) -> bool {
        false
    }
    fn lifecycle_requires_tree_snapshot(&self) -> bool {
        false
    }
}
