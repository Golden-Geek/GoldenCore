use golden_extensions::{ContractResult, Diagnostic, DiagnosticCode, DiagnosticPhase, Field, Schema, SchemaDocument};

type NativeValidator<T> = dyn Fn(&T) -> ContractResult<()> + Send + Sync;

/// One exported wire shape and its bounded native validator.
pub struct NativeSchema<T> {
    document: SchemaDocument,
    validate: Box<NativeValidator<T>>,
}

impl<T: 'static> NativeSchema<T> {
    /// Associates a portable shape with its native check. The trusted owner must
    /// enforce the same types and limits and reject without performing effects.
    pub fn checked(
        document: SchemaDocument,
        validate: impl Fn(&T) -> ContractResult<()> + Send + Sync + 'static,
    ) -> Self {
        Self {
            document,
            validate: Box::new(validate),
        }
    }

    /// Returns the shape emitted in the host export.
    pub fn document(&self) -> &SchemaDocument {
        &self.document
    }

    pub(super) fn validate(&self, value: &T) -> ContractResult<()> {
        (self.validate)(value)
    }

    /// Builds a closed record from a typed accessor and a checked field.
    pub fn record_field<U: 'static>(
        name: &str,
        field: impl Fn(&T) -> &U + Send + Sync + 'static,
        shape: NativeSchema<U>,
    ) -> Self {
        let NativeSchema { document, validate } = shape;
        Self::checked(
            SchemaDocument {
                root: Schema::Record {
                    fields: vec![Field {
                        name: name.into(),
                        required: true,
                        schema: document.root,
                    }],
                },
                definitions: document.definitions,
            },
            {
                let path = format!("/{}", name.replace('~', "~0").replace('/', "~1"));
                move |record| {
                    validate(field(record)).map_err(|mut diagnostic| {
                        diagnostic.details.path.insert_str(0, &path);
                        diagnostic
                    })
                }
            },
        )
    }
}

impl NativeSchema<f64> {
    /// A finite number with optional inclusive bounds.
    pub fn number(min: Option<f64>, max: Option<f64>) -> Self {
        Self::checked(
            SchemaDocument {
                root: Schema::Number { min, max },
                definitions: Vec::new(),
            },
            move |value| {
                if value.is_finite() && min.is_none_or(|min| *value >= min) && max.is_none_or(|max| *value <= max) {
                    return Ok(());
                }
                Err(Box::new(Diagnostic::new(
                    DiagnosticPhase::Invoke,
                    DiagnosticCode::InvalidPayload,
                    "expected a finite number within the declared bounds",
                )))
            },
        )
    }
}
