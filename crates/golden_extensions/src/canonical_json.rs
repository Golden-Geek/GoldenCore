use serde::Serialize;
use serde_json::{Number, Value};

const MAX_CANONICAL_DEPTH: usize = 64;
pub(crate) const MAX_SAFE_INTEGER: i64 = 9_007_199_254_740_991;

pub(crate) fn encode(value: &Value) -> Result<Vec<u8>, String> {
    let mut bytes = Vec::new();
    write_value(value, &mut bytes, 0)?;
    Ok(bytes)
}

fn write_value(value: &Value, bytes: &mut Vec<u8>, depth: usize) -> Result<(), String> {
    if depth > MAX_CANONICAL_DEPTH {
        return Err("canonical JSON exceeds its nesting limit".into());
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

fn write_scalar(bytes: &mut Vec<u8>, value: &impl Serialize) -> Result<(), String> {
    serde_json::to_writer(bytes, value).map_err(|error| error.to_string())
}

fn write_number(number: &Number, bytes: &mut Vec<u8>) -> Result<(), String> {
    if number.is_i64() || number.is_u64() {
        return write_scalar(bytes, number);
    }
    let value = number
        .as_f64()
        .filter(|value| value.is_finite())
        .ok_or("canonical JSON requires finite numbers")?;
    if value.abs() <= MAX_SAFE_INTEGER as f64 && value.fract() == 0.0 {
        return write_scalar(bytes, &(value as i64));
    }
    write_scalar(bytes, &value)
}
