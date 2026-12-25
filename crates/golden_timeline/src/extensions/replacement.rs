//! Detached preparation for a package-owned sequence. The host chooses the
//! sequence. A draft can neither name a project node nor select a foreign type.
use super::TIMELINE_FIELDS;
use crate::nodes::{CLIP, CLIP_LAYER, ClipLayerNode, ClipNode, SequenceNode};
use golden_core::{
    edit::{Edit, NodeTree, UserItemTreeInsertion},
    engine::Engine,
    extensions::{AuthoredRowValues, structural::ReviewInsertion},
    node::{DeclId, Node, NodeId, NodeUserPermissions},
};

/// One standard clip, addressed in sequence frames to avoid rounding endpoints.
pub struct ClipDraft {
    pub label: String,
    pub start_frame: u64,
    pub end_frame: u64,
    pub fields: AuthoredRowValues,
}

/// A replacement clip layer in authored order.
pub struct LayerDraft {
    pub label: String,
    pub fields: AuthoredRowValues,
    pub clips: Vec<ClipDraft>,
}

/// Prepare a complete replacement for the clip layers of a bound sequence.
/// No edits are queued. Submit the edits together in one app transaction after
/// checking the input revision. Sequence settings, transport and cues survive.
pub fn prepare_layer_replacement<T: Node>(
    engine: &Engine<T>,
    sequence: NodeId,
    layers: Vec<LayerDraft>,
) -> Result<Vec<Edit>, String> {
    let seq = sequence_node(engine, sequence)?;
    let trees = prepare_layers(engine, seq, layers)?;
    let binding = seq.timeline_binding().ok_or("Expected a package-bound sequence")?;
    let mut edits = Vec::new();
    let mut next = seq.node_data().first_child;
    while let Some(node) = next.and_then(|id| engine.nodes.get(id)) {
        if node.as_any().is::<ClipLayerNode>() {
            binding.fields(engine, node.id())?;
            edits.push(Edit::RemoveNode { node: node.id() });
        }
        next = node.node_data().next_sibling;
    }
    if !trees.is_empty() {
        edits.push(Edit::AddUserItemTrees {
            items: trees
                .into_iter()
                .map(|tree| UserItemTreeInsertion::new(sequence, tree))
                .collect(),
        });
    }
    Ok(edits)
}

/// Prepare new native layers and clips on the bound sequence. The returned
/// trees already contain their package-owned payloads. The app can scope
/// those payloads in the same authored review that inserts the layers.
pub fn prepare_layer_append<T: Node>(
    engine: &Engine<T>,
    sequence: NodeId,
    layers: Vec<LayerDraft>,
) -> Result<Vec<ReviewInsertion>, String> {
    let seq = sequence_node(engine, sequence)?;
    let parent = seq.node_data().meta.uuid;
    let trees = prepare_layers(engine, seq, layers)?;
    Ok(trees.into_iter().map(|tree| ReviewInsertion { parent, tree }).collect())
}

fn sequence_node<T: Node>(engine: &Engine<T>, sequence: NodeId) -> Result<&SequenceNode, String> {
    engine
        .nodes
        .get(sequence)
        .and_then(|n| n.as_any().downcast_ref::<SequenceNode>())
        .ok_or_else(|| "Expected a sequence".into())
}

fn prepare_layers<T: Node>(
    engine: &Engine<T>,
    seq: &SequenceNode,
    layers: Vec<LayerDraft>,
) -> Result<Vec<NodeTree>, String> {
    let binding = seq.timeline_binding().ok_or("Expected a package-bound sequence")?;
    let fps = f64::from(seq.fps());
    let last_frame = (seq.compile(Vec::new())?.duration() as f64 * fps / 1e9).round() as u64;
    // Schema defaults can expand a tiny draft into thousands of nodes. Bound
    // the whole detached forest before handing it to the lifecycle batch.
    fn charge(tree: &NodeTree, remaining: &mut usize) -> Result<(), String> {
        *remaining = remaining.checked_sub(1).ok_or("Too many initialized timeline fields")?;
        for child in &tree.children {
            charge(child, remaining)?;
        }
        Ok(())
    }
    let mut remaining = 32_768;
    let mut fields = |kind: &str, values| -> Result<NodeTree, String> {
        let identity = binding.identity_for(kind).ok_or("Missing timeline type")?;
        let mut tree = engine.prepare_authored_instance(identity, values)?;
        charge(&tree, &mut remaining)?;
        let meta = &mut tree.node.node_data_mut().meta;
        meta.decl_id = DeclId(TIMELINE_FIELDS.into());
        meta.user_permissions = NodeUserPermissions::none();
        Ok(tree)
    };
    let label = |tree: &mut NodeTree, label: String| -> Result<(), String> {
        if label.trim().is_empty() || label.len() > 256 || label.chars().any(char::is_control) {
            return Err("Invalid layer or clip label".into());
        }
        tree.node.node_data_mut().meta.label = label;
        Ok(())
    };
    // An empty request still verifies that the exact package is installed.
    if layers.is_empty() {
        fields(CLIP_LAYER.node_type, AuthoredRowValues::new())?;
    }
    let mut trees = Vec::with_capacity(layers.len());
    for layer in layers {
        let mut tree = NodeTree::new(ClipLayerNode::new()).as_user_item();
        label(&mut tree, layer.label)?;
        tree.push_child(fields(CLIP_LAYER.node_type, layer.fields)?);
        for clip in layer.clips {
            if clip.start_frame >= clip.end_frame || clip.end_frame > last_frame {
                return Err("Clip endpoints must span at least one frame within the sequence".into());
            }
            let start = clip.start_frame as f64 * 1000.0 / fps;
            let length = (clip.end_frame - clip.start_frame) as f64 * 1000.0 / fps;
            let mut item = ClipNode::timed_tree(start, length);
            label(&mut item, clip.label)?;
            item.push_child(fields(CLIP, clip.fields)?);
            tree.push_child(item);
        }
        trees.push(tree);
    }
    Ok(trees)
}
