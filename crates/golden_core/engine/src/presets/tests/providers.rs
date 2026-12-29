use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use crate::{
    define_node_enum,
    edit::Edit,
    engine::Engine,
    node::{
        Folder, Node, NodeId, NodeUuid, PARAMETER_ANIMATION_CONTROL_DECL_ID, PARAMETER_ANIMATION_CURVE_DECL_ID,
        PARAMETER_ANIMATION_FREQUENCY_DECL_ID, PARAMETER_ANIMATION_KEY_VALUE_DECL_ID,
        PARAMETER_ANIMATION_WAVEFORM_DECL_ID, PARAMETER_CONTROL_REFERENCE_DECL_ID, PARAMETER_EXPRESSION_SOURCE_DECL_ID,
    },
    parameter::{
        NodeReference, ParamValue, Parameter, ParameterChangeCheck, ParameterControlMode, ParameterControlSpec,
        ParameterControlState, ParameterEventBehaviour,
    },
    presets::{
        PresetAction, PresetActionKey, PresetActionSample, PresetActionTime, PresetAnimationNode, PresetCapture,
        PresetContext, PresetDeclaration, PresetEntry, PresetOption, PresetParameterControl, PresetPreparation,
        PresetProvider, PresetStateKey, PresetStates, PresetTarget, PresetTargetDeclaration,
    },
};

define_node_enum!(
    enum TestNode {}
);

fn parameter(value: ParamValue) -> Parameter {
    Parameter::new("Test", value, ParameterChangeCheck::ValueChange)
}

fn add(engine: &mut Engine<TestNode>, param: Parameter) -> NodeId {
    let uuid = param.node_data().meta.uuid;
    engine.add_node(param.into(), None);
    engine.apply_edits().unwrap();
    engine.node_id_by_uuid(uuid).unwrap()
}

fn child(engine: &Engine<TestNode>, parent: NodeId, declaration: &str) -> NodeId {
    let mut next = engine.nodes.get(parent).unwrap().node_data().first_child;
    while let Some(node) = next {
        let data = engine.nodes.get(node).unwrap().node_data();
        if data.meta.decl_id.0 == declaration {
            return node;
        }
        next = data.next_sibling;
    }
    panic!("missing controller child {declaration}");
}

fn set(engine: &mut Engine<TestNode>, node: NodeId, value: ParamValue) {
    engine.edits.push(Edit::SetParam {
        node,
        value,
        behaviour: ParameterEventBehaviour::Coalesce,
    });
    engine.apply_edits().unwrap();
}

fn control(engine: &mut Engine<TestNode>, node: NodeId, mode: ParameterControlMode, spec: ParameterControlSpec) {
    engine.edits.push(Edit::SetParamControlState {
        node,
        state: ParameterControlState::new(mode, spec),
    });
    engine.apply_edits().unwrap();
}

fn capture(engine: &Engine<TestNode>, node: NodeId) -> PresetCapture {
    let options = HashMap::new();
    let (provider, context) = engine.preset_provider(node, &options).unwrap();
    let mut captured = provider.capture(context).unwrap();
    assert_eq!(captured.len(), 1);
    captured.pop().unwrap()
}

#[test]
fn ordinary_node_provider_tracks_its_authored_subtree_without_capturing_runtime_fields() {
    let mut engine = Engine::<TestNode>::new(Folder::new("Root").into());
    let owner = Folder::new("Owner");
    let owner_uuid = owner.node_data().meta.uuid;
    engine.add_node(owner.into(), None);
    engine.apply_edits().unwrap();
    let owner = engine.node_id_by_uuid(owner_uuid).unwrap();
    let group = Folder::new("Settings");
    let group_uuid = group.node_data().meta.uuid;
    engine.add_node(group.into(), Some(owner));
    engine.apply_edits().unwrap();
    let group = engine.node_id_by_uuid(group_uuid).unwrap();

    let writable = Parameter::new("Level", ParamValue::Float(0.25), ParameterChangeCheck::ValueChange);
    let target = PresetTarget {
        node: writable.node_data().meta.uuid,
        aspect: None,
    };
    let mut transient = parameter(ParamValue::Int(17));
    transient.transient_value = true;
    let mut read_only = parameter(ParamValue::Bool(true));
    read_only.read_only = true;
    let mut hidden = parameter(ParamValue::Float(0.75));
    hidden.node_data_mut().meta.presentation.show_in_inspector_content = false;
    for parameter in [writable, transient, read_only, hidden, parameter(ParamValue::Trigger())] {
        engine.add_node(parameter.into(), Some(group));
    }
    engine.apply_edits().unwrap();

    let options = HashMap::new();
    assert!(engine.preset_provider(engine.root, &options).is_none());
    let (provider, context) = engine.preset_provider(owner, &options).unwrap();
    let declaration = provider.declare(context).unwrap();
    assert!(!declaration.explicit_parameter);
    assert_eq!(declaration.targets.len(), 1);
    assert_eq!(declaration.targets[0].target, target);
    assert_eq!(declaration.targets[0].label, "Settings / Level");
    let capture = provider.capture(context).unwrap();
    assert_eq!(capture.len(), 1);
    assert_eq!(capture[0].value.value(), &ParamValue::Float(0.25));

    let other = add(&mut engine, parameter(ParamValue::Int(6)));
    let other = engine.nodes.get(other).unwrap().node_data().meta.uuid;
    let (provider, context) = engine.preset_provider(owner, &options).unwrap();
    let mut outside = capture[0].clone();
    outside.target.node = other;
    provider
        .resolve(context, &[outside.clone()], &mut |_, _| {
            panic!("unowned settings must never resolve")
        })
        .unwrap();
    assert!(provider.prepare(context, &outside).unwrap().is_none());
}

#[test]
fn ordinary_parameter_capture_excludes_feedback_and_keeps_authored_enablement() {
    let mut engine = Engine::<TestNode>::new(Folder::new("Root").into());
    let mut main = parameter(ParamValue::Float(1.0));
    main.node_data_mut().meta.can_be_disabled = true;
    main.node_data_mut().meta.enabled = false;
    let main = add(&mut engine, main);
    set(&mut engine, main, ParamValue::Float(2.0));
    engine
        .nodes
        .get_mut(main)
        .unwrap()
        .as_any_mut()
        .downcast_mut::<Parameter>()
        .unwrap()
        .set_runtime_value(Some(ParamValue::Float(99.0)));
    let trigger = add(&mut engine, parameter(ParamValue::Trigger()));
    let mut transient = parameter(ParamValue::Bool(false));
    transient.transient_value = true;
    let transient = add(&mut engine, transient);
    let mut read_only = parameter(ParamValue::Int(7));
    read_only.read_only = true;
    let read_only = add(&mut engine, read_only);

    let options = HashMap::new();
    for ineligible in [trigger, transient, read_only] {
        assert!(engine.preset_provider(ineligible, &options).is_none());
    }
    let (provider, context) = engine.preset_provider(main, &options).unwrap();
    let declaration = provider.declare(context).unwrap();
    assert!(declaration.explicit_parameter);
    let default = declaration.targets[0].default.as_ref().unwrap().parameter_state();
    assert_eq!(default.value, ParamValue::Float(1.0));
    assert_eq!(default.enabled, Some(true));
    let captured = capture(&engine, main);
    assert_eq!(captured.value.value(), &ParamValue::Float(2.0));
    assert_eq!(captured.value.parameter_state().enabled, Some(false));
    let Some(PresetPreparation::Parameter { node, state }) = provider.prepare(context, &captured).unwrap() else {
        panic!("ordinary parameter must prepare a native parameter write")
    };
    assert_eq!(node, main);
    assert_eq!(state, captured.value.parameter_state());
    let mut missing = captured.clone();
    missing.target.node = NodeUuid(uuid::Uuid::new_v4());
    assert!(provider.prepare(context, &missing).unwrap().is_none());
    let mut invalid = captured;
    invalid.value = ParamValue::Str("invalid kind".into()).into();
    assert!(provider.prepare(context, &invalid).is_err());
}

#[test]
fn captures_inline_expression_and_reference_controllers() {
    let mut engine = Engine::<TestNode>::new(Folder::new("Root").into());
    let main = add(&mut engine, parameter(ParamValue::Float(2.0)));
    control(
        &mut engine,
        main,
        ParameterControlMode::Expression,
        ParameterControlSpec::Expression,
    );
    let expression = child(&engine, main, PARAMETER_EXPRESSION_SOURCE_DECL_ID);
    set(&mut engine, expression, ParamValue::Str("3 + 4".into()));
    let captured = capture(&engine, main);
    assert_eq!(
        captured.value.parameter_state().control,
        PresetParameterControl::Expression("3 + 4".into())
    );
    let options = HashMap::new();
    let (provider, context) = engine.preset_provider(main, &options).unwrap();
    let preview = provider.preview(context, &captured);
    assert_eq!(preview.value, Some(ParamValue::Float(2.0)));
    assert_eq!(preview.summary.as_deref(), Some("Expression"));

    let other = add(&mut engine, parameter(ParamValue::Float(4.0)));
    let uuid = engine.nodes.get(other).unwrap().node_data().meta.uuid;
    control(
        &mut engine,
        main,
        ParameterControlMode::Binding,
        ParameterControlSpec::Binding,
    );
    let reference = child(&engine, main, PARAMETER_CONTROL_REFERENCE_DECL_ID);
    set(
        &mut engine,
        reference,
        ParamValue::Reference(NodeReference::with_cached_id(uuid, Some(other))),
    );
    let binding = capture(&engine, main).value.parameter_state().control;
    let PresetParameterControl::Binding(reference) = binding else {
        panic!("missing binding")
    };
    assert_eq!(reference.uuid(), uuid);
    assert_eq!(reference.cached_id(), None);
    assert_eq!(
        capture(&engine, main)
            .value
            .parameter_state()
            .control
            .control_state()
            .mode,
        ParameterControlMode::Binding
    );

    let source = ParameterControlSpec::ContextLink {
        symbol: "Cue".into(),
        projection: None,
    };
    control(&mut engine, main, ParameterControlMode::ContextLink, source.clone());
    assert_eq!(
        capture(&engine, main)
            .value
            .parameter_state()
            .control
            .control_state()
            .spec,
        source
    );
}

#[test]
fn animation_capture_keeps_curve_leaves_nested_controllers_and_reference_identity() {
    let mut engine = Engine::<TestNode>::new(Folder::new("Root").into());
    let main = add(&mut engine, parameter(ParamValue::Float(2.0)));
    let frequency_source = add(&mut engine, parameter(ParamValue::Float(8.0)));
    let frequency_uuid = engine.nodes.get(frequency_source).unwrap().node_data().meta.uuid;
    control(
        &mut engine,
        main,
        ParameterControlMode::Animation,
        ParameterControlSpec::Animation,
    );
    let animation = child(&engine, main, PARAMETER_ANIMATION_CONTROL_DECL_ID);
    let waveform = child(&engine, animation, PARAMETER_ANIMATION_WAVEFORM_DECL_ID);
    set(&mut engine, waveform, ParamValue::Enum("curve".into()));
    engine.run_tick(Duration::from_millis(1)).unwrap();
    let curve = child(&engine, animation, PARAMETER_ANIMATION_CURVE_DECL_ID);
    let mut key = engine.nodes.get(curve).unwrap().node_data().first_child.unwrap();
    while engine.nodes.get(key).unwrap().get_type() != crate::node::PARAMETER_ANIMATION_KEY_NODE_TYPE {
        key = engine.nodes.get(key).unwrap().node_data().next_sibling.unwrap();
    }
    let key_value = child(&engine, key, PARAMETER_ANIMATION_KEY_VALUE_DECL_ID);
    set(&mut engine, key_value, ParamValue::Float(0.25));
    let frequency = child(&engine, animation, PARAMETER_ANIMATION_FREQUENCY_DECL_ID);
    control(
        &mut engine,
        frequency,
        ParameterControlMode::Proxy,
        ParameterControlSpec::Proxy,
    );
    let reference = child(&engine, frequency, PARAMETER_CONTROL_REFERENCE_DECL_ID);
    set(
        &mut engine,
        reference,
        ParamValue::Reference(NodeReference::new(frequency_uuid)),
    );

    let captured = capture(&engine, main);
    let state = captured.value.parameter_state();
    let PresetParameterControl::Animation(animation) = &state.control else {
        panic!("missing animation")
    };
    let frequency = animation_child(animation, PARAMETER_ANIMATION_FREQUENCY_DECL_ID);
    assert_eq!(
        frequency.parameter.as_ref().unwrap().control,
        PresetParameterControl::Proxy(NodeReference::new(frequency_uuid))
    );
    let curve = animation_child(animation, PARAMETER_ANIMATION_CURVE_DECL_ID);
    let key = curve
        .children
        .iter()
        .find(|child| child.node_type == crate::node::PARAMETER_ANIMATION_KEY_NODE_TYPE)
        .unwrap();
    assert_eq!(
        animation_child(key, PARAMETER_ANIMATION_KEY_VALUE_DECL_ID)
            .parameter
            .as_ref()
            .unwrap()
            .value,
        ParamValue::Float(0.25)
    );

    let key = PresetStateKey {
        member: NodeUuid(uuid::Uuid::new_v4()),
        target: captured.target.clone(),
    };
    let mut store = PresetStates::default();
    store
        .insert(key.clone(), PresetEntry::pinned(captured.value.clone()))
        .unwrap();
    let wire = serde_json::to_string(&store).unwrap();
    let mut restored: PresetStates = serde_json::from_str(&wire).unwrap();
    assert_eq!(store, restored);
    let mut refs = Vec::new();
    restored.visit_referenced_uuids(|uuid| refs.push(uuid));
    assert!(refs.contains(&frequency_uuid));
    let new_frequency = NodeUuid(uuid::Uuid::new_v4());
    restored.remap(&HashMap::from([(frequency_uuid, new_frequency)]));
    let mut refs = Vec::new();
    restored.visit_referenced_uuids(|uuid| refs.push(uuid));
    assert!(refs.contains(&new_frequency));
    assert!(!refs.contains(&frequency_uuid));

    let mut recreated = state.clone();
    if let PresetParameterControl::Animation(animation) = &mut recreated.control {
        animation.uuid = NodeUuid(uuid::Uuid::new_v4());
    }
    let options = HashMap::new();
    let (provider, _) = engine.preset_provider(main, &options).unwrap();
    assert!(provider.equivalent(&captured.target, &captured.value, &recreated.into()));
}

fn animation_child<'a>(node: &'a PresetAnimationNode, declaration: &str) -> &'a PresetAnimationNode {
    node.children
        .iter()
        .find(|child| child.declaration.0 == declaration)
        .unwrap()
}

struct NativeProvider(Arc<AtomicUsize>);

impl PresetProvider for NativeProvider {
    fn declare(&self, context: PresetContext<'_>) -> Result<PresetDeclaration, String> {
        Ok(PresetDeclaration {
            explicit_parameter: false,
            targets: vec![PresetTargetDeclaration {
                target: native_target(context),
                label: "Launch".into(),
                default: Some(ParamValue::Bool(false).into()),
            }],
            options: vec![PresetOption {
                name: "launch",
                label: "Launch",
                default: ParamValue::Bool(false),
                constraints: Default::default(),
            }],
            ..Default::default()
        })
    }

    fn capture(&self, context: PresetContext<'_>) -> Result<Vec<PresetCapture>, String> {
        Ok(vec![PresetCapture {
            target: native_target(context),
            value: context
                .option("launch")
                .cloned()
                .unwrap_or(ParamValue::Bool(false))
                .into(),
        }])
    }

    fn prepare(
        &self,
        _context: PresetContext<'_>,
        resolved: &PresetCapture,
    ) -> Result<Option<PresetPreparation>, String> {
        let executions = self.0.clone();
        Ok(Some(PresetPreparation::Actions {
            authored: Vec::new(),
            timed: vec![PresetAction {
                key: PresetActionKey {
                    target: resolved.target.clone(),
                    name: "launch".into(),
                },
                after: Vec::new(),
                time: PresetActionTime::Start,
                execute: Box::new(move |_, _| {
                    executions.fetch_add(1, Ordering::Relaxed);
                }),
            }],
        }))
    }
}

fn native_target(context: PresetContext<'_>) -> PresetTarget {
    PresetTarget {
        node: context.source().node_data().meta.uuid,
        aspect: Some("launch".into()),
    }
}

#[test]
fn registered_native_provider_reads_options_and_prepares_actions_without_executing_them() {
    let mut engine = Engine::<TestNode>::new(Folder::new("Root").into());
    let executions = Arc::new(AtomicUsize::new(0));
    engine.register_preset_provider("folder", Arc::new(NativeProvider(executions.clone())));
    let options = HashMap::from([("launch".into(), ParamValue::Bool(true))]);
    let (provider, context) = engine.preset_provider(engine.root, &options).unwrap();
    let declaration = provider.declare(context).unwrap();
    assert!(!declaration.explicit_parameter);
    assert_eq!(declaration.options[0].default, ParamValue::Bool(false));
    let captured = provider.capture(context).unwrap();
    let mut resolved = Vec::new();
    provider
        .resolve(context, &captured, &mut |_, value| {
            resolved.push(value.clone());
            Ok(())
        })
        .unwrap();
    assert_eq!(
        provider.preview(context, &resolved[0]).value,
        Some(ParamValue::Bool(true))
    );
    let Some(PresetPreparation::Actions { authored, mut timed }) = provider.prepare(context, &resolved[0]).unwrap()
    else {
        panic!("native action missing")
    };
    assert!(authored.is_empty());
    assert_eq!(executions.load(Ordering::Relaxed), 0);
    assert_eq!(timed[0].time, PresetActionTime::Start);
    (timed[0].execute)(
        PresetActionSample {
            elapsed: 0.0,
            eased: 0.0,
        },
        &mut Vec::new(),
    );
    assert_eq!(executions.load(Ordering::Relaxed), 1);
}
