//! A conflict case (`m-case-format` *Conflict cases*): its authored attempts
//! are the attempts of one `transact` invocation under the options the case
//! requests, each replay the retry loop makes running the next one. Each
//! attempt reads the object it writes, checks the version its write
//! declares observed against that read, and amends it. `given.apply`
//! commits on the control connection once, between the first attempt's read
//! and its write, so every replay reads the state it left.

use std::cell::Cell;

use parallax::{Concurrency, EntityMetadata, IsolationLevel, RetryPolicy};
use parallax_yaml_json::JsonValue;

use super::Failure;
use super::write_sequence::{Mutation, Write, resolving_reads, submit};
use crate::api_calls::ApiCalls;
use crate::corpus::Unassembled;
use crate::json::count;
use crate::observations::lifecycle::Purpose;
use crate::observations::{Emission, Observations};
use crate::set_up::options::optimistic_retries;
use crate::set_up::{SetUpCase, given};

/// One authored attempt: its write, and the rows that write must affect.
struct Attempt {
    write: Write,
    affected: u64,
}

/// The code a gated write that comes up short fails with.
const CONFLICT: &str = "optimistic-lock-conflict";

pub(crate) async fn run(set_up: &SetUpCase<'_>, calls: &ApiCalls) -> Result<Observations, Failure> {
    let target = set_up
        .model
        .entities()
        .next()
        .ok_or_else(|| "the model declares no entity".to_owned())?;
    let attempts = attempts(set_up, target)?;
    refuse(set_up, target, &attempts)?;
    let interfered = Cell::new(false);
    let invoked = set_up
        .scoped
        .transact(async |tx| -> Result<(), Failure> {
            let started = set_up.ledger.attempts().len();
            let attempt = attempts.get(started - 1).ok_or_else(|| {
                Failure::Case(format!(
                    "the invocation ran attempt {started} of a case authoring {}. Its policy \
                     must leave its last attempt unreplayed",
                    attempts.len()
                ))
            })?;
            set_up.clock.set(attempt.write.at);
            let unit = std::slice::from_ref(&attempt.write);
            let mut evidence = resolving_reads(set_up, (tx, calls.writers()), 0, unit).await?;
            if !interfered.replace(true) {
                given::apply(set_up).await?;
            }
            submit(tx, &attempt.write, String::new(), &mut evidence).await
        })
        .await;
    match invoked {
        Err(Failure::Parallax(error)) if error.code() != CONFLICT => {
            return Err(Failure::Parallax(error));
        }
        Err(Failure::Case(message)) => return Err(Failure::Case(message)),
        Ok(()) | Err(Failure::Parallax(_)) => {}
    }
    let started = set_up.ledger.attempts();
    if started.len() != attempts.len() {
        return Err(Failure::Case(format!(
            "the invocation ended after {} attempt(s) of a case authoring {}",
            started.len(),
            attempts.len()
        )));
    }
    let calls = set_up.ledger.since(0);
    let mut emissions = Vec::new();
    let mut affected = 0;
    for (index, attempt) in started.into_iter().enumerate() {
        let written: Vec<_> = calls
            .iter()
            .filter(|call| call.attempt == Some(attempt) && call.purpose == Purpose::Write)
            .collect();
        affected = written.iter().filter_map(|call| call.affected).sum();
        if affected != attempts[index].affected {
            return Err(Failure::Case(format!(
                "attempt {index}'s write affected {affected} row(s), and the case states {}",
                attempts[index].affected
            )));
        }
        let pointer = format!("/when/attempts/{index}/write");
        emissions.extend(
            written
                .into_iter()
                .map(|call| Emission::of(pointer.as_str(), call)),
        );
    }
    let observed = [
        (
            "affectedRows",
            count(usize::try_from(affected).unwrap_or(usize::MAX)),
        ),
        ("databaseCalls", count(calls.len())),
    ]
    .into_iter()
    .chain(
        set_up
            .table_state()
            .await?
            .map(|state| ("tableState", state)),
    );
    Ok(Observations::new(emissions, observed))
}

/// Each authored attempt: a keyed amendment of `target` writing its
/// `write` row, and the rows it states that write affects.
fn attempts(
    set_up: &SetUpCase<'_>,
    target: EntityMetadata<'_>,
) -> Result<Vec<Attempt>, Unassembled> {
    let Some(JsonValue::Sequence(attempts)) = set_up.case.when().get("attempts") else {
        return Err("the conflict case authors no attempts".to_owned());
    };
    attempts
        .iter()
        .enumerate()
        .map(|(index, attempt)| {
            let field = |name| match attempt {
                JsonValue::Mapping(attempt) => attempt.get(name),
                _ => None,
            };
            let row = field("write")
                .cloned()
                .ok_or_else(|| format!("attempt {index} states no write"))?;
            let entry = parallax_yaml_json::Mapping::from_entries([
                ("mutation".to_owned(), JsonValue::String("amend".to_owned())),
                (
                    "entity".to_owned(),
                    JsonValue::String(target.identity().to_string()),
                ),
                ("row".to_owned(), row),
            ])
            .map_err(|repeated| format!("attempt {index} repeats {}", repeated.key()))?;
            let [write] = <[Write; 1]>::try_from(Write::parse(set_up.model, &entry)?)
                .map_err(|_| format!("attempt {index} writes no single row"))?;
            let affected = match field("affectedRows") {
                Some(JsonValue::Integer(rows)) => rows
                    .as_i64()
                    .and_then(|rows| u64::try_from(rows).ok())
                    .ok_or_else(|| format!("attempt {index}'s affectedRows is no count"))?,
                _ => return Err(format!("attempt {index} states no affectedRows")),
            };
            Ok(Attempt { write, affected })
        })
        .collect()
}

fn admit_attempts(policy: RetryPolicy, count: usize, ends_short: bool) -> Result<(), Unassembled> {
    let admitted = u64::from(optimistic_retries(policy)) + 1;
    let count = u64::try_from(count).unwrap_or(u64::MAX);
    if count > admitted {
        return Err(format!(
            "the case authors {count} attempts, and its resolved policy admits {admitted}"
        ));
    }
    if ends_short && count < admitted {
        return Err(
            "the last authored attempt ends in a conflict the policy would replay".to_owned(),
        );
    }
    Ok(())
}

/// Refuses, before any read, a case describing what one invocation cannot
/// run: an attempt count inconsistent with the policy, a target the attempt
/// cannot race (unversioned, or Locking under the resolved preference),
/// an interference staged above Read Committed, or an attempt declaring no
/// observed version (`m-case-format` *Conflict cases*).
fn refuse(
    set_up: &SetUpCase<'_>,
    target: EntityMetadata<'_>,
    attempts: &[Attempt],
) -> Result<(), Unassembled> {
    let resolved = set_up.options.resolved();
    admit_attempts(
        resolved.retry_policy(),
        attempts.len(),
        attempts.last().is_some_and(|attempt| attempt.affected == 0),
    )?;
    if !target
        .attributes()
        .any(|attribute| attribute.optimistic_locking())
    {
        return Err(format!(
            "{} is unversioned, so no attempt's write is gated and none can race",
            target.identity()
        ));
    }
    if resolved.concurrency_preference() != Concurrency::Optimistic {
        return Err(
            "the case resolves Locking, under which an attempt's read holds the row its \
             interference would wait on"
                .to_owned(),
        );
    }
    if set_up.case.given().get("apply").is_some()
        && resolved.isolation() != IsolationLevel::ReadCommitted
    {
        return Err(
            "the case stages given.apply above Read Committed, where an attempt's read fixes \
             the snapshot its write then conflicts with"
                .to_owned(),
        );
    }
    if let Some(index) = attempts.iter().position(|attempt| {
        attempt.write.mutation != Mutation::Amend || attempt.write.observed.is_none()
    }) {
        return Err(format!(
            "attempt {index} declares no observedVersion its read is checked against"
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests;
