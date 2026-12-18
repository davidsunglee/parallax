//! Values to text: each document written in its shape's field order, its
//! undeclared keys after its fields, and every leaf in its canonical Wire
//! spelling.

use std::borrow::Cow;
use std::fmt::Write as _;

use super::{Document, FieldValue, UndeclaredKeys};
use crate::model::{DocumentShape, FieldForm, FieldShape};
use crate::value::Value;
use crate::wire::{hex, write_float};

/// The JSON text a structured column holding `value` of the field `shape`
/// describes stores, or none for SQL NULL, which a field with no value
/// stores rather than a JSON null.
pub(super) fn field(shape: &FieldShape, value: &FieldValue) -> Option<String> {
    let mut text = String::new();
    write_value(shape, value, &mut text);
    (text != NULL).then_some(text)
}

const NULL: &str = "null";

/// `value` as `shape` writes it, and a JSON null for a value object with
/// no value, or a value of another form than the shape's.
fn write_value(shape: &FieldShape, value: &FieldValue, text: &mut String) {
    match (shape.form(), value) {
        (FieldForm::Document(document), FieldValue::Document(Some(object))) => {
            write_document(document, object, text);
        }
        (FieldForm::Documents(document), FieldValue::Documents(objects)) => {
            write_array(objects.iter(), text, |object, text| {
                write_document(document, object, text);
            });
        }
        (_, FieldValue::Scalars(values)) => write_array(values.iter(), text, write_leaf),
        (_, FieldValue::Scalar(value)) => write_leaf(value, text),
        _ => text.push_str(NULL),
    }
}

fn write_array<T>(
    items: impl Iterator<Item = T>,
    text: &mut String,
    mut write: impl FnMut(T, &mut String),
) {
    text.push('[');
    for (index, item) in items.enumerate() {
        if index > 0 {
            text.push(',');
        }
        write(item, text);
    }
    text.push(']');
}

/// The JSON object holding each of `fields`, a field of `shape` by its
/// index there, that has a value, in the order given, then each of
/// `undeclared` as it was stored.
pub(super) fn object<'v>(
    shape: &DocumentShape,
    fields: impl Iterator<Item = (usize, &'v FieldValue)>,
    undeclared: Option<&UndeclaredKeys>,
) -> String {
    let mut text = String::new();
    let fields = fields.map(|(index, value)| (&shape.fields()[index], value));
    write_object(fields, undeclared, &mut text);
    text
}

/// `object` as `shape` writes it: each field with a value under its name,
/// a collection always, then each undeclared key as it was stored.
fn write_document(shape: &DocumentShape, object: &Document, text: &mut String) {
    write_object(
        shape.fields().iter().zip(object.fields()),
        object.undeclared(),
        text,
    );
}

/// The object holding each of `fields` that has a value under its name, a
/// collection always, then each of `undeclared` as it was stored.
fn write_object<'v>(
    fields: impl Iterator<Item = (&'v FieldShape, &'v FieldValue)>,
    undeclared: Option<&UndeclaredKeys>,
    text: &mut String,
) {
    text.push('{');
    let mut first = true;
    let mut key = |name: &str, text: &mut String| {
        if !std::mem::take(&mut first) {
            text.push(',');
        }
        write_string(name, text);
        text.push(':');
    };
    for (field, value) in fields {
        if matches!(
            value,
            FieldValue::Scalar(Value::Null) | FieldValue::Document(None)
        ) {
            continue;
        }
        key(field.name(), text);
        write_value(field, value, text);
    }
    for (name, value) in undeclared.into_iter().flat_map(UndeclaredKeys::entries) {
        key(name, text);
        text.push_str(value);
    }
    text.push('}');
}

/// A leaf's canonical Wire spelling: a string for a type spelled as one,
/// else a JSON boolean or number, or a null for no value.
fn write_leaf(value: &Value, text: &mut String) {
    match self::text(value) {
        Some(spelled) => write_string(&spelled, text),
        None => write_unquoted(value, text),
    }
}

/// A leaf of a type JSON spells unquoted.
fn write_unquoted(value: &Value, text: &mut String) {
    match value {
        Value::Boolean(boolean) => text.push_str(if *boolean { "true" } else { "false" }),
        Value::Int32(integer) => write_display(integer, text),
        Value::Int64(integer) => write_display(integer, text),
        Value::Float32(float) => write_float(*float, text),
        Value::Float64(float) => write_float(*float, text),
        _ => text.push_str(NULL),
    }
}

fn write_display(value: &impl std::fmt::Display, text: &mut String) {
    let _ = write!(text, "{value}");
}

/// The canonical Wire text of a value its type spells as a string, which
/// a stored leaf is compared with; none for a type spelled otherwise.
pub(super) fn text(value: &Value) -> Option<Cow<'_, str>> {
    match value {
        Value::String(string) => Some(Cow::Borrowed(string)),
        Value::Numeric(numeric) => Some(Cow::Owned(numeric.to_string())),
        Value::Bytes(bytes) => Some(Cow::Owned(hex(bytes))),
        Value::Date(date) => Some(Cow::Owned(date.to_string())),
        Value::Time(time) => Some(Cow::Owned(time.to_string())),
        Value::Timestamp(timestamp) => Some(Cow::Owned(timestamp.to_string())),
        Value::Uuid(uuid) => Some(Cow::Owned(uuid.to_string())),
        Value::Null
        | Value::Boolean(_)
        | Value::Int32(_)
        | Value::Int64(_)
        | Value::Float32(_)
        | Value::Float64(_) => None,
    }
}

/// `string` as a JSON string, escaping what JSON requires.
fn write_string(string: &str, text: &mut String) {
    text.push('"');
    for character in string.chars() {
        match character {
            '"' => text.push_str("\\\""),
            '\\' => text.push_str("\\\\"),
            '\n' => text.push_str("\\n"),
            '\r' => text.push_str("\\r"),
            '\t' => text.push_str("\\t"),
            control if u32::from(control) < 0x20 => {
                let _ = write!(text, "\\u{:04x}", u32::from(control));
            }
            character => text.push(character),
        }
    }
    text.push('"');
}

/// The JSON array holding the one element `leaves` describe: each leaf's
/// value, canonically spelled, at its path below the element, the leaves
/// sharing a leading name nested in one object, in the order each name
/// first appears; a leaf at the empty path is the element itself.
pub(super) fn candidate(leaves: &[(&[Box<str>], &Value)]) -> String {
    let mut text = String::from("[");
    write_candidate(leaves, &mut text);
    text.push(']');
    text
}

fn write_candidate(leaves: &[(&[Box<str>], &Value)], text: &mut String) {
    if let [(path, value)] = leaves
        && path.is_empty()
    {
        write_leaf(value, text);
        return;
    }
    text.push('{');
    let mut names: Vec<&str> = Vec::new();
    for (path, _) in leaves {
        if let Some(name) = path.first()
            && !names.contains(&name.as_ref())
        {
            names.push(name);
        }
    }
    for (at, name) in names.into_iter().enumerate() {
        if at > 0 {
            text.push(',');
        }
        write_string(name, text);
        text.push(':');
        let below: Vec<(&[Box<str>], &Value)> = leaves
            .iter()
            .filter(|(path, _)| path.first().is_some_and(|first| first.as_ref() == name))
            .map(|(path, value)| (&path[1..], *value))
            .collect();
        write_candidate(&below, text);
    }
    text.push('}');
}
