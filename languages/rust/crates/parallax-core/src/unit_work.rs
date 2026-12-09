//! The unit of work: one writable attempt's buffered writes, the admission
//! each keyed write passes at its verb, and the planned steps a flush runs.

mod preparation;

use std::collections::{HashMap, HashSet};

use crate::error::{Error, ErrorKind};
use crate::model::{DomainModel, EntityMetadata, MemberPosition, PersistenceMode};
use crate::planned_step::{ObjectKey, ObjectStateKey, Objects, PlannedStep};
use crate::provenance::{AttemptId, InsertionAuthority, Origin, RootId, Stamp};
use crate::supported::plain;
use crate::value::{EntityRow, Value};
use crate::value_types::ConversionError;
use crate::version::Version;

use preparation::{assignments, opening};

/// The value a source-backed write was handed: the root and read or
/// insertion that published it, and a row holding at least its key and the
/// version a read of a versioned object observed.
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
/// Wire input. A positioned member carries why Parallax cannot store the
/// value it was given in place of the value, which preparation refuses
/// where it judges that member.
#[derive(Debug, Clone)]
pub enum Payload {
    Positioned(Vec<(MemberPosition, Result<Value, ConversionError>)>),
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
    /// The version a versioned object's existing-row write settles against,
    /// which scopes its claim.
    observed: Option<Version>,
    /// Whether the write keeps a statement of its own whatever its
    /// neighbours: an insertion a pending deletion of its object must
    /// precede, or a write its object's insertion authorized.
    barrier: bool,
}

impl Pending {
    /// Whether `next` shares this write's statement when it follows it: two
    /// writes neither of which is a barrier or settles against an observed
    /// version, doing the same to rows of one entity that present the same
    /// members.
    fn collapses_with(&self, next: &Self) -> bool {
        let collapsible = |write: &Self| !write.barrier && write.observed.is_none();
        let members = |row: &EntityRow| row.present().map(|(member, _)| member).collect::<Vec<_>>();
        collapsible(self)
            && collapsible(next)
            && self.key.entity() == next.key.entity()
            && std::mem::discriminant(&self.change) == std::mem::discriminant(&next.change)
            && members(&self.row) == members(&next.row)
    }
}

/// The verb a source-backed write was handed to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Verb {
    Amend,
    Delete,
}

/// One writable attempt's buffered writes, in the order their verbs admitted
/// them, with the insertions still standing, the objects whose deletion
/// completed, and the version each completed update left a state at.
#[derive(Debug)]
pub(crate) struct UnitOfWork {
    attempt: AttemptId,
    pending: Vec<Pending>,
    standing: HashMap<ObjectKey, InsertionAuthority>,
    deleted: HashMap<ObjectKey, Stamp>,
    revised: HashMap<ObjectStateKey, Version>,
}

impl UnitOfWork {
    pub(crate) fn new(attempt: AttemptId) -> Self {
        Self {
            attempt,
            pending: Vec::new(),
            standing: HashMap::new(),
            deleted: HashMap::new(),
            revised: HashMap::new(),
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
        let barrier = self
            .pending
            .iter()
            .any(|pending| pending.key == key && pending.change == Change::Destroy);
        self.pending.push(Pending {
            key,
            row: row.clone(),
            change: Change::Insert(authority),
            observed: None,
            barrier,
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
        let (key, observed) = self.admit(root, source, Verb::Amend)?;
        let assigned = assignments(entity, payload)?;
        if assigned.present().next().is_none() {
            return Ok(());
        }
        let row = key_row(entity, source.row).overlaid(assigned);
        self.claim(entity, source.origin, (&key, observed), row, Change::Assign)
    }

    /// Admits and buffers a deletion of `source`.
    pub(crate) fn delete(&mut self, root: RootId, source: Source<'_>) -> Result<(), Error> {
        let entity = source.entity;
        let (key, observed) = self.admit(root, source, Verb::Delete)?;
        let row = key_row(entity, source.row);
        self.claim(
            entity,
            source.origin,
            (&key, observed),
            row,
            Change::Destroy,
        )
    }

    /// Judges the source a write was handed: its provenance, then whether
    /// the current attempt's read or a standing insertion backs it, then
    /// whether its entity admits writes. Answers the object's key and, for a
    /// versioned object, the version the source's authority reaches.
    fn admit(
        &self,
        root: RootId,
        source: Source<'_>,
        verb: Verb,
    ) -> Result<(ObjectKey, Option<Version>), Error> {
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
        let observed = match entity.version_member() {
            None => None,
            Some(version) => {
                let observed = match source.origin {
                    Origin::Inserted(_) => Some(Version::INITIAL),
                    _ => source.row.get(version).and_then(Version::of),
                };
                Some(self.reached(&key, observed.ok_or_else(unavailable)?))
            }
        };
        Ok((key, observed))
    }

    /// The version a source that observed `observed` reaches: the one this
    /// attempt's completed updates carried that state to, through any number
    /// of them.
    fn reached(&self, key: &ObjectKey, observed: Version) -> Version {
        std::iter::successors(Some(observed), |version| {
            self.revised
                .get(&ObjectStateKey::new(key.clone(), *version))
                .copied()
        })
        .last()
        .unwrap_or(observed)
    }

    /// Joins an admitted write to what the buffer holds for its object, or
    /// refuses it, leaving the buffer as it was.
    /// A versioned object's write claims the state it settles against, and
    /// an insertion's pending opening is claimed by its key alone.
    fn claim(
        &mut self,
        entity: EntityMetadata<'_>,
        origin: Origin,
        (key, observed): (&ObjectKey, Option<Version>),
        row: EntityRow,
        change: Change,
    ) -> Result<(), Error> {
        let authorized = matches!(origin, Origin::Inserted(_));
        let held = self.pending.iter().rposition(|pending| {
            pending.key == *key
                && (matches!(pending.change, Change::Insert(_)) || pending.observed == observed)
        });
        match (
            held.map(|index| (index, self.pending[index].change)),
            change,
        ) {
            (None, _) => {
                let row = match change {
                    Change::Assign => advanced(entity, row, observed)?,
                    _ => row,
                };
                self.pending.push(Pending {
                    key: key.clone(),
                    row,
                    change,
                    observed,
                    barrier: authorized,
                });
            }
            (Some((index, Change::Insert(_))), Change::Destroy) if authorized => {
                self.pending.remove(index);
            }
            (Some((index, Change::Insert(_))), Change::Assign) if authorized => {
                self.pending[index].row.overlay(row);
            }
            (Some((index, Change::Assign)), Change::Assign) => {
                let pending = &mut self.pending[index];
                pending.row.overlay(row);
                pending.barrier |= authorized;
            }
            (Some((index, Change::Assign)), Change::Destroy) => {
                let pending = &mut self.pending[index];
                (pending.row, pending.change) = (row, change);
                pending.barrier |= authorized;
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
    /// their verbs admitted them, each run of adjacent writes that collapse
    /// with one another as one step. A run of updates that assign different
    /// values stays one step per write.
    pub(crate) fn plan(&mut self, model: &DomainModel) -> Vec<PlannedStep> {
        self.pending
            .drain(..)
            .fold(Vec::<Vec<Pending>>::new(), |mut runs, write| {
                match runs.last_mut() {
                    Some(run) if run[0].collapses_with(&write) => run.push(write),
                    _ => runs.push(vec![write]),
                }
                runs
            })
            .into_iter()
            .flat_map(|run| {
                let entity = model.entity_by_id(run[0].key.entity());
                if run[0].change == Change::Assign && !uniform(entity, &run) {
                    run.into_iter().map(|write| step(vec![write])).collect()
                } else {
                    vec![step(run)]
                }
            })
            .collect()
    }

    /// Records a step the flush completed: a completed update carries the
    /// state it settled against to the version it wrote, and a completed
    /// deletion ends every source of its object and every state it reached.
    pub(crate) fn completed(&mut self, step: &PlannedStep) {
        match step {
            PlannedStep::Update {
                observed: Some(observed),
                ..
            } => {
                let next = observed.next();
                self.revised.extend(step.keys().filter_map(|key| {
                    next.map(|next| (ObjectStateKey::new(key.clone(), *observed), next))
                }));
            }
            PlannedStep::Delete { .. } => {
                let deleted = Stamp::now();
                self.deleted
                    .extend(step.keys().map(|key| (key.clone(), deleted)));
                let keys: HashSet<_> = step.keys().collect();
                self.revised.retain(|state, _| !keys.contains(state.key()));
            }
            PlannedStep::Insert { .. } | PlannedStep::Update { .. } => {}
        }
    }
}

/// The step of a run of writes that collapse with one another.
fn step(run: Vec<Pending>) -> PlannedStep {
    let (change, observed) = (run[0].change, run[0].observed);
    let objects: Objects = run
        .into_iter()
        .map(|Pending { key, row, .. }| (key, row))
        .collect();
    match change {
        Change::Insert(_) => PlannedStep::Insert { objects },
        Change::Assign => PlannedStep::Update { objects, observed },
        Change::Destroy => PlannedStep::Delete { objects, observed },
    }
}

/// Whether every write of `run` assigns the values its first one does.
fn uniform(entity: EntityMetadata<'_>, run: &[Pending]) -> bool {
    let assigned =
        |(member, _): &(MemberPosition, &Value)| !entity.member(*member).is_primary_key();
    run[1..].iter().all(|write| {
        run[0]
            .row
            .present()
            .filter(assigned)
            .eq(write.row.present().filter(assigned))
    })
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

/// `row` with a versioned object's version member advanced past the version
/// its write settles against, which an update stores.
fn advanced(
    entity: EntityMetadata<'_>,
    row: EntityRow,
    observed: Option<Version>,
) -> Result<EntityRow, Error> {
    let Some(member) = entity.version_member() else {
        return Ok(row);
    };
    observed
        .and_then(Version::next)
        .and_then(|next| next.value(entity.member(member).neutral_type()))
        .map(|next| row.with(member, next))
        .ok_or_else(|| {
            Error::new(
                ErrorKind::Usage,
                "version-exhausted",
                format!(
                    "the {} observed at version {} has no greater version its member holds",
                    entity.identity(),
                    observed.map_or(0, Version::get)
                ),
            )
        })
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

/// Holds a step's affected-row count to what it expects: a gated step's
/// shortfall is a detected concurrent write, which a later attempt may not
/// meet.
pub(crate) fn enforce(
    entity: EntityMetadata<'_>,
    step: &PlannedStep,
    affected: u64,
) -> Result<(), Error> {
    let Some(expected) = step.expected_rows() else {
        return Ok(());
    };
    let keys = step
        .keys()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join(", ");
    let keyed = if step.is_collapsed() { "keys" } else { "key" };
    let classified = |kind, code: &'static str| {
        Error::new(
            kind,
            code,
            format!(
                "a write of the {} of {keyed} {keys} expected {expected} row(s) and affected {affected}",
                entity.identity(),
            ),
        )
    };
    match affected.cmp(&expected) {
        std::cmp::Ordering::Equal => Ok(()),
        std::cmp::Ordering::Less if step.gate(entity).is_some() => {
            Err(classified(ErrorKind::Conflict, "optimistic-lock-conflict").transient())
        }
        std::cmp::Ordering::Less => Err(classified(ErrorKind::Conflict, "missing-target")),
        std::cmp::Ordering::Greater => {
            Err(classified(ErrorKind::Internal, "cardinality-corruption"))
        }
    }
}
