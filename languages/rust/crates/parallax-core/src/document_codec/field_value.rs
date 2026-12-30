//! What a field holds by its declared form, and a value object's fields
//! with the stored keys no field declares.

use super::same_json;
use crate::value::Value;

/// What one field holds: a scalar, a scalar collection's values, one value
/// object or none, or a collection of value objects, each as the field's
/// declared form holds it.
#[derive(Debug, Clone, PartialEq)]
pub enum FieldValue {
    /// A scalar attribute's value, [`Value::Null`] where it has none.
    Scalar(Value),
    /// A scalar collection's values, in order, none of them null.
    Scalars(Box<[Value]>),
    /// One value object, or none.
    Document(Option<DocumentValue>),
    /// A collection of value objects, in order.
    Documents(Box<[DocumentValue]>),
}

/// One value object: each field's value, in its shape's field order, and
/// the stored document's keys no field declares, which a write that keeps
/// the value object writes back after its fields.
#[derive(Debug, Clone, PartialEq)]
pub struct DocumentValue {
    fields: Box<[FieldValue]>,
    undeclared: Option<Box<UndeclaredKeys>>,
}

/// A stored document's keys that no field of its shape declares, each with
/// its value as the stored JSON text, in key order. Two compare equal as
/// stored JSON does, by the codec's persisted equality.
#[derive(Debug, Clone)]
pub(crate) struct UndeclaredKeys(Box<[(Box<str>, Box<str>)]>);

impl UndeclaredKeys {
    /// The keys `keys` gives, each with its value's JSON text, or none
    /// where it gives none.
    pub(crate) fn of(keys: Vec<(Box<str>, Box<str>)>) -> Option<Box<Self>> {
        let mut keys = keys;
        keys.sort_unstable_by(|left, right| left.0.cmp(&right.0));
        (!keys.is_empty()).then(|| Box::new(Self(keys.into())))
    }

    /// Each key and its value's JSON text, in key order.
    pub(crate) fn entries(&self) -> impl Iterator<Item = (&str, &str)> {
        self.0.iter().map(|(key, value)| (&**key, &**value))
    }
}

/// Undeclared keys compare as persisted equality says: the same keys, each
/// holding the same JSON value, numbers by their meaning and object members
/// in any order.
impl PartialEq for UndeclaredKeys {
    fn eq(&self, other: &Self) -> bool {
        self.entries().count() == other.entries().count()
            && self
                .entries()
                .zip(other.entries())
                .all(|((key, left), (other_key, right))| key == other_key && same_json(left, right))
    }
}

impl FieldValue {
    /// The scalar the field holds; none for a field of another form.
    #[must_use]
    pub fn scalar(&self) -> Option<&Value> {
        match self {
            Self::Scalar(value) => Some(value),
            Self::Scalars(_) | Self::Document(_) | Self::Documents(_) => None,
        }
    }

    /// Whether a value object the field holds, at any depth, kept keys no
    /// field of its shape declares.
    pub(crate) fn holds_undeclared(&self) -> bool {
        match self {
            Self::Document(document) => document.iter().any(DocumentValue::holds_undeclared),
            Self::Documents(documents) => documents.iter().any(DocumentValue::holds_undeclared),
            Self::Scalar(_) | Self::Scalars(_) => false,
        }
    }

    /// Whether the two hold the same declared content at every depth,
    /// leaving the keys no field declares aside: whether assigning one
    /// where the other is stored changes a declared value.
    #[must_use]
    pub fn eq_ignoring_undeclared(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Document(left), Self::Document(right)) => match (left, right) {
                (Some(left), Some(right)) => left.eq_ignoring_undeclared(right),
                (None, None) => true,
                _ => false,
            },
            (Self::Documents(left), Self::Documents(right)) => {
                left.len() == right.len()
                    && left
                        .iter()
                        .zip(right.iter())
                        .all(|(left, right)| left.eq_ignoring_undeclared(right))
            }
            _ => self == other,
        }
    }
}

impl From<Value> for FieldValue {
    fn from(value: Value) -> Self {
        Self::Scalar(value)
    }
}

impl DocumentValue {
    /// The value object whose fields hold `fields`, in its shape's field
    /// order, and no key its shape does not declare.
    #[must_use]
    pub fn new(fields: impl Into<Box<[FieldValue]>>) -> Self {
        Self {
            fields: fields.into(),
            undeclared: None,
        }
    }

    pub(crate) fn into_parts(self) -> (Box<[FieldValue]>, Option<Box<UndeclaredKeys>>) {
        (self.fields, self.undeclared)
    }

    pub(crate) fn with_undeclared(self, undeclared: Option<Box<UndeclaredKeys>>) -> Self {
        Self { undeclared, ..self }
    }

    /// Each field's value, in its shape's field order: its scalar
    /// attributes', then its nested value objects'.
    #[must_use]
    pub fn fields(&self) -> &[FieldValue] {
        &self.fields
    }

    /// The value object's fields, each moved out, in its shape's field
    /// order.
    #[must_use]
    pub fn into_fields(self) -> Box<[FieldValue]> {
        self.fields
    }

    /// The stored document's keys no field declares, where it had any.
    pub(crate) fn undeclared(&self) -> Option<&UndeclaredKeys> {
        self.undeclared.as_deref()
    }

    /// Whether the value object, or one nested in it, kept keys no field
    /// of its shape declares.
    fn holds_undeclared(&self) -> bool {
        self.undeclared.is_some() || self.fields.iter().any(FieldValue::holds_undeclared)
    }

    /// Whether the two hold the same declared content at every depth,
    /// leaving the keys no field declares aside.
    #[must_use]
    pub fn eq_ignoring_undeclared(&self, other: &Self) -> bool {
        self.fields.len() == other.fields.len()
            && self
                .fields
                .iter()
                .zip(other.fields.iter())
                .all(|(left, right)| left.eq_ignoring_undeclared(right))
    }
}
