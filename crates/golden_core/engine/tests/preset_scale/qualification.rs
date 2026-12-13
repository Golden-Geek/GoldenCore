//! Wall-clock qualification through the production control actor and preview surface.
use super::*;
use golden_application::GraphEditing;
use golden_engine::{
    application::ProductionRuntime,
    ui_sync::{UiEditIntent, UiProjectFileSpec},
};
use golden_protocol::{PRESET_OPERATION_NAMESPACE, UiPresetPreviewQuery, UiPresetPreviewRequest};
use serde::Serialize;
use serde_json::{Value, json};

const FRAMES: u32 = 3600;
const PERIOD: Duration = Duration::from_nanos(16_666_667);
const REPETITIONS: usize = 30;

#[derive(Serialize)]
pub(super) struct Measurements {
    count: usize,
    median_ms: f64,
    p95_ms: f64,
    p99_ms: f64,
    max_ms: f64,
}

fn milliseconds(duration: Duration) -> f64 {
    duration.as_secs_f64() * 1000.0
}

pub(super) fn measurements(mut samples: Vec<Duration>) -> Measurements {
    samples.sort_unstable();
    let percentile = |percentage: usize| milliseconds(samples[(percentage * samples.len()).div_ceil(100) - 1]);
    Measurements {
        count: samples.len(),
        median_ms: percentile(50),
        p95_ms: percentile(95),
        p99_ms: percentile(99),
        max_ms: milliseconds(*samples.last().unwrap()),
    }
}

fn operation(runtime: &ProductionRuntime<ScaleNode>, payload: Value) -> Value {
    let result = runtime
        .apply_ui_transaction(
            UiEditIntent::InvokeAppOperation {
                namespace: PRESET_OPERATION_NAMESPACE.into(),
                operation: "edit".into(),
                payload,
            },
            None,
        )
        .unwrap()
        .acknowledgement;
    assert!(result.success, "{result:?}");
    result.result.unwrap().value
}

fn recall(runtime: &ProductionRuntime<ScaleNode>, preset: NodeUuid, mode: &str) -> Duration {
    let payload = json!({"kind":"recall","preset":preset,"mode":mode,"scope":{"kind":"all"}});
    let start = Instant::now();
    let result = operation(runtime, payload);
    let elapsed = start.elapsed();
    assert_eq!(result["parameters"], TARGET_COUNT);
    assert_eq!(result["warnings"], json!([]));
    elapsed
}

fn wait_until(instant: Instant) {
    let remaining = instant.saturating_duration_since(Instant::now());
    if let Some(sleep) = remaining.checked_sub(Duration::from_micros(750)) {
        std::thread::sleep(sleep);
    }
    while Instant::now() < instant {
        std::hint::spin_loop();
    }
}

fn check_values(runtime: &ProductionRuntime<ScaleNode>, targets: Arc<Vec<NodeUuid>>, position: f64) {
    runtime
        .capture_app(move |engine| {
            for (index, target) in targets.iter().enumerate() {
                let node = engine.node_id_by_uuid(*target).unwrap();
                let actual = engine
                    .nodes
                    .get(node)
                    .unwrap()
                    .engine_param_snapshot()
                    .unwrap()
                    .value
                    .as_float()
                    .unwrap();
                let expected = value(PRESET_COUNT - 1, index) * position;
                assert!(
                    (actual - expected).abs() < 0.001,
                    "target {index}: {actual} instead of {expected}"
                );
            }
        })
        .unwrap();
}

#[test]
#[ignore = "one-minute wall-clock preset qualification with a million stored entries"]
fn qualify_production_preset_workload() {
    let ScaleFixture {
        mut engine,
        targets,
        ids,
        group,
        setup,
        build,
        ..
    } = scale_fixture();
    engine.register_preset_provider("folder", Arc::new(FixtureProvider));
    let transition = child(&engine, group, "Transition");
    let duration = child(&engine, transition, "Duration");
    // Keep every track active for the whole measured minute.
    let transition_seconds = 61.0;
    engine.edits.push(Edit::SetParam {
        node: duration,
        value: ParamValue::Float(transition_seconds),
        behaviour: ParameterEventBehaviour::Append,
    });
    engine.apply_edits().unwrap();
    let runtime = ProductionRuntime::new(engine, UiProjectFileSpec::default()).unwrap();
    runtime.run_tick(Duration::ZERO).unwrap();
    let mut cold = Vec::new();
    let mut cached = Vec::new();
    for &scene in &ids[1..=REPETITIONS] {
        cold.push(recall(&runtime, scene, "timed"));
        runtime.apply_graph_edit(UiEditIntent::Undo).unwrap();
        cached.push(recall(&runtime, scene, "timed"));
        runtime.apply_graph_edit(UiEditIntent::Undo).unwrap();
    }

    let mut superseding = Vec::new();
    for _ in 0..REPETITIONS {
        recall(&runtime, ids[1], "timed");
        runtime.run_tick(PERIOD).unwrap();
        superseding.push(recall(&runtime, ids[2], "timed"));
        runtime.apply_graph_edit(UiEditIntent::Undo).unwrap();
        runtime.apply_graph_edit(UiEditIntent::Undo).unwrap();
    }
    check_values(&runtime, targets.clone(), 0.0);

    recall(&runtime, *ids.last().unwrap(), "timed");
    let mut work = Vec::with_capacity(FRAMES as usize);
    let mut missed = Vec::new();
    let mut work_missed = Vec::new();
    let clock = Instant::now();
    let mut previous = clock - PERIOD;
    let mut elapsed = Duration::ZERO;
    for frame in 0..FRAMES {
        let scheduled = clock + PERIOD * frame;
        wait_until(scheduled);
        let begin = Instant::now();
        let step = begin.duration_since(previous);
        elapsed += step;
        previous = begin;
        runtime.run_tick(step).unwrap();
        let end = Instant::now();
        let duration = end.duration_since(begin);
        work.push(duration);
        if end > scheduled + PERIOD {
            missed.push(frame + 1);
        }
        if duration > PERIOD {
            work_missed.push(frame + 1);
        }
        if frame + 1 == FRAMES / 2 {
            let t = elapsed.as_secs_f64() / transition_seconds;
            check_values(&runtime, targets.clone(), t * t * (3.0 - 2.0 * t));
        }
    }
    let wall_seconds = clock.elapsed().as_secs_f64();
    assert!(elapsed.as_secs_f64() < transition_seconds);
    runtime.run_tick(Duration::from_secs(2)).unwrap();
    check_values(&runtime, targets.clone(), 1.0);
    let snapshot = runtime.read_model().current_snapshot();
    let projected = snapshot
        .nodes
        .iter()
        .map(|node| (node.uuid, node))
        .collect::<std::collections::HashMap<_, _>>();
    for (index, target) in targets.iter().enumerate() {
        let golden_engine::ui_sync::UiNodeDataDto::Parameter { param } = &projected[target].data else {
            panic!("missing projected target {target:?}");
        };
        assert_eq!(param.value, ParamValue::Float(value(PRESET_COUNT - 1, index)));
    }
    drop(snapshot);

    let project_generation = runtime.read_model().current_project_generation().get();
    let history = runtime.history_state().unwrap();
    let mut previews = Vec::new();
    for index in 0..REPETITIONS {
        let target_rows = targets[index..index + 64].to_vec();
        let request = UiPresetPreviewRequest {
            project_generation,
            query: UiPresetPreviewQuery::Targets {
                preset: ids[index + 1],
                nodes: target_rows,
            },
        };
        let start = Instant::now();
        let response = runtime.preset_preview(request).unwrap();
        previews.push(start.elapsed());
        assert_eq!(response.rows.len(), 64);
        assert_eq!(response.rows[0].value, Some(ParamValue::Float(value(index + 1, index))));
    }
    assert_eq!(runtime.history_state().unwrap(), history);
    check_values(&runtime, targets, 1.0);

    let mut captures = Vec::new();
    for round in 0..REPETITIONS {
        recall(&runtime, ids[round % 2 + 1], "immediate");
        let payload = json!({"kind":"capture","preset":ids[0],"mode":{"kind":"includeAll"}});
        let start = Instant::now();
        let report = operation(&runtime, payload);
        captures.push(start.elapsed());
        assert_eq!(report["written"], TARGET_COUNT);
        assert_eq!(report["localCount"], TARGET_COUNT);
    }

    let ticks = measurements(work);
    println!(
        "preset-qualification {}",
        json!({
            "parameters": TARGET_COUNT,
            "stored_states": TARGET_COUNT * PRESET_COUNT,
            "setup_ms": milliseconds(setup),
            "write_ms": milliseconds(build),
            "scheduled_hz": 60,
            "wall_seconds": wall_seconds,
            "tick": ticks,
            "deadline_misses": missed,
            "tick_overruns": work_missed,
            "cold_recall": measurements(cold),
            "cached_recall": measurements(cached),
            "interrupt": measurements(superseding),
            "preview_64_rows": measurements(previews),
            "capture": measurements(captures)
        })
    );
    assert!(
        ticks.p99_ms <= milliseconds(PERIOD),
        "tick p99 exceeds the 60 Hz budget"
    );
    assert!(f64::from(FRAMES) / wall_seconds >= 59.9, "frequency fell below 59.9 Hz");
}
