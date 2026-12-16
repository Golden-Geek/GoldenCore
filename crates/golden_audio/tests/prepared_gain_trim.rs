use allocation_counter::measure;
use golden_audio::{
    AudioChannelId, AudioConfiguration, AudioEngineConfig, AudioRouteId, EngineLimits, GainDb, OutputPatchRoute,
    PhysicalChannelKey, PlanarBuffer, PlaybackRoute, PreparedGainTrim, RealtimePlanSlot, RealtimeScope,
    RenderCompileContext, RenderPlanCompiler, RenderProcessor, VirtualOutputChannel, acknowledged_plan_exchange,
};
use golden_io::RevisionSource;

#[test]
fn adopting_and_revoking_master_trim_allocates_and_deallocates_nothing() {
    let output_channel = AudioChannelId::new();
    let mut configuration = AudioConfiguration::empty();
    configuration.virtual_outputs.push(VirtualOutputChannel {
        id: output_channel,
        label: "Witness".into(),
        gain: GainDb::UNITY,
    });
    configuration.playback_patch.push(PlaybackRoute {
        id: AudioRouteId::new(),
        source_channel: 0,
        destination: output_channel,
        gain: GainDb::UNITY,
    });
    let physical = PhysicalChannelKey::new("offline:out:0").unwrap();
    configuration.physical_outputs.push(physical.clone());
    configuration.output_patch.push(OutputPatchRoute {
        id: AudioRouteId::new(),
        source: output_channel,
        destination: physical,
        gain: GainDb::UNITY,
    });
    let mut processor = RenderProcessor::new(
        RenderPlanCompiler::new(AudioEngineConfig::default(), EngineLimits::default())
            .compile(
                &configuration,
                &RenderCompileContext {
                    playback_source_channels: 1,
                },
            )
            .unwrap()
            .plan,
    )
    .unwrap();
    let input = PlanarBuffer::new(0, 32).unwrap();
    let mut playback = PlanarBuffer::new(1, 32).unwrap();
    playback.channel_mut(0).fill(0.25);
    let mut output = PlanarBuffer::new(1, 32).unwrap();

    let source = RevisionSource::default();
    let (mut publisher, mut slot) = acknowledged_plan_exchange(Box::new(PreparedGainTrim::UNITY));
    publisher
        .publish(Box::new(
            PreparedGainTrim::new(GainDb::SILENCE).with_generation(source.reader().guard_at(0)),
        ))
        .unwrap();
    let render =
        |slot: &mut RealtimePlanSlot<PreparedGainTrim>, processor: &mut RenderProcessor, output: &mut PlanarBuffer| {
            let allocations = measure(|| {
                let _realtime = RealtimeScope::enter();
                slot.begin_block();
                processor
                    .render_with_gain_trim(&input, &playback, output, 32, slot.active())
                    .unwrap();
            });
            assert_eq!(allocations.count_total, 0, "{allocations:?}");
            assert_eq!(allocations.count_current, 0, "{allocations:?}");
        };
    render(&mut slot, &mut processor, &mut output);
    assert!(output.channel(0).iter().all(|sample| *sample == 0.0));
    assert_eq!(publisher.reclaim_acknowledged(), 1);
    source.advance();
    render(&mut slot, &mut processor, &mut output);
    assert!(output.channel(0).iter().all(|sample| *sample == 0.25));
    slot.retire().reclaim();
}
