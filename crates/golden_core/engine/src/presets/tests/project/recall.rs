use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use crate::presets::{
    PresetAction, PresetActionKey, PresetActionTime, PresetCapture, PresetContext, PresetDeclaration,
    PresetMemberOption, PresetParameterControl, PresetParameterState, PresetPreparation, PresetProvider,
    PresetRecallMode, PresetRecallScope, PresetRecallTiming, PresetRecallTransition, PresetRecallWarningKind,
    PresetUnresolvedReason,
};
use crate::{
    engine::EngineEditError,
    node::{
        Curve, CurveEasing, CurveKey, PARAMETER_ANIMATION_CONTROL_DECL_ID, PARAMETER_ANIMATION_CURVE_DECL_ID,
        PARAMETER_ANIMATION_EASING_DECL_ID, PARAMETER_ANIMATION_EASING_KIND_DECL_ID,
        PARAMETER_ANIMATION_FREQUENCY_DECL_ID, PARAMETER_ANIMATION_KEY_NODE_TYPE,
        PARAMETER_ANIMATION_KEY_VALUE_DECL_ID, PARAMETER_ANIMATION_WAVEFORM_DECL_ID,
        PARAMETER_CONTROL_REFERENCE_DECL_ID, PARAMETER_EXPRESSION_SOURCE_DECL_ID,
    },
    parameter::{ParameterControlMode, ParameterControlSpec, ParameterControlState},
};

use super::{
    resolution::{bind, key, live_folder, live_parameter, local, write},
    *,
};

fn set(engine: &mut Engine<TestNode>, node: NodeId, value: ParamValue) {
    engine.edits.push(Edit::SetParam {
        node,
        value,
        behaviour: ParameterEventBehaviour::Append,
    });
    engine.apply_edits().unwrap();
}

fn live_bool(engine: &mut Engine<TestNode>) -> NodeId {
    let node = Parameter::new("Discrete", ParamValue::Bool(false), ParameterChangeCheck::ValueChange);
    let id = node.node_data().meta.uuid;
    engine.add_node(node.into(), None);
    engine.apply_edits().unwrap();
    engine.node_id_by_uuid(id).unwrap()
}

fn declared(engine: &Engine<TestNode>, parent: NodeId, declaration: &str) -> NodeId {
    super::super::super::tree::child_by_decl(engine, parent, declaration)
        .unwrap()
        .id()
}

fn live_value(engine: &Engine<TestNode>, node: NodeId) -> ParamValue {
    engine.nodes.get(node).unwrap().engine_param_snapshot().unwrap().value
}

fn configure_control(
    engine: &mut Engine<TestNode>,
    node: NodeId,
    mode: ParameterControlMode,
    spec: ParameterControlSpec,
) {
    engine.edits.push(Edit::SetParamControlState {
        node,
        state: ParameterControlState::new(mode, spec),
    });
    engine.apply_edits().unwrap();
}

fn duration(engine: &mut Engine<TestNode>, group: NodeId, seconds: f64) {
    let transition = child(engine, group, "Transition");
    let duration = child(engine, transition, "Duration");
    set(engine, duration, ParamValue::Float(seconds));
}

#[test]
fn supplied_transition_controls_the_load_and_preserves_authored_timing() {
    let Document {
        mut engine,
        group,
        member,
        presets,
        ..
    } = document();
    let numeric = live_parameter(&mut engine, "Numeric");
    bind(&mut engine, member, numeric);
    duration(&mut engine, group, 2.0);
    let preset = add(&mut engine, presets, PRESET_TYPE, "Scene");
    let slot = key(&engine, member, numeric);
    write(&mut engine, preset, vec![(slot, local(100))]);
    let timing = engine.resolve_preset_transition(preset).unwrap();
    let linear = Curve::new(vec![
        CurveKey::new(0.0, 0.0, CurveEasing::Linear),
        CurveKey::new(1.0, 1.0, CurveEasing::Linear),
    ]);
    engine
        .recall_preset_with_transition(
            preset,
            PresetRecallScope::All,
            PresetRecallTransition {
                duration: Duration::from_secs(1),
                curve: Some(&linear),
            },
        )
        .unwrap();
    engine.run_tick(Duration::from_millis(250)).unwrap();
    assert_eq!(live_value(&engine, numeric), ParamValue::Int(25));
    engine.run_tick(Duration::from_millis(750)).unwrap();
    assert_eq!(live_value(&engine, numeric), ParamValue::Int(100));
    assert_eq!(engine.resolve_preset_transition(preset).unwrap(), timing);
}

#[test]
fn timed_recall_publishes_live_samples_holds_discrete_changes_and_saves_destinations() {
    let Document {
        mut engine,
        group,
        member,
        presets,
        ..
    } = document();
    let members = child(&engine, group, "Members");
    let switch = add(&mut engine, members, PRESET_MEMBER_TYPE, "Switch");
    let numeric = live_parameter(&mut engine, "Numeric");
    let mut boolean = Parameter::new("Gate", ParamValue::Bool(false), ParameterChangeCheck::ValueChange);
    boolean.node_data_mut().meta.can_be_disabled = true;
    let discrete_uuid = boolean.node_data().meta.uuid;
    engine.add_node(boolean.into(), None);
    engine.apply_edits().unwrap();
    let discrete = engine.node_id_by_uuid(discrete_uuid).unwrap();
    bind(&mut engine, member, numeric);
    bind(&mut engine, switch, discrete);
    duration(&mut engine, group, 2.0);
    engine
        .set_preset_member_option(
            switch,
            None,
            PresetMemberOption::RecallMode,
            Some(ParamValue::Enum("percentage".into())),
        )
        .unwrap();
    engine
        .set_preset_member_option(
            switch,
            None,
            PresetMemberOption::RecallPercentage,
            Some(ParamValue::Float(25.0)),
        )
        .unwrap();
    let numeric_key = key(&engine, member, numeric);
    let discrete_key = key(&engine, switch, discrete);
    let preset = add(&mut engine, presets, PRESET_TYPE, "Scene");
    write(
        &mut engine,
        preset,
        vec![
            (numeric_key.clone(), local(100)),
            (
                discrete_key,
                PresetEntry::local(PresetParameterState {
                    value: ParamValue::Bool(true),
                    enabled: Some(false),
                    control: PresetParameterControl::Manual,
                }),
            ),
        ],
    );

    let history = engine.undo_len();
    engine
        .recall_preset(preset, PresetRecallMode::Timed, PresetRecallScope::All)
        .unwrap();
    assert_eq!(engine.undo_len(), history + 1);
    assert_eq!(live_value(&engine, numeric), ParamValue::Int(0));
    assert_eq!(live_value(&engine, discrete), ParamValue::Bool(false));
    assert!(engine.is_enabled(discrete, true));

    engine.run_tick(Duration::from_millis(250)).unwrap();
    let snapshot = engine.process_tree_snapshot();
    assert_eq!(snapshot.node(numeric).unwrap().param_value, Some(ParamValue::Int(4)));
    assert!(snapshot.node(discrete).unwrap().enabled);
    assert_eq!(live_value(&engine, discrete), ParamValue::Bool(false));
    let encoded = to_sparse_project_json_pretty(&engine).unwrap();
    let mut loaded = from_sparse_project_json::<TestNode>(&encoded).unwrap();
    let loaded_numeric = loaded.node_id_by_uuid(numeric_key.target.node).unwrap();
    let loaded_discrete = loaded.node_id_by_uuid(discrete_uuid).unwrap();
    assert_eq!(live_value(&loaded, loaded_numeric), ParamValue::Int(100));
    assert_eq!(live_value(&loaded, loaded_discrete), ParamValue::Bool(true));
    assert!(!loaded.is_enabled(loaded_discrete, true));
    loaded.run_tick(Duration::from_millis(250)).unwrap();
    assert_eq!(live_value(&loaded, loaded_numeric), ParamValue::Int(100));

    // Cross the threshold without stepping exactly on it.
    engine.run_tick(Duration::from_millis(400)).unwrap();
    assert_eq!(live_value(&engine, discrete), ParamValue::Bool(true));
    assert!(!engine.is_enabled(discrete, true));
    assert_eq!(engine.undo_len(), history + 1);
    assert!(engine.undo().unwrap());
    assert_eq!(live_value(&engine, numeric), ParamValue::Int(0));
    assert_eq!(live_value(&engine, discrete), ParamValue::Bool(false));
    assert!(engine.is_enabled(discrete, true));
    engine.run_tick(Duration::from_secs(3)).unwrap();
    assert_eq!(live_value(&engine, numeric), ParamValue::Int(0));
    assert!(engine.redo().unwrap());
    assert_eq!(live_value(&engine, numeric), ParamValue::Int(100));
    assert_eq!(live_value(&engine, discrete), ParamValue::Bool(true));
    assert!(!engine.is_enabled(discrete, true));
}

#[test]
fn timed_recall_restarts_from_the_current_sample_and_only_replaces_affected_tracks() {
    let Document {
        mut engine,
        group,
        member,
        presets,
        ..
    } = document();
    let members = child(&engine, group, "Members");
    let second_member = add(&mut engine, members, PRESET_MEMBER_TYPE, "Other");
    let first = live_parameter(&mut engine, "First");
    let second = live_parameter(&mut engine, "Second");
    bind(&mut engine, member, first);
    bind(&mut engine, second_member, second);
    duration(&mut engine, group, 1.0);
    let first_key = key(&engine, member, first);
    let second_key = key(&engine, second_member, second);
    let a = add(&mut engine, presets, PRESET_TYPE, "Both");
    let b = add(&mut engine, presets, PRESET_TYPE, "First only");
    write(
        &mut engine,
        a,
        vec![(first_key.clone(), local(100)), (second_key, local(100))],
    );
    write(&mut engine, b, vec![(first_key, local(200))]);
    engine
        .recall_preset(a, PresetRecallMode::Timed, PresetRecallScope::All)
        .unwrap();
    engine.run_tick(Duration::from_millis(250)).unwrap();
    assert_eq!(live_value(&engine, first), ParamValue::Int(16));
    engine
        .recall_preset(b, PresetRecallMode::Timed, PresetRecallScope::All)
        .unwrap();
    assert_eq!(live_value(&engine, first), ParamValue::Int(16));
    engine.run_tick(Duration::from_millis(500)).unwrap();
    assert_eq!(live_value(&engine, first), ParamValue::Int(108));
    assert_eq!(live_value(&engine, second), ParamValue::Int(84));
    set(&mut engine, first, ParamValue::Int(33));
    engine.run_tick(Duration::from_millis(300)).unwrap();
    assert_eq!(live_value(&engine, first), ParamValue::Int(33));
    assert_eq!(live_value(&engine, second), ParamValue::Int(100));
}

#[test]
fn timed_recall_blends_toward_a_changing_binding_without_feeding_back_its_samples() {
    let Document {
        mut engine,
        group,
        member,
        presets,
        ..
    } = document();
    let target = live_parameter(&mut engine, "Controlled");
    let source = live_parameter(&mut engine, "Source");
    set(&mut engine, source, ParamValue::Int(100));
    bind(&mut engine, member, target);
    duration(&mut engine, group, 1.0);
    let slot = key(&engine, member, target);
    let source_id = uuid(&engine, source);
    let preset = add(&mut engine, presets, PRESET_TYPE, "Bound");
    write(
        &mut engine,
        preset,
        vec![(
            slot,
            PresetEntry::local(PresetParameterState {
                value: ParamValue::Int(100),
                enabled: None,
                control: PresetParameterControl::Binding(NodeReference::new(source_id)),
            }),
        )],
    );

    engine
        .recall_preset(preset, PresetRecallMode::Timed, PresetRecallScope::All)
        .unwrap();
    engine.run_tick(Duration::from_millis(250)).unwrap();
    assert_eq!(live_value(&engine, target), ParamValue::Int(16));
    assert_eq!(live_value(&engine, source), ParamValue::Int(100));
    set(&mut engine, source, ParamValue::Int(200));
    engine.run_tick(Duration::from_millis(500)).unwrap();
    assert_eq!(live_value(&engine, target), ParamValue::Int(169));
    assert_eq!(live_value(&engine, source), ParamValue::Int(200));
    let parameter = engine
        .nodes
        .get(target)
        .unwrap()
        .as_any()
        .downcast_ref::<Parameter>()
        .unwrap();
    assert_eq!(parameter.value, ParamValue::Int(100));
    engine.run_tick(Duration::from_millis(250)).unwrap();
    assert_eq!(live_value(&engine, target), ParamValue::Int(200));
    assert_eq!(live_value(&engine, source), ParamValue::Int(200));
}

#[test]
fn timed_recall_blends_toward_live_expression_and_animation_samples() {
    let Document {
        mut engine,
        group,
        member,
        presets,
        ..
    } = document();
    let members = child(&engine, group, "Members");
    let animation_member = add(&mut engine, members, PRESET_MEMBER_TYPE, "Animation");
    let make_float = |engine: &mut Engine<TestNode>, label: &str| {
        let param = Parameter::new(label, ParamValue::Float(0.0), ParameterChangeCheck::ValueChange);
        let uuid = param.node_data().meta.uuid;
        engine.add_node(param.into(), None);
        engine.apply_edits().unwrap();
        engine.node_id_by_uuid(uuid).unwrap()
    };
    let expression = make_float(&mut engine, "Expression value");
    let oscillator = make_float(&mut engine, "Oscillator value");
    bind(&mut engine, member, expression);
    bind(&mut engine, animation_member, oscillator);
    configure_control(
        &mut engine,
        oscillator,
        ParameterControlMode::Animation,
        ParameterControlSpec::Animation,
    );
    duration(&mut engine, group, 1.0);
    let preset = add(&mut engine, presets, PRESET_TYPE, "Controllers");
    engine
        .capture_preset(preset, crate::presets::PresetCaptureMode::IncludeAll)
        .unwrap();
    configure_control(
        &mut engine,
        oscillator,
        ParameterControlMode::Manual,
        ParameterControlSpec::Manual,
    );
    let slot = key(&engine, member, expression);
    write(
        &mut engine,
        preset,
        vec![(
            slot,
            PresetEntry::local(PresetParameterState {
                value: ParamValue::Float(8.0),
                enabled: None,
                control: PresetParameterControl::Expression("100 * time()".into()),
            }),
        )],
    );

    engine
        .recall_preset(preset, PresetRecallMode::Timed, PresetRecallScope::All)
        .unwrap();
    let mut previous = None;
    for (fraction, expression_value) in [(0.15625, 25.0), (0.5, 50.0)] {
        engine.run_tick(Duration::from_millis(250)).unwrap();
        assert_eq!(
            live_value(&engine, expression),
            ParamValue::Float(expression_value * fraction)
        );
        let parameter = engine
            .nodes
            .get(oscillator)
            .unwrap()
            .as_any()
            .downcast_ref::<Parameter>()
            .unwrap();
        let sample = parameter.controller_value().as_float().unwrap();
        assert_eq!(parameter.value, ParamValue::Float(0.0));
        assert_eq!(parameter.get().as_float().unwrap(), sample * fraction);
        if let Some(previous) = previous {
            assert_ne!(sample, previous);
        } else {
            assert_ne!(sample, 0.0);
        }
        previous = Some(sample);
    }
    let parameter = engine
        .nodes
        .get(expression)
        .unwrap()
        .as_any()
        .downcast_ref::<Parameter>()
        .unwrap();
    assert_eq!(parameter.value, ParamValue::Float(8.0));
}

#[test]
fn preflight_samples_live_values_and_applies_selected_branch_timing() {
    let Document {
        mut engine,
        group,
        member,
        presets,
        ..
    } = document();
    let members = child(&engine, group, "Members");
    let discrete_member = add(&mut engine, members, PRESET_MEMBER_TYPE, "Discrete");
    let numeric = live_parameter(&mut engine, "Numeric");
    let discrete = live_bool(&mut engine);
    bind(&mut engine, member, numeric);
    bind(&mut engine, discrete_member, discrete);
    let numeric_key = key(&engine, member, numeric);
    let discrete_key = key(&engine, discrete_member, discrete);
    let parent = add(&mut engine, presets, PRESET_TYPE, "Parent");
    let preset = add(&mut engine, parent, PRESET_TYPE, "Child");
    write(
        &mut engine,
        parent,
        vec![
            (numeric_key.clone(), local(12)),
            (discrete_key, PresetEntry::local(ParamValue::Bool(true))),
        ],
    );
    set(&mut engine, numeric, ParamValue::Int(5));
    let transition = child(&engine, group, "Transition");
    let duration = child(&engine, transition, "Duration");
    set(&mut engine, duration, ParamValue::Float(4.0));

    let timed = engine
        .prepare_preset_recall(preset, PresetRecallMode::Timed, PresetRecallScope::All)
        .unwrap();
    assert_eq!(timed.transition.duration, Duration::from_secs(4));
    assert_eq!(
        timed
            .parameters
            .iter()
            .find(|item| item.node == numeric)
            .unwrap()
            .timing,
        PresetRecallTiming::Interpolate
    );
    assert_eq!(
        timed
            .parameters
            .iter()
            .find(|item| item.node == discrete)
            .unwrap()
            .timing,
        PresetRecallTiming::Start
    );

    engine
        .set_preset_member_option(
            member,
            Some(preset),
            PresetMemberOption::RecallMode,
            Some(ParamValue::Enum("percentage".into())),
        )
        .unwrap();
    engine
        .set_preset_member_option(
            member,
            Some(preset),
            PresetMemberOption::RecallPercentage,
            Some(ParamValue::Float(25.0)),
        )
        .unwrap();
    let history = engine.undo_len();
    let targets = [numeric_key.target.clone()];
    let scoped = engine
        .prepare_preset_recall(preset, PresetRecallMode::Timed, PresetRecallScope::Targets(&targets))
        .unwrap();
    assert_eq!(scoped.parameters.len(), 1);
    let parameter = &scoped.parameters[0];
    assert_eq!(parameter.start, ParamValue::Int(5));
    assert_eq!(parameter.destination.value, ParamValue::Int(12));
    assert_eq!(parameter.origin.preset, uuid(&engine, parent));
    assert_eq!(parameter.timing, PresetRecallTiming::At(0.25));
    assert_eq!(scoped.parameter_values, [(numeric, ParamValue::Int(12))]);
    assert_eq!(engine.undo_len(), history);
    assert_eq!(
        engine
            .nodes
            .get(numeric)
            .unwrap()
            .engine_param_snapshot()
            .unwrap()
            .value,
        ParamValue::Int(5)
    );

    let immediate = engine
        .prepare_preset_recall(
            preset,
            PresetRecallMode::Immediate,
            PresetRecallScope::Member(numeric_key.member),
        )
        .unwrap();
    assert_eq!(immediate.transition.duration, Duration::ZERO);
    assert_eq!(immediate.parameters[0].timing, PresetRecallTiming::Start);
    engine
        .set_preset_member_option(
            member,
            Some(preset),
            PresetMemberOption::RecallMode,
            Some(ParamValue::Enum("disabled".into())),
        )
        .unwrap();
    let disabled = engine
        .prepare_preset_recall(
            preset,
            PresetRecallMode::Immediate,
            PresetRecallScope::Member(numeric_key.member),
        )
        .unwrap();
    assert!(disabled.parameters.is_empty());
}

#[test]
fn preflight_warns_for_missing_sources_and_rejects_present_incompatible_state() {
    let Document {
        mut engine,
        group,
        member,
        presets,
        ..
    } = document();
    let members = child(&engine, group, "Members");
    let lost_member = add(&mut engine, members, PRESET_MEMBER_TYPE, "Unavailable");
    let numeric = live_parameter(&mut engine, "Present");
    let lost = live_parameter(&mut engine, "Unavailable");
    bind(&mut engine, member, numeric);
    bind(&mut engine, lost_member, lost);
    let live_key = key(&engine, member, numeric);
    let lost_key = key(&engine, lost_member, lost);
    let preset = add(&mut engine, presets, PRESET_TYPE, "State");
    let missing_controller = NodeUuid(uuid::Uuid::from_u128(42));
    let proxy = PresetParameterState {
        value: ParamValue::Int(4),
        enabled: None,
        control: PresetParameterControl::Proxy(NodeReference::new(missing_controller)),
    };
    write(
        &mut engine,
        preset,
        vec![
            (live_key.clone(), PresetEntry::local(proxy)),
            (lost_key.clone(), local(7)),
        ],
    );
    engine.edits.push(Edit::RemoveNode { node: lost });
    engine.apply_edits().unwrap();

    let plan = engine
        .prepare_preset_recall(preset, PresetRecallMode::Immediate, PresetRecallScope::All)
        .unwrap();
    assert_eq!(plan.parameters.len(), 1);
    assert_eq!(plan.warnings.len(), 2);
    assert_eq!(plan.warnings[0].target, lost_key.target);
    assert_eq!(
        plan.warnings[0].kind,
        PresetRecallWarningKind::Unresolved(PresetUnresolvedReason::MissingSource(lost_key.target.node))
    );
    assert_eq!(
        plan.warnings[1].kind,
        PresetRecallWarningKind::MissingControllerSource(missing_controller)
    );

    write(
        &mut engine,
        preset,
        vec![(live_key, PresetEntry::local(ParamValue::Bool(true)))],
    );
    let history = engine.undo_len();
    let error = engine
        .prepare_preset_recall(preset, PresetRecallMode::Immediate, PresetRecallScope::All)
        .err()
        .unwrap();
    assert!(error.contains("incompatible with its target"));
    assert_eq!(engine.undo_len(), history);
}

#[derive(Clone, Copy)]
enum Schedule {
    Ordered,
    Missing,
    Cycle,
    Duplicate,
    Later,
    InvalidElapsed,
    RejectAuthored,
}

struct NativeProvider {
    schedule: Schedule,
    authored_target: Option<NodeId>,
    calls: Arc<AtomicUsize>,
}

impl PresetProvider for NativeProvider {
    fn declare(&self, _: PresetContext<'_>) -> Result<PresetDeclaration, String> {
        Ok(PresetDeclaration::default())
    }

    fn capture(&self, _: PresetContext<'_>) -> Result<Vec<PresetCapture>, String> {
        Ok(Vec::new())
    }

    fn prepare(&self, _: PresetContext<'_>, resolved: &PresetCapture) -> Result<Option<PresetPreparation>, String> {
        let key = |name| PresetActionKey {
            target: resolved.target.clone(),
            name,
        };
        let action = |name, time, after| {
            let calls = self.calls.clone();
            PresetAction {
                key: key(name),
                after,
                time,
                execute: Box::new(move |_, _| {
                    calls.fetch_add(1, Ordering::SeqCst);
                }),
            }
        };
        use PresetActionTime::*;
        let timed = match self.schedule {
            Schedule::Ordered | Schedule::RejectAuthored => vec![
                action("complete".into(), Complete, vec![key("at".into())]),
                action("second".into(), Start, vec![key("first".into())]),
                action("first".into(), Start, vec![]),
                action("at".into(), At(0.25), vec![key("during".into())]),
                action("during".into(), During, vec![key("second".into())]),
                action("interrupted".into(), Interrupted, vec![key("second".into())]),
            ],
            Schedule::Missing => vec![action("start".into(), Start, vec![key("unknown".into())])],
            Schedule::Cycle => vec![
                action("one".into(), Start, vec![key("two".into())]),
                action("two".into(), Start, vec![key("one".into())]),
            ],
            Schedule::Duplicate => vec![
                action("start".into(), Start, vec![]),
                action("start".into(), Start, vec![]),
            ],
            Schedule::Later => vec![
                action("start".into(), Start, vec![key("complete".into())]),
                action("complete".into(), Complete, vec![]),
            ],
            Schedule::InvalidElapsed => vec![action("at".into(), At(f64::NAN), vec![])],
        };
        let mut authored: Vec<_> = self
            .authored_target
            .map(|node| Edit::SetParam {
                node,
                value: ParamValue::Int(99),
                behaviour: ParameterEventBehaviour::Append,
            })
            .into_iter()
            .collect();
        if matches!(self.schedule, Schedule::RejectAuthored) {
            let node = self.authored_target.expect("fixture supplies the authored node");
            authored.push(Edit::CallNodeMutation {
                node,
                needs_tree_snapshot: false,
                callback: Box::new(|_, _| Err("provider rejected recall".into())),
            });
        }
        Ok(Some(PresetPreparation::Actions { authored, timed }))
    }
}

#[test]
fn direct_recall_commits_enabled_state_and_expression_in_one_undo_step() {
    let Document {
        mut engine,
        member,
        presets,
        ..
    } = document();
    let mut node = Parameter::new("Controlled", ParamValue::Int(-1), ParameterChangeCheck::ValueChange);
    node.node_data_mut().meta.can_be_disabled = true;
    let id = node.node_data().meta.uuid;
    engine.add_node(node.into(), None);
    engine.apply_edits().unwrap();
    let parameter = engine.node_id_by_uuid(id).unwrap();
    bind(&mut engine, member, parameter);
    let slot = key(&engine, member, parameter);
    let preset = add(&mut engine, presets, PRESET_TYPE, "Controller");
    let state = |expression: &str| {
        PresetEntry::local(PresetParameterState {
            value: ParamValue::Int(7),
            enabled: Some(false),
            control: PresetParameterControl::Expression(expression.into()),
        })
    };
    write(&mut engine, preset, vec![(slot.clone(), state("2 +"))]);
    let history = engine.undo_len();
    let error = engine
        .recall_preset_immediately(preset, PresetRecallScope::All)
        .unwrap_err();
    assert!(error.contains("invalid preset expression"));
    assert_eq!(engine.undo_len(), history);
    assert_eq!(live_value(&engine, parameter), ParamValue::Int(-1));

    write(&mut engine, preset, vec![(slot, state("2 + 5"))]);
    let history = engine.undo_len();
    let report = engine
        .recall_preset_immediately(preset, PresetRecallScope::All)
        .unwrap();
    assert_eq!(report.parameters, 1);
    assert_eq!(engine.undo_len(), history + 1);
    let assert_destination = |engine: &Engine<TestNode>| {
        let node = engine.nodes.get(parameter).unwrap();
        assert_eq!(live_value(engine, parameter), ParamValue::Int(7));
        assert!(!node.node_data().meta.enabled);
        assert_eq!(
            node.engine_param_control_state().unwrap().mode,
            ParameterControlMode::Expression
        );
        let source = declared(engine, parameter, PARAMETER_EXPRESSION_SOURCE_DECL_ID);
        assert_eq!(live_value(engine, source), ParamValue::Str("2 + 5".into()));
    };
    assert_destination(&engine);
    assert!(engine.undo().unwrap());
    let node = engine.nodes.get(parameter).unwrap();
    assert!(node.node_data().meta.enabled);
    assert_eq!(
        node.engine_param_control_state().unwrap().mode,
        ParameterControlMode::Manual
    );
    assert_eq!(live_value(&engine, parameter), ParamValue::Int(-1));
    assert!(engine.redo().unwrap());
    assert_destination(&engine);
}

#[test]
fn direct_recall_rebuilds_an_animation_curve_and_its_nested_proxy() {
    let Document {
        mut engine,
        member,
        presets,
        ..
    } = document();
    let make_float = |engine: &mut Engine<TestNode>, label: &str, value| {
        let parameter = Parameter::new(label, ParamValue::Float(value), ParameterChangeCheck::ValueChange);
        let id = parameter.node_data().meta.uuid;
        engine.add_node(parameter.into(), None);
        engine.apply_edits().unwrap();
        engine.node_id_by_uuid(id).unwrap()
    };
    let target = make_float(&mut engine, "Animated", 2.0);
    let source = make_float(&mut engine, "Frequency", 4.0);
    let source_uuid = uuid(&engine, source);
    bind(&mut engine, member, target);
    configure_control(
        &mut engine,
        target,
        ParameterControlMode::Animation,
        ParameterControlSpec::Animation,
    );
    let animation = declared(&engine, target, PARAMETER_ANIMATION_CONTROL_DECL_ID);
    let curve_waveform = declared(&engine, animation, PARAMETER_ANIMATION_WAVEFORM_DECL_ID);
    set(&mut engine, curve_waveform, ParamValue::Enum("curve".into()));
    engine.run_tick(Duration::from_millis(1)).unwrap();
    let curve = declared(&engine, animation, PARAMETER_ANIMATION_CURVE_DECL_ID);
    let first_key = super::super::super::tree::children(&engine, curve)
        .find(|child| child.get_type() == PARAMETER_ANIMATION_KEY_NODE_TYPE)
        .unwrap()
        .id();
    let key_id = uuid(&engine, first_key);
    let key_value = declared(&engine, first_key, PARAMETER_ANIMATION_KEY_VALUE_DECL_ID);
    set(&mut engine, key_value, ParamValue::Float(0.25));
    let easing = declared(&engine, first_key, PARAMETER_ANIMATION_EASING_DECL_ID);
    let easing_kind = declared(&engine, easing, PARAMETER_ANIMATION_EASING_KIND_DECL_ID);
    set(&mut engine, easing_kind, ParamValue::Enum("bezier".into()));
    engine.run_tick(Duration::from_millis(1)).unwrap();

    let frequency = declared(&engine, animation, PARAMETER_ANIMATION_FREQUENCY_DECL_ID);
    configure_control(
        &mut engine,
        frequency,
        ParameterControlMode::Proxy,
        ParameterControlSpec::Proxy,
    );
    let reference = declared(&engine, frequency, PARAMETER_CONTROL_REFERENCE_DECL_ID);
    set(
        &mut engine,
        reference,
        ParamValue::Reference(NodeReference::new(source_uuid)),
    );
    let preset = add(&mut engine, presets, PRESET_TYPE, "Animation");
    engine
        .capture_preset(preset, crate::presets::PresetCaptureMode::IncludeAll)
        .unwrap();
    configure_control(
        &mut engine,
        target,
        ParameterControlMode::Manual,
        ParameterControlSpec::Manual,
    );
    set(&mut engine, target, ParamValue::Float(-1.0));
    let history = engine.undo_len();

    engine
        .recall_preset_immediately(preset, PresetRecallScope::All)
        .unwrap();
    assert_eq!(engine.undo_len(), history + 1);
    let assert_destination = |engine: &Engine<TestNode>| {
        let target = engine.nodes.get(target).unwrap();
        assert_eq!(
            target.engine_param_control_state().unwrap().mode,
            ParameterControlMode::Animation
        );
        let animation = declared(engine, target.id(), PARAMETER_ANIMATION_CONTROL_DECL_ID);
        let frequency = declared(engine, animation, PARAMETER_ANIMATION_FREQUENCY_DECL_ID);
        assert_eq!(
            engine
                .nodes
                .get(frequency)
                .unwrap()
                .engine_param_control_state()
                .unwrap()
                .mode,
            ParameterControlMode::Proxy
        );
        let reference = declared(engine, frequency, PARAMETER_CONTROL_REFERENCE_DECL_ID);
        assert_eq!(
            live_value(engine, reference),
            ParamValue::Reference(NodeReference::new(source_uuid))
        );
        let key = engine.node_id_by_uuid(key_id).unwrap();
        let value = declared(engine, key, PARAMETER_ANIMATION_KEY_VALUE_DECL_ID);
        assert_eq!(live_value(engine, value), ParamValue::Float(0.25));
        let easing = declared(engine, key, PARAMETER_ANIMATION_EASING_DECL_ID);
        let kind = declared(engine, easing, PARAMETER_ANIMATION_EASING_KIND_DECL_ID);
        assert_eq!(live_value(engine, kind), ParamValue::Enum("bezier".into()));
    };
    assert_destination(&engine);
    assert!(engine.undo().unwrap());
    assert_eq!(
        engine
            .nodes
            .get(target)
            .unwrap()
            .engine_param_control_state()
            .unwrap()
            .mode,
        ParameterControlMode::Manual
    );
    assert_eq!(live_value(&engine, target), ParamValue::Float(-1.0));
    assert!(engine.node_id_by_uuid(key_id).is_none());
    assert!(engine.redo().unwrap());
    assert_destination(&engine);
}

#[test]
fn direct_recall_restores_an_intentionally_empty_color_gradient() {
    let Document {
        mut engine,
        member,
        presets,
        ..
    } = document();
    let parameter = Parameter::new(
        "Color",
        ParamValue::Color(0.1, 0.2, 0.3, 1.0),
        ParameterChangeCheck::ValueChange,
    );
    let id = parameter.node_data().meta.uuid;
    engine.add_node(parameter.into(), None);
    engine.apply_edits().unwrap();
    let target = engine.node_id_by_uuid(id).unwrap();
    bind(&mut engine, member, target);
    configure_control(
        &mut engine,
        target,
        ParameterControlMode::Animation,
        ParameterControlSpec::Animation,
    );
    let animation = declared(&engine, target, PARAMETER_ANIMATION_CONTROL_DECL_ID);
    let gradient = declared(&engine, animation, crate::node::GRADIENT_DECL_ID);
    let stops: Vec<_> = super::super::super::tree::children(&engine, gradient)
        .map(Node::id)
        .collect();
    assert!(!stops.is_empty());
    for node in stops {
        engine.edits.push(Edit::RemoveNode { node });
    }
    engine.apply_edits().unwrap();
    let preset = add(&mut engine, presets, PRESET_TYPE, "Empty gradient");
    engine
        .capture_preset(preset, crate::presets::PresetCaptureMode::IncludeAll)
        .unwrap();
    configure_control(
        &mut engine,
        target,
        ParameterControlMode::Manual,
        ParameterControlSpec::Manual,
    );
    engine
        .recall_preset_immediately(preset, PresetRecallScope::All)
        .unwrap();

    let check_gradient = |engine: &Engine<TestNode>| {
        let animation = declared(engine, target, PARAMETER_ANIMATION_CONTROL_DECL_ID);
        let gradient = declared(engine, animation, crate::node::GRADIENT_DECL_ID);
        assert_eq!(super::super::super::tree::children(engine, gradient).count(), 0);
    };
    check_gradient(&engine);
    assert!(engine.undo().unwrap());
    assert!(engine.redo().unwrap());
    check_gradient(&engine);
}

#[test]
fn provider_effects_wait_for_the_whole_transaction_and_remain_out_of_history() {
    let Document {
        mut engine,
        member,
        presets,
        ..
    } = document();
    let source = live_folder(&mut engine, "Provider source");
    let parameter = live_parameter(&mut engine, "Changed by provider");
    bind(&mut engine, member, source);
    let slot = key(&engine, member, source);
    let preset = add(&mut engine, presets, PRESET_TYPE, "Provider recalls");
    write(&mut engine, preset, vec![(slot, local(1))]);
    let calls = Arc::new(AtomicUsize::new(0));
    let register = |engine: &mut Engine<TestNode>, schedule| {
        engine.register_preset_provider(
            "folder",
            Arc::new(NativeProvider {
                schedule,
                authored_target: Some(parameter),
                calls: calls.clone(),
            }),
        );
    };
    let history = engine.undo_len();
    register(&mut engine, Schedule::RejectAuthored);
    assert!(
        engine
            .recall_preset_immediately(preset, PresetRecallScope::All)
            .unwrap_err()
            .contains("provider rejected recall")
    );
    assert_eq!(live_value(&engine, parameter), ParamValue::Int(0));
    assert_eq!(engine.undo_len(), history);
    assert_eq!(calls.load(Ordering::SeqCst), 0);

    register(&mut engine, Schedule::Ordered);
    let result = engine.apply_atomic_edit_operation(|engine| {
        engine
            .recall_preset_immediately(preset, PresetRecallScope::All)
            .unwrap();
        assert_eq!(live_value(engine, parameter), ParamValue::Int(99));
        assert_eq!(calls.load(Ordering::SeqCst), 0);
        Err::<(), _>(EngineEditError::NodeNotFound {
            edit_index: 0,
            operation: "test rollback",
            node: NodeId(0),
        })
    });
    assert!(result.is_err());
    assert_eq!(live_value(&engine, parameter), ParamValue::Int(0));
    assert_eq!(engine.undo_len(), history);
    assert_eq!(calls.load(Ordering::SeqCst), 0);

    engine
        .apply_atomic_edit_operation(|engine| -> Result<(), EngineEditError> {
            engine
                .recall_preset_immediately(preset, PresetRecallScope::All)
                .unwrap();
            assert_eq!(calls.load(Ordering::SeqCst), 0);
            Ok(())
        })
        .unwrap();
    assert_eq!(live_value(&engine, parameter), ParamValue::Int(99));
    assert_eq!(engine.undo_len(), history + 1);
    assert_eq!(calls.load(Ordering::SeqCst), 5);
    assert!(engine.undo().unwrap());
    assert!(engine.redo().unwrap());
    assert_eq!(calls.load(Ordering::SeqCst), 5);
}

#[test]
fn preflight_validates_the_complete_action_schedule_without_running_handlers() {
    let Document {
        mut engine,
        member,
        presets,
        ..
    } = document();
    let source = live_folder(&mut engine, "Native");
    bind(&mut engine, member, source);
    let slot = key(&engine, member, source);
    let preset = add(&mut engine, presets, PRESET_TYPE, "Actions");
    write(&mut engine, preset, vec![(slot, local(1))]);
    let calls = Arc::new(AtomicUsize::new(0));
    engine.register_preset_provider(
        "folder",
        Arc::new(NativeProvider {
            schedule: Schedule::Ordered,
            authored_target: None,
            calls: calls.clone(),
        }),
    );
    let inspect = |engine: &Engine<TestNode>| {
        engine.prepare_preset_recall(preset, PresetRecallMode::Immediate, PresetRecallScope::All)
    };
    let plan = inspect(&engine).unwrap();
    assert_eq!(
        plan.actions
            .iter()
            .map(|action| action.key.name.as_ref())
            .collect::<Vec<_>>(),
        ["first", "second", "during", "at", "complete", "interrupted"]
    );
    for (schedule, message) in [
        (Schedule::Missing, "absent"),
        (Schedule::Cycle, "cycle"),
        (Schedule::Duplicate, "duplicate"),
        (Schedule::Later, "later"),
        (Schedule::InvalidElapsed, "invalid elapsed fraction"),
    ] {
        engine.register_preset_provider(
            "folder",
            Arc::new(NativeProvider {
                schedule,
                authored_target: None,
                calls: calls.clone(),
            }),
        );
        assert!(inspect(&engine).err().unwrap().contains(message));
    }
    assert_eq!(calls.load(Ordering::SeqCst), 0);
}

#[test]
fn timed_provider_actions_cross_thresholds_and_cancel_superseded_completion() {
    let Document {
        mut engine,
        group,
        member,
        presets,
        ..
    } = document();
    let source = live_folder(&mut engine, "Timed provider");
    bind(&mut engine, member, source);
    duration(&mut engine, group, 1.0);
    let slot = key(&engine, member, source);
    let preset = add(&mut engine, presets, PRESET_TYPE, "Actions");
    write(&mut engine, preset, vec![(slot, local(1))]);
    let calls = Arc::new(AtomicUsize::new(0));
    engine.register_preset_provider(
        "folder",
        Arc::new(NativeProvider {
            schedule: Schedule::Ordered,
            authored_target: None,
            calls: calls.clone(),
        }),
    );

    engine
        .recall_preset(preset, PresetRecallMode::Timed, PresetRecallScope::All)
        .unwrap();
    assert_eq!(calls.load(Ordering::SeqCst), 2);
    engine.run_tick(Duration::from_millis(700)).unwrap();
    assert_eq!(calls.load(Ordering::SeqCst), 4);
    engine
        .recall_preset_immediately(preset, PresetRecallScope::All)
        .unwrap();
    assert_eq!(calls.load(Ordering::SeqCst), 10);
    engine.run_tick(Duration::from_secs(2)).unwrap();
    assert_eq!(calls.load(Ordering::SeqCst), 10);
}

#[test]
fn timed_provider_actions_retire_after_manual_edits_removal_or_undo() {
    for interruption in 0..3 {
        let Document {
            mut engine,
            group,
            member,
            presets,
            ..
        } = document();
        let source = live_folder(&mut engine, "Source");
        let target = live_parameter(&mut engine, "Controlled by provider");
        let authored = live_parameter(&mut engine, "Ancillary state");
        bind(&mut engine, member, source);
        duration(&mut engine, group, 1.0);
        let slot = key(&engine, member, target);
        let preset = add(&mut engine, presets, PRESET_TYPE, "Actions");
        write(&mut engine, preset, vec![(slot, local(1))]);
        let calls = Arc::new(AtomicUsize::new(0));
        engine.register_preset_provider(
            "folder",
            Arc::new(NativeProvider {
                schedule: Schedule::Ordered,
                authored_target: Some(authored),
                calls: calls.clone(),
            }),
        );
        engine
            .recall_preset(preset, PresetRecallMode::Timed, PresetRecallScope::All)
            .unwrap();
        assert_eq!(calls.load(Ordering::SeqCst), 2);

        match interruption {
            0 => set(&mut engine, target, ParamValue::Int(5)),
            1 => {
                engine.edits.push(Edit::RemoveNode { node: target });
                engine.apply_edits().unwrap();
            }
            _ => {
                assert!(engine.undo().unwrap());
                assert_eq!(live_value(&engine, authored), ParamValue::Int(0));
            }
        }
        engine.run_tick(Duration::from_secs(2)).unwrap();
        assert_eq!(calls.load(Ordering::SeqCst), 3);
    }
}

#[test]
fn preflight_rejects_distinct_targets_that_write_the_same_parameter() {
    let Document {
        mut engine,
        member,
        group,
        presets,
        ..
    } = document();
    let members = child(&engine, group, "Members");
    let native = add(&mut engine, members, PRESET_MEMBER_TYPE, "Native");
    let source = live_folder(&mut engine, "Provider source");
    let parameter = live_parameter(&mut engine, "Number");
    bind(&mut engine, member, parameter);
    bind(&mut engine, native, source);
    let direct = key(&engine, member, parameter);
    let aggregate = key(&engine, native, source);
    let preset = add(&mut engine, presets, PRESET_TYPE, "Conflicting state");
    write(&mut engine, preset, vec![(direct, local(4)), (aggregate, local(6))]);
    let calls = Arc::new(AtomicUsize::new(0));
    engine.register_preset_provider(
        "folder",
        Arc::new(NativeProvider {
            schedule: Schedule::Ordered,
            authored_target: Some(parameter),
            calls: calls.clone(),
        }),
    );
    let error = engine
        .prepare_preset_recall(preset, PresetRecallMode::Immediate, PresetRecallScope::All)
        .err()
        .unwrap();
    assert!(error.contains("conflicts with"));
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    assert_eq!(
        engine
            .nodes
            .get(parameter)
            .unwrap()
            .engine_param_snapshot()
            .unwrap()
            .value,
        ParamValue::Int(0)
    );
}
