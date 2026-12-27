use std::{mem::discriminant, sync::Arc};

use serde::{Deserialize, Serialize};

use super::{
    AuthoredDefinition, AuthoredField, AuthoredType, AuthoredTypeIdentity, ContractResult, Diagnostic, DiagnosticCode,
    DiagnosticPhase, ExtensionLease, LocalId, PackageId, RegistrySnapshot, SchemaLimits, authored_constraints_match,
};
use crate::{
    blueprints::{BlueprintDecl, BlueprintId},
    edit::{Edit, NodeTree},
    engine::{Engine, EngineEditError},
    node::{
        DeclId, Folder, Node, NodeId, NodeUserPermissions, PresentationHint, UserCreatableItem, UserNodeRole,
        curve::CurveNode,
    },
    parameter::{ParamValue, Parameter, ParameterChangeCheck},
};

mod groups;
mod rows;
pub mod structural;
pub use rows::{AuthoredFieldValue, AuthoredRowValues};

/// Item kind accepted by application containers that host generic authored extension objects.
pub const AUTHORED_ITEM_KIND: &str = "golden.extension.authored";
pub(crate) const AUTHORED_ROW_KIND: &str = "golden.extension.row";
pub(crate) const AUTHORED_ROW_TYPE: &str = "golden.extension.row";
const UNAVAILABLE_WARNING: &str = "golden.extension.unavailable";

pub(crate) fn collection_row_item() -> UserCreatableItem {
    UserCreatableItem::new(AUTHORED_ROW_TYPE, AUTHORED_ROW_KIND, "Row")
}

/// Scope within the declared schema. Row UUIDs remain ordinary node UUIDs.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct CollectionScope {
    owner: AuthoredTypeIdentity,
    path: Vec<LocalId>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "role", rename_all = "camelCase", deny_unknown_fields)]
pub(crate) enum AuthoredRows {
    Collection {
        scope: CollectionScope,
        min: u32,
        max: u32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        folder_depth: Option<u8>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        row_depth: Option<u8>,
    },
    Group {
        scope: CollectionScope,
    },
    Row {
        scope: CollectionScope,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        can_parent_rows: bool,
    },
}

impl AuthoredRows {
    pub(crate) fn validate(&self) -> Result<(), String> {
        let scope = match self {
            Self::Collection {
                scope,
                min,
                max,
                folder_depth,
                row_depth,
            } => {
                if folder_depth
                    .is_some_and(|levels| *min != 0 || levels == 0 || levels >= SchemaLimits::MAXIMUM.max_schema_depth)
                    || row_depth.is_some_and(|levels| {
                        folder_depth.is_some()
                            || *min != 0
                            || !(1..=golden_extensions::MAX_AUTHORED_ROW_DEPTH).contains(&levels)
                    })
                    || *max == 0
                    || min > max
                    || *max >= SchemaLimits::MAXIMUM.max_authored_nodes
                {
                    return Err("invalid authored collection row bounds".into());
                }
                scope
            }
            Self::Row { scope, .. } | Self::Group { scope } => scope,
        };
        if scope.path.is_empty() || scope.path.len() > usize::from(SchemaLimits::MAXIMUM.max_schema_depth) {
            return Err("invalid authored collection declaration path".into());
        }
        Ok(())
    }
}

struct LiveCollection<'a> {
    root: NodeId,
    definition: &'a PreparedAuthoredType,
    scope: CollectionScope,
    fields: &'a [AuthoredField],
    min: u32,
    max: u32,
    row_can_be_disabled: bool,
    folder_depth: u8,
    row_depth: Option<u8>,
}

/// A checked Golden authored schema that can build fresh typed settings nodes.
pub struct PreparedAuthoredType {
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
        let tree = Arc::clone(self);
        BlueprintDecl::new(
            BlueprintId::new(format!("extensions::authored::{}", self.identity.id)),
            self.definition.label.clone(),
            AUTHORED_ITEM_KIND,
            move || factory.root().into(),
        )
        .with_catalog_tree(move || tree.instantiate())
    }

    /// The package's checked schema, including parameter types and defaults.
    pub fn declaration(&self) -> &AuthoredType {
        &self.definition
    }

    /// The verified declaration identity used for creating further instances.
    pub fn identity(&self) -> &AuthoredTypeIdentity {
        &self.identity
    }

    /// Builds this schema as fresh, ordinary Golden Folder and Parameter nodes.
    pub fn instantiate(&self) -> NodeTree {
        self.folder_tree(self.root(), &self.definition.fields, &mut Vec::new())
    }

    fn matches<T: Node>(&self, engine: &Engine<T>, root: NodeId) -> bool {
        fields_match(engine, root, &self.definition.fields, &self.identity, &mut Vec::new())
    }

    fn field_tree(&self, field: &AuthoredField, path: &mut Vec<LocalId>) -> NodeTree {
        path.push(field.id.clone());
        let mut tree = match &field.definition {
            AuthoredDefinition::Parameter { default, constraints } => {
                let mut parameter = Parameter::new(&field.label, default.clone(), ParameterChangeCheck::ValueChange);
                parameter.constraints = constraints.clone();
                NodeTree::new(parameter)
            }
            AuthoredDefinition::Curve {
                can_be_disabled,
                enabled,
            } => {
                let mut curve = CurveNode::new_with_label(&field.label);
                let meta = &mut curve.node_data_mut().meta;
                meta.can_be_disabled = *can_be_disabled;
                meta.enabled = *enabled;
                NodeTree::new(curve)
            }
            AuthoredDefinition::Folder {
                can_be_disabled,
                fields,
            } => {
                let mut folder = Folder::new_schema_owned(&field.label);
                folder.node_data_mut().meta.can_be_disabled = *can_be_disabled;
                self.folder_tree(folder, fields, path)
            }
            AuthoredDefinition::Collection {
                min_rows,
                max_rows,
                initial_rows,
                row_can_be_disabled,
                folder_depth,
                row_depth,
                fields,
            } => {
                let scope = self.scope(path);
                let mut collection = NodeTree::new(Folder::new_authored_rows(
                    &field.label,
                    AuthoredRows::Collection {
                        scope: scope.clone(),
                        min: *min_rows,
                        max: *max_rows,
                        folder_depth: *folder_depth,
                        row_depth: *row_depth,
                    },
                ));
                collection.children = (1..=initial_rows.unwrap_or(*min_rows))
                    .map(|index| {
                        self.row_tree(
                            &format!("Row {index}"),
                            &scope,
                            fields,
                            path,
                            row_can_be_disabled.unwrap_or(false),
                            row_depth.is_some(),
                        )
                    })
                    .collect();
                collection
            }
        };
        let meta = &mut tree.node.node_data_mut().meta;
        meta.decl_id = DeclId(field.id.to_string().into());
        meta.description = description(&field.help);
        meta.user_permissions = NodeUserPermissions::none();
        path.pop();
        tree
    }

    fn scope(&self, path: &[LocalId]) -> CollectionScope {
        CollectionScope {
            owner: self.identity.clone(),
            path: path.to_vec(),
        }
    }

    fn folder_tree(&self, folder: Folder, fields: &[AuthoredField], path: &mut Vec<LocalId>) -> NodeTree {
        let mut tree = NodeTree::new(folder);
        tree.children = fields.iter().map(|field| self.field_tree(field, path)).collect();
        tree
    }

    fn row_tree(
        &self,
        label: &str,
        scope: &CollectionScope,
        fields: &[AuthoredField],
        path: &mut Vec<LocalId>,
        can_be_disabled: bool,
        can_parent_rows: bool,
    ) -> NodeTree {
        let mut row = Folder::new_authored_rows(
            label,
            AuthoredRows::Row {
                scope: scope.clone(),
                can_parent_rows,
            },
        );
        row.node_data_mut().meta.can_be_disabled = can_be_disabled;
        self.folder_tree(row, fields, path).as_user_item()
    }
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
            AuthoredDefinition::Parameter { .. } | AuthoredDefinition::Curve { .. } => {}
        }
    }
    Ok(())
}

fn children<T: Node>(engine: &Engine<T>, parent: NodeId) -> impl Iterator<Item = &T> {
    let first = engine.nodes.get(parent).and_then(|entry| entry.node_data().first_child);
    std::iter::successors(first, |id| engine.nodes.get(*id)?.node_data().next_sibling)
        .filter_map(|id| engine.nodes.get(id))
}

fn fields_match<T: Node>(
    engine: &Engine<T>,
    parent: NodeId,
    fields: &[AuthoredField],
    owner: &AuthoredTypeIdentity,
    path: &mut Vec<LocalId>,
) -> bool {
    let (base, additions) = fields.split_at(fields.partition_point(|field| field.compatible_addition != Some(true)));
    let mut declared = base.iter();
    let mut added = std::collections::BTreeSet::new();
    for node in children(engine, parent) {
        if engine
            .authored_folder(parent)
            .is_some_and(Folder::can_parent_authored_rows)
            && engine.authored_folder(node.id()).is_some_and(Folder::is_authored_row)
        {
            continue;
        }
        let id = node.node_data().meta.decl_id.0.as_str();
        let Some(field) = declared
            .find(|field| field.required || field.id.as_str() == id)
            .or_else(|| {
                additions
                    .iter()
                    .find(|field| field.id.as_str() == id && added.insert(&field.id))
            })
        else {
            return false;
        };
        path.push(field.id.clone());
        let matched = field.id.as_str() == id && field_matches(engine, node, &field.definition, owner, path);
        path.pop();
        if !matched {
            return false;
        }
    }
    !declared.any(|field| field.required)
}

fn field_matches<T: Node>(
    engine: &Engine<T>,
    node: &dyn Node,
    definition: &AuthoredDefinition,
    owner: &AuthoredTypeIdentity,
    path: &mut Vec<LocalId>,
) -> bool {
    let data = node.node_data();
    match definition {
        AuthoredDefinition::Curve { can_be_disabled, .. } => {
            node.as_any().is::<CurveNode>() && data.meta.can_be_disabled == *can_be_disabled
        }
        AuthoredDefinition::Parameter { default, constraints } => parameter_matches(node, default, constraints),
        AuthoredDefinition::Folder {
            can_be_disabled,
            fields,
        } => {
            ordinary_group(node, *can_be_disabled).is_some_and(|folder| folder.authored_rows().is_none())
                && fields_match(engine, data.id, fields, owner, path)
        }
        AuthoredDefinition::Collection {
            min_rows,
            max_rows,
            row_can_be_disabled,
            folder_depth,
            row_depth,
            fields,
            ..
        } => {
            let Some(folder) = ordinary_group(node, false) else {
                return false;
            };
            let scope_matches = |scope: &CollectionScope| scope.owner == *owner && scope.path == *path;
            if let Some(role) = folder.authored_rows()
                && !matches!(role, AuthoredRows::Collection { scope, min, max, folder_depth: levels, row_depth: nesting } if levels == folder_depth && nesting == row_depth && scope_matches(scope) && min == min_rows && max == max_rows)
            {
                return false;
            }
            let mut rows = 0;
            let mut groups = 0;
            let levels = folder_depth.unwrap_or_default();
            for (row, depth) in engine.collection_nodes(data.id) {
                if let Some(AuthoredRows::Group { scope }) =
                    engine.authored_folder(row.id()).and_then(Folder::authored_rows)
                {
                    groups += 1;
                    if scope.owner != *owner
                        || scope.path != *path
                        || depth >= levels
                        || groups > usize::from(levels) * (*max_rows as usize)
                        || ordinary_group(row, false).is_none()
                        || row.node_data().user_role != UserNodeRole::Regular
                    {
                        return false;
                    }
                    continue;
                }
                if rows == *max_rows || row_depth.is_some_and(|limit| depth > limit) {
                    return false;
                }
                let Some(row_folder) = ordinary_group(row, row_can_be_disabled.unwrap_or(false)) else {
                    return false;
                };
                if let Some(role) = row_folder.authored_rows()
                    && !matches!(role, AuthoredRows::Row { scope, can_parent_rows } if scope.owner == *owner && scope.path == *path && *can_parent_rows == row_depth.is_some()
                        && row.node_data().user_role == UserNodeRole::ItemRoot)
                {
                    return false;
                }
                if !fields_match(engine, row.node_data().id, fields, owner, path) {
                    return false;
                }
                rows += 1;
            }
            rows >= *min_rows
        }
    }
}

fn ordinary_group(node: &dyn Node, can_be_disabled: bool) -> Option<&Folder> {
    node.as_any()
        .downcast_ref::<Folder>()
        .filter(|folder| folder.authored_type().is_none() && node.node_data().meta.can_be_disabled == can_be_disabled)
}

fn parameter_matches(
    node: &dyn Node,
    default: &ParamValue,
    constraints: &crate::parameter::ParameterConstraints,
) -> bool {
    node.as_any().downcast_ref::<Parameter>().is_some_and(|parameter| {
        discriminant(&parameter.value) == discriminant(default)
            && authored_constraints_match(&parameter.constraints, constraints)
    })
}

fn compatible_tree_matches(tree: &NodeTree, field: &AuthoredField) -> bool {
    if tree.user_role != UserNodeRole::Regular || tree.node.node_data().meta.decl_id.0.as_str() != field.id.as_str() {
        return false;
    }
    match &field.definition {
        AuthoredDefinition::Parameter { default, constraints } => {
            tree.children.is_empty() && parameter_matches(&*tree.node, default, constraints)
        }
        AuthoredDefinition::Folder {
            can_be_disabled: false,
            fields,
        } => {
            ordinary_group(&*tree.node, false)
                .is_some_and(|folder| folder.is_schema_owned() && folder.authored_rows().is_none())
                && tree.children.len() == fields.len()
                && tree
                    .children
                    .iter()
                    .zip(fields)
                    .all(|(child, field)| compatible_tree_matches(child, field))
        }
        _ => false,
    }
}

impl<T: Node> Engine<T> {
    fn is_compatible_folder_insertion(&self, parent: NodeId, tree: &NodeTree) -> bool {
        if !tree.node.as_any().is::<Folder>() {
            return false;
        }
        let fields = self
            .row_additions(parent)
            .map(|row| row.fields)
            .or_else(|| self.live_authored_settings(parent).map(|(_, fields)| fields));
        let id = tree.node.node_data().meta.decl_id.0.as_str();
        fields.is_some_and(|fields| {
            fields
                .iter()
                .any(|field| field.compatible_addition == Some(true) && compatible_tree_matches(tree, field))
                && children(self, parent).all(|node| node.node_data().meta.decl_id.0.as_str() != id)
        })
    }

    /// Prepare the active declaration's compatible optional settings on an existing authored
    /// root and its settings folders. Existing nodes and collection rows are left intact.
    pub fn prepare_authored_settings_additions(&self, root: NodeId) -> Result<Vec<Edit>, String> {
        self.authored_extension_lease(root).map_err(|error| error.to_string())?;
        let (definition, fields) = self
            .live_authored_settings(root)
            .ok_or("Missing authored settings definition")?;
        let mut edits = Vec::new();
        self.collect_setting_additions(root, definition, fields, &mut edits);
        Ok(edits)
    }

    fn collect_setting_additions(
        &self,
        root: NodeId,
        definition: &PreparedAuthoredType,
        fields: &[AuthoredField],
        edits: &mut Vec<Edit>,
    ) {
        let mut pending = vec![(root, fields)];
        while let Some((parent, fields)) = pending.pop() {
            for field in fields {
                let existing =
                    children(self, parent).find(|node| node.node_data().meta.decl_id.0.as_str() == field.id.as_str());
                if let (Some(folder), AuthoredDefinition::Folder { fields, .. }) = (existing, &field.definition) {
                    pending.push((folder.id(), fields));
                } else if field.compatible_addition == Some(true) && existing.is_none() {
                    edits.push(Edit::AddNodeTree {
                        parent,
                        tree: definition.field_tree(field, &mut Vec::new()),
                        prev_sibling: None,
                    });
                }
            }
        }
    }

    pub(crate) fn prepare_project_authored_settings(&mut self) -> Result<(), String> {
        let Some(registry) = self
            .extension_registry()
            .filter(|registry| !registry.authored.is_empty())
        else {
            return Ok(());
        };
        let mut edits = Vec::new();
        for (root, _) in self.nodes.iter() {
            let Some(identity) = self.authored_extension_type(root) else {
                continue;
            };
            if let Some(definition) = registry.authored.get(&identity.id)
                && has_setting_additions(&definition.definition.fields)
                && self.authored_extension_lease_in(root, Some(registry)).is_ok()
            {
                self.collect_setting_additions(root, definition, &definition.definition.fields, &mut edits);
            }
        }
        if edits.is_empty() {
            return Ok(());
        }
        for edit in edits {
            self.edits.push(edit);
        }
        self.apply_project_load_edits().map_err(|error| error.to_string())
    }

    /// Gets the declared default of a compatible optional parameter on a collection row.
    pub fn authored_row_addition_default(&self, row: NodeId, id: &LocalId) -> Option<&ParamValue> {
        let collection = self.row_additions(row)?;
        let field = collection
            .fields
            .iter()
            .find(|field| field.id == *id && field.compatible_addition == Some(true))?;
        match &field.definition {
            AuthoredDefinition::Parameter { default, .. } => Some(default),
            _ => None,
        }
    }

    /// Append the active declaration's compatible optional parameters to an older row.
    /// The caller can supply converted values for the missing parameters.
    pub fn prepare_authored_row_additions(
        &self,
        row: NodeId,
        mut values: std::collections::BTreeMap<LocalId, ParamValue>,
    ) -> Result<Vec<Edit>, String> {
        let collection = self.row_additions(row).ok_or("Missing authored row declaration")?;
        let mut edits = Vec::new();
        for field in collection
            .fields
            .iter()
            .filter(|field| field.compatible_addition == Some(true))
        {
            let value = values.remove(&field.id);
            if children(self, row).any(|node| node.node_data().meta.decl_id.0.as_str() == field.id.as_str()) {
                continue;
            }
            let mut tree = collection
                .definition
                .field_tree(field, &mut collection.scope.path.clone());
            if let Some(value) = value {
                let accepted = tree.node.engine_prepare_param_value(value.clone())?;
                if accepted != value || tree.node.engine_set_param_value(accepted).is_none() {
                    return Err(format!("Invalid compatible value for {}", field.id));
                }
            }
            edits.push(Edit::AddNodeTree {
                parent: row,
                tree,
                prev_sibling: None,
            });
        }
        if !values.is_empty() {
            return Err("Unknown compatible row parameters".into());
        }
        Ok(edits)
    }

    fn row_additions(&self, row: NodeId) -> Option<LiveCollection<'_>> {
        let folder = self.authored_folder(row)?;
        let AuthoredRows::Row { scope, .. } = folder.authored_rows()? else {
            return None;
        };
        let collection = self.live_collection(folder.node_data().parent?, self.extension_registry()?)?;
        (collection.scope == *scope).then_some(collection)
    }

    fn authored_folder(&self, node: NodeId) -> Option<&Folder> {
        self.nodes.get(node)?.as_any().downcast_ref::<Folder>()
    }

    fn live_authored_settings(&self, mut parent: NodeId) -> Option<(&PreparedAuthoredType, &[AuthoredField])> {
        let registry = self.extension_registry()?;
        let mut path = Vec::new();
        let identity = loop {
            let folder = self.authored_folder(parent)?;
            if !folder.is_schema_owned() || folder.authored_rows().is_some() {
                return None;
            }
            if let Some(identity) = folder.authored_type() {
                break identity;
            }
            if path.len() == usize::from(SchemaLimits::MAXIMUM.max_schema_depth) {
                return None;
            }
            path.push(folder.node_data().meta.decl_id.0.as_str());
            parent = folder.node_data().parent?;
        };
        let definition = registry.authored.get(&identity.id)?;
        let package = identity.id.owner().as_str().parse::<PackageId>().ok()?;
        if definition.identity != *identity || registry.lease(&package)?.check().is_err() {
            return None;
        }
        let fields = path
            .into_iter()
            .rev()
            .try_fold(definition.definition.fields.as_slice(), |fields, id| {
                let field = fields.iter().find(|field| field.id.as_str() == id)?;
                match &field.definition {
                    AuthoredDefinition::Folder { fields, .. } => Some(fields.as_slice()),
                    _ => None,
                }
            })?;
        Some((definition, fields))
    }

    fn live_collection<'a>(&self, parent: NodeId, registry: &'a RegistrySnapshot) -> Option<LiveCollection<'a>> {
        if registry.authored.is_empty() {
            return None;
        }
        let mut ancestors = Vec::new();
        let mut cursor = parent;
        let (root, identity) = loop {
            let folder = self.authored_folder(cursor)?;
            if !folder.is_schema_owned() {
                return None;
            }
            if let Some(identity) = folder.authored_type() {
                break (cursor, identity);
            }
            // A nested collection contributes a field and one row level.
            if ancestors.len()
                >= (usize::from(golden_extensions::MAX_AUTHORED_ROW_DEPTH) + 2)
                    * usize::from(SchemaLimits::MAXIMUM.max_schema_depth)
            {
                return None;
            }
            ancestors.push(folder);
            cursor = folder.node_data().parent?;
        };
        let definition = registry.authored.get(&identity.id)?;
        let package = identity.id.owner().as_str().parse::<PackageId>().ok()?;
        if definition.identity != *identity || registry.lease(&package)?.check().is_err() {
            return None;
        }
        let mut fields = definition.definition.fields.as_slice();
        let mut steps = ancestors.into_iter().rev().peekable();
        let mut path = Vec::new();
        while let Some(folder) = steps.next() {
            let field = fields
                .iter()
                .find(|field| field.id.as_str() == folder.node_data().meta.decl_id.0.as_str())?;
            path.push(field.id.clone());
            match &field.definition {
                AuthoredDefinition::Folder { fields: nested, .. } => fields = nested,
                AuthoredDefinition::Collection {
                    min_rows,
                    max_rows,
                    row_can_be_disabled,
                    folder_depth,
                    row_depth,
                    fields: nested,
                    ..
                } => {
                    let mut levels = folder_depth.unwrap_or_default();
                    while let Some(Some(AuthoredRows::Group { scope })) = steps.peek().map(|f| f.authored_rows()) {
                        if levels == 0 || *scope != definition.scope(&path) {
                            return None;
                        }
                        levels -= 1;
                        steps.next();
                    }
                    let scope = definition.scope(&path);
                    let row_role = AuthoredRows::Row {
                        scope: scope.clone(),
                        can_parent_rows: row_depth.is_some(),
                    };
                    let mut row_parent_depth = 0;
                    if let Some(limit) = row_depth {
                        while steps.peek().is_some_and(|f| f.authored_rows() == Some(&row_role)) {
                            row_parent_depth += 1;
                            if row_parent_depth > *limit + 1 {
                                return None;
                            }
                            steps.next();
                        }
                    }
                    if steps.peek().is_none() {
                        if row_depth.is_some_and(|limit| row_parent_depth > limit) {
                            return None;
                        }
                        let role = AuthoredRows::Collection {
                            scope: scope.clone(),
                            min: *min_rows,
                            max: *max_rows,
                            folder_depth: *folder_depth,
                            row_depth: *row_depth,
                        };
                        if folder.authored_rows().is_some_and(|persisted| persisted != &role) {
                            return None;
                        }
                        return Some(LiveCollection {
                            root,
                            definition,
                            scope,
                            fields: nested,
                            min: *min_rows,
                            max: *max_rows,
                            folder_depth: folder_depth.unwrap_or_default(),
                            row_depth: *row_depth,
                            row_can_be_disabled: row_can_be_disabled.unwrap_or(false),
                        });
                    }
                    if row_depth.is_none() {
                        let row = steps.next()?;
                        if row.authored_rows().is_some_and(|persisted| persisted != &row_role) {
                            return None;
                        }
                    } else if row_parent_depth == 0 {
                        return None;
                    }
                    fields = nested;
                }
                AuthoredDefinition::Parameter { .. } | AuthoredDefinition::Curve { .. } => return None,
            }
        }
        None
    }

    pub(crate) fn authored_row_catalog_available(&self, parent: NodeId, registry: &RegistrySnapshot) -> bool {
        self.live_collection(parent, registry).is_some()
    }

    pub(crate) fn validate_queued_authored_row(
        &self,
        edit_index: usize,
        operation: &'static str,
        parent: NodeId,
        node: &dyn Node,
    ) -> Result<(), EngineEditError> {
        if node.user_item_kind() == AUTHORED_ROW_KIND
            && !self
                .extension_registry()
                .is_some_and(|registry| self.authored_row_catalog_available(parent, registry))
        {
            return Err(collection_error(
                edit_index,
                operation,
                parent,
                "the collection's extension definition is unavailable",
            ));
        }
        Ok(())
    }

    pub(crate) fn create_authored_collection_row(
        &self,
        parent: NodeId,
        operation: &'static str,
    ) -> Result<NodeTree, EngineEditError> {
        self.prepare_authored_row(parent, "Row", AuthoredRowValues::new(), operation)
    }

    fn authored_collection_policy(&self, parent: NodeId) -> Option<(CollectionScope, u32, u32)> {
        let parent = self.authored_collection_owner(parent);
        if let Some(AuthoredRows::Collection { scope, min, max, .. }) = self.authored_folder(parent)?.authored_rows() {
            return Some((scope.clone(), *min, *max));
        }
        // Early authored objects persisted their initial folders but had no row policy.
        // The exact definition is sufficient to recognize those folders.
        self.live_collection(parent, self.extension_registry()?)
            .map(|site| (site.scope, site.min, site.max))
    }

    pub(crate) fn is_authored_collection(&self, parent: NodeId) -> bool {
        self.authored_collection_policy(parent).is_some()
    }

    fn within_authored_folders(&self, start: NodeId) -> bool {
        let mut current = Some(start);
        while let Some(folder) = current.and_then(|id| self.authored_folder(id)) {
            if !folder.is_schema_owned() {
                return false;
            }
            if folder.authored_type().is_some() {
                return true;
            }
            current = folder.node_data().parent;
        }
        false
    }

    pub(crate) fn is_authored_field(&self, node: NodeId) -> bool {
        self.nodes
            .get(node)
            .and_then(|node| node.node_data().parent)
            .is_some_and(|parent| self.within_authored_folders(parent))
    }

    pub(crate) fn validate_authored_child(
        &self,
        edit_index: usize,
        operation: &'static str,
        parent: NodeId,
        child: &dyn Node,
        adding: usize,
    ) -> Result<(), EngineEditError> {
        let row = child.as_any().downcast_ref::<Folder>().and_then(Folder::authored_rows);
        if matches!(row, Some(AuthoredRows::Group { .. })) {
            return Err(collection_error(
                edit_index,
                operation,
                parent,
                "row folders must remain in their declared collection",
            ));
        }
        let is_row = matches!(row, Some(AuthoredRows::Row { .. }));
        let policy = self.authored_collection_policy(parent);
        match (policy, row) {
            (_, _)
                if !is_row
                    && child.as_any().is::<Parameter>()
                    && self
                        .row_additions(parent)
                        .map(|collection| (&collection.definition.identity, collection.fields))
                        .or_else(|| {
                            self.live_authored_settings(parent)
                                .map(|(definition, fields)| (&definition.identity, fields))
                        })
                        .is_some_and(|(owner, fields)| {
                            let id = child.node_data().meta.decl_id.0.as_str();
                            fields.iter().any(|field| {
                                field.compatible_addition == Some(true)
                                    && field.id.as_str() == id
                                    && field_matches(self, child, &field.definition, owner, &mut Vec::new())
                            }) && children(self, parent).all(|node| node.node_data().meta.decl_id.0.as_str() != id)
                        }) =>
            {
                Ok(())
            }
            (None, _) if !is_row && self.within_authored_folders(parent) => Err(collection_error(
                edit_index,
                operation,
                parent,
                "the fields of this folder are declared by its extension schema",
            )),
            (None, _)
                if child.user_item_kind() == AUTHORED_ITEM_KIND
                    && !self
                        .catalog_factory_node(parent)
                        .and_then(|owner| self.nodes.get(owner))
                        .is_some_and(|node| node.user_container_accepts_item(child.get_type(), AUTHORED_ITEM_KIND)) =>
            {
                Err(collection_error(
                    edit_index,
                    operation,
                    parent,
                    "the parent does not accept authored extension objects",
                ))
            }
            (None, _) if !is_row => Ok(()),
            (Some((expected, _, max)), Some(AuthoredRows::Row { scope, can_parent_rows })) if &expected == scope => {
                let depth = self.collection_row_parent_depth(parent);
                if *can_parent_rows != depth.is_some() {
                    return Err(collection_error(
                        edit_index,
                        operation,
                        parent,
                        "row nesting must match its authored collection",
                    ));
                }
                if let Some(depth) = depth {
                    self.validate_row_depth(edit_index, operation, parent, depth)?;
                }
                let limit = max as usize;
                if self
                    .authored_collection_rows(self.authored_collection_owner(parent))
                    .take(limit)
                    .count()
                    .saturating_add(adding)
                    > limit
                {
                    return Err(collection_error(
                        edit_index,
                        operation,
                        parent,
                        "the authored collection has reached its row limit",
                    ));
                }
                Ok(())
            }
            _ => Err(collection_error(
                edit_index,
                operation,
                parent,
                "the collection only accepts rows from its declared schema",
            )),
        }
    }

    pub(crate) fn validate_authored_removal(
        &self,
        edit_index: usize,
        operation: &'static str,
        node: NodeId,
        parent: NodeId,
        removing: usize,
    ) -> Result<(), EngineEditError> {
        if let Some((_, min, _)) = self.authored_collection_policy(parent)
            && (!self
                .authored_folder(parent)
                .is_some_and(Folder::can_parent_authored_rows)
                || self.authored_folder(node).is_some_and(Folder::is_authored_row))
        {
            if min == 0 {
                return Ok(());
            }
            let required = (min as usize).saturating_add(removing);
            if children(self, parent).take(required).count() < required {
                return Err(collection_error(
                    edit_index,
                    operation,
                    parent,
                    "the authored collection requires its minimum row count",
                ));
            }
        } else if self.within_authored_folders(parent) {
            return Err(collection_error(
                edit_index,
                operation,
                node,
                "the field belongs to its extension schema",
            ));
        }
        Ok(())
    }

    /// Reads the persisted type identity of an authored extension object.
    pub fn authored_extension_type(&self, root: NodeId) -> Option<&AuthoredTypeIdentity> {
        self.authored_folder(root)?.authored_type()
    }

    /// Checks the exact definition and returns the live generation owning the object.
    pub fn authored_extension_lease(&self, root: NodeId) -> ContractResult<ExtensionLease> {
        self.authored_extension_lease_in(root, self.extension_registry())
    }

    pub(crate) fn authored_ui_presentation(
        &self,
        root: NodeId,
        registry: Option<&RegistrySnapshot>,
    ) -> Option<PresentationHint> {
        self.authored_extension_type(root)?;
        let mut presentation = self.nodes.get(root)?.node_data().meta.presentation.clone();
        presentation.clear_warning(Some(UNAVAILABLE_WARNING));
        if let Err(diagnostic) = self.authored_extension_lease_in(root, registry) {
            presentation.set_warning_message(
                Some(UNAVAILABLE_WARNING),
                "Extension unavailable",
                Some(diagnostic.message.clone()),
            );
        }
        Some(presentation)
    }

    fn authored_extension_lease_in(
        &self,
        root: NodeId,
        registry: Option<&RegistrySnapshot>,
    ) -> ContractResult<ExtensionLease> {
        let identity = self.authored_extension_type(root).ok_or_else(|| {
            Box::new(Diagnostic::new(
                DiagnosticPhase::Invoke,
                DiagnosticCode::Unavailable,
                "target has no authored extension identity",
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
        let registry = registry.ok_or_else(|| unavailable("extension registry is unavailable"))?;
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

fn has_setting_additions(fields: &[AuthoredField]) -> bool {
    fields.iter().any(|field| {
        field.compatible_addition == Some(true)
            || matches!(&field.definition, AuthoredDefinition::Folder { fields, .. } if has_setting_additions(fields))
    })
}

fn collection_error(edit_index: usize, operation: &'static str, parent: NodeId, message: &str) -> EngineEditError {
    EngineEditError::NodeMutationRejected {
        edit_index,
        operation,
        node: parent,
        node_type: crate::node::FOLDER_NODE_TYPE.into(),
        message: message.into(),
    }
}
