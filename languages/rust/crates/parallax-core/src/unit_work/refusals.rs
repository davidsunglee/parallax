//! The refusals a write meets at admission, and how a shortfall in its
//! affected rows is classified.

use crate::error::{Error, ErrorKind, WriteEffect};
use crate::model::EntityMetadata;
use crate::planned_step::{PlannedStep, Shortfall};
use crate::value::ModelObjectKey;
use crate::value_types::Timestamp;
use crate::version::Version;

/// The refusal of a write of the object `key`, of `entity`, that a pending
/// write of it already claims.
pub(super) fn already_claimed(entity: EntityMetadata<'_>, key: &ModelObjectKey) -> Error {
    refusal(
        "write-evidence-already-claimed",
        entity,
        key,
        "is already claimed by a pending write this one cannot join",
    )
}

pub(super) fn refusal(
    code: &'static str,
    entity: EntityMetadata<'_>,
    key: &ModelObjectKey,
    why: &str,
) -> Error {
    Error::new(
        ErrorKind::Usage,
        code,
        format!("the {} of key {key} {why}", entity.identity()),
    )
}

pub(crate) const OPTIMISTIC_LOCK_CONFLICT: &str = "optimistic-lock-conflict";

/// The refusal of a write of the objects of `entity` that `keys` name which
/// expected one count of rows and affected another, as `kind` and `code`
/// classify it, with the write effect that records both.
pub(super) fn shortfall(
    entity: EntityMetadata<'_>,
    keys: &[&ModelObjectKey],
    (expected, affected): (u64, u64),
    (kind, code): (ErrorKind, &'static str),
) -> Error {
    let keyed = if keys.len() > 1 { "keys" } else { "key" };
    let spelled = keys
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join(", ");
    Error::new(
        kind,
        code,
        format!(
            "a write of the {} of {keyed} {spelled} expected {expected} row(s) and affected {affected}",
            entity.identity(),
        ),
    )
    .with_write_effect(WriteEffect::new(
        entity.identity().clone(),
        keys.iter().map(|key| key.values().into()).collect(),
        expected,
        affected,
    ))
}

/// The refusal of a write of the object `key` of `entity` that an
/// insertion authorized where no current milestone holds that insertion's
/// anchor once it is read: the write expected the one row it starts from.
pub(super) fn missing_target(entity: EntityMetadata<'_>, key: &ModelObjectKey) -> Error {
    shortfall(
        entity,
        &[key],
        (1, 0),
        (ErrorKind::Conflict, "missing-target"),
    )
}

pub(super) const WRITE_PRECONDITION_FAILED: &str = "write-precondition-failed";

/// The refusal of a write of the object `key` of `entity` whose caller
/// states the revision `stated` and whose stored row `found` describes: the
/// caller's failed precondition, which re-running the transaction states
/// again.
pub(super) fn precondition_failed(
    entity: EntityMetadata<'_>,
    key: &ModelObjectKey,
    stated: &str,
    found: &str,
) -> Error {
    Error::new(
        ErrorKind::Precondition,
        WRITE_PRECONDITION_FAILED,
        format!(
            "the {} of key {key} is written under {stated}, its caller's, and {found}",
            entity.identity(),
        ),
    )
}

/// The failed precondition of a stated target of the temporal object `key`
/// whose caller states the Transaction-Time start `stated` for the current
/// milestone holding `valid_from`, its one current milestone where none,
/// and whose milestone there starts at `found` in Transaction Time, where
/// one stands.
pub(super) fn stated_start_failed(
    entity: EntityMetadata<'_>,
    key: &ModelObjectKey,
    stated: Timestamp,
    valid_from: Option<Timestamp>,
    found: Option<Timestamp>,
) -> Error {
    let milestone = valid_from.map_or_else(
        || "current milestone".to_owned(),
        |instant| format!("current milestone holding Valid-Time instant {instant}"),
    );
    let found = found.map_or_else(
        || format!("no {milestone} stands"),
        |start| format!("its {milestone} starts at {start} in Transaction Time"),
    );
    precondition_failed(
        entity,
        key,
        &format!("Transaction-Time start {stated}"),
        &found,
    )
}

/// The failed precondition [`stated_start_failed`] describes, found in the
/// coverage a flush read for the write: the write expected the one row
/// standing at its caller's start and found none, which its write effect
/// records as a gated statement's shortfall would.
pub(super) fn read_start_failed(
    entity: EntityMetadata<'_>,
    key: &ModelObjectKey,
    stated: Timestamp,
    valid_from: Option<Timestamp>,
    found: Option<Timestamp>,
) -> Error {
    stated_start_failed(entity, key, stated, valid_from, found).with_write_effect(WriteEffect::new(
        entity.identity().clone(),
        Box::new([key.values().into()]),
        1,
        0,
    ))
}

/// Holds `steps`, which own one affected-row count, to what they expect
/// together, classifying a shortfall as their first step's authority and
/// gate say: a gated step's is a detected concurrent write, which a later
/// attempt may not meet. Several steps own one count only as a collapsed
/// unit, whose steps classify alike.
pub(crate) fn enforce(
    entity: EntityMetadata<'_>,
    steps: &[PlannedStep],
    affected: u64,
) -> Result<(), Error> {
    let Some(expected) = steps
        .iter()
        .map(PlannedStep::expected_rows)
        .sum::<Option<u64>>()
    else {
        return Ok(());
    };
    let first = steps.first().unwrap_or_else(|| unreachable!());
    let keys: Vec<&ModelObjectKey> = steps.iter().map(PlannedStep::key).collect();
    let classified =
        |kind, code: &'static str| shortfall(entity, &keys, (expected, affected), (kind, code));
    match affected.cmp(&expected) {
        std::cmp::Ordering::Equal => Ok(()),
        std::cmp::Ordering::Less => Err(match first.on_shortfall() {
            Shortfall::OptimisticLockConflict => {
                classified(ErrorKind::Conflict, OPTIMISTIC_LOCK_CONFLICT).transient()
            }
            Shortfall::StaleWrite => classified(ErrorKind::Conflict, "stale-write"),
            Shortfall::MissingTarget => classified(ErrorKind::Conflict, "missing-target"),
            Shortfall::FailedPrecondition => {
                let stated = first.starting_tx_start().map_or_else(
                    || {
                        format!(
                            "version {}",
                            first.starting_version().map_or(0, Version::get)
                        )
                    },
                    |start| format!("Transaction-Time start {start}"),
                );
                classified(ErrorKind::Precondition, WRITE_PRECONDITION_FAILED)
                    .noting(&format!("its caller states {stated}"))
            }
        }),
        std::cmp::Ordering::Greater => {
            Err(classified(ErrorKind::Internal, "cardinality-corruption"))
        }
    }
}
