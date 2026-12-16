use serde::{Deserialize, Serialize};
use serde_json::{Number, Value};
use ts_rs::TS;

use crate::{ContractResult, diagnostic::invalid_payload};

/// Absolute limit on each direction of one packed Wasm call.
pub const MAX_PACKED_BYTES: u32 = 1024 * 1024;

/// Numeric element representation for a contiguous little-endian array.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub enum PackedScalar {
    I32,
    U32,
    F64,
}

impl PackedScalar {
    pub(crate) const fn width(self) -> usize {
        match self {
            Self::I32 | Self::U32 => 4,
            Self::F64 => 8,
        }
    }

    pub(crate) const fn rust_type(self) -> &'static str {
        match self {
            Self::I32 => "i32",
            Self::U32 => "u32",
            Self::F64 => "f64",
        }
    }

    fn write(self, value: &Value, bytes: &mut Vec<u8>) -> Option<()> {
        match self {
            Self::I32 => bytes.extend(i32::try_from(value.as_i64()?).ok()?.to_le_bytes()),
            Self::U32 => bytes.extend(u32::try_from(value.as_u64()?).ok()?.to_le_bytes()),
            Self::F64 => bytes.extend(value.as_f64().filter(|value| value.is_finite())?.to_le_bytes()),
        }
        Some(())
    }

    fn read(self, bytes: &[u8]) -> Option<Value> {
        Some(match self {
            Self::I32 => i32::from_le_bytes(bytes.try_into().ok()?).into(),
            Self::U32 => u32::from_le_bytes(bytes.try_into().ok()?).into(),
            Self::F64 => Value::Number(Number::from_f64(f64::from_le_bytes(bytes.try_into().ok()?))?),
        })
    }
}

/// Checked root array layout. The ABI span length determines its element count.
#[derive(Clone, Copy, Debug)]
pub(crate) struct PackedLayout {
    pub element: PackedScalar,
    pub min_items: u32,
    pub max_items: u32,
}

impl PackedLayout {
    fn check_count(self, count: usize) -> ContractResult<()> {
        if !(self.min_items as usize..=self.max_items as usize).contains(&count) {
            return Err(invalid_payload(
                "",
                "packed array length is outside the declared bounds",
            ));
        }
        Ok(())
    }

    pub fn encode(self, value: &Value, byte_limit: u32) -> ContractResult<Vec<u8>> {
        let elements = value
            .as_array()
            .ok_or_else(|| invalid_payload("", "expected a packed numeric array"))?;
        self.check_count(elements.len())?;
        let bytes = elements.len() * self.element.width();
        if bytes > byte_limit.min(MAX_PACKED_BYTES) as usize {
            return Err(invalid_payload("", "packed array exceeds the feature byte budget"));
        }
        let mut output = Vec::with_capacity(bytes);
        for (index, value) in elements.iter().enumerate() {
            self.element
                .write(value, &mut output)
                .ok_or_else(|| bad_element(index))?;
        }
        Ok(output)
    }

    fn elements(self, bytes: &[u8], byte_limit: u32) -> ContractResult<impl Iterator<Item = ContractResult<Value>>> {
        if bytes.len() > byte_limit.min(MAX_PACKED_BYTES) as usize {
            return Err(invalid_payload("", "packed array exceeds the feature byte budget"));
        }
        let elements = bytes.chunks_exact(self.element.width());
        if !elements.remainder().is_empty() {
            return Err(invalid_payload("", "packed array has a partial numeric element"));
        }
        self.check_count(elements.len())?;
        Ok(elements
            .enumerate()
            .map(move |(index, bytes)| self.element.read(bytes).ok_or_else(|| bad_element(index))))
    }

    pub fn check_bytes(self, bytes: &[u8], byte_limit: u32) -> ContractResult<()> {
        self.elements(bytes, byte_limit)?
            .try_for_each(|element| element.map(|_| ()))
    }

    pub fn decode(self, bytes: &[u8], byte_limit: u32) -> ContractResult<Value> {
        self.elements(bytes, byte_limit)?.collect()
    }
}

fn bad_element(index: usize) -> Box<crate::Diagnostic> {
    invalid_payload(
        &format!("/{index}"),
        "packed array element is outside its declared numeric type",
    )
}
