use std::collections::HashSet;

use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// Maximum number of opt-in controls on a document.
pub const MAX_CONTROLS: usize = 32;
/// Maximum size of the registered declaration as JSON.
pub const MAX_CONTROL_BYTES: usize = 24 * 1024;
/// Maximum length of any text control, in Unicode scalar values.
pub const MAX_TEXT_LENGTH: usize = 512;

/// One control explicitly registered by the current main document.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Control {
    /// Stable page-defined key.
    pub id: String,
    /// Name shown to the author.
    pub label: String,
    /// Value type, default, and optional constraints.
    #[serde(flatten)]
    pub kind: ControlKind,
}

/// Supported page control types and constraints.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", rename_all_fields = "camelCase")]
pub enum ControlKind {
    /// Toggle.
    Boolean {
        /// Initial state.
        default: bool,
    },
    /// Signed 32-bit integer with inclusive optional limits.
    Integer {
        /// Initial value.
        default: i32,
        /// Inclusive minimum.
        min: Option<i32>,
        /// Inclusive maximum.
        max: Option<i32>,
    },
    /// Finite floating-point number with inclusive optional limits.
    Number {
        /// Initial value.
        default: f64,
        /// Inclusive minimum.
        min: Option<f64>,
        /// Inclusive maximum.
        max: Option<f64>,
    },
    /// Two finite coordinates with optional bounds on each component.
    #[serde(rename = "point2d")]
    Point2D {
        /// Initial coordinates in x, y order.
        default: [f64; 2],
        /// Inclusive minimum for each coordinate.
        min: Option<[f64; 2]>,
        /// Inclusive maximum for each coordinate.
        max: Option<[f64; 2]>,
    },
    /// Text with an optional maximum count of Unicode scalar values.
    Text {
        /// Initial text.
        default: String,
        /// Optional length limit below the default limit of 512.
        max_length: Option<u16>,
    },
    /// Selection among distinct string values.
    Select {
        /// Initially selected option.
        default: String,
        /// Choices in the order shown to the author.
        options: Vec<String>,
    },
}

/// Authored value in the JSON representation consumed by the page.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum ControlValue {
    /// Toggle state.
    Boolean(bool),
    /// Signed integer.
    Integer(i32),
    /// Floating-point value.
    Number(f64),
    /// Two coordinates, in x, y order.
    Point2D([f64; 2]),
    /// Text or selection.
    String(String),
}

/// Controls identified with a single main document and its committed URL.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DocumentControls {
    /// Runtime-issued token invalidated on main-frame navigation.
    pub document: Uuid,
    /// URL observed by the browser process.
    pub url: String,
    /// Only the controls that the document opted into.
    pub declarations: Vec<Control>,
}

impl Control {
    /// Validate an entire declaration before it can be published to the host.
    pub fn parse(json: &str) -> Result<Vec<Self>, &'static str> {
        if json.len() > MAX_CONTROL_BYTES {
            return Err("Page control declarations exceed their size limit");
        }
        let controls: Vec<Self> = serde_json::from_str(json).map_err(|_| "Invalid page control declaration")?;
        let mut ids = HashSet::new();
        if controls.len() > MAX_CONTROLS
            || controls
                .iter()
                .any(|control| !control.valid() || !ids.insert(&control.id))
        {
            return Err("Invalid, duplicate, or excessive page controls");
        }
        Ok(controls)
    }

    fn valid(&self) -> bool {
        let id = self.id.as_bytes();
        !id.is_empty()
            && id.len() <= 64
            && id
                .iter()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
            && display_text(&self.label, 128)
            && self.kind.valid()
    }
}

impl ControlKind {
    fn valid(&self) -> bool {
        let constraints = match self {
            Self::Number { min, max, .. } => min.is_none_or(f64::is_finite) && max.is_none_or(f64::is_finite),
            Self::Point2D { min, max, .. } => min.iter().chain(max).flatten().all(|bound| bound.is_finite()),
            Self::Text { max_length, .. } => max_length.is_none_or(|length| (1..=512).contains(&length)),
            Self::Select { options, .. } => {
                let unique: HashSet<_> = options.iter().collect();
                (1..=16).contains(&options.len())
                    && unique.len() == options.len()
                    && options.iter().all(|value| display_text(value, 64))
            }
            _ => true,
        };
        constraints && self.accepts(&self.default_value())
    }

    /// Initial authored value when the user adds this control.
    pub fn default_value(&self) -> ControlValue {
        match self {
            Self::Boolean { default } => ControlValue::Boolean(*default),
            Self::Integer { default, .. } => ControlValue::Integer(*default),
            Self::Number { default, .. } => ControlValue::Number(*default),
            Self::Point2D { default, .. } => ControlValue::Point2D(*default),
            Self::Text { default, .. } | Self::Select { default, .. } => ControlValue::String(default.clone()),
        }
    }

    /// Check kind and constraints without permitting implicit conversions.
    pub fn accepts(&self, value: &ControlValue) -> bool {
        match (self, value) {
            (Self::Boolean { .. }, ControlValue::Boolean(_)) => true,
            (Self::Integer { min, max, .. }, ControlValue::Integer(value)) => {
                min.is_none_or(|min| min <= *value) && max.is_none_or(|max| *value <= max)
            }
            (Self::Number { min, max, .. }, ControlValue::Number(value)) => {
                value.is_finite() && min.is_none_or(|min| min <= *value) && max.is_none_or(|max| *value <= max)
            }
            (Self::Point2D { min, max, .. }, ControlValue::Point2D(value)) => value
                .iter()
                .enumerate()
                .all(|(i, &v)| v.is_finite() && min.is_none_or(|min| min[i] <= v) && max.is_none_or(|max| v <= max[i])),
            (Self::Text { max_length, .. }, ControlValue::String(value)) => {
                value.chars().count() <= max_length.map_or(MAX_TEXT_LENGTH, usize::from) && !value.contains('\0')
            }
            (Self::Select { options, .. }, ControlValue::String(value)) => options.contains(value),
            _ => false,
        }
    }
}

fn display_text(value: &str, max_bytes: usize) -> bool {
    !value.trim().is_empty() && value.len() <= max_bytes && !value.chars().any(char::is_control)
}
