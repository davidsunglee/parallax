//! A conflict case (`m-case-format` *Conflict cases*): its authored attempts
//! are the attempts of one `transact` invocation under the options the case
//! requests, each replay the retry loop makes running the next one. Each
//! attempt reads the object it writes, checks the version its write
//! declares observed against that read, and amends it. `given.apply`
//! commits on the control connection once, between the first attempt's read
//! and its write, so every replay reads the state it left.

use std::cell::{Cell, RefCell};

use parallax::{Concurrency, EntityMetadata, IsolationLevel};
use parallax_yaml_json::JsonValue;

use super::recording::Purpose;
use super::writes::{self, Mutation, Write};
use super::{Context, Emission, Failure, Ran, Store, count};
use crate::corpus::Unassembled;

/// One authored attempt: its write, and the rows that write must affect.
struct Attempt {
    write: Write,
    affected: u64,
}

/// The code a gated write that comes up short fails with, which the retry
/// loop replays and which leaves a final attempt short once its bound is
/// spent.
const CONFLICT: &str = "optimistic-lock-conflict";

pub(super) async fn run(context: &Context<'_>) -> Result<Ran, Failure> {
    let target = context
        .model
        .entities()
        .next()
        .ok_or_else(|| "the model declares no entity".to_owned())?;
    let attempts = attempts(context, target)?;
    refuse(context, target, &attempts)?;
    let starts = RefCell::new(Vec::new());
    let interfered = Cell::new(false);
    let invoked = context
        .scoped
        .transact(async |tx| -> Result<(), Failure> {
            let index = starts.borrow().len();
            let attempt = attempts.get(index).ok_or_else(|| {
                Failure::Case(format!(
                    "the invocation ran attempt {} of a case authoring {}, so the case \
                     resolves a bound that leaves its last attempt unreplayed",
                    index + 1,
                    attempts.len()
                ))
            })?;
            starts.borrow_mut().push(context.ledger.mark());
            let unit = std::slice::from_ref(&attempt.write);
            let mut evidence = writes::resolving_reads(context, tx, 0, unit).await?;
            if !interfered.replace(true) {
                interfere(context).await?;
            }
            writes::submit(tx, &attempt.write, String::new(), &mut evidence).await
        })
        .await;
    match invoked {
        Err(Failure::Parallax(error)) if error.code() != CONFLICT => {
            return Err(Failure::Parallax(error));
        }
        Err(Failure::Case(message)) => return Err(Failure::Case(message)),
        Ok(()) | Err(Failure::Parallax(_)) => {}
    }
    let starts = starts.into_inner();
    if starts.len() != attempts.len() {
        return Err(Failure::Case(format!(
            "the invocation ended after {} attempt(s) of a case authoring {}",
            starts.len(),
            attempts.len()
        )));
    }
    let calls = context.ledger.since(0);
    let ends = starts.iter().skip(1).copied().chain([calls.len()]);
    let mut emissions = Vec::new();
    let mut affected = 0;
    for (index, (start, end)) in starts.iter().copied().zip(ends).enumerate() {
        let written: Vec<_> = calls[start..end]
            .iter()
            .filter(|call| call.purpose == Purpose::Write)
            .collect();
        affected = written.iter().filter_map(|call| call.rows).sum();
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
    let observations = [
        (
            "affectedRows",
            count(usize::try_from(affected).unwrap_or(usize::MAX)),
        ),
        ("databaseCalls", count(calls.len())),
    ]
    .into_iter()
    .chain(
        context
            .table_state()
            .await?
            .map(|state| ("tableState", state)),
    )
    .collect();
    Ok(Ran {
        emissions,
        observations,
    })
}

/// Each authored attempt: a keyed amendment of `target` writing its
/// `write` row, and the rows it states that write affects.
fn attempts(
    context: &Context<'_>,
    target: EntityMetadata<'_>,
) -> Result<Vec<Attempt>, Unassembled> {
    let Some(JsonValue::Sequence(attempts)) = context.case.when().get("attempts") else {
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
            let [write] = <[Write; 1]>::try_from(Write::parse(&context.model, &entry)?)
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

/// Refuses, before any read, a case describing what one invocation cannot
/// run: more attempts than its resolved bound admits, a target the attempt
/// cannot race (unversioned, or Locking under the resolved preference),
/// an interference staged above Read Committed, or an attempt declaring no
/// observed version (`m-case-format` *Conflict cases*).
fn refuse(
    context: &Context<'_>,
    target: EntityMetadata<'_>,
    attempts: &[Attempt],
) -> Result<(), Unassembled> {
    let resolved = context.options.resolved();
    let admitted = usize::try_from(resolved.retry_policy().max_retries())
        .unwrap_or(usize::MAX)
        .saturating_add(1);
    if admitted < attempts.len() {
        return Err(format!(
            "the case authors {} attempts, and its resolved bound admits {admitted}",
            attempts.len()
        ));
    }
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
    if context.case.given().get("apply").is_some()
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

/// Commits `given.apply`'s statements on the control connection.
async fn interfere(context: &Context<'_>) -> Result<(), Failure> {
    let statements = match context.case.given().get("apply") {
        None => return Ok(()),
        Some(JsonValue::Sequence(statements)) => statements,
        Some(_) => return Err(Failure::Case("given.apply is not a list".to_owned())),
    };
    for statement in statements {
        let JsonValue::Mapping(statement) = statement else {
            return Err(Failure::Case(
                "a given.apply entry is not a mapping".to_owned(),
            ));
        };
        let Some(JsonValue::String(sql)) = statement.get("sql") else {
            return Err(Failure::Case("a given.apply entry names no sql".to_owned()));
        };
        let binds = match statement.get("binds") {
            None => &[][..],
            Some(JsonValue::Sequence(binds)) => binds.as_slice(),
            Some(_) => {
                return Err(Failure::Case(
                    "a given.apply entry's binds are not a list".to_owned(),
                ));
            }
        };
        let sql = inlined(sql, binds)?;
        if let Store::Live(database) = &context.store {
            database.query(&sql).await;
        }
    }
    Ok(())
}

/// `sql` with each `?` outside a quoted literal or identifier replaced by
/// the next of `binds` as an untyped literal, which the server reads as the
/// type of the position it fills.
fn inlined(sql: &str, binds: &[JsonValue]) -> Result<String, Unassembled> {
    let mut remaining = binds.iter();
    let mut quote = None;
    let mut inlined = String::with_capacity(sql.len());
    for character in sql.chars() {
        match (quote, character) {
            (None, '?') => {
                let bind = remaining.next().ok_or_else(|| {
                    format!("the given.apply statement {sql:?} holds more placeholders than binds")
                })?;
                inlined.push_str(&literal(bind)?);
                continue;
            }
            (None, '\'' | '"') => quote = Some(character),
            (Some(open), _) if character == open => quote = None,
            _ => {}
        }
        inlined.push(character);
    }
    if remaining.next().is_some() {
        return Err(format!(
            "the given.apply statement {sql:?} holds fewer placeholders than binds"
        ));
    }
    Ok(inlined)
}

fn literal(bind: &JsonValue) -> Result<String, Unassembled> {
    Ok(match bind {
        JsonValue::Null => "null".to_owned(),
        JsonValue::Bool(boolean) => boolean.to_string(),
        JsonValue::Integer(integer) => integer.to_string(),
        JsonValue::Float(float) => float.to_string(),
        JsonValue::String(text) => format!("'{}'", text.replace('\'', "''")),
        JsonValue::Sequence(_) | JsonValue::Mapping(_) => {
            return Err(format!("the given.apply bind {bind:?} is no scalar"));
        }
    })
}
