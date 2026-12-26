//! The Typed calls of the cases, one table for each group of cases that asks
//! the same of the API.

use parallax::Timestamp;
use parallax_case_runner::api_calls::Row;
use serde::de::DeserializeOwned;

pub mod account;
pub mod animal;
pub mod balance;
pub mod buffered_sequence;
pub mod customer;
pub mod document_codec;
pub mod event;
pub mod identifiers;
pub mod instrument;
pub mod note;
pub mod orders;
pub mod pass;
pub mod position;
pub mod predicate_collections;
pub mod predicate_traversal;
pub mod scalar_collection_lifecycle;
pub mod scalar_collections;
pub mod scalars;
pub mod stream_coordinates;
pub mod temporal_authored_index;
pub mod unchanged_milestone;
pub mod writable_scalars;

fn instant(at: &str) -> Timestamp {
    at.parse().unwrap()
}

/// The list `name` of a row, empty where the row omits it.
fn list<T: DeserializeOwned>(row: &Row, name: &str) -> Result<Vec<T>, String> {
    if row.states(name) {
        row.get(name)
    } else {
        Ok(Vec::new())
    }
}

/// The bytes a literal spells in hexadecimal.
fn bytes(spelled: &str) -> Result<Vec<u8>, String> {
    (0..spelled.len())
        .step_by(2)
        .map(|at| {
            spelled
                .get(at..at + 2)
                .and_then(|byte| u8::from_str_radix(byte, 16).ok())
                .ok_or_else(|| format!("{spelled:?} spells no bytes"))
        })
        .collect()
}
