//! The unit of work: one writable attempt's buffered writes, the admission
//! each keyed write passes at its verb, and the Write Plan a flush runs.

mod preparation;

use std::collections::{HashMap, HashSet};
use std::task::{Poll, Waker};

use crate::concurrency::Concurrency;
use crate::edit::follow;
use crate::error::{Error, ErrorKind, WriteEffect};
use crate::inheritance::judge_write;
use crate::model::{
    DomainModel, EntityMetadata, IndexMetadata, MemberPosition, PersistenceMode, SequencedKey,
};
use crate::planned_step::{
    ChangeKind, EffectShape, EffectSpan, ObjectStateKey, PlannedStep, Shortfall,
};
use crate::provenance::{AttemptId, InsertionAuthority, Origin, RootId, Stamp};
use crate::supported::write_target;
use crate::value::{EntityRow, MemberMask, ObjectKey, Value};
use crate::value_types::ConversionError;
use crate::version::Version;

use preparation::{address, assignments, opening, replacement};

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
pub enum AuthoredMembers {
    ByPosition(Vec<(MemberPosition, Result<Value, ConversionError>)>),
    ByName(Vec<(String, Value)>),
}

/// What a write of an existing object presents as its license.
#[derive(Debug)]
pub enum WriteEvidence<'e> {
    /// An object a read or an insertion of this attempt published.
    Source(Source<'e>),
    /// The object of `entity` whose key is `key`, as it stands at the
    /// `version` its caller states, which no read of this attempt need have
    /// observed.
    Stated {
        entity: EntityMetadata<'e>,
        key: StatedKey,
        version: Version,
    },
}

/// The key value a stated target names its object by, as the surface it
/// arrived through gave it, which decides how a value the key member does
/// not admit is refused.
#[derive(Debug, Clone)]
pub enum StatedKey {
    /// A Typed key field's value, or why Parallax cannot store it.
    Typed(Result<Value, ConversionError>),
    Wire(Value),
}

/// What a write of an existing object does to it. Its payload is built,
/// given the entity, only once the write's target and key are judged, and
/// before any evidence it presents is admitted, since a shape Parallax does
/// not write may have no encoding.
pub enum WriteIntent<'p> {
    /// Assigns the members the payload states, leaving every other as
    /// stored.
    Amend(DeferredPayload<'p>),
    /// States the object's complete writable state, which the payload's
    /// omitted members complete.
    Replace(DeferredPayload<'p>),
    Delete,
}

/// An insertion's row once preparation admitted it, and the members beside
/// its key that its statement writes. A key its key sequence allocates is
/// absent until the allocation keys the opening.
#[derive(Debug)]
pub struct Opening {
    row: EntityRow,
    written: MemberMask,
}

impl Opening {
    /// `entity`'s key when the row omits it, for its key sequence to
    /// allocate.
    pub(crate) fn omitted_key<'m>(&self, entity: EntityMetadata<'m>) -> Option<SequencedKey<'m>> {
        entity
            .sequenced_key()
            .filter(|key| self.row.get(key.member()).is_none())
    }

    /// The opening with `key` allocated for its key member `member`.
    pub(crate) fn keyed(self, member: MemberPosition, key: Value) -> Self {
        Self {
            row: self.row.with(member, key),
            ..self
        }
    }
}

pub type DeferredPayload<'p> =
    Box<dyn FnOnce(EntityMetadata<'_>) -> Result<AuthoredMembers, Error> + Send + 'p>;

/// What licenses a buffered write, with the version a versioned object's
/// write starts from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WriteAuthority {
    /// A read of this attempt observed the row, at the version its write
    /// starts from: the observed one, or the one this attempt's completed
    /// writes carried it to.
    StateObserved(Version),
    /// A read of this attempt holds the shared lock on an unversioned row.
    UnversionedLocked,
    /// This attempt's own insertion. A write of the row it stored starts
    /// from the version this attempt's writes left a versioned row at; the
    /// insertion itself, and a write of an unversioned row, start from none.
    InsertionAuthorized(InsertionAuthority, Option<Version>),
    /// The version its caller states the object stands at, which never
    /// changes: no read or completed write of this attempt replaces it.
    VersionConditioned(Version),
}

impl WriteAuthority {
    /// The version the write starts from, which a gate compares and an
    /// update advances.
    fn version(self) -> Option<Version> {
        match self {
            Self::StateObserved(version) | Self::VersionConditioned(version) => Some(version),
            Self::UnversionedLocked => None,
            Self::InsertionAuthorized(_, version) => version,
        }
    }

    fn is_conditioned(self) -> bool {
        matches!(self, Self::VersionConditioned(_))
    }

    /// How a shortfall of a write under this authority is classified: by
    /// its gate, and where it has none, by whether it starts from a version.
    fn shortfall(self, gated: bool) -> Shortfall {
        match (gated, self.version()) {
            (true, _) if self.is_conditioned() => Shortfall::FailedPrecondition,
            (true, _) => Shortfall::OptimisticLockConflict,
            (false, Some(_)) => Shortfall::StaleWrite,
            (false, None) => Shortfall::MissingTarget,
        }
    }
}

#[derive(Debug)]
struct PendingWrite {
    /// The only holder of the object's entity and key.
    key: ObjectKey,
    change: ChangeKind,
    /// The version member the write's gate compares.
    gate: Option<MemberPosition>,
    /// The members the write states beside its key, each with its value.
    row: EntityRow,
    authority: WriteAuthority,
    /// Whether the write keeps a statement of its own, in its authored
    /// place, whatever its neighbours, for how it was admitted: an insertion
    /// that must follow a pending deletion of its object, or a write its
    /// object's insertion authorized.
    barrier: bool,
    /// Whether the write is an update assigning a member of a unique key
    /// other than the primary key, whose value one object may hand another,
    /// so that it keeps its authored place as a barrier does.
    hands_unique_value: bool,
}

impl PendingWrite {
    fn shape(&self) -> EffectShape<'_> {
        EffectShape {
            change: self.change,
            stated: self.row.members(),
            gate: self.gate,
        }
    }

    fn keeps_place(&self) -> bool {
        self.barrier || self.hands_unique_value
    }

    /// Whether `next` joins this write's membership when it follows it: two
    /// updates or deletions of one entity and one shape, neither of which is
    /// a barrier or starts from a version.
    fn collapses_with(&self, next: &Self) -> bool {
        let collapsible = |write: &Self| {
            !write.keeps_place()
                && write.change != ChangeKind::Insert
                && write.authority.version().is_none()
        };
        collapsible(self)
            && collapsible(next)
            && self.key.entity() == next.key.entity()
            && self.shape() == next.shape()
    }
}

/// The verb a source-backed write was handed to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Verb {
    Amend,
    Delete,
}

/// How an admitted write joins what the buffer holds for its object.
#[derive(Debug, Clone, Copy)]
enum Join {
    /// It opens a pending write of its own.
    Open,
    /// It deletes an object whose insertion is still pending, which cancels
    /// that insertion.
    CancelOpening(usize),
    /// Its stated members fold over the pending write's.
    Overlay(usize),
    /// It deletes an object whose update is pending, in that update's place.
    Supersede(usize),
    /// It deletes an object whose deletion is already pending.
    Repeat(usize),
}

/// A write judged and ready to join the buffer, beside what a write under
/// the Locking strategy needs first: a stated target's participation in its
/// object's stored state, proved by a pending write of that state or by an
/// acquisition.
#[derive(Debug)]
pub(crate) struct Prepared<'e> {
    entity: EntityMetadata<'e>,
    write: PendingWrite,
    /// Whether the write must participate in its object's stored state
    /// before it joins the buffer.
    participates: bool,
    /// The settled count of changes at which an acquisition proved that
    /// state, none where a flush was in flight when its read was asked for.
    proved_at: Option<u64>,
}

/// Whether a prepared write joined the buffer.
#[derive(Debug)]
pub(crate) enum Buffered<'e> {
    Joined,
    /// Nothing proves the stored state the write starts from: the stored row
    /// is read under the shared lock, and the write offered again once
    /// [`UnitOfWork::proved`] holds what that read found.
    Unproven(Box<Acquisition<'e>>),
}

/// A stated target's stored state to read, as the buffer stood when its
/// read was asked for.
#[derive(Debug)]
pub(crate) struct Acquisition<'e> {
    prepared: Prepared<'e>,
    at: Option<u64>,
}

impl<'e> Acquisition<'e> {
    pub(crate) fn entity(&self) -> EntityMetadata<'e> {
        self.prepared.entity
    }

    /// The key values of the object whose row is read.
    pub(crate) fn key(&self) -> &[Value] {
        self.prepared.write.key.values()
    }
}

/// One writable attempt's buffered writes, in the order their verbs admitted
/// them, with the insertions still standing, every object an insertion of
/// this attempt opened, the objects whose deletion completed, the version
/// each completed update left a state at, how many changes flushes took
/// from the buffer and how many of those completed, and the source writes
/// waiting for the changes in flight to complete.
#[derive(Debug)]
pub(crate) struct UnitOfWork {
    attempt: AttemptId,
    pending: Vec<PendingWrite>,
    standing: HashMap<ObjectKey, InsertionAuthority>,
    opened: HashSet<ObjectKey>,
    deleted: HashMap<ObjectKey, Stamp>,
    revised: HashMap<ObjectStateKey, Version>,
    planned: u64,
    changes: u64,
    waiting: Vec<Waker>,
}

impl UnitOfWork {
    pub(crate) fn new(attempt: AttemptId) -> Self {
        Self {
            attempt,
            pending: Vec::new(),
            standing: HashMap::new(),
            opened: HashSet::new(),
            deleted: HashMap::new(),
            revised: HashMap::new(),
            planned: 0,
            changes: 0,
            waiting: Vec::new(),
        }
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.pending.is_empty()
    }

    /// The count of completed changes while no change a flush took is still
    /// to complete: the only state an acquisition proves, since a change in
    /// flight may run on either side of the acquisition's read.
    fn settled(&self) -> Option<u64> {
        (self.planned == self.changes).then_some(self.changes)
    }

    /// Ready once no change a flush took is still to complete, since a
    /// source's admission judges it against what this attempt's completed
    /// changes left of its object. Until then `waker` is woken when the
    /// changes in flight complete or the attempt is doomed.
    pub(crate) fn poll_settled(&mut self, waker: &Waker) -> Poll<()> {
        if self.settled().is_some() {
            return Poll::Ready(());
        }
        if !self.waiting.iter().any(|waiting| waiting.will_wake(waker)) {
            self.waiting.push(waker.clone());
        }
        Poll::Pending
    }

    /// Wakes every write waiting for the changes in flight, which completed
    /// or will not.
    pub(crate) fn wake(&mut self) {
        self.waiting.drain(..).for_each(Waker::wake);
    }

    /// Judges an insertion of `payload` into `entity`: its target, then the
    /// row it opens, a key its key sequence allocates named among its
    /// members.
    pub(crate) fn open(
        entity: EntityMetadata<'_>,
        payload: impl FnOnce() -> AuthoredMembers,
    ) -> Result<Opening, Error> {
        target(entity)?;
        let payload = payload();
        let allocated = entity.sequenced_key().map(|key| key.attribute().name());
        family_judged(entity, Some(&payload), allocated)?;
        let (row, written) = opening(entity, payload)?;
        Ok(Opening { row, written })
    }

    /// Buffers the insertion `opening` judged, whose key it holds, answering
    /// the row it opens and the authority it grants.
    pub(crate) fn insert(
        &mut self,
        entity: EntityMetadata<'_>,
        opening: Opening,
    ) -> Result<(EntityRow, InsertionAuthority), Error> {
        let Opening { row, written } = opening;
        let key = ObjectKey::of(entity, &row).unwrap_or_else(|| unreachable!());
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
        self.opened.insert(key.clone());
        let barrier = self
            .pending
            .iter()
            .any(|pending| pending.key == key && pending.change == ChangeKind::Delete);
        self.pending.push(PendingWrite {
            key,
            change: ChangeKind::Insert,
            gate: None,
            row: row.clone().without(|member| !written.contains(member)),
            authority: WriteAuthority::InsertionAuthorized(authority, None),
            barrier,
            hands_unique_value: false,
        });
        Ok((row, authority))
    }

    /// Judges a write of an existing object under the attempt's concurrency
    /// `preference`: a source's provenance, then the write itself as
    /// [`judge_keyed`] judges it, a stated target's revision judged between
    /// its key and its payload, then the evidence a source holds. An
    /// amendment that assigns nothing comes to nothing once its evidence is
    /// admitted.
    pub(crate) fn prepare<'e>(
        &self,
        root: RootId,
        preference: Concurrency,
        evidence: WriteEvidence<'e>,
        intent: WriteIntent<'_>,
    ) -> Result<Option<Prepared<'e>>, Error> {
        let verb = match intent {
            WriteIntent::Amend(_) | WriteIntent::Replace(_) => Verb::Amend,
            WriteIntent::Delete => Verb::Delete,
        };
        let (entity, key, change, authority) = match evidence {
            WriteEvidence::Source(source) => {
                let entity = source.entity;
                let key = ObjectKey::of(entity, source.row).unwrap_or_else(|| unreachable!());
                self.provenance(root, source, &key, verb)?;
                let (key, change) = keyed(entity, || Ok(key), intent)?;
                let authority = self.admit(root, source, &key)?;
                (entity, key, change, authority)
            }
            WriteEvidence::Stated {
                entity,
                key,
                version,
            } => {
                let (key, change) = keyed(entity, || conditioned(entity, key), intent)?;
                (
                    entity,
                    key,
                    change,
                    WriteAuthority::VersionConditioned(version),
                )
            }
        };
        let Some(KeyedChange { change, row }) = change else {
            return Ok(None);
        };
        let gate = gate(entity, preference);
        Ok(Some(Prepared {
            entity,
            participates: authority.is_conditioned() && gate.is_none(),
            write: PendingWrite {
                key,
                change,
                gate,
                row,
                authority,
                barrier: false,
                hands_unique_value: false,
            },
            proved_at: None,
        }))
    }

    /// Joins a prepared write to what the buffer holds for its object, or
    /// refuses it, leaving the buffer as it was. A write that must
    /// participate in its object's stored state joins only once a pending
    /// write of that state stands in, or an acquisition proved it with no
    /// change in flight when its read was asked for and none taken since.
    pub(crate) fn buffer<'e>(&mut self, prepared: Prepared<'e>) -> Result<Buffered<'e>, Error> {
        let join = self.join(prepared.entity, &prepared.write)?;
        let stands_in = || {
            self.pending.iter().any(|pending| {
                pending.key == prepared.write.key
                    && pending.change != ChangeKind::Insert
                    && pending.authority.version() == prepared.write.authority.version()
            })
        };
        let proved = prepared.proved_at.is_some() && prepared.proved_at == self.settled();
        if prepared.participates && !proved && !stands_in() {
            return Ok(Buffered::Unproven(Box::new(Acquisition {
                prepared,
                at: self.settled(),
            })));
        }
        self.apply(prepared.write, join);
        Ok(Buffered::Joined)
    }

    /// The write `acquisition` asked for, offered again once the read of its
    /// stored row found `stored`: the version that row stands at, or none
    /// where no row stands.
    ///
    /// # Errors
    ///
    /// `write-precondition-failed` of kind [`ErrorKind::Precondition`] where
    /// no row stands at the version the caller states.
    pub(crate) fn proved(
        acquisition: Acquisition<'_>,
        stored: Option<Version>,
    ) -> Result<Prepared<'_>, Error> {
        let Acquisition { prepared, at } = acquisition;
        let stated = prepared.write.authority.version();
        if stored != stated {
            let stated = stated.map_or(0, Version::get);
            let found = stored.map_or_else(
                || "no row stands".to_owned(),
                |stored| format!("its row stands at version {stored}"),
            );
            return Err(Error::new(
                ErrorKind::Precondition,
                WRITE_PRECONDITION_FAILED,
                format!(
                    "the {} of key {} is written under version {stated}, its caller's, and {found}",
                    prepared.entity.identity(),
                    prepared.write.key,
                ),
            ));
        }
        Ok(Prepared {
            proved_at: at,
            ..prepared
        })
    }

    /// Refuses a source an amendment or replacement of the object `key` was
    /// handed for its provenance alone: a value another database read, or an
    /// inserted one whose insertion no longer stands.
    fn provenance(
        &self,
        root: RootId,
        source: Source<'_>,
        key: &ObjectKey,
        verb: Verb,
    ) -> Result<(), Error> {
        if verb != Verb::Amend {
            return Ok(());
        }
        if source.root != root {
            return Err(refusal(
                "write-value-foreign-lifecycle",
                source.entity,
                key,
                "was read through another database",
            ));
        }
        match source.origin {
            Origin::Inserted(authority) if self.standing.get(key) != Some(&authority) => {
                Err(refusal(
                    "write-value-not-stored",
                    source.entity,
                    key,
                    "is not stored by any read, and no insertion of it stands: insert it instead",
                ))
            }
            _ => Ok(()),
        }
    }

    /// Judges the source a write of the object `key` was handed, whose
    /// provenance [`Self::provenance`] admitted: whether the current
    /// attempt's read or a standing insertion backs it. Answers the
    /// authority the source grants its write.
    fn admit(
        &self,
        root: RootId,
        source: Source<'_>,
        key: &ObjectKey,
    ) -> Result<WriteAuthority, Error> {
        let entity = source.entity;
        let unavailable = || {
            refusal(
                "write-evidence-unavailable",
                entity,
                key,
                "was not read or inserted by this attempt of a writable transaction",
            )
        };
        let consumed = || {
            refusal(
                "write-evidence-consumed",
                entity,
                key,
                "was deleted by this transaction after the value was read or inserted",
            )
        };
        if source.root != root {
            return Err(unavailable());
        }
        match source.origin {
            Origin::Standalone | Origin::ReadOnlyTxn => Err(unavailable()),
            Origin::TxnAttempt(evidence) if evidence.attempt() != self.attempt => {
                Err(unavailable())
            }
            Origin::TxnAttempt(evidence) => self
                .deleted
                .get(key)
                .is_none_or(|deleted| !evidence.precedes(*deleted))
                .then_some(())
                .ok_or_else(consumed),
            Origin::Inserted(authority) if self.standing.get(key) == Some(&authority) => Ok(()),
            Origin::Inserted(authority) if authority.attempt() != self.attempt => {
                Err(unavailable())
            }
            Origin::Inserted(_) => Err(consumed()),
        }?;
        let authority = match (entity.version_member(), source.origin) {
            (None, Origin::Inserted(authority)) => {
                WriteAuthority::InsertionAuthorized(authority, None)
            }
            (None, _) => WriteAuthority::UnversionedLocked,
            (Some(_), Origin::Inserted(authority)) => WriteAuthority::InsertionAuthorized(
                authority,
                Some(self.reached(key, Version::INITIAL)),
            ),
            (Some(version), _) => {
                let observed = source
                    .row
                    .get(version)
                    .and_then(Version::of)
                    .ok_or_else(unavailable)?;
                WriteAuthority::StateObserved(self.reached(key, observed))
            }
        };
        Ok(authority)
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

    /// How `write` joins what the buffer holds for its object, or its
    /// refusal. A versioned object's write claims the state it starts from,
    /// and an insertion's pending opening is claimed by its key alone. A
    /// write its caller conditioned claims its object whole: it is refused
    /// for an object this attempt inserted, and beside a pending write of
    /// another state, as a write of another state is beside it.
    fn join(&self, entity: EntityMetadata<'_>, write: &PendingWrite) -> Result<Join, Error> {
        let already_claimed = || {
            refusal(
                "write-evidence-already-claimed",
                entity,
                &write.key,
                "is already claimed by a pending write this one cannot join",
            )
        };
        if write.authority.is_conditioned() && self.opened.contains(&write.key) {
            return Err(refusal(
                "write-evidence-inserted",
                entity,
                &write.key,
                "was inserted by this transaction, so no caller's version describes it: \
                 write it through the inserted object or a read of it",
            ));
        }
        let rival = self.pending.iter().any(|pending| {
            pending.key == write.key
                && pending.change != ChangeKind::Insert
                && pending.authority.version() != write.authority.version()
                && (pending.authority.is_conditioned() || write.authority.is_conditioned())
        });
        if rival {
            return Err(already_claimed());
        }
        let authorized = matches!(write.authority, WriteAuthority::InsertionAuthorized(..));
        let held = self.pending.iter().rposition(|pending| {
            pending.key == write.key
                && (pending.change == ChangeKind::Insert
                    || pending.authority.version() == write.authority.version())
        });
        match (
            held.map(|index| (index, self.pending[index].change)),
            write.change,
        ) {
            (None, _) => Ok(Join::Open),
            (Some((index, ChangeKind::Insert)), ChangeKind::Delete) if authorized => {
                Ok(Join::CancelOpening(index))
            }
            (Some((index, ChangeKind::Insert)), ChangeKind::Update) if authorized => {
                Ok(Join::Overlay(index))
            }
            (Some((index, ChangeKind::Update)), ChangeKind::Update) => Ok(Join::Overlay(index)),
            (Some((index, ChangeKind::Update)), ChangeKind::Delete) => Ok(Join::Supersede(index)),
            (Some((index, ChangeKind::Delete)), ChangeKind::Delete) => Ok(Join::Repeat(index)),
            (Some(_), _) => Err(already_claimed()),
        }
    }

    /// Buffers `write` as `join` says. A write that folds into a pending
    /// one passes on its caller's condition, so a gated shortfall of the
    /// folded write is that caller's failed precondition.
    fn apply(&mut self, write: PendingWrite, join: Join) {
        let authorized = matches!(write.authority, WriteAuthority::InsertionAuthorized(..));
        let (key, change) = (write.key.clone(), write.change);
        let fold = |pending: &mut PendingWrite, authority: WriteAuthority| {
            pending.barrier |= authorized;
            if authority.is_conditioned() {
                pending.authority = authority;
            }
        };
        match join {
            Join::Open => {
                if change == ChangeKind::Update
                    && write.authority.version().is_none()
                    && write.row.present().next().is_none()
                {
                    return;
                }
                self.pending.push(PendingWrite {
                    barrier: authorized,
                    ..write
                });
            }
            Join::CancelOpening(index) => {
                self.pending.remove(index);
            }
            Join::Overlay(index) => {
                let pending = &mut self.pending[index];
                follow(&mut pending.row, &write.row);
                if pending.change != ChangeKind::Insert {
                    fold(pending, write.authority);
                }
            }
            Join::Supersede(index) => {
                let pending = &mut self.pending[index];
                (pending.change, pending.gate, pending.row) = (write.change, write.gate, write.row);
                fold(pending, write.authority);
            }
            Join::Repeat(index) => {
                if write.authority.is_conditioned() {
                    self.pending[index].authority = write.authority;
                }
            }
        }
        if change == ChangeKind::Delete {
            self.standing.remove(&key);
        }
    }

    /// Settle only surviving updates before draining the buffer. A planning
    /// refusal leaves the caller free to supersede the update with a delete.
    pub(crate) fn plan(&mut self, model: &DomainModel) -> Result<WritePlan, Error> {
        for write in &mut self.pending {
            let entity = model.entity_by_id(write.key.entity());
            if write.change == ChangeKind::Update {
                advance(entity, write)?;
            }
            write.hands_unique_value = hands_unique_value(entity, write.shape());
        }
        let units = memberships(self.pending.drain(..));
        let same_row = |left: &ObjectKey, right: &ObjectKey| same_row(model, left, right);
        let groups: Vec<WriteGroup> = phases(
            units,
            |unit| model.entity_by_id(unit[0].key.entity()).referential_rank(),
            same_row,
        )
        .into_iter()
        .flat_map(|phase| groups(phase, same_row))
        .map(WriteGroup::of)
        .collect();
        self.planned += groups
            .iter()
            .map(|group| group.steps.len() as u64)
            .sum::<u64>();
        Ok(WritePlan { groups })
    }

    /// Records a Write Group the flush completed: each completed update
    /// carries the state it started from to the version it wrote, and each
    /// completed deletion ends every source of its object and every state it
    /// reached.
    pub(crate) fn completed(&mut self, model: &DomainModel, group: &WriteGroup) {
        self.changes += group.steps.len() as u64;
        let deleted = Stamp::now();
        for step in &group.steps {
            match (step.shape().change, step.version()) {
                (ChangeKind::Update, Some(version)) => {
                    let produced = model
                        .entity_by_id(step.entity())
                        .version_member()
                        .and_then(|member| step.row().get(member))
                        .and_then(Version::of);
                    self.revised.extend(
                        produced
                            .map(|next| (ObjectStateKey::new(step.key().clone(), version), next)),
                    );
                }
                (ChangeKind::Delete, _) => {
                    self.deleted.insert(step.key().clone(), deleted);
                    self.revised.retain(|state, _| state.key() != step.key());
                }
                (ChangeKind::Insert | ChangeKind::Update, _) => {}
            }
        }
        if self.settled().is_some() {
            self.wake();
        }
    }
}

/// The most writes one Write Group holds.
const WRITES_PER_GROUP: usize = 1024;

/// One flush's Write Groups, in the order they run.
#[derive(Debug)]
pub(crate) struct WritePlan {
    groups: Vec<WriteGroup>,
}

impl WritePlan {
    pub(crate) fn groups(&self) -> &[WriteGroup] {
        &self.groups
    }
}

/// Writes that run and complete together: one step each, and the spans of
/// adjacent steps each statement submits.
#[derive(Debug)]
pub(crate) struct WriteGroup {
    steps: Box<[PlannedStep]>,
    spans: Box<[EffectSpan]>,
}

impl WriteGroup {
    /// The group of `units`, in order. A membership and a barrier are each
    /// a span of their own; any other write joins the span before it where
    /// that span's writes are of its entity and shape and take another.
    fn of(units: Vec<Unit>) -> Self {
        let mut steps: Vec<PlannedStep> = Vec::new();
        let mut spans: Vec<EffectSpan> = Vec::new();
        let mut open = false;
        for unit in units {
            let start = steps.len();
            let membership = unit.len() > 1;
            let alone = membership || unit[0].keeps_place();
            let like = open && !alone && {
                let previous = &steps[start - 1];
                previous.entity() == unit[0].key.entity() && previous.shape() == unit[0].shape()
            };
            steps.extend(unit.into_iter().map(step));
            match spans.last_mut() {
                Some(span) if like => {
                    *span = EffectSpan::new(span.steps().start..steps.len(), false);
                }
                _ => spans.push(EffectSpan::new(start..steps.len(), membership)),
            }
            open = !alone;
        }
        Self {
            steps: steps.into(),
            spans: spans.into(),
        }
    }

    pub(crate) fn spans(&self) -> &[EffectSpan] {
        &self.spans
    }

    /// The steps `span` submits.
    pub(crate) fn steps(&self, span: &EffectSpan) -> &[PlannedStep] {
        &self.steps[span.steps()]
    }
}

/// A buffered write alone, or the writes of one membership, which share one
/// step's statement and owe one count together.
type Unit = Vec<PendingWrite>;

/// `writes`, in the order their verbs admitted them, each run of adjacent
/// writes that collapse with one another one membership, unless it is a run
/// of updates that do not all assign the same values, whose writes then
/// stand alone.
fn memberships(writes: impl Iterator<Item = PendingWrite>) -> Vec<Unit> {
    writes
        .fold(Vec::<Unit>::new(), |mut runs, write| {
            match runs.last_mut() {
                Some(run) if run[0].collapses_with(&write) => run.push(write),
                _ => runs.push(vec![write]),
            }
            runs
        })
        .into_iter()
        .flat_map(|run| {
            if run[1..].iter().all(|write| write.row == run[0].row) {
                vec![run]
            } else {
                run.into_iter().map(|write| vec![write]).collect()
            }
        })
        .collect()
}

/// `units` as mutation phases in flush order: the inserts in ascending
/// `rank`, then the updates in the order given, then the deletions in
/// descending rank, each a phase unless empty. An insertion of an object
/// whose deletion its run still holds opens a later run of phases, so that
/// deletion precedes it while what follows it orders with it.
fn phases(
    units: Vec<Unit>,
    rank: impl Fn(&Unit) -> u32,
    same_row: impl Fn(&ObjectKey, &ObjectKey) -> bool,
) -> Vec<Vec<Unit>> {
    let mut phases = Vec::new();
    let mut close = |[mut inserts, updates, mut deletes]: [Vec<Unit>; 3]| {
        inserts.sort_by_key(&rank);
        deletes.sort_by_key(|unit| std::cmp::Reverse(rank(unit)));
        phases.extend(
            [inserts, updates, deletes]
                .into_iter()
                .filter(|phase| !phase.is_empty()),
        );
    };
    let mut region: [Vec<Unit>; 3] = Default::default();
    for unit in units {
        let phase = match unit[0].change {
            ChangeKind::Insert
                if region[2]
                    .iter()
                    .flatten()
                    .any(|removal| same_row(&removal.key, &unit[0].key)) =>
            {
                close(std::mem::take(&mut region));
                0
            }
            ChangeKind::Insert => 0,
            ChangeKind::Update => 1,
            ChangeKind::Delete => 2,
        };
        region[phase].push(unit);
    }
    close(region);
    phases
}

/// `phase`'s units as the units of its Write Groups, in order: a group ends
/// where it holds as many writes as it may, or where the next unit writes a
/// row it already writes.
fn groups(phase: Vec<Unit>, same_row: impl Fn(&ObjectKey, &ObjectKey) -> bool) -> Vec<Vec<Unit>> {
    phase
        .into_iter()
        .fold(Vec::<Vec<Unit>>::new(), |mut groups, unit| {
            let joins = groups.last().is_some_and(|group| {
                group.iter().map(Vec::len).sum::<usize>() + unit.len() <= WRITES_PER_GROUP
                    && !group
                        .iter()
                        .flatten()
                        .any(|held| unit.iter().any(|write| same_row(&write.key, &held.key)))
            });
            match groups.last_mut() {
                Some(group) if joins => group.push(unit),
                _ => groups.push(vec![unit]),
            }
            groups
        })
}

/// The step a write settles to, its shortfall classified by its authority
/// and gate.
fn step(write: PendingWrite) -> PlannedStep {
    let PendingWrite {
        key,
        change,
        gate,
        row,
        authority,
        ..
    } = write;
    let on_shortfall = authority.shortfall(gate.is_some());
    PlannedStep::new(key, (change, gate), row, authority.version(), on_shortfall)
}

/// Whether a write of `shape` to an object of `entity` assigns a member of
/// a unique key other than the primary key.
fn hands_unique_value(entity: EntityMetadata<'_>, shape: EffectShape<'_>) -> bool {
    shape.change == ChangeKind::Update
        && entity
            .indices()
            .filter(IndexMetadata::unique)
            .flat_map(|index| index.attributes())
            .filter(|attribute| !attribute.is_primary_key())
            .filter_map(|attribute| entity.member_named(attribute.name()))
            .any(|member| shape.stated.contains(member))
}

/// The version member a write of an existing row of `entity` gates on
/// under `preference`, where its strategy gates.
fn gate(entity: EntityMetadata<'_>, preference: Concurrency) -> Option<MemberPosition> {
    entity.version_member().filter(|_| entity.gates(preference))
}

/// What a judged write of an existing object asks of it: the change it
/// makes, and the members that change states beside the object's key.
#[derive(Debug)]
pub struct KeyedChange {
    change: ChangeKind,
    row: EntityRow,
}

/// Judges a write of the object of `entity` that `key` names against the
/// model alone. It holds no read, buffer or port, so it issues no statement.
/// It judges first whether the target admits a write, a read-only family
/// admitting none, then the key, then the payload's subtype shape and member
/// names before any of its values. Every write of an existing object the
/// unit of work prepares crosses this judgment. Answers what the write asks,
/// or `None` for an amendment that assigns nothing.
///
/// # Errors
///
/// The first rule the write breaks, in the order above.
pub fn judge_keyed(
    entity: EntityMetadata<'_>,
    key: StatedKey,
    intent: WriteIntent<'_>,
) -> Result<Option<KeyedChange>, Error> {
    keyed(entity, || address(entity, key), intent).map(|(_, change)| change)
}

/// Judges a write of an existing object of `entity`: its target, then the
/// object `addressed` names, then what `intent` asks of it.
fn keyed(
    entity: EntityMetadata<'_>,
    addressed: impl FnOnce() -> Result<ObjectKey, Error>,
    intent: WriteIntent<'_>,
) -> Result<(ObjectKey, Option<KeyedChange>), Error> {
    target(entity)?;
    let key = addressed()?;
    let key_name = Some(entity.primary_key().name());
    let change = match intent {
        WriteIntent::Amend(payload) => {
            let payload = payload(entity)?;
            family_judged(entity, Some(&payload), key_name)?;
            let row = assignments(entity, payload)?;
            let assigns = row.present().next().is_some();
            assigns.then_some(KeyedChange {
                change: ChangeKind::Update,
                row,
            })
        }
        WriteIntent::Replace(payload) => {
            let payload = payload(entity)?;
            family_judged(entity, Some(&payload), key_name)?;
            Some(KeyedChange {
                change: ChangeKind::Update,
                row: replacement(entity, &key, payload)?,
            })
        }
        WriteIntent::Delete => {
            family_judged(entity, None, key_name)?;
            Some(KeyedChange {
                change: ChangeKind::Delete,
                row: EntityRow::default(),
            })
        }
    };
    Ok((key, change))
}

/// The object a stated target of `entity` names by `key`, refused where
/// `entity` has no version its caller could state.
fn conditioned(entity: EntityMetadata<'_>, key: StatedKey) -> Result<ObjectKey, Error> {
    let key = address(entity, key)?;
    if entity.version_member().is_none() {
        return Err(Error::new(
            ErrorKind::Usage,
            "write-instruction-invalid",
            format!(
                "{} has no version a caller could state, so no write can tell a change since \
                 its caller's read: write it through a read of this transaction instead",
                entity.identity()
            ),
        ));
    }
    Ok(key)
}

/// Refuses a write to an entity whose persistence mode admits no write, and
/// then one this build does not write.
fn target(entity: EntityMetadata<'_>) -> Result<(), Error> {
    if entity.persistence() == PersistenceMode::ReadOnly {
        return Err(Error::new(
            ErrorKind::Usage,
            "read-only-write-target",
            format!("{} is read-only and admits no write", entity.identity()),
        ));
    }
    write_target(entity)
}

/// Judges a write of `members` to `entity` under its family's write
/// protocol: their names, whether their author named or positioned them,
/// with `key` beside them where the write states its key apart from them.
fn family_judged(
    entity: EntityMetadata<'_>,
    members: Option<&AuthoredMembers>,
    key: Option<&str>,
) -> Result<(), Error> {
    let names: Option<Vec<&str>> = members.map(|members| {
        let authored: Vec<&str> = match members {
            AuthoredMembers::ByPosition(members) => members
                .iter()
                .map(|&(member, _)| entity.member(member).name())
                .collect(),
            AuthoredMembers::ByName(members) => {
                members.iter().map(|(name, _)| name.as_str()).collect()
            }
        };
        authored.into_iter().chain(key).collect()
    });
    judge_write(entity, names.as_deref())
}

/// Whether `left` and `right` key one stored row: the same key of one
/// family, whose members' rows share its key space.
fn same_row(model: &DomainModel, left: &ObjectKey, right: &ObjectKey) -> bool {
    let root = |key: &ObjectKey| model.entity_by_id(key.entity()).family_root().id();
    left.values() == right.values() && root(left) == root(right)
}

/// Derive the assignment from the starting revision even when planning
/// resumes after another update was refused.
fn advance(entity: EntityMetadata<'_>, write: &mut PendingWrite) -> Result<(), Error> {
    let Some(member) = entity.version_member() else {
        return Ok(());
    };
    let start = write.authority.version();
    let next = start
        .and_then(Version::next)
        .and_then(|next| next.value(entity.member(member).neutral_type()))
        .ok_or_else(|| {
            Error::new(
                ErrorKind::Usage,
                "version-exhausted",
                format!(
                    "the {} observed at version {} has no greater version its member holds",
                    entity.identity(),
                    start.map_or(0, Version::get)
                ),
            )
        })?;
    write
        .row
        .overlay(&std::iter::once((member, next)).collect());
    Ok(())
}

fn refusal(code: &'static str, entity: EntityMetadata<'_>, key: &ObjectKey, why: &str) -> Error {
    Error::new(
        ErrorKind::Usage,
        code,
        format!("the {} of key {key} {why}", entity.identity()),
    )
}

pub(crate) const OPTIMISTIC_LOCK_CONFLICT: &str = "optimistic-lock-conflict";

const WRITE_PRECONDITION_FAILED: &str = "write-precondition-failed";

/// Holds `steps`, which own one affected-row count, to what they expect
/// together, classifying a shortfall as their first step's authority and
/// gate say: a gated step's is a detected concurrent write, which a later
/// attempt may not meet. Several steps own one count only as a membership,
/// whose steps classify alike.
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
    let keys = steps
        .iter()
        .map(|step| step.key().to_string())
        .collect::<Vec<_>>()
        .join(", ");
    let keyed = if steps.len() > 1 { "keys" } else { "key" };
    let classified = |kind, code: &'static str| {
        Error::new(
            kind,
            code,
            format!(
                "a write of the {} of {keyed} {keys} expected {expected} row(s) and affected {affected}",
                entity.identity(),
            ),
        )
        .with_write_effect(WriteEffect::new(
            entity.identity().clone(),
            steps.iter().map(|step| step.key().values().into()).collect(),
            expected,
            affected,
        ))
    };
    match affected.cmp(&expected) {
        std::cmp::Ordering::Equal => Ok(()),
        std::cmp::Ordering::Less => Err(match first.on_shortfall() {
            Shortfall::OptimisticLockConflict => {
                classified(ErrorKind::Conflict, OPTIMISTIC_LOCK_CONFLICT).transient()
            }
            Shortfall::StaleWrite => classified(ErrorKind::Conflict, "stale-write"),
            Shortfall::MissingTarget => classified(ErrorKind::Conflict, "missing-target"),
            Shortfall::FailedPrecondition => {
                classified(ErrorKind::Precondition, WRITE_PRECONDITION_FAILED).noting(&format!(
                    "its caller states version {}",
                    first.version().map_or(0, Version::get)
                ))
            }
        }),
        std::cmp::Ordering::Greater => {
            Err(classified(ErrorKind::Internal, "cardinality-corruption"))
        }
    }
}
