//! Qualification of the preset clock and project codec through Golden's public engine API.
use std::sync::Arc;
use std::time::{Duration, Instant};

#[path = "preset_scale/qualification.rs"]
mod qualification;

use golden_engine::{
    app::{ProjectLifecycle, from_sparse_project_json, to_sparse_project_json_pretty},
    define_node_enum,
    edit::Edit,
    engine::Engine,
    node::{CurveKeyNode, Folder, Node, NodeId, NodeMetaPatch, NodeUuid},
    parameter::{NodeReference, ParamValue, Parameter, ParameterChangeCheck, ParameterEventBehaviour},
    presets::{
        PRESET_GROUP_TYPE, PRESET_MEMBER_TYPE, PRESET_TYPE, ParameterPresetProvider, PresetCapture, PresetContext,
        PresetDeclaration, PresetEntry, PresetMemberOption, PresetNode, PresetPreparation, PresetProvider,
        PresetRecallMode, PresetRecallScope, PresetStateKey, PresetTarget, edit_states,
    },
};

define_node_enum!(
    enum ScaleNode {}
);
impl ProjectLifecycle for ScaleNode {
    fn presets_enabled() -> bool {
        true
    }
}

struct Document {
    engine: Engine<ScaleNode>,
    group: NodeId,
    member: NodeId,
    presets: NodeId,
}

fn document() -> Document {
    let mut engine = Engine::<ScaleNode>::new(Folder::new("Root").into());
    let manager = PresetNode::manager();
    let manager_uuid = manager.node_data().meta.uuid;
    engine.add_node(manager.into(), None);
    engine.apply_edits().unwrap();
    let manager = engine.node_id_by_uuid(manager_uuid).unwrap();
    let group = add(&mut engine, manager, PRESET_GROUP_TYPE, "Show");
    let members = child(&engine, group, "Members");
    let presets = child(&engine, group, "Presets");
    let member = add(&mut engine, members, PRESET_MEMBER_TYPE, "Fixture");
    Document {
        engine,
        group,
        member,
        presets,
    }
}

fn add(engine: &mut Engine<ScaleNode>, parent: NodeId, kind: &str, label: &str) -> NodeId {
    engine
        .queue_catalog_create(parent, kind, Some(label.into()), None)
        .unwrap();
    engine.apply_edits().unwrap();
    child(engine, parent, label)
}

fn child(engine: &Engine<ScaleNode>, parent: NodeId, label: &str) -> NodeId {
    let mut cursor = engine.nodes.get(parent).unwrap().node_data().first_child;
    while let Some(id) = cursor {
        let data = engine.nodes.get(id).unwrap().node_data();
        if data.meta.label == label {
            return id;
        }
        cursor = data.next_sibling;
    }
    panic!("missing child {label}");
}

fn uuid(engine: &Engine<ScaleNode>, node: NodeId) -> NodeUuid {
    engine.nodes.get(node).unwrap().node_data().meta.uuid
}

fn set_reference(engine: &mut Engine<ScaleNode>, node: NodeId, target: NodeUuid) {
    engine.edits.push(Edit::SetParam {
        node,
        value: ParamValue::Reference(NodeReference::new(target)),
        behaviour: ParameterEventBehaviour::Coalesce,
    });
}

#[test]
fn nonmonotone_curve_eases_values_while_percentage_uses_elapsed_time() {
    let Document {
        mut engine,
        group,
        member,
        presets,
    } = document();
    let members = child(&engine, group, "Members");
    let switch_member = add(&mut engine, members, PRESET_MEMBER_TYPE, "Switch");
    let mix = Parameter::new("Mix", ParamValue::Float(0.0), ParameterChangeCheck::ValueChange);
    let mix_uuid = mix.node_data().meta.uuid;
    let switch = Parameter::new("Switch", ParamValue::Bool(false), ParameterChangeCheck::ValueChange);
    let switch_uuid = switch.node_data().meta.uuid;
    engine.add_node(mix.into(), None);
    engine.add_node(switch.into(), None);
    engine.apply_edits().unwrap();
    for (member, source) in [(member, mix_uuid), (switch_member, switch_uuid)] {
        let reference = child(&engine, member, "Source");
        set_reference(&mut engine, reference, source);
    }

    let transition = child(&engine, group, "Transition");
    let curve = child(&engine, transition, "Interpolation Curve");
    engine.edits.push(Edit::SetParam {
        node: child(&engine, transition, "Duration"),
        value: ParamValue::Float(1.0),
        behaviour: ParameterEventBehaviour::Append,
    });
    engine.edits.push(Edit::PatchMeta {
        node: curve,
        patch: NodeMetaPatch {
            enabled: Some(true),
            ..Default::default()
        },
    });
    for (position, value) in [(0.25, 1.0), (0.5, 0.25)] {
        engine.edits.push(Edit::AddUserItem {
            node: Box::new(CurveKeyNode::new_with_values(position, value)),
            parent: curve,
            prev_sibling: None,
        });
    }
    engine.apply_edits().unwrap();
    engine
        .set_preset_member_option(
            switch_member,
            None,
            PresetMemberOption::RecallMode,
            Some(ParamValue::Enum("percentage".into())),
        )
        .unwrap();
    engine
        .set_preset_member_option(
            switch_member,
            None,
            PresetMemberOption::RecallPercentage,
            Some(ParamValue::Float(50.0)),
        )
        .unwrap();
    let preset = add(&mut engine, presets, PRESET_TYPE, "Nonmonotone");
    let entries = [
        (uuid(&engine, member), mix_uuid, ParamValue::Float(1.0)),
        (uuid(&engine, switch_member), switch_uuid, ParamValue::Bool(true)),
    ];
    engine.edits.push(edit_states(preset, move |states| {
        for (member, node, value) in entries {
            states.insert(
                PresetStateKey {
                    member,
                    target: PresetTarget { node, aspect: None },
                },
                PresetEntry::local(value),
            )?;
        }
        Ok(())
    }));
    engine.apply_edits().unwrap();
    engine
        .recall_preset(preset, PresetRecallMode::Timed, PresetRecallScope::All)
        .unwrap();

    let read = |engine: &Engine<ScaleNode>, uuid| {
        let node = engine.node_id_by_uuid(uuid).unwrap();
        engine.nodes.get(node).unwrap().engine_param_snapshot().unwrap().value
    };
    engine.run_tick(Duration::from_millis(250)).unwrap();
    assert_eq!(read(&engine, mix_uuid), ParamValue::Float(1.0));
    assert_eq!(read(&engine, switch_uuid), ParamValue::Bool(false));
    engine.run_tick(Duration::from_millis(250)).unwrap();
    assert_eq!(read(&engine, mix_uuid), ParamValue::Float(0.25));
    assert_eq!(read(&engine, switch_uuid), ParamValue::Bool(true));
}

const TARGET_COUNT: usize = 10_000;
const PRESET_COUNT: usize = 100;

struct ScaleFixture {
    engine: Engine<ScaleNode>,
    targets: Arc<Vec<NodeUuid>>,
    ids: Vec<NodeUuid>,
    member: NodeUuid,
    group: NodeId,
    setup: Duration,
    build: Duration,
}

fn scale_fixture() -> ScaleFixture {
    let Document {
        mut engine,
        group,
        member,
        presets,
        ..
    } = document();
    let setup_start = Instant::now();
    let source = child(&engine, member, "Source");
    let member = uuid(&engine, member);
    let target_folder = Folder::new("Fixture Targets");
    let target_folder_uuid = target_folder.node_data().meta.uuid;
    engine.add_node(target_folder.into(), None);
    engine.apply_edits().unwrap();
    let target_folder = engine.node_id_by_uuid(target_folder_uuid).unwrap();
    set_reference(&mut engine, source, target_folder_uuid);
    engine.apply_edits().unwrap();

    let labels: Vec<_> = (1..=PRESET_COUNT).map(|index| format!("Scene {index}")).collect();
    for label in &labels {
        engine
            .queue_catalog_create(presets, PRESET_TYPE, Some(label.clone()), None)
            .unwrap();
    }
    engine.apply_edits().unwrap();
    let preset_nodes: Vec<_> = labels.iter().map(|label| child(&engine, presets, label)).collect();
    let mut targets = Vec::with_capacity(TARGET_COUNT);
    for index in 0..TARGET_COUNT {
        let mut parameter = Parameter::new(
            &format!("Target {}", index + 1),
            ParamValue::Float(0.0),
            ParameterChangeCheck::ValueChange,
        );
        let target = NodeUuid(uuid::Uuid::from_u128((1 << 64) | index as u128));
        parameter.node_data_mut().meta.uuid = target;
        targets.push(target);
        engine.add_node(parameter.into(), Some(target_folder));
    }
    engine.apply_edits().unwrap();
    let targets = std::sync::Arc::new(targets);
    let ids: Vec<_> = preset_nodes.iter().map(|&node| uuid(&engine, node)).collect();
    let setup = setup_start.elapsed();
    let start = Instant::now();
    for (preset_index, node) in preset_nodes.into_iter().enumerate() {
        let targets = targets.clone();
        engine.edits.push(edit_states(node, move |states| {
            for (target_index, &target) in targets.iter().enumerate() {
                let key = PresetStateKey {
                    member,
                    target: PresetTarget {
                        node: target,
                        aspect: None,
                    },
                };
                states.insert(
                    key,
                    PresetEntry::local(ParamValue::Float(value(preset_index, target_index))),
                )?;
            }
            Ok(())
        }));
        engine.apply_edits().unwrap();
    }
    let build = start.elapsed();

    ScaleFixture {
        engine,
        targets,
        ids,
        member,
        group,
        setup,
        build,
    }
}

fn value(preset_index: usize, target_index: usize) -> f64 {
    (preset_index * TARGET_COUNT + target_index) as f64 / 256.0
}

struct FixtureProvider;

impl PresetProvider for FixtureProvider {
    fn declare(&self, _: PresetContext<'_>) -> Result<PresetDeclaration, String> {
        Ok(PresetDeclaration::default())
    }

    fn capture(&self, context: PresetContext<'_>) -> Result<Vec<PresetCapture>, String> {
        let mut captures = Vec::new();
        for child in context.children(context.source().id()) {
            if let Some(context) = context.for_source(child.id()) {
                captures.extend(ParameterPresetProvider.capture(context)?);
            }
        }
        Ok(captures)
    }

    fn prepare(
        &self,
        context: PresetContext<'_>,
        captured: &PresetCapture,
    ) -> Result<Option<PresetPreparation>, String> {
        let Some(target) = context
            .resolve(captured.target.node)
            .and_then(|id| context.for_source(id))
        else {
            return Ok(None);
        };
        ParameterPresetProvider.prepare(target, captured)
    }
}

#[test]
#[ignore = "optimized 10,000-target preset clock benchmark"]
fn ten_thousand_targets_at_sixty_hz() {
    const FRAMES: usize = 360;
    let ScaleFixture {
        mut engine,
        targets,
        ids,
        group,
        ..
    } = scale_fixture();
    engine.register_preset_provider("folder", Arc::new(FixtureProvider));
    let scene = engine.node_id_by_uuid(*ids.last().unwrap()).unwrap();
    let transition = child(&engine, group, "Transition");
    let duration = child(&engine, transition, "Duration");
    engine.edits.push(Edit::SetParam {
        node: duration,
        value: ParamValue::Float(6.0),
        behaviour: ParameterEventBehaviour::Append,
    });
    engine.apply_edits().unwrap();
    // Measure recall after the project has entered its normal runtime loop.
    engine.run_tick(Duration::ZERO).unwrap();
    let start = Instant::now();
    let report = engine
        .recall_preset(scene, PresetRecallMode::Timed, PresetRecallScope::All)
        .unwrap();
    let cold = start.elapsed();
    assert_eq!(report.parameters, TARGET_COUNT);
    assert!(report.warnings.is_empty());
    let first_resolution = engine.resolve_preset(scene).unwrap();
    assert!(engine.undo().unwrap());
    assert!(Arc::ptr_eq(&first_resolution, &engine.resolve_preset(scene).unwrap()));
    let start = Instant::now();
    let report = engine
        .recall_preset(scene, PresetRecallMode::Timed, PresetRecallScope::All)
        .unwrap();
    let cached = start.elapsed();
    assert_eq!(report.parameters, TARGET_COUNT);

    let elapsed = Duration::from_nanos(16_666_667);
    let mut samples = Vec::with_capacity(FRAMES);
    for frame in 0..FRAMES {
        let tick = Instant::now();
        engine.run_tick(elapsed).unwrap();
        samples.push(tick.elapsed());
        if frame + 1 == FRAMES / 2 {
            for (index, target) in targets.iter().enumerate() {
                let node = engine.node_id_by_uuid(*target).unwrap();
                let live = engine.nodes.get(node).unwrap().engine_param_snapshot().unwrap().value;
                let sample = live.as_float().unwrap();
                assert!((sample - value(PRESET_COUNT - 1, index) / 2.0).abs() < 0.001);
            }
        }
    }
    for (index, target) in targets.iter().enumerate() {
        let node = engine.node_id_by_uuid(*target).unwrap();
        assert_eq!(
            engine.nodes.get(node).unwrap().engine_param_snapshot().unwrap().value,
            ParamValue::Float(value(PRESET_COUNT - 1, index))
        );
    }

    let missed_frames: Vec<_> = samples
        .iter()
        .enumerate()
        .filter_map(|(index, &sample)| (sample > elapsed).then_some(index + 1))
        .collect();
    samples.sort_unstable();
    let percentile = |percentage: usize| samples[(percentage * samples.len()).div_ceil(100) - 1];
    let (median, p95, p99) = (percentile(50), percentile(95), percentile(99));
    println!(
        "{TARGET_COUNT} live parameters, {} stored states, {FRAMES} ticks at a simulated 60 Hz. Cold recall {cold:?}, cached {cached:?}, median {median:?}, p95 {p95:?}, p99 {p99:?}, {} deadline misses at frames {missed_frames:?}, max {:?}",
        TARGET_COUNT * PRESET_COUNT,
        missed_frames.len(),
        samples.last().unwrap(),
    );
    assert!(p99 <= elapsed, "p99 exceeds the 60 Hz frame budget");
}

#[test]
#[ignore = "million-state project persistence measurement"]
fn million_states_through_application_save_and_reload() {
    const SAMPLES: usize = 10;
    let ScaleFixture {
        engine,
        targets,
        ids,
        member,
        setup,
        build,
        ..
    } = scale_fixture();
    let mut save = Vec::with_capacity(SAMPLES);
    let mut wire = String::new();
    for _ in 0..SAMPLES {
        drop(wire);
        let start = Instant::now();
        wire = to_sparse_project_json_pretty(&engine).unwrap();
        save.push(start.elapsed());
    }
    drop(engine);

    let mut load = Vec::with_capacity(SAMPLES);
    let mut loaded = None;
    for _ in 0..SAMPLES {
        drop(loaded.take());
        let start = Instant::now();
        loaded = Some(from_sparse_project_json::<ScaleNode>(&wire).unwrap());
        load.push(start.elapsed());
    }
    let loaded = loaded.unwrap();
    assert!(loaded.node_id_by_uuid(member).is_some());
    for target in targets.iter() {
        assert!(loaded.node_id_by_uuid(*target).is_some());
    }
    let preset_count = ids.len();
    for (preset_index, id) in ids.into_iter().enumerate() {
        let preset = loaded.node_id_by_uuid(id).unwrap();
        let states = loaded.preset_local_states(preset).unwrap();
        assert_eq!(states.len(), targets.len());
        for (target_index, (key, entry)) in states.iter().enumerate() {
            assert_eq!(key.member, member);
            assert_eq!(key.target.node, targets[target_index]);
            assert_eq!(
                *entry,
                PresetEntry::local(ParamValue::Float(value(preset_index, target_index)))
            );
        }
    }
    println!(
        "preset-codec {}",
        serde_json::json!({
            "states": targets.len() * preset_count,
            "json_bytes": wire.len(),
            "setup_ms": setup.as_secs_f64() * 1000.0,
            "write_ms": build.as_secs_f64() * 1000.0,
            "save": qualification::measurements(save),
            "load": qualification::measurements(load)
        })
    );
}
