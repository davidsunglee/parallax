//! The unit of work: one writable attempt's buffered writes, the admission
//! each keyed write passes at its verb, and the planned steps a flush runs.

mod preparation;

use std::collections::HashMap;

use crate::error::{Error, ErrorKind};
use crate::model::{EntityMetadata, MemberPosition, PersistenceMode};
use crate::planned_step::{ObjectKey, PlannedStep};
use crate::provenance::{AttemptId, InsertionAuthority, Origin, RootId, Stamp};
use crate::supported::plain;
use crate::value::{EntityRow, Value};

use preparation::{assignments, opening};

/// The value a source-backed write was handed: the root and read or
/// insertion that published it, and a row holding at least its key.
/// Its entity is the one the publishing root's model holds, so a value
/// another root published is judged by its own model.
#[derive(Debug, Clone, Copy)]
pub struct Source<'s> {
    root: RootId,
    origin: Origin,
    entity: EntityMetadata<'s>,
    row: &'s EntityRow,
}

impl<'s> Source<'s> {
    #[must_use]
    pub fn new(
        root: RootId,
        origin: Origin,
        entity: EntityMetadata<'s>,
        row: &'s EntityRow,
    ) -> Self {
        Self {
            root,
            origin,
            entity,
            row,
        }
    }
}

/// The members a write states, each with its value, in the order their
/// author stated them: by position from a struct or draft, or by name from
/// Wire input.
#[derive(Debug, Clone)]
pub enum Payload {
    Positioned(Vec<(MemberPosition, Value)>),
    Named(Vec<(String, Value)>),
}

/// What a buffered write does to its object.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Change {
    /// Opens the object's row, under the authority its admission granted.
    Insert(InsertionAuthority),
    /// Assigns the members its row holds beside the key.
    Assign,
    /// Removes the object's row.
    Destroy,
}

#[derive(Debug)]
struct Pending {
    key: ObjectKey,
    row: EntityRow,
    change: Change,
}

/// The verb a source-backed write was handed to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Verb {
    Amend,
    Delete,
}

/// One writable attempt's buffered writes, in the order their verbs admitted
/// them, with the insertions still standing and the objects whose deletion
/// completed.
#[derive(Debug)]
pub(crate) struct UnitOfWork {
    attempt: AttemptId,
    pending: Vec<Pending>,
    standing: HashMap<ObjectKey, InsertionAuthority>,
    deleted: HashMap<ObjectKey, Stamp>,
}

impl UnitOfWork {
    pub(crate) fn new(attempt: AttemptId) -> Self {
        Self {
            attempt,
            pending: Vec::new(),
            standing: HashMap::new(),
            deleted: HashMap::new(),
        }
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.pending.is_empty()
    }

    /// Admits and buffers an insertion of `payload`, answering the row it
    /// opens and the authority it grants.
    pub(crate) fn insert(
        &mut self,
        entity: EntityMetadata<'_>,
        payload: impl FnOnce() -> Payload,
    ) -> Result<(EntityRow, InsertionAuthority), Error> {
        target(entity)?;
        let row = opening(entity, payload())?;
        let key = ObjectKey::of(entity, &row);
        if self.standing.contains_key(&key) {
            return Err(refusal(
                "write-value-already-stored",
                entity,
                &key,
                "is already inserted by this transaction: amend it instead",
            ));
        }
        let authority = InsertionAuthority::grant(self.attempt);
        self.standing.insert(key.clone(), authority);
        self.pending.push(Pending {
            key,
            row: row.clone(),
            change: Change::Insert(authority),
        });
        Ok((row, authority))
    }

    /// Admits and buffers an amendment of `source` by `payload`'s
    /// assignments. One that assigns nothing buffers nothing once its
    /// source is admitted.
    pub(crate) fn amend(
        &mut self,
        root: RootId,
        source: Source<'_>,
        payload: Payload,
    ) -> Result<(), Error> {
        let entity = source.entity;
        let key = self.admit(root, source, Verb::Amend)?;
        let assigned = assignments(entity, payload)?;
        if assigned.present().next().is_none() {
            return Ok(());
        }
        let row = key_row(entity, source.row).overlaid(assigned);
        self.claim(entity, source.origin, &key, row, Change::Assign)
    }

    /// Admits and buffers a deletion of `source`.
    pub(crate) fn delete(&mut self, root: RootId, source: Source<'_>) -> Result<(), Error> {
        let entity = source.entity;
        let key = self.admit(root, source, Verb::Delete)?;
        let row = key_row(entity, source.row);
        self.claim(entity, source.origin, &key, row, Change::Destroy)
    }

    /// Judges the source a write was handed: its provenance, then whether
    /// the current attempt's read or a standing insertion backs it, then
    /// whether its entity admits writes.
    fn admit(&self, root: RootId, source: Source<'_>, verb: Verb) -> Result<ObjectKey, Error> {
        let entity = source.entity;
        let key = ObjectKey::of(entity, source.row);
        let unavailable = || {
            refusal(
                "write-evidence-unavailable",
                entity,
                &key,
                "was not read or inserted by this attempt of a writable transaction",
            )
        };
        let consumed = || {
            refusal(
                "write-evidence-consumed",
                entity,
                &key,
                "was deleted by this transaction after the value was read or inserted",
            )
        };
        if source.root != root {
            return Err(match verb {
                Verb::Amend => refusal(
                    "write-value-foreign-lifecycle",
                    entity,
                    &key,
                    "was read through another database",
                ),
                Verb::Delete => unavailable(),
            });
        }
        match source.origin {
            Origin::Standalone | Origin::ReadOnlyTxn => Err(unavailable()),
            Origin::TxnAttempt(evidence) if evidence.attempt() != self.attempt => {
                Err(unavailable())
            }
            Origin::TxnAttempt(evidence) => self
                .deleted
                .get(&key)
                .is_none_or(|deleted| !evidence.precedes(*deleted))
                .then_some(())
                .ok_or_else(consumed),
            Origin::Inserted(authority) if self.standing.get(&key) == Some(&authority) => Ok(()),
            Origin::Inserted(_) if verb == Verb::Amend => Err(refusal(
                "write-value-not-stored",
                entity,
                &key,
                "is not stored by any read, and no insertion of it stands: insert it instead",
            )),
            Origin::Inserted(authority) if authority.attempt() != self.attempt => {
                Err(unavailable())
            }
            Origin::Inserted(_) => Err(consumed()),
        }?;
        target(entity)?;
        Ok(key)
    }

    /// Joins an admitted write to what the buffer holds for its object, or
    /// refuses it, leaving the buffer as it was.
    fn claim(
        &mut self,
        entity: EntityMetadata<'_>,
        origin: Origin,
        key: &ObjectKey,
        row: EntityRow,
        change: Change,
    ) -> Result<(), Error> {
        let authorized = matches!(origin, Origin::Inserted(_));
        let held = self.pending.iter().rposition(|pending| pending.key == *key);
        match (
            held.map(|index| (index, self.pending[index].change)),
            change,
        ) {
            (None, _) => self.pending.push(Pending {
                key: key.clone(),
                row,
                change,
            }),
            (Some((index, Change::Insert(_))), Change::Destroy) if authorized => {
                self.pending.remove(index);
            }
            (Some((index, Change::Insert(_) | Change::Assign)), Change::Assign)
                if authorized || self.pending[index].change == Change::Assign =>
            {
                self.pending[index].row.overlay(row);
            }
            (Some((index, Change::Assign)), Change::Destroy) => {
                let pending = &mut self.pending[index];
                (pending.row, pending.change) = (row, change);
            }
            (Some((_, Change::Destroy)), Change::Destroy) => {}
            (Some(_), _) => {
                return Err(refusal(
                    "write-evidence-already-claimed",
                    entity,
                    key,
                    "is already claimed by a pending write this one cannot join",
                ));
            }
        }
        if change == Change::Destroy {
            self.standing.remove(key);
        }
        Ok(())
    }

    /// Takes every buffered write as the steps a flush runs, in the order
    /// their verbs admitted them.
    pub(crate) fn plan(&mut self) -> Vec<PlannedStep> {
        self.pending
            .drain(..)
            .map(|Pending { key, row, change }| match change {
                Change::Insert(_) => PlannedStep::Insert { key, row },
                Change::Assign => PlannedStep::Update { key, row },
                Change::Destroy => PlannedStep::Delete { key, row },
            })
            .collect()
    }

    /// Records a step the flush completed: a completed deletion ends every
    /// source of its object.
    pub(crate) fn completed(&mut self, step: &PlannedStep) {
        if let PlannedStep::Delete { key, .. } = step {
            self.deleted.insert(key.clone(), Stamp::now());
        }
    }
}

/// Refuses a write to an entity this build does not write or whose
/// persistence mode admits no write.
fn target(entity: EntityMetadata<'_>) -> Result<(), Error> {
    plain(entity)?;
    if entity.persistence() == PersistenceMode::ReadOnly {
        return Err(Error::new(
            ErrorKind::Usage,
            "read-only-write-target",
            format!("{} is read-only and admits no write", entity.identity()),
        ));
    }
    Ok(())
}

/// `row` with only its key members present.
fn key_row(entity: EntityMetadata<'_>, row: &EntityRow) -> EntityRow {
    entity.key_members().fold(
        EntityRow::absent(entity.attributes().count()),
        |keyed, key| keyed.with(key, row.get(key).cloned().unwrap_or(Value::Null)),
    )
}

fn refusal(code: &'static str, entity: EntityMetadata<'_>, key: &ObjectKey, why: &str) -> Error {
    Error::new(
        ErrorKind::Usage,
        code,
        format!("the {} of key {key} {why}", entity.identity()),
    )
}

/// Holds a step's affected-row count to what it expects.
pub(crate) fn enforce(
    entity: EntityMetadata<'_>,
    step: &PlannedStep,
    affected: u64,
) -> Result<(), Error> {
    let Some(expected) = step.expected_rows() else {
        return Ok(());
    };
    let classified = |kind, code: &'static str| {
        Err(Error::new(
            kind,
            code,
            format!(
                "a write of the {} of key {} expected {expected} row(s) and affected {affected}",
                entity.identity(),
                step.key()
            ),
        ))
    };
    match affected.cmp(&expected) {
        std::cmp::Ordering::Equal => Ok(()),
        std::cmp::Ordering::Less => classified(ErrorKind::Conflict, "missing-target"),
        std::cmp::Ordering::Greater => classified(ErrorKind::Internal, "cardinality-corruption"),
    }
}
