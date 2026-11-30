use super::invalid;
use base64::{Engine, engine::general_purpose::STANDARD};
use rosc::{OscColor, OscMessage, OscPacket, OscType, encoder};
use serde::Deserialize;
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet},
    io,
};

const MAX_NODES: usize = 65_536;
const MAX_PATH: usize = 4096;
const MAX_PACKET: usize = 65_507;
// Each layer of a Golden tree includes a node object and a CONTENTS object.
const MAX_JSON_DEPTH: usize = 2 * 256 + 16;

/// One parameter's advertised bounds and choices for one OSC argument.
#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
pub struct Range {
    /// Advertised inclusive minimum.
    #[serde(rename = "MIN")]
    pub min: Option<Value>,
    /// Advertised inclusive maximum.
    #[serde(rename = "MAX")]
    pub max: Option<Value>,
    /// Advertised discrete allowed values.
    #[serde(rename = "VALS", default)]
    pub values: Vec<Value>,
}

/// A discovered OSC method with its advertised metadata.
#[derive(Clone, Debug, PartialEq)]
pub struct Parameter {
    path: String,
    /// Advertised description.
    pub description: Option<String>,
    /// OSC type tags, without an initial comma.
    pub type_tag: Option<String>,
    /// Whether the method advertises a readable value.
    pub readable: bool,
    /// Whether the method accepts writes according to OSCQuery.
    pub writable: bool,
    /// The most recent value included in the catalog response.
    pub value: Option<Vec<Value>>,
    /// Advertised ranges in argument order.
    pub ranges: Vec<Option<Range>>,
}

impl Parameter {
    /// The exact advertised OSC address.
    pub fn path(&self) -> &str {
        &self.path
    }

    /// Whether the method accepts a trigger pulse.
    pub fn is_trigger(&self) -> bool {
        matches!(self.type_tag.as_deref(), Some("" | "I"))
    }

    /// Whether this client can encode the advertised argument types.
    pub fn supports_write(&self) -> bool {
        self.writable
            && self
                .type_tag
                .as_ref()
                .is_some_and(|tags| tags.bytes().all(|tag| b"ifhdsbcrTFNI".contains(&tag)))
    }

    /// Whether the method takes continuous numeric arguments.
    pub fn is_numeric(&self) -> bool {
        self.type_tag
            .as_ref()
            .is_some_and(|tags| !tags.is_empty() && tags.bytes().all(|tag| b"ifhd".contains(&tag)))
            && self.ranges.iter().flatten().all(|range| range.values.is_empty())
    }

    /// Encode a write with the advertised type tags and range constraints.
    /// A trigger is represented by an empty argument list.
    pub fn message(&self, values: &[Value]) -> io::Result<Message> {
        if !self.supports_write() {
            return Err(invalid(
                "OSCQuery parameter is read-only or has unsupported argument types",
            ));
        }
        let tags = self.type_tag.as_deref().expect("writable type checked");
        let args = if self.is_trigger() {
            if !values.is_empty() {
                return Err(invalid("OSCQuery trigger takes no authored value"));
            }
            if tags == "I" { vec![OscType::Inf] } else { Vec::new() }
        } else {
            if tags.len() != values.len() {
                return Err(invalid("OSCQuery argument count does not match the advertised type"));
            }
            tags.bytes()
                .zip(values)
                .enumerate()
                .map(|(index, (tag, value))| {
                    let encoded = argument(tag, value)
                        .ok_or_else(|| invalid("OSCQuery argument does not match its advertised type"))?;
                    if let Some(Some(range)) = self.ranges.get(index)
                        && !range.allows(tag, value)
                    {
                        return Err(range.rejection(&self.path, index, value));
                    }
                    Ok(encoded)
                })
                .collect::<io::Result<_>>()?
        };
        let packet = OscPacket::Message(OscMessage {
            addr: self.path.clone(),
            args,
        });
        let bytes = encoder::encode(&packet).map_err(io::Error::other)?;
        if bytes.len() > MAX_PACKET {
            return Err(invalid("OSC message exceeds the datagram size limit"));
        }
        Ok(Message(bytes))
    }
}

impl Range {
    fn allows(&self, tag: u8, value: &Value) -> bool {
        // HTTP may spell a single-precision value as a short decimal or as a widened
        // float. Compare at the precision actually sent in the OSC packet.
        let numeric = |value: &Value| {
            value
                .as_f64()
                .map(|number| if tag == b'f' { f64::from(number as f32) } else { number })
        };
        let equal = |choice: &Value| {
            value == choice || matches!((numeric(value), numeric(choice)), (Some(a), Some(b)) if a == b)
        };
        if !self.values.is_empty() && !self.values.iter().any(equal) {
            return false;
        }
        numeric(value).is_none_or(|value| {
            self.min.as_ref().and_then(numeric).is_none_or(|min| value >= min)
                && self.max.as_ref().and_then(numeric).is_none_or(|max| value <= max)
        })
    }

    fn rejection(&self, path: &str, index: usize, value: &Value) -> io::Error {
        let mut expected = Vec::new();
        if let Some(min) = self.min.as_ref().filter(|value| value.is_number()) {
            expected.push(format!("at least {min}"));
        }
        if let Some(max) = self.max.as_ref().filter(|value| value.is_number()) {
            expected.push(format!("at most {max}"));
        }
        if !self.values.is_empty() {
            expected.push(format!("one of {} allowed values", self.values.len()));
        }
        let actual = if value.is_number() || value.is_boolean() {
            format!(" ({value})")
        } else {
            String::new()
        };
        io::Error::new(
            io::ErrorKind::InvalidData,
            format!(
                "{path} argument {}{actual} is outside its advertised range (expected {})",
                index + 1,
                expected.join(" and ")
            ),
        )
    }
}

fn argument(tag: u8, value: &Value) -> Option<OscType> {
    Some(match tag {
        b'i' => OscType::Int(value.as_i64()?.try_into().ok()?),
        b'h' => OscType::Long(value.as_i64()?),
        b'f' => {
            let value = value.as_f64()? as f32;
            OscType::Float(value.is_finite().then_some(value)?)
        }
        b'd' => OscType::Double(value.as_f64()?),
        b's' => {
            let value = value.as_str()?;
            OscType::String((!value.contains('\0')).then(|| value.to_owned())?)
        }
        b'b' => OscType::Blob(STANDARD.decode(value.as_str()?).ok()?),
        b'c' => {
            let mut characters = value.as_str()?.chars();
            let character = characters.next()?;
            OscType::Char(characters.next().is_none().then_some(character)?)
        }
        b'r' => {
            let hex = value.as_str()?.strip_prefix('#')?;
            let channels = u32::from_str_radix(hex, 16).ok()?;
            let [red, green, blue, alpha] = (hex.len() == 8).then_some(channels.to_be_bytes())?;
            OscType::Color(OscColor {
                red,
                green,
                blue,
                alpha,
            })
        }
        b'T' | b'F' => OscType::Bool(value.as_bool()?),
        b'N' if value.is_null() => OscType::Nil,
        b'I' if value.is_null() => OscType::Inf,
        _ => return None,
    })
}

/// A validated, encoded OSC message.
#[derive(Debug)]
pub struct Message(pub(super) Vec<u8>);

/// An immutable snapshot of a server's containers and parameters.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Catalog {
    containers: BTreeSet<String>,
    parameters: BTreeMap<String, Parameter>,
}

impl Catalog {
    pub(super) fn parse(body: &[u8]) -> io::Result<Self> {
        bound_json_depth(body)?;
        let mut decoder = serde_json::Deserializer::from_slice(body);
        decoder.disable_recursion_limit();
        let root = Value::deserialize(&mut decoder).map_err(io::Error::other)?;
        decoder.end().map_err(io::Error::other)?;
        if !root.is_object() {
            return Err(invalid("OSCQuery catalog root must be an object"));
        }
        let mut catalog = Self::default();
        let mut stack = vec![("/".to_owned(), &root)];
        let mut count = 0;
        while let Some((fallback_path, node)) = stack.pop() {
            count += 1;
            if count > MAX_NODES {
                return Err(invalid("OSCQuery catalog exceeds its node limit"));
            }
            let path = node["FULL_PATH"].as_str().unwrap_or(&fallback_path);
            if path != "/" && validate_path(path).is_err() {
                continue;
            }
            let children = node["CONTENTS"].as_object();
            if let Some(children) = children {
                catalog.containers.insert(path.to_owned());
                let prefix = path.trim_end_matches('/');
                if children.len() > MAX_NODES - count - stack.len() {
                    return Err(invalid("OSCQuery catalog exceeds its node limit"));
                }
                stack.extend(
                    children
                        .iter()
                        .filter(|(_, child)| child.is_object())
                        .map(|(name, child)| (format!("{prefix}/{name}"), child)),
                );
            }
            let type_tag = node["TYPE"].as_str();
            if path == "/" || (children.is_some() && type_tag.is_none()) {
                continue;
            }
            let value = node["VALUE"].as_array().cloned();
            let access = node["ACCESS"].as_u64();
            let parameter = Parameter {
                path: path.to_owned(),
                description: node["DESCRIPTION"].as_str().map(str::to_owned),
                type_tag: type_tag.map(|tags| tags.strip_prefix(',').unwrap_or(tags).to_owned()),
                readable: access.map_or(value.is_some(), |access| access & 1 != 0),
                writable: access.is_none_or(|access| access & 2 != 0),
                value,
                ranges: node["RANGE"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(|range| serde_json::from_value(range.clone()).ok())
                    .collect(),
            };
            if catalog.parameters.insert(path.to_owned(), parameter).is_some() {
                return Err(invalid("OSCQuery catalog contains a duplicate parameter path"));
            }
        }
        Ok(catalog)
    }

    /// Look up an exact container address.
    pub fn has_container(&self, path: &str) -> bool {
        self.containers.contains(path)
    }

    /// Iterate through discovered parameters in path order.
    pub fn parameters(&self) -> impl Iterator<Item = &Parameter> {
        self.parameters.values()
    }

    /// Look up a parameter by exact OSC address.
    pub fn parameter(&self, path: &str) -> Option<&Parameter> {
        self.parameters.get(path)
    }
}

fn bound_json_depth(body: &[u8]) -> io::Result<()> {
    let mut depth = 0usize;
    let mut quoted = false;
    let mut escaped = false;
    for byte in body.iter().copied() {
        if quoted {
            if escaped {
                escaped = false;
            } else if byte == b'\\' {
                escaped = true;
            } else if byte == b'"' {
                quoted = false;
            }
            continue;
        }
        match byte {
            b'"' => quoted = true,
            b'{' | b'[' => {
                depth += 1;
                if depth > MAX_JSON_DEPTH {
                    return Err(invalid("OSCQuery catalog exceeds its JSON nesting limit"));
                }
            }
            b'}' | b']' => {
                depth = depth
                    .checked_sub(1)
                    .ok_or_else(|| invalid("invalid OSCQuery catalog JSON"))?;
            }
            _ => {}
        }
    }
    Ok(())
}

pub(super) fn validate_path(path: &str) -> io::Result<()> {
    if path.len() > MAX_PATH
        || !path.starts_with('/')
        || path[1..]
            .split('/')
            .any(|segment| segment.is_empty() || matches!(segment, "." | ".."))
        || path
            .chars()
            .any(|character| character.is_control() || "*?,[]{}#".contains(character))
    {
        return Err(invalid("invalid exact OSC path"));
    }
    Ok(())
}
