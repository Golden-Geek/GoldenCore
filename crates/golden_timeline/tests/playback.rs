use golden_time::MonotonicTime;
use golden_timeline::{Advance, Block, BlockLayer, Cue, CueAction, SeekPhase, SeekPolicy, Sequence, Transport};
use uuid::Uuid;

fn at(nanos: u64) -> MonotonicTime {
    MonotonicTime::from_nanos(nanos)
}
fn id(n: u128) -> Uuid {
    Uuid::from_u128(n)
}
fn cue(n: u128, time: u64, action: CueAction) -> Cue {
    Cue {
        id: id(n),
        time,
        action,
    }
}
fn count(step: &Advance, position: u64) -> u128 {
    step.runs
        .iter()
        .map(|run| run.spans.iter().filter(|s| s.crosses(position)).count() as u128 * u128::from(run.repetitions))
        .sum()
}

#[test]
fn delayed_tick_preserves_loop_phase_and_every_boundary() {
    let score = Sequence::new(10, true, vec![]).unwrap();
    let mut transport = Transport::default();
    transport.play(at(500), &score);
    let step = transport.advance(at(1_000_000_503), &score).unwrap();
    assert_eq!(transport.position(), 3);
    assert_eq!(count(&step, 0), 100_000_001);
    assert_eq!(count(&step, 3), 100_000_001);
    assert_eq!(count(&step, 10), 100_000_000);
    assert!(step.runs.len() <= 3);
    assert_eq!(count(&transport.advance(at(1_000_000_503), &score).unwrap(), 3), 0);
}

#[test]
fn fractional_video_frames_keep_phase_against_audio_sample_clock() {
    use golden_time::{RationalRate, Rounding};
    let fps = RationalRate::new(30_000, 1001).unwrap();
    let audio_rate = RationalRate::new(48_000, 1).unwrap();
    let period = fps.duration_for(5, Rounding::Ceil).unwrap().as_nanos() as u64;
    let score = Sequence::new(period, true, vec![]).unwrap();
    let mut t = Transport::default();
    t.play(at(0), &score);
    for callback in 1..=12_000 {
        let elapsed = audio_rate
            .duration_for(callback * 256, Rounding::Floor)
            .unwrap()
            .as_nanos() as u64;
        t.advance(at(elapsed), &score).unwrap();
        assert_eq!(t.position(), elapsed % period);
    }
}

#[test]
fn jumps_consume_elapsed_time_skip_the_gap_and_keep_events() {
    let score = Sequence::new(
        100,
        false,
        vec![cue(1, 10, CueAction::Marker), cue(2, 20, CueAction::Jump(id(1)))],
    )
    .unwrap();
    let mut t = Transport::default();
    t.play(at(0), &score);
    let step = t.advance(at(45), &score).unwrap();
    assert_eq!(t.position(), 15);
    assert_eq!((count(&step, 10), count(&step, 20), count(&step, 21)), (4, 3, 0));
}

#[test]
fn pause_seek_resume_and_clock_regression() {
    let score = Sequence::new(20, false, vec![cue(1, 5, CueAction::Pause)]).unwrap();
    let mut t = Transport::default();
    t.play(at(0), &score);
    assert_eq!(count(&t.advance(at(16), &score).unwrap(), 5), 1);
    assert_eq!(t.position(), 5);
    assert!(!t.is_playing());
    t.seek(5, at(21), &score);
    t.play(at(21), &score);
    assert!(t.advance(at(20), &score).is_err());
    assert_eq!(count(&t.advance(at(26), &score).unwrap(), 5), 0);
    assert_eq!(t.position(), 10);
    assert_eq!(score.previous_cue(10).unwrap().id, id(1));
    assert!(score.next_cue(5).is_none());
}

#[test]
fn zero_time_cycles_pause_and_missing_destinations_pass_through() {
    let score = Sequence::new(
        20,
        true,
        vec![cue(1, 0, CueAction::Jump(id(2))), cue(2, 12, CueAction::Jump(id(1)))],
    )
    .unwrap();
    let mut t = Transport::default();
    t.play(at(0), &score);
    assert!(t.advance(at(5), &score).unwrap().cue_cycle);
    assert!(!t.is_playing());
    let score = Sequence::new(20, false, vec![cue(1, 0, CueAction::Jump(id(3)))]).unwrap();
    t.stop();
    t.play(at(0), &score);
    t.advance(at(25), &score).unwrap();
    assert_eq!(t.position(), 20);
    assert!(!t.is_playing());
}

fn block(n: u128, start: u64, length: u64) -> Block {
    Block {
        id: id(n),
        start,
        length,
        source_offset: 100 * n as u64,
        fade_in: 0,
        fade_out: 0,
    }
}

#[test]
fn three_way_overlap_has_independent_positions_and_normalized_mix() {
    let layer = BlockLayer::new(vec![block(1, 0, 20), block(2, 10, 20), block(3, 14, 20)]).unwrap();
    let mut active = Vec::new();
    layer.sample(16, &mut active);
    assert_eq!(
        active.iter().map(|x| x.source_time).collect::<Vec<_>>(),
        [116, 206, 302]
    );
    assert_eq!(active[2].weight, 2.0 / 16.0);
    assert_eq!(active[1].weight, 0.6 * (1.0 - active[2].weight));
    assert!((active.iter().map(|b| b.weight).sum::<f64>() - 1.0).abs() < 1e-12);
    layer.sample(20, &mut active);
    assert_eq!(active.len(), 2);
}

#[test]
fn automatic_crossfade_suppresses_only_covered_edge() {
    let mut a = block(1, 0, 20);
    a.fade_in = 5;
    a.fade_out = 8;
    let b = block(2, 12, 30);
    let mut samples = Vec::new();
    let layer = BlockLayer::new(vec![a, b]).unwrap();
    layer.sample(2, &mut samples);
    assert_eq!(samples[0].opacity, 0.4);
    layer.sample(16, &mut samples);
    assert_eq!((samples[0].opacity, samples[1].opacity), (1.0, 0.5));
    BlockLayer::new(vec![a]).unwrap().sample(16, &mut samples);
    assert_eq!(samples[0].opacity, 0.5);
}

#[test]
fn layer_seek_policy_distinguishes_drag_commit_and_playback() {
    assert!(SeekPolicy::Live.applies(SeekPhase::Drag));
    assert!(!SeekPolicy::OnCommit.applies(SeekPhase::Drag));
    assert!(SeekPolicy::OnCommit.applies(SeekPhase::Commit));
    assert!(!SeekPolicy::OnPlayback.applies(SeekPhase::Commit));
    assert!(SeekPolicy::OnPlayback.applies(SeekPhase::Playback));
}

#[test]
fn presentation_samples_follow_authored_cues_without_advancing_the_document() {
    for score in [
        Sequence::new(220_000, true, vec![]).unwrap(),
        Sequence::new(220_000, false, vec![]).unwrap(),
        Sequence::new(
            220_000,
            true,
            vec![
                cue(1, 16_000, CueAction::Marker),
                cue(2, 95_000, CueAction::Jump(id(1))),
            ],
        )
        .unwrap(),
        Sequence::new(220_000, true, vec![cue(1, 110_000, CueAction::Pause)]).unwrap(),
        Sequence::new(220_000, true, vec![cue(1, 0, CueAction::Pause)]).unwrap(),
    ] {
        let mut document = Transport::default();
        document.play(at(101), &score);
        let mut audio = document.clone();
        let mut events = document.clone();
        for sample in 0..1200 {
            let present = at(101 + sample * 1_000_000_000 / 48_000);
            events.advance(present, &score).unwrap();
            assert_eq!(audio.sample_at(present, &score).unwrap(), events.position());
            assert_eq!(audio.is_playing(), events.is_playing());
        }
        assert_eq!(document.position(), 0);
        assert!(document.is_playing());
    }
}
