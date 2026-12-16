#![cfg(feature = "audio-extensions")]

use std::{
    io::Write,
    sync::Arc,
    thread,
    time::{Duration, Instant},
};

use golden_audio::{
    AudioChannelId, AudioCommand, AudioConfiguration, AudioEngineBuilder, AudioEvent, AudioRouteId, ConfigGeneration,
    GainDb, PlayFileRequest, PlaybackId, PlaybackRoute, PreparedGainTrim, VirtualOutputChannel, VirtualOutputTapReader,
    acknowledged_plan_exchange, virtual_output_tap,
};
use golden_core::{
    app::{ProjectLifecycle, create_new_project_engine},
    application::ProductionRuntime,
    extensions::{
        ArchiveLimits, ChoiceRequest, ChoiceStatus, ContractResult, DiagnosticCode, ExecutionClass, ExtensionChange,
        ModuleExtensions, PackageArtifact, PackageSelection, PackageStore, describe_host, prepare_master_gain_trim,
        register_audio_extensions,
    },
    ui_sync::UiProjectFileSpec,
};
use serde_json::json;

golden_core::define_node_enum!(
    enum AudioApp {}
);
impl ProjectLifecycle for AudioApp {
    fn register_extension_modules(modules: &mut ModuleExtensions<'_>) -> ContractResult<()> {
        register_audio_extensions(modules)
    }
}

golden_core::define_node_enum!(
    enum CoreOnly {}
);
impl ProjectLifecycle for CoreOnly {}

fn stage(runtime: &ProductionRuntime<AudioApp>, version: &str, gain_db: f32) -> PackageSelection {
    let manifest = serde_json::from_value(json!({
        "format":"golden.package/1", "sdkAbi":1, "id":"studio.gain", "name":"Gain", "version":version,
        "requires":[{"id":"golden.audio.master-gain","major":1}],
        "contributes":[{
            "id":"trim", "contract":"golden.audio.master-gain", "major":1, "kind":"provide", "execution":"audio",
            "data":{"gainDb":gain_db}
        }]
    }))
    .unwrap();
    let artifact = PackageArtifact::pack(manifest, Default::default(), ArchiveLimits::default()).unwrap();
    runtime.extensions().stage(artifact.archive_bytes().to_vec()).unwrap()
}

#[test]
fn omitted_audio_module_has_neither_class_nor_gain_contract() {
    let host = describe_host::<CoreOnly>().unwrap();
    let key = "golden.audio.master-gain@1".parse().unwrap();
    assert!(!host.classes.contains(&ExecutionClass::Audio));
    assert!(host.contracts.iter().all(|contract| contract.descriptor.key != key));
    let runtime = ProductionRuntime::new(
        create_new_project_engine::<CoreOnly>().unwrap(),
        UiProjectFileSpec::default(),
    )
    .unwrap();
    assert!(prepare_master_gain_trim(&runtime.extension_registry(), ChoiceRequest::Selected(None)).is_err());
}

#[test]
fn selected_audio_gain_reaches_managed_output_and_revocation_restores_the_native_gain() {
    let profile = tempfile::tempdir().unwrap();
    let runtime = ProductionRuntime::with_extension_store(
        create_new_project_engine::<AudioApp>().unwrap(),
        UiProjectFileSpec::default(),
        Some(PackageStore::open(profile.path(), ArchiveLimits::default()).unwrap()),
    )
    .unwrap();
    let manager = runtime.extensions();
    let selected_id = "studio.gain:trim".parse().unwrap();
    let unity_id = "golden.audio:unity".parse().unwrap();
    let request = ChoiceRequest::Selected(Some(&selected_id));
    let default = prepare_master_gain_trim(&runtime.extension_registry(), ChoiceRequest::Selected(None)).unwrap();
    assert_eq!(default.choice.status, ChoiceStatus::Default);
    assert_eq!(default.choice.effective.as_ref(), Some(&unity_id));

    let builder = AudioEngineBuilder::default();
    let (writer, mut tap) = virtual_output_tap(&builder.config, &builder.limits, 8).unwrap();
    tap.set_enabled(true);
    let (mut publisher, slot) = acknowledged_plan_exchange(Box::new(PreparedGainTrim::UNITY));
    let mut audio = builder
        .with_virtual_output_tap(writer)
        .with_master_gain_trim(slot)
        .build()
        .unwrap();
    let events = audio.take_event_receiver().unwrap();
    let base_gain = GainDb::new(-6.0).unwrap();
    let mut routes = AudioConfiguration::empty();
    routes.master_gain = base_gain;
    let output = AudioChannelId::new();
    routes.virtual_outputs.push(VirtualOutputChannel {
        id: output,
        label: "Witness".into(),
        gain: GainDb::UNITY,
    });
    routes.playback_patch.push(PlaybackRoute {
        id: AudioRouteId::new(),
        source_channel: 0,
        destination: output,
        gain: GainDb::UNITY,
    });
    let generation = ConfigGeneration::INITIAL.next();
    audio
        .control()
        .submit(AudioCommand::ApplyConfiguration {
            generation,
            config: Arc::new(routes),
        })
        .unwrap();
    publisher.publish(Box::new(default.trim)).unwrap();
    let file = constant_wave();
    audio
        .control()
        .submit(AudioCommand::PlayFile(PlayFileRequest::new(
            file.path(),
            PlaybackId::new("witness").unwrap(),
        )))
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        let event = events
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .unwrap();
        match event {
            Some(AudioEvent::PlaybackStarted(_)) => break,
            Some(AudioEvent::PlaybackFailed(failure)) => panic!("witness playback failed: {failure:?}"),
            None => panic!("witness playback did not start"),
            _ => {}
        }
    }
    let base = 0.25 * base_gain.to_linear();
    wait_for_level(&mut tap, generation, base, Instant::now());

    let selected = stage(&runtime, "1.0.0", -12.0);
    manager.apply(ExtensionChange::Enable { selection: selected }).unwrap();
    let control = prepare_master_gain_trim(&runtime.extension_registry(), request).unwrap();
    assert_eq!(control.choice.status, ChoiceStatus::Selected);
    assert_eq!(control.choice.effective.as_ref(), Some(&selected_id));
    publisher.publish(Box::new(control.trim)).unwrap();
    let reduced = base * GainDb::new(-12.0).unwrap().to_linear();
    wait_for_level(&mut tap, generation, reduced, Instant::now());

    let epoch = runtime.extension_registry().epoch();
    let invalid = stage(&runtime, "1.0.1", 25.0);
    let invalid_result = manager
        .apply(ExtensionChange::Update { selection: invalid })
        .unwrap_err();
    assert_eq!(
        invalid_result.code,
        DiagnosticCode::InvalidPayload,
        "{invalid_result:?}"
    );
    assert_eq!(runtime.extension_registry().epoch(), epoch);
    wait_for_level(&mut tap, generation, reduced, Instant::now());

    let silent = stage(&runtime, "1.0.2", GainDb::SILENCE_DB);
    let package = silent.package.clone();
    manager.apply(ExtensionChange::Update { selection: silent }).unwrap();
    let control = prepare_master_gain_trim(&runtime.extension_registry(), request).unwrap();
    publisher.publish(Box::new(control.trim)).unwrap();
    wait_for_level(&mut tap, generation, 0.0, Instant::now());

    manager.apply(ExtensionChange::Disable { package }).unwrap();
    let fallback = prepare_master_gain_trim(&runtime.extension_registry(), request).unwrap();
    assert_eq!(fallback.choice.status, ChoiceStatus::Fallback);
    assert_eq!(fallback.choice.effective.as_ref(), Some(&unity_id));
    assert!(prepare_master_gain_trim(&runtime.extension_registry(), ChoiceRequest::Keyed(&selected_id)).is_err());
    // The renderer still holds the silent trim. Revocation alone must restore the signal.
    wait_for_level(&mut tap, generation, base, Instant::now());
    audio.shutdown().unwrap();
}

fn wait_for_level(tap: &mut VirtualOutputTapReader, generation: ConfigGeneration, gain: f32, since: Instant) {
    let deadline = since + Duration::from_secs(3);
    let mut consecutive = 0;
    let mut last_block = None;
    while consecutive < 3 {
        assert!(
            Instant::now() < deadline,
            "managed output never settled at {gain}, last block {last_block:?}"
        );
        tap.drain(8, |block| {
            last_block = Some((block.generation, block.samples[0]));
            if block.generation == generation.get() && block.starts_at >= since {
                if block.samples.iter().all(|sample| (*sample - gain).abs() < 0.00001) {
                    consecutive += 1;
                } else if consecutive < 3 {
                    consecutive = 0;
                }
            }
        });
        thread::sleep(Duration::from_millis(2));
    }
}

fn constant_wave() -> tempfile::NamedTempFile {
    const SAMPLE_RATE: u32 = 48_000;
    const DATA_BYTES: u32 = SAMPLE_RATE * 12 * 4;
    let mut file = tempfile::Builder::new().suffix(".wav").tempfile().unwrap();
    let wave = file.as_file_mut();
    wave.write_all(b"RIFF").unwrap();
    wave.write_all(&(36 + DATA_BYTES).to_le_bytes()).unwrap();
    wave.write_all(b"WAVEfmt \x10\0\0\0\x01\0\x02\0").unwrap();
    wave.write_all(&SAMPLE_RATE.to_le_bytes()).unwrap();
    wave.write_all(&(SAMPLE_RATE * 4).to_le_bytes()).unwrap();
    wave.write_all(b"\x04\0\x10\0data").unwrap();
    wave.write_all(&DATA_BYTES.to_le_bytes()).unwrap();
    let mut tone = Vec::with_capacity(DATA_BYTES as usize);
    for _ in 0..DATA_BYTES / 2 {
        tone.extend(8192_i16.to_le_bytes());
    }
    wave.write_all(&tone).unwrap();
    wave.flush().unwrap();
    file
}
