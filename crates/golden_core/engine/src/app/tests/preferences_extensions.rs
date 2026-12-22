use super::*;
use crate::app::{default_preferences_tree, ensure_preferences_defaults, live_child_by_decl, live_preferences_root};
use crate::blueprints::{BlueprintDecl, BlueprintId};
use crate::extensions::AUTHORED_ITEM_KIND;
use crate::node::DeclId;

fn defaults(extra: bool) -> NodeTree {
    let mut root = default_preferences_tree("default-folder");
    let mut section = Folder::new("Extension");
    section.node_data_mut().meta.decl_id = DeclId("extension".into());
    let mut tree = NodeTree::new(section);
    for name in if extra { vec!["saved", "new"] } else { vec!["saved"] } {
        let mut parameter =
            crate::parameter::Parameter::new(name, ParamValue::Int(7), crate::parameter::ParameterChangeCheck::None);
        parameter.node_data_mut().meta.decl_id = DeclId(name.into());
        tree.push_child(NodeTree::new(parameter));
    }
    root.push_child(tree);
    root
}

#[test]
fn extending_defaults_preserves_authored_values_and_identity_and_fills_every_missing_branch() {
    let root: PreferencesTestNode = Folder::new("root").into();
    let mut engine = Engine::new(root);
    ensure_preferences_defaults(&mut engine, defaults(false));
    engine.apply_edits().unwrap();
    let snapshot = engine.process_tree_snapshot();
    let preferences = live_preferences_root(&engine).unwrap();
    let section = snapshot.find_child_by_decl_id(preferences, "extension").unwrap();
    let saved = snapshot.find_child_by_decl_id(section, "saved").unwrap();
    let uuid = engine.nodes.get(saved).unwrap().node_data().meta.uuid;
    let save_and_load = snapshot.find_child_by_decl_id(preferences, "save_and_load").unwrap();
    let interface = snapshot.find_child_by_decl_id(preferences, "interface").unwrap();
    engine.edits.push(Edit::SetParam {
        node: saved,
        value: ParamValue::Int(42),
        behaviour: ParameterEventBehaviour::Coalesce,
    });
    engine.edits.push(Edit::RemoveNode { node: save_and_load });
    engine.edits.push(Edit::RemoveNode { node: interface });
    engine.apply_edits().unwrap();
    ensure_preferences_defaults(&mut engine, defaults(true));
    engine.apply_edits().unwrap();
    let snapshot = engine.process_tree_snapshot();
    assert!(snapshot.find_child_by_decl_id(preferences, "save_and_load").is_some());
    assert!(snapshot.find_child_by_decl_id(preferences, "interface").is_some());
    assert!(snapshot.find_child_by_decl_id(section, "new").is_some());
    let node = engine.nodes.get(saved).unwrap();
    assert_eq!(node.node_data().meta.uuid, uuid);
    assert_eq!(node.engine_param_snapshot().unwrap().value, ParamValue::Int(42));
    assert!(!to_sparse_project_json_pretty(&engine).unwrap().contains("Extension"));
    let before = to_sparse_preferences_json_pretty(&engine).unwrap();
    ensure_preferences_defaults(&mut engine, defaults(true));
    engine.apply_edits().unwrap();
    assert_eq!(to_sparse_preferences_json_pretty(&engine).unwrap(), before);
}

#[test]
fn preferences_stop_catalog_inheritance_after_loading_legacy_folders() {
    let engine = || {
        let mut root = Folder::new("Root");
        root.allow_authored_items();
        let mut engine = Engine::<PreferencesTestNode>::new(root.into());
        engine.register_blueprint(BlueprintDecl::new(
            BlueprintId::new("project_item"),
            "Project item",
            AUTHORED_ITEM_KIND,
            || Folder::new("Project item").into(),
        ));
        engine
    };

    let mut legacy = engine();
    let mut preferences = defaults(true);
    preferences.node.project_decode_data(&serde_json::Value::Null).unwrap();
    ensure_preferences_defaults(&mut legacy, preferences);
    legacy.apply_edits().unwrap();
    let expected = live_preferences_root(&legacy).unwrap();
    assert_eq!(legacy.catalog_creatable_items(expected).len(), 1);
    let saved = to_sparse_preferences_json_pretty(&legacy).unwrap().unwrap();

    let mut restored = engine();
    let root = insert_sparse_preferences_json(&mut restored, &saved).unwrap().unwrap();
    let section = live_child_by_decl(&restored, root, "extension").unwrap();
    let value = live_child_by_decl(&restored, section, "saved").unwrap();
    ensure_preferences_defaults(&mut restored, defaults(true));
    restored.apply_edits().unwrap();
    assert_eq!(restored.catalog_creatable_items(restored.root).len(), 1);
    assert!(restored.catalog_creatable_items(root).is_empty());
    assert!(restored.catalog_creatable_items(section).is_empty());
    assert_eq!(live_child_by_decl(&restored, section, "saved"), Some(value));
}
