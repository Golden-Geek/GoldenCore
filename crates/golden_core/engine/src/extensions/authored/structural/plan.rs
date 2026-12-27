use super::*;
use std::collections::HashSet;

enum Assignment {
    Value(ParamValue),
    Link(Option<Path>),
}

struct Planner<'a, T: ProjectLifecycle> {
    engine: &'a mut Engine<T>,
    scope: Scope,
    steps: Vec<Step>,
    summary: Summary,
}

pub(super) fn build<T: ProjectLifecycle>(
    engine: &mut Engine<T>,
    scope: Scope,
    changes: Vec<Change>,
) -> Result<(Vec<Step>, Summary), String> {
    let mut plan = Planner {
        engine,
        scope,
        steps: Vec::new(),
        summary: Summary::default(),
    };
    for handle in plan.scope.handles.keys() {
        plan.item(handle, false)?;
    }
    let mut fields = Vec::new();
    let mut bindings = Vec::new();
    for change in changes {
        match change {
            Change::Create {
                handle,
                parent,
                kind,
                label,
            } => plan.create(handle, &parent, kind, label)?,
            Change::Move { handle, parent, after } => plan.move_item(&handle, &parent, after.as_ref())?,
            Change::Rename(handle, label) => plan.rename(&handle, label)?,
            Change::Delete(handle) => plan.delete(&handle)?,
            Change::Enable(path, enabled) => plan.enable(&path, enabled)?,
            Change::Set(path, value) => {
                if matches!(value, ParamValue::Reference(_) | ParamValue::Trigger()) || !value.has_only_finite_numbers()
                {
                    return Err("Expected a finite non-reference field value".into());
                }
                fields.push((path, Assignment::Value(value)));
            }
            Change::Reference(path, target) => fields.push((path, Assignment::Link(target))),
            Change::Bind { anchor, member } => bindings.push((anchor, member)),
        }
    }
    for (path, assignment) in fields {
        let value = match assignment {
            Assignment::Value(value) => value,
            Assignment::Link(target) => {
                let reference = match target {
                    Some(path) => NodeReference::new(uuid(plan.engine, plan.path(&path, false)?)),
                    None => NodeReference::empty(),
                };
                ParamValue::Reference(reference)
            }
        };
        let node = plan.path(&path, true)?;
        let key = uuid(plan.engine, node);
        if plan.summary.values.insert(key, value).is_some() {
            return Err("Duplicate assignment to an authored field".into());
        }
    }
    plan.summary.apply_fields(plan.engine)?;
    let mut endpoints = HashSet::new();
    for (anchor, member) in bindings {
        let anchor = plan.path(&anchor, true)?;
        let member = plan.path(&member, true)?;
        if !endpoints.insert(anchor) || !endpoints.insert(member) {
            return Err("A parameter can belong to only one proposed binding pair".into());
        }
        let value = plan
            .engine
            .nodes
            .get(anchor)
            .and_then(|node| node.engine_param_snapshot())
            .ok_or("Expected an authored binding parameter")?
            .value;
        if matches!(value, ParamValue::Trigger()) {
            return Err("Trigger parameters cannot be bound in an authored proposal".into());
        }
        if let ParamValue::Reference(reference) = &value
            && !reference.is_empty()
        {
            let target = resolve(plan.engine, reference.uuid())?;
            if !plan.scope.roots.iter().any(|root| {
                plan.engine
                    .node_id_by_uuid(root.uuid)
                    .is_some_and(|id| target == id || plan.engine.is_descendant_of(target, id))
            }) {
                return Err("Binding value refers outside the authorized roots".into());
            }
        }
        plan.summary.bindings.push(Binding {
            anchor: uuid(plan.engine, anchor),
            member: uuid(plan.engine, member),
            reference: children(plan.engine, member)
                .find(|child| child.node_data().meta.decl_id.0 == PARAMETER_CONTROL_REFERENCE_DECL_ID)
                .map_or_else(|| NodeUuid(::uuid::Uuid::new_v4()), |child| child.node_data().meta.uuid),
            value,
        });
    }
    plan.summary.apply_bindings(plan.engine)?;
    for root in &plan.scope.roots {
        let id = resolve(plan.engine, root.uuid)?;
        plan.engine.authored_extension_lease(id).map_err(|e| e.to_string())?;
        Summary::check_links(plan.engine, id)?;
    }
    Ok((plan.steps, plan.summary))
}

impl<T: ProjectLifecycle> Planner<'_, T> {
    fn item(&self, handle: &LocalId, write: bool) -> Result<NodeId, String> {
        let target = *self
            .scope
            .handles
            .get(handle)
            .ok_or_else(|| format!("Unknown handle '{handle}'"))?;
        let id = resolve(self.engine, target)?;
        let folder = self.engine.authored_folder(id).ok_or("Expected authored item")?;
        if folder.authored_type().is_none()
            && !matches!(
                folder.authored_rows(),
                Some(AuthoredRows::Row { .. } | AuthoredRows::Group { .. })
            )
        {
            return Err("Only authored roots, rows or organizational folders may be bound".into());
        }
        let root = self
            .scope
            .roots
            .iter()
            .find(|r| {
                self.engine
                    .node_id_by_uuid(r.uuid)
                    .is_some_and(|owner| id == owner || self.engine.is_descendant_of(id, owner))
            })
            .ok_or("Handle is outside the authorized roots")?;
        if write && !root.writable {
            return Err("This authored root is read-only".into());
        }
        Ok(id)
    }

    fn path(&self, path: &Path, write: bool) -> Result<NodeId, String> {
        let mut id = self.item(&path.handle, write)?;
        for field in &path.fields {
            let folder = self
                .engine
                .authored_folder(id)
                .ok_or("A field path must follow declared folders")?;
            if !folder.is_schema_owned()
                || matches!(
                    folder.authored_rows(),
                    Some(AuthoredRows::Collection { .. } | AuthoredRows::Group { .. })
                )
            {
                return Err("Address collection items with handles".into());
            }
            id = children(self.engine, id)
                .find(|n| {
                    n.node_data().meta.decl_id.0.as_str() == field.as_str()
                        && !self.engine.authored_folder(n.id()).is_some_and(Folder::is_authored_row)
                })
                .map(Node::id)
                .ok_or_else(|| format!("Unknown authored field '{field}'"))?;
        }
        Ok(id)
    }

    fn branch(&self, handle: &LocalId) -> Result<NodeId, String> {
        let id = self.item(handle, true)?;
        let folder = self.engine.authored_folder(id).expect("item");
        match folder.authored_rows() {
            Some(AuthoredRows::Row { .. }) if folder.node_data().meta.user_permissions.can_remove_and_duplicate => {
                Ok(id)
            }
            Some(AuthoredRows::Group { .. }) => Ok(id),
            _ => Err("This item does not allow structural changes".into()),
        }
    }

    fn create(&mut self, handle: LocalId, path: &Path, kind: Branch, label: String) -> Result<(), String> {
        if self.scope.handles.contains_key(&handle) {
            return Err("Reused authored item handle".into());
        }
        check_label(&label)?;
        let parent = self.path(path, true)?;
        let collection = self
            .engine
            .live_collection(parent, self.engine.extension_registry().ok_or("Missing registry")?)
            .ok_or("Expected an authored collection")?;
        let tree = match kind {
            Branch::Folder => NodeTree::new(Folder::new_authored_rows(
                &label,
                AuthoredRows::Group {
                    scope: collection.scope,
                },
            )),
            Branch::Row => collection.definition.row_tree(
                &label,
                &collection.scope,
                collection.fields,
                &mut collection.scope.path.clone(),
                collection.row_can_be_disabled,
                collection.row_depth.is_some(),
            ),
        };
        let key = tree.node.node_data().meta.uuid;
        let parent_key = uuid(self.engine, parent);
        apply(self.engine, super::apply::insert(self.engine, parent, tree))?;
        self.engine.settle_edit_notifications(16).map_err(|e| e.to_string())?;
        let id = resolve(self.engine, key)?;
        let tree = self.engine.prepared_node_tree(id).map_err(|e| e.to_string())?;
        self.steps.push(Step::Create(parent_key, tree));
        self.scope.handles.insert(handle.clone(), key);
        self.summary.created.insert(handle, key);
        Ok(())
    }

    fn move_item(&mut self, handle: &LocalId, path: &Path, after: Option<&LocalId>) -> Result<(), String> {
        let node = self.branch(handle)?;
        let parent = self.path(path, true)?;
        let old = self
            .engine
            .nodes
            .get(node)
            .unwrap()
            .node_data()
            .parent
            .ok_or("Missing source parent")?;
        if self.engine.authored_collection_owner(old) != self.engine.authored_collection_owner(parent) {
            return Err("Moves must stay in the same authored collection".into());
        }
        let prev = after.map(|h| self.item(h, false)).transpose()?;
        let (key, dest, sibling) = (
            uuid(self.engine, node),
            uuid(self.engine, parent),
            prev.map(|id| uuid(self.engine, id)),
        );
        apply(
            self.engine,
            Edit::MoveNode {
                node,
                new_parent: parent,
                new_prev_sibling: prev,
            },
        )?;
        self.summary.moved.push((key, dest, sibling));
        self.steps.push(Step::Move(key, dest, sibling));
        Ok(())
    }

    fn enable(&mut self, path: &Path, enabled: bool) -> Result<(), String> {
        let node = self.path(path, true)?;
        let key = uuid(self.engine, node);
        if !self.engine.nodes.get(node).unwrap().node_data().meta.can_be_disabled
            || self.summary.enabled.insert(key, enabled).is_some()
        {
            return Err("Item cannot be disabled or already has an enabled change".into());
        }
        apply(self.engine, super::apply::enable(node, enabled))?;
        self.steps.push(Step::Enable(key, enabled));
        Ok(())
    }

    fn rename(&mut self, handle: &LocalId, label: String) -> Result<(), String> {
        check_label(&label)?;
        let node = self.branch(handle)?;
        let meta = &self.engine.nodes.get(node).expect("resolved item").node_data().meta;
        if !meta.user_permissions.can_edit_name {
            return Err("This item does not allow renaming".into());
        }
        let key = meta.uuid;
        if self.summary.renamed.contains_key(&key) {
            return Err("Duplicate rename of an authored item".into());
        }
        if meta.label != label {
            apply(self.engine, super::apply::rename(node, label.clone()))?;
            self.summary.renamed.insert(key, label.clone());
            self.steps.push(Step::Rename(key, label));
        }
        Ok(())
    }

    fn delete(&mut self, handle: &LocalId) -> Result<(), String> {
        let node = self.branch(handle)?;
        let key = uuid(self.engine, node);
        for id in self.engine.collect_subtree_node_ids(node) {
            let removed = uuid(self.engine, id);
            if self.summary.created.values().any(|k| *k == removed)
                || self.summary.enabled.contains_key(&removed)
                || self.summary.renamed.contains_key(&removed)
                || self.summary.moved.iter().any(|(k, _, _)| *k == removed)
            {
                return Err("Cannot also edit a removed item".into());
            }
            self.summary.deleted.insert(removed);
        }
        apply(self.engine, Edit::RemoveNode { node })?;
        self.steps.push(Step::Delete(key));
        Ok(())
    }
}

fn check_label(label: &str) -> Result<(), String> {
    if label.trim().is_empty() || label.len() > 128 || label.chars().any(char::is_control) {
        return Err("Invalid authored item label".into());
    }
    Ok(())
}
