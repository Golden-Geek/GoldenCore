use std::{fmt, str::FromStr};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use ts_rs::TS;

use crate::{ContractResult, InvalidIdentity, canonical_json, diagnostic::invalid_contract};

/// Deterministic UTF-8 JSON. Objects sort by key, arrays retain declaration order,
/// and equivalent safe integers share a representation with integral floats.
pub fn canonical_bytes(value: &Value) -> ContractResult<Vec<u8>> {
    canonical_json::encode(value).map_err(|error| invalid_contract("", error))
}

pub(crate) fn canonical_serialized(value: &impl Serialize) -> ContractResult<Vec<u8>> {
    let value = serde_json::to_value(value).map_err(|error| invalid_contract("", error.to_string()))?;
    canonical_bytes(&value)
}

/// SHA-256 encoded as 64 lowercase hexadecimal digits on the wire.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, TS)]
#[serde(try_from = "String", into = "String")]
#[ts(as = "String")]
pub struct ContentDigest([u8; 32]);

impl ContentDigest {
    pub fn hash(bytes: &[u8]) -> Self {
        Self(Sha256::digest(bytes).into())
    }
    pub fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }
}

impl FromStr for ContentDigest {
    type Err = InvalidIdentity;
    fn from_str(value: &str) -> Result<Self, Self::Err> {
        let error = InvalidIdentity("SHA-256 digest requires 64 lowercase hexadecimal digits");
        if value.len() != 64 || !value.bytes().all(|b| b.is_ascii_digit() || matches!(b, b'a'..=b'f')) {
            return Err(error);
        }
        let mut bytes = [0; 32];
        for (index, out) in bytes.iter_mut().enumerate() {
            *out = u8::from_str_radix(&value[index * 2..index * 2 + 2], 16).map_err(|_| error)?;
        }
        Ok(Self(bytes))
    }
}

impl fmt::Display for ContentDigest {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        for byte in self.0 {
            write!(out, "{byte:02x}")?;
        }
        Ok(())
    }
}

impl TryFrom<String> for ContentDigest {
    type Error = InvalidIdentity;
    fn try_from(value: String) -> Result<Self, Self::Error> {
        value.parse()
    }
}

impl From<ContentDigest> for String {
    fn from(value: ContentDigest) -> Self {
        value.to_string()
    }
}
