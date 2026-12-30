//! The document codec: a structured column's JSON text decoded into each
//! field's value and encoded back from it by the field's shape, the keys no
//! field declares kept as stored, the findings of a stored document that
//! contradicts its shape, and authored values judged against the shape
//! before a write carries them.

mod decode;
mod encode;
mod field_value;

pub(crate) use decode::same_json;
pub(crate) use field_value::UndeclaredKeys;
pub use field_value::{DocumentValue, FieldValue};

use crate::model::{DocumentShape, FieldForm, FieldShape};
use crate::value::{NeutralType, Value};
use crate::wire::orders_as_text;
use crate::wire::{LiteralRefusal, ScalarInput, WireFieldInput, WireInputs};

/// One position of a stored document that contradicts its shape: what it
/// was found to be, its path below the field the document fills, and the
/// stored value judged there.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Finding {
    pub(crate) kind: FindingKind,
    pub(crate) path: Box<[StoredValuePathStep]>,
    pub(crate) rejected: Rejected,
}

/// Core's closed stored-shape findings.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FindingKind {
    RequiredMemberAbsent,
    RequiredMemberNull,
    OneWrongKind,
    ManyWrongKind,
    LeafUndecodable,
}

/// One step of a path to a stored value: a declared field by name, or a
/// collection's element by its position.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum StoredValuePathStep {
    Field(Box<str>),
    Index(usize),
}

impl StoredValuePathStep {
    /// The field the step names; none for a collection element.
    pub(crate) fn field(&self) -> Option<&str> {
        match self {
            Self::Field(name) => Some(name),
            Self::Index(_) => None,
        }
    }
}

/// `value` as an operation comparing a stored leaf of its type compares
/// it: as the leaf's canonical text for a type compared as text, widened to
/// the type the leaf's text is cast to for `Int32`, and otherwise itself.
pub(crate) fn extracted(value: &Value) -> Value {
    match value {
        Value::Int32(value) => Value::Int64(i64::from(*value)),
        Value::Numeric(_) => value.clone(),
        value => value
            .wire_text()
            .map_or_else(|| value.clone(), |text| Value::String(text.into_owned())),
    }
}

/// The type an operation reads a stored leaf of `neutral_type` in, which
/// [`extracted`] converts its operands to.
pub(crate) fn extracted_type(neutral_type: NeutralType) -> NeutralType {
    match neutral_type {
        neutral_type if orders_as_text(neutral_type) => NeutralType::String,
        NeutralType::Int32 => NeutralType::Int64,
        neutral_type => neutral_type,
    }
}

/// The JSON kind a leaf of `neutral_type` is canonically encoded as:
/// `boolean`, `number` for the integer and float types, and `string` for
/// every type spelled as text.
pub(crate) fn json_kind(neutral_type: NeutralType) -> &'static str {
    match neutral_type {
        NeutralType::Boolean => "boolean",
        NeutralType::Int32 | NeutralType::Int64 | NeutralType::Float32 | NeutralType::Float64 => {
            "number"
        }
        NeutralType::Numeric(_)
        | NeutralType::String
        | NeutralType::Bytes
        | NeutralType::Date
        | NeutralType::Time
        | NeutralType::Timestamp
        | NeutralType::Uuid => "string",
    }
}

/// The JSON array holding the one element `leaves` describe, which a
/// collection contains exactly where one of its elements holds each leaf's
/// value at its path: an object nesting each path's names, or for one leaf
/// at the empty path, the scalar element itself.
pub(crate) fn candidate(leaves: &[(&[Box<str>], &Value)]) -> String {
    encode::candidate(leaves)
}

/// `field` followed by `below`, spelled `field.name[index]`.
pub(crate) fn place(field: &str, below: &[StoredValuePathStep]) -> String {
    below.iter().fold(field.to_owned(), |mut place, step| {
        match step {
            StoredValuePathStep::Field(name) => {
                place.push('.');
                place.push_str(name);
            }
            StoredValuePathStep::Index(index) => {
                place.push('[');
                place.push_str(&index.to_string());
                place.push(']');
            }
        }
        place
    })
}

/// The stored value a finding judged: its JSON text, a JSON null, or a
/// key the document does not hold.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Rejected {
    Json(Box<str>),
    Null,
    Missing,
}

/// Why an authored value is no value of the field it is stated for, at its
/// path below that field.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Refusal {
    pub(crate) path: Box<[StoredValuePathStep]>,
    pub(crate) kind: RefusalKind,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum RefusalKind {
    /// A required scalar, or a collection's element, with no value.
    RequiredAttributeMissing,
    /// A required value object with no value, or a collection of them
    /// stated null.
    RequiredValueObjectMissing,
    /// A value object, or a collection of them, stated as something else.
    ValueTypeMismatch,
    /// A value object's field the shape does not declare, by its name.
    NameUndeclared(Box<str>),
    /// A leaf that gives no member of its type's value space, and why.
    Inadmissible(NeutralType, LiteralRefusal),
}

impl Refusal {
    /// The refusal `kind` of the field's own value.
    pub(crate) fn at_field(kind: RefusalKind) -> Self {
        Self {
            path: Box::new([]),
            kind,
        }
    }
}

impl FieldShape {
    /// The value a structured column holding `text`, its JSON text or none
    /// for SQL NULL, holds for this field.
    ///
    /// # Errors
    ///
    /// Every finding of a stored value that contradicts the shape, in the
    /// shape's field order.
    pub(crate) fn decode(&self, text: Option<&str>) -> Result<FieldValue, Vec<Finding>> {
        decode::field(self, text)
    }

    /// The JSON text a structured column stores for `value` of this field,
    /// or none for SQL NULL.
    pub(crate) fn encode(&self, value: &FieldValue) -> Option<String> {
        encode::field(self, value)
    }

    /// `value`, which a Typed field holds, as this field stores it: each
    /// leaf a member of its type's value space.
    ///
    /// # Errors
    ///
    /// The first position, in shape order, that holds no value the shape
    /// admits.
    pub(crate) fn admitted(&self, value: FieldValue) -> Result<FieldValue, Refusal> {
        let mut judge = Judge::default();
        let admitted = judge.admitted(self, value);
        admitted.ok_or_else(|| judge.refusal())
    }

    /// `value` with every leaf as its declared type spells it, a numeric
    /// at its declared scale and a float's zero positive.
    #[must_use]
    pub fn canonical(&self, value: FieldValue) -> FieldValue {
        match (self.form(), value) {
            (FieldForm::Scalar(neutral_type), FieldValue::Scalar(value)) => {
                FieldValue::Scalar(value.canonical(*neutral_type))
            }
            (FieldForm::Scalars(neutral_type), FieldValue::Scalars(values)) => FieldValue::Scalars(
                values
                    .into_vec()
                    .into_iter()
                    .map(|value| value.canonical(*neutral_type))
                    .collect(),
            ),
            (FieldForm::Document(shape), FieldValue::Document(Some(document))) => {
                FieldValue::Document(Some(shape.canonical(document)))
            }
            (FieldForm::Documents(shape), FieldValue::Documents(documents)) => {
                FieldValue::Documents(
                    documents
                        .into_vec()
                        .into_iter()
                        .map(|document| shape.canonical(document))
                        .collect(),
                )
            }
            (_, value) => value,
        }
    }

    /// What this field holds with no value: none, or an empty collection.
    /// None where the field requires a value, which each caller reports in
    /// its own words.
    pub(crate) fn when_absent(&self) -> Option<FieldValue> {
        match self.form() {
            FieldForm::Scalars(_) => Some(FieldValue::Scalars(Box::new([]))),
            FieldForm::Documents(_) => Some(FieldValue::Documents(Box::new([]))),
            FieldForm::Scalar(_) => self.nullable().then_some(FieldValue::Scalar(Value::Null)),
            FieldForm::Document(_) => self.nullable().then_some(FieldValue::Document(None)),
        }
    }

    /// What this field stores where a write omits it, as
    /// [`when_absent`](Self::when_absent) answers.
    ///
    /// # Errors
    ///
    /// Where the field requires a value.
    pub(crate) fn omitted(&self) -> Result<FieldValue, Refusal> {
        let mut judge = Judge::default();
        let omitted = judge.omitted(self);
        omitted.ok_or_else(|| judge.refusal())
    }

    /// `input` with every name it states for a value object's fields, at
    /// any depth, resolved to the position of the field the shape declares
    /// under it.
    ///
    /// # Errors
    ///
    /// The first undeclared name, in the order `input` states them.
    pub(crate) fn positioned(&self, input: WireFieldInput) -> Result<PositionedInput, Refusal> {
        let mut judge = Judge::default();
        let positioned = judge.positioned(self, input);
        positioned.ok_or_else(|| judge.refusal())
    }

    /// The value Wire input, its names resolved, states for this field, as
    /// it stores it.
    ///
    /// # Errors
    ///
    /// The first position, in shape order, whose input the shape does not
    /// admit.
    pub(crate) fn authored(&self, input: PositionedInput) -> Result<FieldValue, Refusal> {
        let mut judge = Judge::default();
        let authored = judge.authored(self, input);
        authored.ok_or_else(|| judge.refusal())
    }
}

/// Wire input whose names [`FieldShape::positioned`] resolved, which
/// [`FieldShape::authored`] judges the values of.
#[derive(Debug)]
pub(crate) enum PositionedInput {
    Scalar(ScalarInput),
    List(Vec<PositionedInput>),
    /// A value object's input for each field its shape declares, in shape
    /// order, none for a field it omits; no field at all where the shape
    /// declares no value object.
    ValueObject(Box<[Option<PositionedInput>]>),
}

impl PositionedInput {
    /// `input` where no shape declares the names it states.
    fn unpositioned(input: WireFieldInput) -> Self {
        match input {
            WireFieldInput::Scalar(input) => Self::Scalar(input),
            WireFieldInput::List(inputs) => {
                Self::List(inputs.into_iter().map(Self::unpositioned).collect())
            }
            WireFieldInput::ValueObject(_) => Self::ValueObject(Box::new([])),
        }
    }
}

impl DocumentShape {
    /// The values of the fields the JSON text of an entity's shared
    /// document holds as this shape reads it, its undeclared keys kept;
    /// none where the text holds no JSON object.
    ///
    /// # Errors
    ///
    /// Every finding of a stored value that contradicts the shape, each at
    /// its path from the document's root, in the shape's field order.
    pub(crate) fn decode(&self, text: &str) -> Option<Result<DocumentValue, Vec<Finding>>> {
        decode::shared(self, text)
    }

    /// The JSON text each of this shape's fields holds in the object
    /// `text`, in the shape's field order, validated no further: a field's
    /// last where the object repeats its key, none where it holds none.
    /// None where `text` is no JSON object.
    pub(crate) fn members<'t>(&self, text: &'t str) -> Option<Box<[Option<&'t str>]>> {
        decode::members(self, text)
    }

    /// The JSON object holding each of `fields`, a field of this shape by
    /// its index here, that has a value, in the order given, then each of
    /// `undeclared` as it was stored: a shared document's every field for
    /// an insert, with the keys a temporal successor carries, or the fields
    /// an update assigns.
    pub(crate) fn encode<'v>(
        &self,
        fields: impl Iterator<Item = (usize, &'v FieldValue)>,
        undeclared: Option<&UndeclaredKeys>,
    ) -> String {
        encode::object(self, fields, undeclared)
    }

    fn canonical(&self, document: DocumentValue) -> DocumentValue {
        let (fields, undeclared) = document.into_parts();
        let fields: Vec<FieldValue> = self
            .fields()
            .iter()
            .zip(fields.into_vec())
            .map(|(field, value)| field.canonical(value))
            .collect();
        DocumentValue::new(fields).with_undeclared(undeclared)
    }
}

/// One judgment's path and the first refusal it met.
#[derive(Default)]
struct Judge {
    path: Vec<StoredValuePathStep>,
    refused: Option<RefusalKind>,
}

impl Judge {
    fn refusal(self) -> Refusal {
        Refusal {
            path: self.path.into(),
            kind: self.refused.unwrap_or(RefusalKind::ValueTypeMismatch),
        }
    }

    fn refuse<T>(&mut self, kind: RefusalKind) -> Option<T> {
        self.refused = Some(kind);
        None
    }

    /// `step`'s value as `judge` judges it, the path at `step` kept where
    /// it refuses.
    fn at<T>(
        &mut self,
        step: StoredValuePathStep,
        judge: impl FnOnce(&mut Self) -> Option<T>,
    ) -> Option<T> {
        self.path.push(step);
        let judged = judge(self)?;
        self.path.pop();
        Some(judged)
    }

    fn leaf(&mut self, neutral_type: NeutralType, input: ScalarInput) -> Option<Value> {
        match input.admitted_as(neutral_type) {
            Ok(value) => Some(value),
            Err(refused) => self.refuse(RefusalKind::Inadmissible(neutral_type, refused)),
        }
    }

    /// A scalar collection's element, which is never null.
    fn element(&mut self, neutral_type: NeutralType, input: ScalarInput) -> Option<Value> {
        match input {
            ScalarInput::Value(Value::Null) => self.refuse(RefusalKind::RequiredAttributeMissing),
            input => self.leaf(neutral_type, input),
        }
    }

    fn nullable_leaf(
        &mut self,
        shape: &FieldShape,
        neutral_type: NeutralType,
        input: ScalarInput,
    ) -> Option<Value> {
        match input {
            ScalarInput::Value(Value::Null) if shape.nullable() => Some(Value::Null),
            ScalarInput::Value(Value::Null) => self.refuse(RefusalKind::RequiredAttributeMissing),
            input => self.leaf(neutral_type, input),
        }
    }

    fn admitted(&mut self, shape: &FieldShape, value: FieldValue) -> Option<FieldValue> {
        match (shape.form(), value) {
            (FieldForm::Scalar(neutral_type), FieldValue::Scalar(value)) => self
                .nullable_leaf(shape, *neutral_type, ScalarInput::Value(value))
                .map(FieldValue::Scalar),
            (FieldForm::Scalars(neutral_type), FieldValue::Scalars(values)) => values
                .into_vec()
                .into_iter()
                .enumerate()
                .map(|(index, value)| {
                    self.at(StoredValuePathStep::Index(index), |judge| {
                        judge.element(*neutral_type, ScalarInput::Value(value))
                    })
                })
                .collect::<Option<Box<[Value]>>>()
                .map(FieldValue::Scalars),
            (FieldForm::Document(_), FieldValue::Document(None)) if shape.nullable() => {
                Some(FieldValue::Document(None))
            }
            (FieldForm::Document(_), FieldValue::Document(None)) => {
                self.refuse(RefusalKind::RequiredValueObjectMissing)
            }
            (FieldForm::Document(document), FieldValue::Document(Some(object))) => self
                .admitted_document(document, object)
                .map(|object| FieldValue::Document(Some(object))),
            (FieldForm::Documents(document), FieldValue::Documents(objects)) => objects
                .into_vec()
                .into_iter()
                .enumerate()
                .map(|(index, object)| {
                    self.at(StoredValuePathStep::Index(index), |judge| {
                        judge.admitted_document(document, object)
                    })
                })
                .collect::<Option<Box<[DocumentValue]>>>()
                .map(FieldValue::Documents),
            _ => self.refuse(RefusalKind::ValueTypeMismatch),
        }
    }

    fn admitted_document(
        &mut self,
        shape: &DocumentShape,
        object: DocumentValue,
    ) -> Option<DocumentValue> {
        let fields = object.into_fields();
        if fields.len() != shape.fields().len() {
            return self.refuse(RefusalKind::ValueTypeMismatch);
        }
        shape
            .fields()
            .iter()
            .zip(fields.into_vec())
            .map(|(field, value)| {
                self.at(StoredValuePathStep::Field(field.name().into()), |judge| {
                    judge.admitted(field, value)
                })
            })
            .collect::<Option<Vec<FieldValue>>>()
            .map(DocumentValue::new)
    }

    fn authored(&mut self, shape: &FieldShape, input: PositionedInput) -> Option<FieldValue> {
        match (shape.form(), input) {
            (FieldForm::Scalar(neutral_type), PositionedInput::Scalar(input)) => self
                .nullable_leaf(shape, *neutral_type, input)
                .map(FieldValue::Scalar),
            (FieldForm::Scalars(_), PositionedInput::Scalar(ScalarInput::Value(Value::Null))) => {
                self.refuse(RefusalKind::RequiredAttributeMissing)
            }
            (FieldForm::Scalars(neutral_type), PositionedInput::List(inputs)) => inputs
                .into_iter()
                .enumerate()
                .map(|(index, input)| {
                    self.at(StoredValuePathStep::Index(index), |judge| match input {
                        PositionedInput::Scalar(input) => judge.element(*neutral_type, input),
                        PositionedInput::List(_) | PositionedInput::ValueObject(_) => judge.refuse(
                            RefusalKind::Inadmissible(*neutral_type, LiteralRefusal::TypeMismatch),
                        ),
                    })
                })
                .collect::<Option<Box<[Value]>>>()
                .map(FieldValue::Scalars),
            (FieldForm::Scalar(neutral_type) | FieldForm::Scalars(neutral_type), _) => self.refuse(
                RefusalKind::Inadmissible(*neutral_type, LiteralRefusal::TypeMismatch),
            ),
            (FieldForm::Document(_), PositionedInput::Scalar(ScalarInput::Value(Value::Null)))
                if shape.nullable() =>
            {
                Some(FieldValue::Document(None))
            }
            (
                FieldForm::Document(_) | FieldForm::Documents(_),
                PositionedInput::Scalar(ScalarInput::Value(Value::Null)),
            ) => self.refuse(RefusalKind::RequiredValueObjectMissing),
            (FieldForm::Document(document), PositionedInput::ValueObject(fields)) => self
                .authored_document(document, fields)
                .map(|object| FieldValue::Document(Some(object))),
            (FieldForm::Documents(document), PositionedInput::List(inputs)) => inputs
                .into_iter()
                .enumerate()
                .map(|(index, input)| {
                    self.at(StoredValuePathStep::Index(index), |judge| match input {
                        PositionedInput::ValueObject(fields) => {
                            judge.authored_document(document, fields)
                        }
                        PositionedInput::Scalar(_) | PositionedInput::List(_) => {
                            judge.refuse(RefusalKind::ValueTypeMismatch)
                        }
                    })
                })
                .collect::<Option<Box<[DocumentValue]>>>()
                .map(FieldValue::Documents),
            (FieldForm::Document(_) | FieldForm::Documents(_), _) => {
                self.refuse(RefusalKind::ValueTypeMismatch)
            }
        }
    }

    /// `input` with each value object's names resolved to the positions of
    /// the fields `shape` declares, a collection's elements among them.
    fn positioned(&mut self, shape: &FieldShape, input: WireFieldInput) -> Option<PositionedInput> {
        match (shape.form(), input) {
            (FieldForm::Document(document), WireFieldInput::ValueObject(fields)) => {
                self.positioned_document(document, fields)
            }
            (FieldForm::Documents(document), WireFieldInput::List(inputs)) => inputs
                .into_iter()
                .enumerate()
                .map(|(index, input)| match input {
                    WireFieldInput::ValueObject(fields) => self
                        .at(StoredValuePathStep::Index(index), |judge| {
                            judge.positioned_document(document, fields)
                        }),
                    input => Some(PositionedInput::unpositioned(input)),
                })
                .collect::<Option<Vec<PositionedInput>>>()
                .map(PositionedInput::List),
            (_, input) => Some(PositionedInput::unpositioned(input)),
        }
    }

    /// The value object `fields` state, each at the position of the field
    /// `shape` declares under its name, resolved in the order they are
    /// stated.
    fn positioned_document(
        &mut self,
        shape: &DocumentShape,
        fields: WireInputs,
    ) -> Option<PositionedInput> {
        let declared = shape.fields();
        let mut positioned: Vec<Option<PositionedInput>> = declared.iter().map(|_| None).collect();
        for (name, input) in fields.into_fields() {
            let Some(index) = shape.position(&name) else {
                return self.refuse(RefusalKind::NameUndeclared(name.into()));
            };
            let field = &declared[index];
            positioned[index] = Some(
                self.at(StoredValuePathStep::Field(field.name().into()), |judge| {
                    judge.positioned(field, input)
                })?,
            );
        }
        Some(PositionedInput::ValueObject(positioned.into()))
    }

    /// The value object whose fields' input `fields` holds in shape order,
    /// each judged in that order, an omitted one with no value.
    fn authored_document(
        &mut self,
        shape: &DocumentShape,
        fields: Box<[Option<PositionedInput>]>,
    ) -> Option<DocumentValue> {
        shape
            .fields()
            .iter()
            .zip(fields)
            .map(|(field, input)| {
                self.at(
                    StoredValuePathStep::Field(field.name().into()),
                    |judge| match input {
                        Some(input) => judge.authored(field, input),
                        None => judge.omitted(field),
                    },
                )
            })
            .collect::<Option<Vec<FieldValue>>>()
            .map(DocumentValue::new)
    }

    /// What a field its author omits holds.
    fn omitted(&mut self, shape: &FieldShape) -> Option<FieldValue> {
        shape.when_absent().or_else(|| match shape.form() {
            FieldForm::Document(_) | FieldForm::Documents(_) => {
                self.refuse(RefusalKind::RequiredValueObjectMissing)
            }
            FieldForm::Scalar(_) | FieldForm::Scalars(_) => {
                self.refuse(RefusalKind::RequiredAttributeMissing)
            }
        })
    }
}

#[cfg(test)]
mod tests;
