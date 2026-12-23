//! A package provides ordinary authored schemas. Only immutable type identities
//! belong to the sequence. All values live in Golden folders under their items.
use golden_core::{
    edit::NodeTree,
    engine::Engine,
    extensions::{
        AuthoredDefinition, AuthoredTypeIdentity, ExtensionCatalogContext, Field, LocalId, QualifiedId, Schema,
    },
    node::{DeclId, Node, NodeId, NodeUserPermissions, UserItemCreationContext},
};
use serde::{Deserialize, Serialize};

use crate::nodes::{CLIP, CLIP_LAYER, CUE, SequenceNode};

/// Declaration ID of the authored folder on a cue, clip layer or clip.
pub const TIMELINE_FIELDS: &str = "extension_settings";

/// Embeddable catalog contribution. All three type names belong to the source
/// package. The track ID names an ordered collection on the clip.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TimelineDefinition {
    cue: QualifiedId,
    layer: QualifiedId,
    clip: QualifiedId,
    tracks: LocalId,
}

impl TimelineDefinition {
    pub fn schema() -> Schema {
        Schema::Record {
            fields: [("cue", 192), ("layer", 192), ("clip", 192), ("tracks", 64)]
                .into_iter()
                .map(|(name, max_bytes)| Field {
                    name: name.into(),
                    schema: Schema::String { max_bytes },
                    required: true,
                })
                .collect(),
        }
    }

    pub fn prepare(&self, context: &ExtensionCatalogContext<'_>) -> Result<TimelineBinding, String> {
        let resolve = |id: &QualifiedId| {
            context
                .embedded_authored_type(id)
                .ok_or_else(|| format!("Timeline type {id} must be declared in this package"))
        };
        let cue = resolve(&self.cue)?;
        let layer = resolve(&self.layer)?;
        let clip = resolve(&self.clip)?;
        if !clip.declaration().fields.iter().any(|field| {
            field.id == self.tracks
                && field.required
                && matches!(&field.definition, AuthoredDefinition::Collection { fields, .. } if !fields.is_empty())
        }) {
            return Err("Timeline tracks must name a required clip collection with typed fields".into());
        }
        Ok(TimelineBinding {
            cue: cue.identity().clone(),
            layer: layer.identity().clone(),
            clip: clip.identity().clone(),
            tracks: self.tracks.clone(),
            layer_label: layer.declaration().label.clone(),
        })
    }
}

/// Schema references, including versions and fingerprints, for offline editing.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TimelineBinding {
    cue: AuthoredTypeIdentity,
    layer: AuthoredTypeIdentity,
    clip: AuthoredTypeIdentity,
    tracks: LocalId,
    layer_label: String,
}

impl TimelineBinding {
    pub fn track_collection(&self) -> &LocalId {
        &self.tracks
    }

    pub fn layer_label(&self) -> &str {
        &self.layer_label
    }

    pub fn belongs_to(&self, source: &QualifiedId) -> bool {
        [&self.cue, &self.layer, &self.clip]
            .iter()
            .all(|identity| identity.id.owner() == source.owner())
    }

    pub fn identity_for(&self, kind: &str) -> Option<&AuthoredTypeIdentity> {
        match kind {
            CUE => Some(&self.cue),
            CLIP => Some(&self.clip),
            kind if kind == CLIP_LAYER.node_type => Some(&self.layer),
            _ => None,
        }
    }

    /// Resolve the saved typed payload without requiring an active renderer.
    /// Reject transferring an item with a different declaration or fingerprint.
    pub fn fields<T: Node>(&self, engine: &Engine<T>, item: NodeId) -> Result<NodeId, String> {
        let kind = engine.nodes.get(item).ok_or("Missing timeline item")?.get_type();
        let expected = self.identity_for(kind).ok_or("Unsupported timeline item")?;
        let fields = child(engine, item, TIMELINE_FIELDS).ok_or("Missing timeline fields")?;
        if engine.authored_extension_type(fields) != Some(expected) {
            return Err("Timeline fields do not match the destination schema".into());
        }
        Ok(fields)
    }

    /// The ordinary Golden collection containing the clip's ordered track rows.
    pub fn tracks<T: Node>(&self, engine: &Engine<T>, clip: NodeId) -> Result<NodeId, String> {
        if !engine.nodes.get(clip).is_some_and(|node| node.get_type() == CLIP) {
            return Err("Expected a timeline clip".into());
        }
        child(engine, self.fields(engine, clip)?, self.tracks.as_str()).ok_or_else(|| "Missing clip tracks".into())
    }
}

fn child<T: Node>(engine: &Engine<T>, parent: NodeId, key: &str) -> Option<NodeId> {
    let mut next = engine.nodes.get(parent)?.node_data().first_child;
    while let Some(node) = next.and_then(|id| engine.nodes.get(id)) {
        if node.node_data().meta.decl_id.0.as_str() == key {
            return Some(node.id());
        }
        next = node.node_data().next_sibling;
    }
    None
}

/// Only live user-item creation needs the installed schema. Persistence restores
/// the actual subtree, even with no package installed.
pub(crate) fn create_item(parent: &dyn Node, kind: &str, context: &UserItemCreationContext<'_>) -> Option<NodeTree> {
    let item = parent.create_user_item_tree(kind)?;
    let mut node = parent;
    loop {
        if let Some(sequence) = node.as_any().downcast_ref::<SequenceNode>() {
            let Some(binding) = sequence.timeline_binding() else {
                return Some(item);
            };
            let Some(identity) = binding.identity_for(kind) else {
                return Some(item);
            };
            let mut fields = context.instantiate_authored(identity)?;
            let meta = &mut fields.node.node_data_mut().meta;
            meta.decl_id = DeclId(TIMELINE_FIELDS.into());
            meta.user_permissions = NodeUserPermissions::none();
            return Some(item.with_child(fields));
        }
        let Some(next) = node.node_data().parent else {
            return Some(item);
        };
        node = context.node(next)?;
    }
}
