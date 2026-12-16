use golden_io::RevisionGuard;

use crate::{GainDb, realtime::assert_not_realtime};

/// One precomputed master trim with optional package-generation authority.
#[derive(Clone, Debug)]
pub struct PreparedGainTrim {
    linear: f32,
    owner: Option<RevisionGuard>,
}

impl PreparedGainTrim {
    /// Leaves the authored master gain and its ramp unchanged.
    pub const UNITY: Self = Self {
        linear: 1.0,
        owner: None,
    };

    /// Converts the module's validated gain to linear form on the control path.
    pub fn new(gain: GainDb) -> Self {
        assert_not_realtime("master trim preparation");
        Self {
            linear: gain.to_linear(),
            owner: None,
        }
    }

    /// Fences the trim to the live owner. The next block uses unity after revocation.
    pub fn with_generation(mut self, guard: RevisionGuard) -> Self {
        assert_not_realtime("master trim authority binding");
        self.owner = Some(guard);
        self
    }

    pub(super) fn linear(&self) -> f32 {
        if self.owner.as_ref().is_some_and(|guard| !guard.is_current()) {
            return Self::UNITY.linear;
        }
        self.linear
    }
}
