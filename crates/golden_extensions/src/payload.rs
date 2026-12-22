use std::{fmt, io};

use serde::de::{DeserializeSeed, Deserializer, Error, MapAccess, SeqAccess, Visitor};
use serde_json::{Map, Number, Value};

use crate::{ContractResult, SchemaLimits, diagnostic::invalid_payload};

/// A bounded decoder preserves duplicate-key rejection before JSON objects exist.
pub(crate) fn decode(bytes: &[u8], limits: SchemaLimits) -> ContractResult<Value> {
    if bytes.len() > limits.max_payload_bytes as usize {
        return Err(invalid_payload("", "payload exceeds its byte limit"));
    }
    decode_bounded_json(bytes, limits.max_value_depth, limits.max_values as usize)
        .map_err(|error| invalid_payload("", error.to_string()))
}

pub(crate) fn decode_bounded_json(bytes: &[u8], depth: u8, mut remaining: usize) -> serde_json::Result<Value> {
    let mut reader = serde_json::Deserializer::from_slice(bytes);
    ReadValue {
        remaining: &mut remaining,
        depth,
    }
    .deserialize(&mut reader)
    .and_then(|value| reader.end().map(|()| value))
}

struct ReadValue<'a> {
    remaining: &'a mut usize,
    depth: u8,
}

impl<'de> DeserializeSeed<'de> for ReadValue<'_> {
    type Value = Value;

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<Value, D::Error> {
        if self.depth == 0 {
            return Err(D::Error::custom("payload exceeds its nesting limit"));
        }
        *self.remaining = self
            .remaining
            .checked_sub(1)
            .ok_or_else(|| D::Error::custom("payload exceeds its value limit"))?;
        deserializer.deserialize_any(self)
    }
}

impl<'de> Visitor<'de> for ReadValue<'_> {
    type Value = Value;

    fn expecting(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        out.write_str("a bounded JSON value")
    }
    fn visit_bool<E: Error>(self, value: bool) -> Result<Value, E> {
        Ok(Value::Bool(value))
    }
    fn visit_i64<E: Error>(self, value: i64) -> Result<Value, E> {
        Ok(value.into())
    }
    fn visit_u64<E: Error>(self, value: u64) -> Result<Value, E> {
        Ok(value.into())
    }
    fn visit_f64<E: Error>(self, value: f64) -> Result<Value, E> {
        Number::from_f64(value)
            .map(Value::Number)
            .ok_or_else(|| E::custom("expected a finite number"))
    }
    fn visit_str<E: Error>(self, value: &str) -> Result<Value, E> {
        Ok(value.into())
    }
    fn visit_string<E: Error>(self, value: String) -> Result<Value, E> {
        Ok(value.into())
    }
    fn visit_unit<E: Error>(self) -> Result<Value, E> {
        Ok(Value::Null)
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Value, A::Error> {
        let mut values = Vec::new();
        while let Some(value) = seq.next_element_seed(ReadValue {
            remaining: self.remaining,
            depth: self.depth - 1,
        })? {
            values.push(value);
        }
        Ok(Value::Array(values))
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Value, A::Error> {
        let mut values = Map::new();
        while let Some(key) = map.next_key::<String>()? {
            if values.contains_key(&key) {
                return Err(A::Error::custom("duplicate object key"));
            }
            let value = map.next_value_seed(ReadValue {
                remaining: self.remaining,
                depth: self.depth - 1,
            })?;
            values.insert(key, value);
        }
        Ok(Value::Object(values))
    }
}

pub(crate) fn check_value(value: &Value, limits: SchemaLimits) -> ContractResult<()> {
    // Preflight an already materialized tree before serializing it. Stop
    // traversing as soon as even one byte per value cannot fit.
    let mut remaining = limits.max_values.min(limits.max_payload_bytes) as usize;
    check_structure(
        value,
        limits.max_value_depth,
        &mut remaining,
        limits.max_values < limits.max_payload_bytes,
    )?;
    serde_json::to_writer(ByteBudget(limits.max_payload_bytes as usize), value)
        .map_err(|error| invalid_payload("", error.to_string()))
}

fn check_structure(value: &Value, depth: u8, remaining: &mut usize, count_limited: bool) -> ContractResult<()> {
    if depth == 0 {
        return Err(invalid_payload("", "payload exceeds its nesting limit"));
    }
    *remaining = remaining.checked_sub(1).ok_or_else(|| {
        invalid_payload(
            "",
            if count_limited {
                "payload exceeds its value limit"
            } else {
                "payload exceeds its byte limit"
            },
        )
    })?;
    match value {
        Value::Array(values) => values
            .iter()
            .try_for_each(|value| check_structure(value, depth - 1, remaining, count_limited)),
        Value::Object(values) => values
            .values()
            .try_for_each(|value| check_structure(value, depth - 1, remaining, count_limited)),
        _ => Ok(()),
    }
}

struct ByteBudget(usize);

impl io::Write for ByteBudget {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        self.0 = self
            .0
            .checked_sub(data.len())
            .ok_or_else(|| io::Error::other("payload exceeds its byte limit"))?;
        Ok(data.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
