//! Fixed-size interpolation evaluated from the render worker's shared monotonic observation.
use crate::Opacity;
use golden_time::{TimeError, TimeSnapshot};
use std::{fmt, sync::Arc, time::Duration};

/// Shared, immutable sampler for a prepared normalized curve.
#[derive(Clone)]
pub struct PreparedOpacityCurve(Arc<dyn Fn(f64) -> f64 + Send + Sync>);

impl PreparedOpacityCurve {
    /// Accepts an allocation-free sampler that can run on audio and render threads.
    pub fn new(sample: impl Fn(f64) -> f64 + Send + Sync + 'static) -> Self {
        Self(Arc::new(sample))
    }

    /// Evaluates a checked progress from normalized elapsed time.
    pub fn sample(&self, elapsed: f64) -> f64 {
        if elapsed.is_nan() || elapsed <= 0.0 {
            return 0.0;
        }
        if elapsed >= 1.0 {
            return 1.0;
        }
        let progress = (self.0)(elapsed);
        if progress.is_finite() {
            progress.clamp(0.0, 1.0)
        } else {
            elapsed
        }
    }
}

impl fmt::Debug for PreparedOpacityCurve {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.debug_struct("PreparedOpacityCurve").finish_non_exhaustive()
    }
}

/// Shape of a normalized interpolation interval.
#[derive(Clone, Debug)]
pub enum InterpolationCurve {
    /// Constant change per unit of elapsed time.
    Linear,
    /// Cubic interpolation with zero endpoint derivatives.
    SmoothStep,
    /// A prepared curve evaluated at normalized monotonic elapsed time.
    Custom(PreparedOpacityCurve),
}

/// Immutable, checked opacity factor. Evaluation allocates nothing and never advances a clock.
#[derive(Clone, Debug)]
pub struct OpacityEnvelope {
    anchor: TimeSnapshot,
    duration: Duration,
    from: Opacity,
    to: Opacity,
    curve: InterpolationCurve,
}
impl OpacityEnvelope {
    /// Constructs an interval, rejecting a deadline outside the authority's coordinate range.
    pub fn new(
        anchor: TimeSnapshot,
        duration: Duration,
        from: Opacity,
        to: Opacity,
        curve: InterpolationCurve,
    ) -> Result<Self, TimeError> {
        anchor.monotonic().checked_add(duration)?;
        Ok(Self {
            anchor,
            duration,
            from,
            to,
            curve,
        })
    }
    /// Evaluates the clamped interval. Replacing the monotonic authority settles to the target;
    /// show-position/rate discontinuities within that same authority do not restart the fade.
    pub fn sample(&self, now: TimeSnapshot) -> Opacity {
        if self.finished(now) {
            return self.to;
        }
        let elapsed = now
            .monotonic()
            .as_nanos()
            .saturating_sub(self.anchor.monotonic().as_nanos());
        let t = elapsed as f64 / self.duration.as_nanos() as f64;
        let t = match &self.curve {
            InterpolationCurve::Linear => t,
            InterpolationCurve::SmoothStep => t * t * (3.0 - 2.0 * t),
            InterpolationCurve::Custom(curve) => curve.sample(t),
        };
        let value = f64::from(self.from.get()) + (f64::from(self.to.get()) - f64::from(self.from.get())) * t;
        Opacity::new((value as f32).clamp(0.0, 1.0)).expect("checked opacity interpolation")
    }
    /// Whether the target is reached, including zero duration or authority replacement.
    pub fn finished(&self, now: TimeSnapshot) -> bool {
        !self.anchor.epoch().same_authority(now.epoch())
            || self.duration.is_zero()
            || now
                .monotonic()
                .as_nanos()
                .saturating_sub(self.anchor.monotonic().as_nanos()) as u128
                >= self.duration.as_nanos()
    }
    /// Exact target factor, useful when pruning completed inputs outside the frame loop.
    pub fn target(&self) -> Opacity {
        self.to
    }
}
