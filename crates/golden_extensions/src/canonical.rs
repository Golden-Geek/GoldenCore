use std::{fmt, str::FromStr};

use serde::{Deserialize, Serialize};
use serde_json::{Number, Value};
use sha2::{Digest, Sha256};
use ts_rs::TS;

use crate::{ContractResult, InvalidIdentity, diagnostic::invalid_contract};

const MAX_CANONICAL_DEPTH: usize = 64;
pub(crate) const MAX_SAFE_INTEGER: i64 = 9_007_199_254_740_991;

/// Deterministic UTF-8 JSON. Objects sort by key, arrays retain declaration order,
/// and equivalent safe integers share a representation with integral floats.
pub fn canonical_bytes(value: &Value) -> ContractResult<Vec<u8>> {
    let mut bytes = Vec::new();
    write_value(value, &mut bytes, 0)?;
    Ok(bytes)
}

pub(crate) fn canonical_serialized(value: &impl Serialize) -> ContractResult<Vec<u8>> {
    let value = serde_json::to_value(value).map_err(|error| invalid_contract("", error.to_string()))?;
    canonical_bytes(&value)
}

fn write_value(value: &Value, bytes: &mut Vec<u8>, depth: usize) -> ContractResult<()> {
    if depth > MAX_CANONICAL_DEPTH {
        return Err(invalid_contract("", "canonical JSON exceeds its nesting limit"));
    }
    match value {
        Value::Array(values) => {
            bytes.push(b'[');
            for (index, item) in values.iter().enumerate() {
                if index > 0 {
                    bytes.push(b',');
                }
                write_value(item, bytes, depth + 1)?;
            }
            bytes.push(b']');
        }
        Value::Object(object) => {
            let mut entries: Vec<_> = object.iter().collect();
            entries.sort_unstable_by(|(left, _), (right, _)| left.cmp(right));
            bytes.push(b'{');
            for (index, (key, value)) in entries.into_iter().enumerate() {
                if index > 0 {
                    bytes.push(b',');
                }
                write_scalar(bytes, key)?;
                bytes.push(b':');
                write_value(value, bytes, depth + 1)?;
            }
            bytes.push(b'}');
        }
        Value::Number(number) => write_number(number, bytes)?,
        scalar => write_scalar(bytes, scalar)?,
    }
    Ok(())
}

fn write_scalar(bytes: &mut Vec<u8>, value: &impl Serialize) -> ContractResult<()> {
    serde_json::to_writer(bytes, value).map_err(|error| invalid_contract("", error.to_string()))
}

fn write_number(number: &Number, bytes: &mut Vec<u8>) -> ContractResult<()> {
    if number.is_i64() || number.is_u64() {
        return write_scalar(bytes, number);
    }
    let value = number
        .as_f64()
        .filter(|value| value.is_finite())
        .ok_or_else(|| invalid_contract("", "canonical JSON requires finite numbers"))?;
    if value.abs() <= MAX_SAFE_INTEGER as f64 && value.fract() == 0.0 {
        return write_scalar(bytes, &(value as i64));
    }
    write_scalar(bytes, &value)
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
