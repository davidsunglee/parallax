//! The walkers of a read, a write sequence and a scenario, the lifecycle a
//! run delivered in the form a case states it, and the refusals of a rejected
//! write or query.

pub(crate) mod lifecycle_observation;
pub(crate) mod reads;
pub(crate) mod scenario;
pub(crate) mod writes;

use parallax::Readable;
use parallax_yaml_json::JsonValue;

use crate::case::Case;
use crate::perform::{Failure, drive, object_query};

/// The code of the refusal the shipped API answers the rejected write
/// `write` with, through a port that fails every statement: a refusal
/// counts only when it comes before any SQL.
///
/// # Errors
///
/// The write is admitted, refused after a statement, or cannot be read.
///
/// # Panics
///
/// Within an asynchronous execution context, since it blocks on a runtime of
/// its own.
pub fn rejected_write(case: &Case, write: &JsonValue) -> Result<&'static str, Failure> {
    drive(async {
        let set_up = case.set_up_refusing().await?;
        let refused = writes::rejected(&set_up, write).await;
        match (refused, set_up.ledger.mark()) {
            (Err(Failure::Parallax(error)), 0) => Ok(error.code()),
            (Err(failure @ Failure::Case(_)), _) => Err(failure),
            (_, calls) => Err(Failure::Case(format!(
                "the write was admitted and presented {calls} statement(s)"
            ))),
        }
    })
}

/// The code of the refusal the shipped API answers the rejected query
/// `document` with, through a port that fails every statement: a refusal
/// counts only when it comes before any SQL.
///
/// # Errors
///
/// The query is admitted, refused after a statement, or cannot be read.
///
/// # Panics
///
/// Within an asynchronous execution context, since it blocks on a runtime of
/// its own.
pub fn rejected_query(case: &Case, document: &JsonValue) -> Result<&'static str, Failure> {
    drive(async {
        let (_, query) = object_query(document)?;
        let set_up = case.set_up_refusing().await?;
        let found = set_up.scoped.find(query).await;
        match (found, set_up.ledger.mark()) {
            (Err(error), 0) => Ok(error.code()),
            (_, calls) => Err(Failure::Case(format!(
                "the query was admitted and presented {calls} statement(s)"
            ))),
        }
    })
}
