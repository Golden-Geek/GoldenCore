use std::{fmt, num::NonZeroU32, str::FromStr};

use serde::{Deserialize, Serialize};
use ts_rs::TS;

const MAX_NAMESPACE_BYTES: usize = 120;
const MAX_CONTRACT_ID_BYTES: usize = MAX_NAMESPACE_BYTES * 2 + 1;

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct InvalidIdentity(pub(crate) &'static str);

fn is_segment(value: &str) -> bool {
    let bytes = value.as_bytes();
    bytes.len() <= 64
        && bytes.first().is_some_and(u8::is_ascii_lowercase)
        && bytes[1..]
            .iter()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || matches!(byte, b'-' | b'_'))
}

fn namespace(value: &str, max_bytes: usize, dotted: bool) -> bool {
    value.len() <= max_bytes && (!dotted || value.contains('.')) && value.split('.').all(is_segment)
}

fn is_descendant(value: &str, prefix: &str) -> bool {
    value.strip_prefix(prefix).is_some_and(|suffix| suffix.starts_with('.'))
}

macro_rules! string_identity {
    ($(#[$meta:meta])* $name:ident, $validate:expr, $message:literal) => {
        $(#[$meta])*
        #[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, TS)]
        #[serde(try_from = "String", into = "String")]
        #[ts(as = "String")]
        pub struct $name(String);

        impl $name {
            pub fn as_str(&self) -> &str { &self.0 }
        }

        impl FromStr for $name {
            type Err = InvalidIdentity;
            fn from_str(value: &str) -> Result<Self, Self::Err> {
                if ($validate)(value) { Ok(Self(value.to_owned())) } else { Err(InvalidIdentity($message)) }
            }
        }

        wire_string!($name);
    };
}

macro_rules! wire_string {
    ($name:ident) => {
        impl TryFrom<String> for $name {
            type Error = InvalidIdentity;
            fn try_from(value: String) -> Result<Self, Self::Error> {
                value.parse()
            }
        }

        impl From<$name> for String {
            fn from(value: $name) -> Self {
                value.to_string()
            }
        }
    };
}

macro_rules! display_text {
    ($($name:ident),+) => {$(
        impl fmt::Display for $name {
            fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result { out.write_str(self.as_str()) }
        }
    )+};
}

string_identity!(/// An explicitly declared namespace owner.
    Namespace, |value| namespace(value, MAX_NAMESPACE_BYTES, false), "invalid extension namespace");
string_identity!(/// A package identifier with at least two namespace segments.
    PackageId, |value| namespace(value, MAX_NAMESPACE_BYTES, true), "invalid extension package ID");
string_identity!(/// A stable declaration ID within its owner and declaration kind.
    LocalId, is_segment, "invalid extension local ID");
string_identity!(/// A contract's namespace and local path.
    ContractId, |value| namespace(value, MAX_CONTRACT_ID_BYTES, true), "invalid extension contract ID");
display_text!(Namespace, PackageId, LocalId, ContractId);

impl Namespace {
    /// Boundary-aware ownership against the declared owner.
    pub fn owns(&self, id: &ContractId) -> bool {
        is_descendant(id.as_str(), self.as_str())
    }

    pub fn contains(&self, other: &Self) -> bool {
        other == self || is_descendant(other.as_str(), self.as_str())
    }
}

impl PackageId {
    /// Packages distributed by third parties may only claim unreserved namespaces.
    pub fn check_external(&self, app: &Namespace) -> Result<(), InvalidIdentity> {
        if is_descendant(self.as_str(), "golden")
            || self.as_str() == app.as_str()
            || is_descendant(self.as_str(), app.as_str())
            || is_descendant(app.as_str(), self.as_str())
        {
            return Err(InvalidIdentity("extension package claims a reserved namespace"));
        }
        Ok(())
    }
}

impl From<PackageId> for Namespace {
    fn from(id: PackageId) -> Self {
        Self(id.0)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, TS)]
#[serde(try_from = "String", into = "String")]
#[ts(as = "String")]
pub struct ContractKey {
    id: ContractId,
    major: NonZeroU32,
}

impl ContractKey {
    pub fn new(id: ContractId, major: NonZeroU32) -> Self {
        Self { id, major }
    }
    pub fn id(&self) -> &ContractId {
        &self.id
    }
    pub fn major(&self) -> NonZeroU32 {
        self.major
    }
}

impl FromStr for ContractKey {
    type Err = InvalidIdentity;
    fn from_str(value: &str) -> Result<Self, Self::Err> {
        let error = InvalidIdentity("contract key requires an ID and a positive canonical major version");
        let (id, major) = value.split_once('@').ok_or(error)?;
        let major = decimal(major)
            .then(|| major.parse::<NonZeroU32>().ok())
            .flatten()
            .ok_or(error)?;
        Ok(Self::new(id.parse()?, major))
    }
}

impl fmt::Display for ContractKey {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(out, "{}@{}", self.id, self.major)
    }
}
wire_string!(ContractKey);

/// A namespaced declaration, such as a selected implementation or authored type.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, TS)]
#[serde(try_from = "String", into = "String")]
#[ts(as = "String")]
pub struct QualifiedId {
    owner: Namespace,
    local: LocalId,
}

impl QualifiedId {
    pub fn new(owner: Namespace, local: LocalId) -> Self {
        Self { owner, local }
    }
    pub fn owner(&self) -> &Namespace {
        &self.owner
    }
    pub fn local(&self) -> &LocalId {
        &self.local
    }
}

impl FromStr for QualifiedId {
    type Err = InvalidIdentity;
    fn from_str(value: &str) -> Result<Self, Self::Err> {
        let (owner, local) = value
            .split_once(':')
            .ok_or(InvalidIdentity("qualified ID requires owner:local"))?;
        Ok(Self::new(owner.parse()?, local.parse()?))
    }
}

impl fmt::Display for QualifiedId {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(out, "{}:{}", self.owner, self.local)
    }
}
wire_string!(QualifiedId);

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, TS)]
#[serde(try_from = "String", into = "String")]
#[ts(as = "String")]
pub struct PackageVersion(semver::Version);

impl PackageVersion {
    pub fn version(&self) -> &semver::Version {
        &self.0
    }
}

impl FromStr for PackageVersion {
    type Err = InvalidIdentity;
    fn from_str(value: &str) -> Result<Self, Self::Err> {
        if value.len() > 256 {
            return Err(InvalidIdentity("extension package version is too long"));
        }
        value
            .parse()
            .map(Self)
            .map_err(|_| InvalidIdentity("extension package version must be SemVer"))
    }
}

impl fmt::Display for PackageVersion {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(out)
    }
}
wire_string!(PackageVersion);

fn decimal(value: &str) -> bool {
    !value.is_empty() && (value == "0" || !value.starts_with('0')) && value.bytes().all(|byte| byte.is_ascii_digit())
}

/// Full-width host counters cross the JavaScript boundary as decimal strings.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, TS)]
#[serde(try_from = "String", into = "String")]
#[ts(as = "String")]
pub struct WireCounter(u64);

impl WireCounter {
    pub fn new(value: u64) -> Self {
        Self(value)
    }
    pub fn get(self) -> u64 {
        self.0
    }
}

impl FromStr for WireCounter {
    type Err = InvalidIdentity;
    fn from_str(value: &str) -> Result<Self, Self::Err> {
        decimal(value)
            .then(|| value.parse().ok())
            .flatten()
            .map(Self)
            .ok_or(InvalidIdentity(
                "counter requires a canonical unsigned 64-bit decimal string",
            ))
    }
}

impl fmt::Display for WireCounter {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(out)
    }
}
wire_string!(WireCounter);

/// The contract and qualified implementation together identify a selection.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ImplementationKey {
    pub contract: ContractKey,
    pub implementation: QualifiedId,
}
