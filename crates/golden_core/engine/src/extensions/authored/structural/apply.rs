use super::*;

pub(super) fn insert<T: Node>(engine: &Engine<T>, parent: NodeId, tree: NodeTree) -> Edit {
    let prev_sibling = engine
        .nodes
        .get(parent)
        .expect("resolved parent")
        .node_data()
        .last_child;
    if tree.user_role == UserNodeRole::ItemRoot {
        Edit::AddUserItemTree {
            parent,
            tree,
            prev_sibling,
        }
    } else {
        Edit::AddNodeTree {
            parent,
            tree,
            prev_sibling,
        }
    }
}

pub(super) fn enable(node: NodeId, enabled: bool) -> Edit {
    Edit::PatchMeta {
        node,
        patch: NodeMetaPatch {
            enabled: Some(enabled),
            ..Default::default()
        },
    }
}

pub(super) fn rename(node: NodeId, label: String) -> Edit {
    Edit::PatchMeta {
        node,
        patch: NodeMetaPatch {
            label: Some(label),
            ..Default::default()
        },
    }
}

impl Step {
    fn apply<T: Node>(self, engine: &mut Engine<T>) -> Result<(), String> {
        let edit = match self {
            Step::Create(parent, tree) => insert(engine, resolve(engine, parent)?, tree),
            Step::Enable(target, enabled) => enable(resolve(engine, target)?, enabled),
            Step::Rename(target, label) => rename(resolve(engine, target)?, label),
            Step::Delete(target) => Edit::RemoveNode {
                node: resolve(engine, target)?,
            },
            Step::Move(target, parent, prev) => Edit::MoveNode {
                node: resolve(engine, target)?,
                new_parent: resolve(engine, parent)?,
                new_prev_sibling: prev.map(|id| resolve(engine, id)).transpose()?,
            },
        };
        apply(engine, edit)
    }
}

impl Summary {
    pub(super) fn removal_conflicts<T: Node>(&self, engine: &Engine<T>) -> BTreeSet<RemovalConflict> {
        let mut conflicts = BTreeSet::new();
        if !self.deleted.is_empty() {
            for node in engine.nodes.values() {
                node.engine_visit_references(&mut |link| {
                    if self.deleted.contains(&link.uuid()) {
                        conflicts.insert(RemovalConflict {
                            referer: Some(node.node_data().meta.uuid),
                            target: link.uuid(),
                        });
                    }
                });
            }
        }
        conflicts
    }

    // Include links from out-of-scope nodes that may have changed since capture.
    pub(super) fn check_removals<T: Node>(&self, engine: &Engine<T>) -> Result<(), String> {
        if self.removal_conflicts(engine).is_empty() {
            Ok(())
        } else {
            Err("Removal leaves a dangling authored reference".into())
        }
    }

    pub(super) fn apply_fields<T: Node>(&self, engine: &mut Engine<T>) -> Result<(), String> {
        if self.values.is_empty() {
            return Ok(());
        }
        let mut values = Vec::with_capacity(self.values.len());
        for (&key, value) in &self.values {
            let id = resolve(engine, key)?;
            let target = engine
                .nodes
                .get(id)
                .unwrap()
                .engine_param_snapshot()
                .ok_or("Expected authored parameter")?;
            if target.read_only || discriminant(&target.value) != discriminant(value) {
                return Err("Field is read-only or has a different type".into());
            }
            if let ParamValue::Reference(link) = value
                && !link.is_empty()
            {
                resolve(engine, link.uuid())?;
            }
            values.push((id, value.clone()));
        }
        let checked = engine
            .prepare_atomic_parameter_values(0, values.clone())
            .map_err(|e| e.to_string())?;
        if checked.len() != values.len()
            || checked
                .iter()
                .zip(&values)
                .any(|((id, value), (expected_id, expected))| {
                    id != expected_id
                        || match (expected, value) {
                            (ParamValue::Reference(a), ParamValue::Reference(b)) => {
                                a.uuid() != b.uuid() || (!a.is_empty() && b.cached_id().is_none())
                            }
                            _ => value != expected,
                        }
                })
        {
            return Err("Field edit requires normalization or additional unreviewed changes".into());
        }
        apply(
            engine,
            Edit::SetParamsAtomic {
                values,
                behaviour: ParameterEventBehaviour::Append,
            },
        )
    }

    pub(super) fn apply_bindings<T: Node>(&self, engine: &mut Engine<T>) -> Result<(), String> {
        if self.bindings.is_empty() {
            return Ok(());
        }
        let value = |engine: &Engine<T>, id| {
            engine
                .nodes
                .get(id)
                .and_then(|node| node.engine_param_snapshot())
                .filter(|parameter| !parameter.read_only)
                .map(|parameter| parameter.value)
                .ok_or("Expected a writable authored binding parameter")
        };
        let mut edits = Vec::new();
        let mut endpoints = Vec::new();
        for binding in &self.bindings {
            let anchor = resolve(engine, binding.anchor)?;
            let member = resolve(engine, binding.member)?;
            if value(engine, anchor)? != binding.value {
                return Err("Binding anchor changed after review".into());
            }
            value(engine, member)?;
            edits.extend(engine.parameter_binding_group_edits(
                &[anchor, member],
                anchor,
                &[(member, binding.reference)],
            )?);
            endpoints.push((binding, anchor, member));
        }
        for edit in edits {
            engine.edits.push(edit);
        }
        engine.apply_edits().map_err(|e| e.to_string())?;
        for (binding, anchor, member) in endpoints {
            if value(engine, anchor)? != binding.value
                || value(engine, member)? != binding.value
                || engine.parameter_binding_target(member) != Some((anchor, None))
            {
                return Err("Binding requires normalization or additional unreviewed changes".into());
            }
        }
        Ok(())
    }

    pub(super) fn check_links<T: Node>(engine: &Engine<T>, root: NodeId) -> Result<(), String> {
        for id in engine.collect_subtree_node_ids(root) {
            let Some(param) = engine
                .nodes
                .get(id)
                .and_then(|n| n.as_any().downcast_ref::<Parameter>())
            else {
                continue;
            };
            let ParamValue::Reference(link) = &param.value else {
                continue;
            };
            if !link.is_empty() && engine.node_id_by_uuid(link.uuid()).is_some() {
                let mut exact = link.clone();
                exact.clear_cached_id();
                engine.normalize_reference_value_for_param(id, exact)?;
            }
        }
        Ok(())
    }
}

impl<T: ProjectLifecycle> Engine<T> {
    /// Consume a reviewed proposal in one history step. When invoked by an
    /// application operation this joins its enclosing atomic journal.
    pub fn commit_authored_edits<R>(&mut self, prepared: PreparedEdit<R>) -> Result<(), String> {
        self.commit_authored_edits_with(prepared, |_, _, _| Ok(()))
    }

    /// Apply trusted app work (for example a prepared timeline) after the scoped
    /// changes and before notification settlement. Propagate a rejection to the
    /// caller's enclosing transaction. The companion must use ordinary edits.
    pub fn commit_authored_edits_with<R>(
        &mut self,
        prepared: PreparedEdit<R>,
        companion: impl FnOnce(&mut Self, &Summary, R) -> Result<(), String>,
    ) -> Result<(), String> {
        if self.has_active_edit_session() && !self.has_atomic_journal() {
            return Err("Finish the active edit session before applying a proposal".into());
        }
        self.apply_implicit_ui_edit_session("Apply authored changes", "__authored", None, move |engine| {
            let root = engine.root;
            let reject = |message: String| collection_error(0, "ApplyAuthoredChanges", root, &message);
            if let Some(context) = &prepared.context {
                engine.check_authored_review_context(context).map_err(reject)?;
            }
            if engine.current_history_state_id() != prepared.history
                || engine
                    .extension_registry
                    .as_ref()
                    .is_none_or(|r| !Weak::ptr_eq(&prepared.registry, &Arc::downgrade(r)))
            {
                return Err(reject("The project or extension registry changed".into()));
            }
            let snapshot = engine.process_tree_snapshot();
            for guard in &prepared.guards {
                if engine.node_id_by_uuid(guard.uuid) != Some(guard.id)
                    || snapshot.subtree_revision(guard.id) != Some(guard.revision)
                    || engine.is_effectively_enabled(guard.id) != guard.enabled
                {
                    return Err(reject("Authored root changed after review".into()));
                }
                engine
                    .authored_extension_lease(guard.id)
                    .map_err(|e| reject(e.to_string()))?;
            }
            for step in prepared.steps {
                step.apply(engine).map_err(reject)?;
            }
            prepared.summary.apply_fields(engine).map_err(reject)?;
            prepared.summary.apply_bindings(engine).map_err(reject)?;
            prepared.summary.check_removals(engine).map_err(reject)?;
            for guard in &prepared.guards {
                engine
                    .authored_extension_lease(guard.id)
                    .map_err(|e| reject(e.to_string()))?;
                Summary::check_links(engine, guard.id).map_err(reject)?;
            }
            for root in &prepared.inserted_roots {
                let id = check_root(engine, root).map_err(reject)?;
                Summary::check_links(engine, id).map_err(reject)?;
            }
            companion(engine, &prepared.summary, prepared.review).map_err(reject)?;
            prepared.summary.check_removals(engine).map_err(reject)?;
            Ok(())
        })
        .map_err(|e| e.to_string())
    }
}
