//! An attribute's `pkGeneration`, read and written in one place.

use parallax_core::{KeySequence, PrimaryKeyGeneration};

use crate::element::{Element, Read};
use crate::export::{Entries, Written, text};

const APPLICATION_ASSIGNED: &str = "application-assigned";
const KEY_SEQUENCE: &str = "key-sequence";

pub(crate) fn read(element: &Element<'_>) -> Read<PrimaryKeyGeneration> {
    match element.as_text() {
        Ok(APPLICATION_ASSIGNED) => Ok(PrimaryKeyGeneration::ApplicationAssigned),
        Ok(word) => Err(element.schema_refusal("oneOf", format!("{word} is no key generation"))),
        Err(_) => match element.text("strategy")? {
            KEY_SEQUENCE => key_sequence(element),
            word => {
                Err(element.schema_refusal("const", format!("{word} is no key-sequence strategy")))
            }
        },
    }
}

fn key_sequence(element: &Element<'_>) -> Read<PrimaryKeyGeneration> {
    Ok(PrimaryKeyGeneration::KeySequence(KeySequence::new(
        element.text("name")?.to_owned(),
        element.optional_integer("batchSize", 1, i64::MAX)?,
        element.optional_integer("initialValue", i64::MIN, i64::MAX)?,
        element.optional_integer("incrementSize", 1, i64::MAX)?,
    )))
}

/// The spelling of a generation, or `None` for the application-assigned
/// default, which export omits.
pub(crate) fn write(generation: &PrimaryKeyGeneration) -> Option<Written> {
    let PrimaryKeyGeneration::KeySequence(sequence) = generation else {
        return None;
    };
    let unless_default = |value: i64, default: i64| {
        (value != default).then(|| parallax_yaml_json::Document::Integer(value.into()))
    };
    Some(
        Entries::default()
            .with("strategy", text(KEY_SEQUENCE))
            .with("name", text(sequence.name()))
            .with_optional(
                "batchSize",
                unless_default(sequence.batch_size(), KeySequence::DEFAULT_BATCH_SIZE),
            )
            .with_optional(
                "initialValue",
                unless_default(sequence.initial_value(), KeySequence::DEFAULT_INITIAL_VALUE),
            )
            .with_optional(
                "incrementSize",
                unless_default(
                    sequence.increment_size(),
                    KeySequence::DEFAULT_INCREMENT_SIZE,
                ),
            )
            .build(),
    )
}
