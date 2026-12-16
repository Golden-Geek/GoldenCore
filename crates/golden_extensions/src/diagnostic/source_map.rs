use std::borrow::Cow;

use serde::Deserialize;

use super::SourceLocation;

/// Maximum debug map retained for one extension bundle.
pub const MAX_BUNDLE_SOURCE_MAP_BYTES: usize = 2 * 1024 * 1024;

#[derive(Deserialize)]
struct Map<'a> {
    version: u8,
    #[serde(borrow)]
    sources: Vec<Cow<'a, str>>,
    #[serde(borrow)]
    mappings: Cow<'a, str>,
}

/// Maps one-based generated coordinates using the flat v3 map from the author tool.
/// Package paths are labels only. Resolution never opens a source file.
pub fn resolve_bundle_source(bytes: &[u8], line: u32, column: u32) -> Option<SourceLocation> {
    if bytes.len() > MAX_BUNDLE_SOURCE_MAP_BYTES {
        return None;
    }
    let map: Map<'_> = serde_json::from_slice(bytes).ok()?;
    if map.version != 3 {
        return None;
    }
    let target_line = line.checked_sub(1)? as usize;
    let target_column = column.checked_sub(1)?;
    let (mut source, mut original_line, mut original_column) = (0, 0, 0);
    for (row, segments) in map.mappings.split(';').enumerate().take(target_line + 1) {
        if segments.is_empty() {
            continue;
        }
        let mut generated_column = 0u32;
        let mut mapped = None;
        for segment in segments.split(',') {
            let mut fields = segment.bytes().peekable();
            let offset = vlq(&mut fields)?;
            generated_column = generated_column.checked_add(u32::try_from(offset).ok()?)?;
            if row == target_line && generated_column > target_column {
                break;
            }
            if fields.peek().is_none() {
                mapped = None;
                continue;
            }
            source = add_delta(source, vlq(&mut fields)?)?;
            original_line = add_delta(original_line, vlq(&mut fields)?)?;
            original_column = add_delta(original_column, vlq(&mut fields)?)?;
            if fields.peek().is_some() {
                vlq(&mut fields)?;
            }
            if fields.next().is_some() || source as usize >= map.sources.len() {
                return None;
            }
            mapped = Some((source, original_line, original_column));
        }
        if row == target_line {
            let (source, line, column) = mapped?;
            let file = &map.sources[source as usize];
            if file.len() > 240
                || file.contains(['\\', ':'])
                || file.chars().any(char::is_control)
                || file.split('/').any(|part| matches!(part, "" | "." | ".."))
            {
                return None;
            }
            return Some(SourceLocation {
                file: file.to_string(),
                line: line.checked_add(1)?,
                column: column.checked_add(1)?,
            });
        }
    }
    None
}

fn add_delta(value: u32, delta: i64) -> Option<u32> {
    u32::try_from(i64::from(value) + delta).ok()
}

fn vlq(bytes: &mut impl Iterator<Item = u8>) -> Option<i64> {
    let mut value = 0i64;
    for shift in (0..=30).step_by(5) {
        let digit = match bytes.next()? {
            byte @ b'A'..=b'Z' => byte - b'A',
            byte @ b'a'..=b'z' => byte - b'a' + 26,
            byte @ b'0'..=b'9' => byte - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return None,
        };
        value |= i64::from(digit & 31) << shift;
        if digit & 32 == 0 {
            let magnitude = value >> 1;
            return Some(if value & 1 == 0 { magnitude } else { -magnitude });
        }
    }
    None
}
