use std::{
    collections::{BTreeMap, BTreeSet},
    time::Duration,
};

use crate::{ContentDigest, LocalId, MAX_REGISTRATIONS};

use super::{
    MAX_NATIVE_FRAME_BYTES, NativeAccept, NativeCredit, NativeFeature, NativeHello, NativeHelperFrame, NativeHostFrame,
    NativeIdentity, NativeRoute, NativeRouteKey, NativeVersion, NativeVersionRange,
    stream::{
        D3D11_STREAM_MINOR, MIN_STREAM_CONTROL_BYTES, NATIVE_D3D11_STREAM_FEATURE, NATIVE_SHARED_STREAM_FEATURE,
        STREAM_MINOR,
    },
};

pub const NATIVE_PROTOCOL: NativeVersionRange = NativeVersionRange {
    major: 1,
    min_minor: 0,
    max_minor: D3D11_STREAM_MINOR,
};
pub const NATIVE_HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(5);
// Both peers must be able to carry lifecycle frames with full-width decimal IDs.
pub(super) const MIN_SESSION_FRAME_BYTES: u32 = 128;
const MAX_CREDIT: NativeCredit = NativeCredit {
    frames: 64,
    bytes: 2 * 1024 * 1024,
};

#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub enum NativeHandshakeError {
    #[error("native helper handshake expired")]
    Timeout,
    #[error("unexpected frame during native helper handshake")]
    UnexpectedFrame,
    #[error("incompatible native helper protocol version")]
    Version,
    #[error("invalid or duplicate native helper capabilities")]
    Declaration,
    #[error("required native transport feature {0} is unavailable")]
    Feature(LocalId),
    #[error("native helper lacks a compatible approved route")]
    Route,
    #[error("native helper frame or credit limits are invalid")]
    Limits,
}

/// A policy assembled from the selected package, live grants and host budgets.
/// The wire peer can advertise capabilities but only the host assigns routes.
#[derive(Clone, Debug)]
pub struct NativeHostPolicy {
    pub features: Vec<NativeFeature>,
    pub routes: Vec<NativeRoute>,
    pub max_frame_bytes: u32,
    pub to_host_credit: NativeCredit,
    pub to_helper_credit: NativeCredit,
}

/// One pending handshake for a host-owned native helper identity.
pub struct NativeHostHandshake {
    identity: NativeIdentity,
    policy: NativeHostPolicy,
}

impl NativeHostHandshake {
    pub fn new(identity: NativeIdentity, policy: NativeHostPolicy) -> Result<Self, NativeHandshakeError> {
        validate_limits(
            policy.max_frame_bytes,
            &[policy.to_host_credit, policy.to_helper_credit],
        )?;
        features(&policy.features)?;
        routes(&policy.routes)?;
        Ok(Self { identity, policy })
    }

    /// Consumes the pending handshake. The transport owner measures elapsed monotonic time
    /// from launch and retains or retires the underlying endpoint.
    pub fn admit(self, frame: NativeHelperFrame, elapsed: Duration) -> Result<NativeAccept, NativeHandshakeError> {
        within_deadline(elapsed)?;
        let NativeHelperFrame::Hello { offer } = frame else {
            return Err(NativeHandshakeError::UnexpectedFrame);
        };
        let protocol = negotiate(offer.protocol)?;
        validate_limits(offer.max_frame_bytes, &[offer.receive_credit])?;
        let offered_features = features(&offer.features)?;
        let host_features = features(&self.policy.features)?;
        let max_frame_bytes = self.policy.max_frame_bytes.min(offer.max_frame_bytes);
        for (&id, &required) in &host_features {
            if required && (!offered_features.contains_key(id) || !feature_fits(id, protocol, max_frame_bytes)) {
                return Err(NativeHandshakeError::Feature(id.clone()));
            }
        }
        let mut accepted_features = Vec::new();
        for (id, required) in offered_features {
            if host_features.contains_key(id) && feature_fits(id, protocol, max_frame_bytes) {
                accepted_features.push(id.clone());
            } else if required {
                return Err(NativeHandshakeError::Feature(id.clone()));
            }
        }
        let offered_routes = routes(&offer.routes)?;
        check_routes(&self.policy.routes, &offered_routes)?;
        let to_helper_credit = NativeCredit {
            frames: self.policy.to_helper_credit.frames.min(offer.receive_credit.frames),
            bytes: self.policy.to_helper_credit.bytes.min(offer.receive_credit.bytes),
        };
        Ok(NativeAccept {
            protocol,
            identity: self.identity,
            features: accepted_features,
            routes: self.policy.routes,
            max_frame_bytes,
            to_host_credit: self.policy.to_host_credit,
            to_helper_credit,
        })
    }
}

impl NativeHello {
    /// Verifies the host's acceptance against the helper's original offer.
    pub fn verify_accept(
        &self,
        frame: NativeHostFrame,
        elapsed: Duration,
    ) -> Result<NativeAccept, NativeHandshakeError> {
        within_deadline(elapsed)?;
        let NativeHostFrame::Accept { session } = frame else {
            return Err(NativeHandshakeError::UnexpectedFrame);
        };
        let supported = negotiate(self.protocol)?;
        if session.protocol.major != supported.major
            || !(self.protocol.min_minor..=supported.minor).contains(&session.protocol.minor)
        {
            return Err(NativeHandshakeError::Version);
        }
        validate_limits(self.max_frame_bytes, &[self.receive_credit])?;
        validate_limits(
            session.max_frame_bytes,
            &[session.to_host_credit, session.to_helper_credit],
        )?;
        if session.max_frame_bytes > self.max_frame_bytes
            || session.to_helper_credit.frames > self.receive_credit.frames
            || session.to_helper_credit.bytes > self.receive_credit.bytes
        {
            return Err(NativeHandshakeError::Limits);
        }
        validate_count(session.features.len())?;
        let offered_features = features(&self.features)?;
        let accepted: BTreeSet<_> = session.features.iter().collect();
        if accepted.len() != session.features.len()
            || accepted.iter().any(|id| {
                !offered_features.contains_key(*id) || !feature_fits(id, session.protocol, session.max_frame_bytes)
            })
        {
            return Err(NativeHandshakeError::Declaration);
        }
        for (id, required) in offered_features {
            if required && !accepted.contains(id) {
                return Err(NativeHandshakeError::Feature(id.clone()));
            }
        }
        routes(&session.routes)?;
        check_routes(&session.routes, &routes(&self.routes)?)?;
        Ok(session)
    }
}

pub(super) fn feature_fits(id: &LocalId, protocol: NativeVersion, max_frame_bytes: u32) -> bool {
    let minor = match id.as_str() {
        NATIVE_SHARED_STREAM_FEATURE => STREAM_MINOR,
        NATIVE_D3D11_STREAM_FEATURE => D3D11_STREAM_MINOR,
        _ => return true,
    };
    protocol.minor >= minor && max_frame_bytes >= MIN_STREAM_CONTROL_BYTES
}

fn within_deadline(elapsed: Duration) -> Result<(), NativeHandshakeError> {
    (elapsed < NATIVE_HANDSHAKE_TIMEOUT)
        .then_some(())
        .ok_or(NativeHandshakeError::Timeout)
}

fn negotiate(other: NativeVersionRange) -> Result<NativeVersion, NativeHandshakeError> {
    let min = NATIVE_PROTOCOL.min_minor.max(other.min_minor);
    let max = NATIVE_PROTOCOL.max_minor.min(other.max_minor);
    if other.major != NATIVE_PROTOCOL.major || min > max {
        return Err(NativeHandshakeError::Version);
    }
    Ok(NativeVersion {
        major: other.major,
        minor: max,
    })
}

pub(super) fn validate_limits(frame_bytes: u32, credits: &[NativeCredit]) -> Result<(), NativeHandshakeError> {
    if !(MIN_SESSION_FRAME_BYTES..=MAX_NATIVE_FRAME_BYTES).contains(&frame_bytes)
        || credits.iter().any(|window| {
            !(1..=MAX_CREDIT.frames).contains(&window.frames) || !(1..=MAX_CREDIT.bytes).contains(&window.bytes)
        })
        || credits.iter().map(|window| u32::from(window.frames)).sum::<u32>() > u32::from(MAX_CREDIT.frames)
        || credits.iter().map(|window| u64::from(window.bytes)).sum::<u64>() > u64::from(MAX_CREDIT.bytes)
    {
        return Err(NativeHandshakeError::Limits);
    }
    Ok(())
}

fn validate_count(count: usize) -> Result<(), NativeHandshakeError> {
    (count <= MAX_REGISTRATIONS)
        .then_some(())
        .ok_or(NativeHandshakeError::Declaration)
}

fn features(offers: &[NativeFeature]) -> Result<BTreeMap<&LocalId, bool>, NativeHandshakeError> {
    validate_count(offers.len())?;
    let map: BTreeMap<_, _> = offers.iter().map(|offer| (&offer.id, offer.required)).collect();
    if map.len() != offers.len() {
        return Err(NativeHandshakeError::Declaration);
    }
    Ok(map)
}

fn routes(offers: &[NativeRoute]) -> Result<BTreeMap<&NativeRouteKey, ContentDigest>, NativeHandshakeError> {
    validate_count(offers.len())?;
    let map: BTreeMap<_, _> = offers.iter().map(|route| (&route.key, route.schema_digest)).collect();
    if map.len() != offers.len() {
        return Err(NativeHandshakeError::Declaration);
    }
    Ok(map)
}

fn check_routes(
    accepted: &[NativeRoute],
    offered: &BTreeMap<&NativeRouteKey, ContentDigest>,
) -> Result<(), NativeHandshakeError> {
    if accepted
        .iter()
        .any(|route| offered.get(&route.key) != Some(&route.schema_digest))
    {
        return Err(NativeHandshakeError::Route);
    }
    Ok(())
}
