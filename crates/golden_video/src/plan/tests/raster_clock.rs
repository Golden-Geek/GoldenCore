use super::RasterClock;
use golden_time::{Clock, MonotonicTime, PlaybackRate, RationalRate, Rounding, ShowPosition, TimeAuthority, TimeError};

struct Fixed;
impl Clock for Fixed {
    fn now(&self) -> Result<MonotonicTime, TimeError> {
        Ok(MonotonicTime::from_nanos(1_234_567))
    }
}

#[test]
fn raster_cameras_and_intermediate_targets_keep_phase_even_after_a_late_start() {
    let now = TimeAuthority::new(Fixed, ShowPosition::from_nanos(0), PlaybackRate::NORMAL)
        .unwrap()
        .sample()
        .unwrap();
    let origin = now.monotonic();
    for denominator in [1000, 1001] {
        let show = RationalRate::new(60_000, denominator).unwrap();
        let rate = RationalRate::new(30_000, denominator).unwrap();
        let views = [(); 4].map(|_| RasterClock::new(rate));
        for n in 3..1204 {
            let time = now
                .at_monotonic(
                    origin
                        .checked_add(show.duration_for(n, Rounding::Ceil).unwrap())
                        .unwrap(),
                )
                .unwrap();
            for view in &views {
                assert_eq!(view.due(time, origin), n == 3 || n % 2 == 0);
                assert!(!view.due(time, origin), "presentation retries reuse the same pixels");
            }
        }
        let after_gap = now
            .at_monotonic(origin.checked_add(std::time::Duration::from_secs(1800)).unwrap())
            .unwrap();
        assert!(views[0].due(after_gap, origin));
        assert!(!views[0].due(after_gap, origin));
    }
}

#[test]
fn new_authorities_seeks_and_replaced_plans_draw_immediately_while_paused() {
    let mut authority = TimeAuthority::new(Fixed, ShowPosition::from_nanos(0), PlaybackRate::PAUSED).unwrap();
    let now = authority.sample().unwrap();
    let origin = now.monotonic();
    let rate = RationalRate::new(30, 1).unwrap();
    let camera = RasterClock::new(rate);
    assert!(camera.due(now, origin));
    assert!(!camera.due(now, origin));
    let seek = authority
        .discontinuity(ShowPosition::from_nanos(123456), PlaybackRate::PAUSED)
        .unwrap();
    assert!(camera.due(seek, origin));
    assert!(!camera.due(seek, origin));
    assert!(RasterClock::new(rate).due(seek, origin));
    let other = TimeAuthority::new(Fixed, ShowPosition::from_nanos(0), PlaybackRate::PAUSED)
        .unwrap()
        .sample()
        .unwrap();
    assert!(camera.due(other, origin));
    assert!(camera.due(other, MonotonicTime::default()));
}
