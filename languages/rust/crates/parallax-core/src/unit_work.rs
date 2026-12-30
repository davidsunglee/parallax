//! The unit of work: one writable attempt's buffered writes, the admission
//! each keyed write passes at its verb, and the Write Plan a flush runs.

mod acquisition;
mod family_key;
mod keyed;
mod ownership;
mod pending;
mod planning;
mod preparation;
mod refusals;
mod write_order;

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;
use std::task::{Poll, Waker};

use crate::concurrency::Concurrency;
use crate::document_codec::FieldValue;
use crate::edit;
use crate::error::{Error, ErrorKind};
use crate::model::{EntityMetadata, FieldPosition, SequencedKey, Temporality};
use crate::object_key::ModelObjectKey;
use crate::planned_step::{ObjectStateKey, Shortfall};
use crate::provenance::{AttemptId, InsertionAuthority, ObjectOrigin, ProcessCounterValue, RootId};
use crate::row::{EntityRow, FieldSet};
use crate::temporal_read::{
    TemporalCoordinate, TemporalInterval, TemporalIntervals, TemporalPin, covers,
};
use crate::temporal_write::{CoverageTransform, NewLineage, SegmentEffect, lineage, window};
use crate::value::{ConversionError, Timestamp, Value};
use crate::version::Version;
use crate::wire::WireInputs;

pub(crate) use crate::temporal_write::TEMPORAL_CONFLICT;
pub(crate) use acquisition::AcquisitionSpan;
use family_key::FamilyKey;
pub use keyed::{KeyedChange, judge_keyed};
use keyed::{conditioned, family_judged, gate, keyed, pinned, writable};
use ownership::{FlushContinuation, WriteOwnership};
pub(crate) use pending::StoredRow;
use pending::{
    Anchor, Claim, Condition, Held, Observed, PendingWrite, Retained, SlotOrder, TemporalChange,
    WriteCoalescing, WriteCombination, WriteKind, WritePlacement, combine,
};
pub(crate) use planning::{PlanEntry, WriteGroup, WritePlan};
use preparation::opening;
pub(crate) use refusals::{OPTIMISTIC_LOCK_CONFLICT, enforce};
use refusals::{
    already_claimed, missing_target, precondition_failed, read_start_failed, refusal,
    stated_start_failed,
};
use write_order::FlushStage;
pub(crate) use write_order::WriteOrderRules;

/// The value a source-backed write was handed: the root and read or
/// insertion that published it, a row holding at least its key and the
/// version a read of a versioned object observed, a temporal object's
/// complete row with its milestone's intervals, and where the read of a
/// temporal object stood.
/// Its entity is the one the publishing root's model holds, so a value
/// another root published is judged by its own model.
#[derive(Debug, Clone, Copy)]
pub struct WriteSource<'s> {
    root: RootId,
    origin: ObjectOrigin,
    entity: EntityMetadata<'s>,
    row: &'s EntityRow,
    pin: Option<TemporalPin>,
}

impl<'s> WriteSource<'s> {
    #[must_use]
    pub fn new(
        root: RootId,
        origin: ObjectOrigin,
        entity: EntityMetadata<'s>,
        row: &'s EntityRow,
        pin: Option<TemporalPin>,
    ) -> Self {
        Self {
            root,
            origin,
            entity,
            row,
            pin,
        }
    }
}

/// The fields a write states, each with its value, in the order their
/// author stated them: positioned and converted from a struct or draft, or
/// by name from Wire input, whose names preparation resolves before it
/// judges any value. A Typed field carries why Parallax cannot store the
/// value it was given in place of the value, which preparation refuses
/// where it judges that field.
#[derive(Debug)]
pub enum AuthoredPayload {
    Typed(Vec<(FieldPosition, Result<FieldValue, ConversionError>)>),
    Wire(WireInputs),
}

/// The fields an amendment assigns an object, each with the value its field
/// stores, judged for the object's entity.
#[derive(Debug, Clone)]
pub struct Assignments(EntityRow);

impl Assignments {
    /// What an amendment of an object of `entity` stating `payload` assigns.
    ///
    /// # Errors
    ///
    /// The first refusal of the payload: of its subtype shape, then of a
    /// field no write assigns, then of a value its field does not admit.
    pub fn judged(entity: EntityMetadata<'_>, payload: AuthoredPayload) -> Result<Self, Error> {
        family_judged(entity, Some(&payload), Some(entity.primary_key().name()))?;
        preparation::assignments(entity, payload).map(Self)
    }

    /// The row an edit making the assignments derives from `source`, a
    /// complete row of their entity, whose every other field it keeps.
    #[must_use]
    pub fn derived(&self, source: EntityRow) -> EntityRow {
        edit::derived(source, &self.0)
    }
}

/// What a write of an existing object presents as its license.
#[derive(Debug)]
pub enum WriteEvidence<'e> {
    /// An object a read or an insertion of this attempt published.
    Source(WriteSource<'e>),
    /// The object of `entity` whose key is `key`, as it stands at the
    /// `revision` its caller states, which no read of this attempt need have
    /// observed.
    Stated {
        entity: EntityMetadata<'e>,
        key: StatedKey,
        revision: StatedRevision,
    },
}

/// The revision a stated target's caller last observed its object at: a
/// versioned object's version, or the Transaction-Time start of a temporal
/// object's current milestone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StatedRevision {
    Version(Version),
    TxStart(Timestamp),
}

impl StatedRevision {
    /// The authority a write under the revision holds, and what it
    /// observed: a temporal target observed no milestone of its own.
    fn authority(self) -> (WriteAuthority, Option<Observed>) {
        match self {
            Self::Version(version) => (WriteAuthority::VersionConditioned(version), None),
            Self::TxStart(start) => (
                WriteAuthority::TxStartConditioned(start),
                Some(Observed {
                    held: Vec::new(),
                    scope: None,
                }),
            ),
        }
    }
}

/// The key value a stated target names its object by, as the surface it
/// arrived through gave it, which decides how a value the key field does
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
    /// Makes the assignments, leaving every other field as stored.
    Amend(DeferredAssignments<'p>),
    /// States the object's complete writable state, which the payload's
    /// omitted fields complete.
    Replace(DeferredPayload<'p>),
    /// Removes a non-temporal object's row.
    Delete,
    /// Ends a temporal object's current milestone, opening none after it.
    Terminate,
}

/// An insertion's row once preparation admitted it, the fields beside its
/// key that its statement writes, and the lineage it opens on a temporal
/// entity. A key its key sequence allocates is absent until the allocation
/// keys the insertion.
#[derive(Debug)]
pub struct AdmittedInsertion {
    row: EntityRow,
    written: FieldSet,
    lineage: Option<NewLineage>,
}

impl AdmittedInsertion {
    /// `entity`'s key when the row omits it, for its key sequence to
    /// allocate.
    pub(crate) fn omitted_key<'m>(&self, entity: EntityMetadata<'m>) -> Option<SequencedKey<'m>> {
        entity
            .sequenced_key()
            .filter(|key| self.row.get(key.field()).is_none())
    }

    /// The insertion with `key` allocated for its key field `field`.
    pub(crate) fn keyed(self, field: FieldPosition, key: Value) -> Self {
        Self {
            row: self.row.with(field, key),
            ..self
        }
    }
}

impl WriteIntent<'_> {
    /// The verb a diagnostic names the write by.
    fn name(&self) -> &'static str {
        match self {
            Self::Amend(_) => "amend",
            Self::Replace(_) => "replace",
            Self::Delete => "delete",
            Self::Terminate => "terminate",
        }
    }
}

pub type DeferredAssignments<'p> =
    Box<dyn FnOnce(EntityMetadata<'_>) -> Result<Assignments, Error> + Send + 'p>;

pub type DeferredPayload<'p> =
    Box<dyn FnOnce(EntityMetadata<'_>) -> Result<AuthoredPayload, Error> + Send + 'p>;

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
    /// The version its caller states the object stands at: no read of this
    /// attempt replaces it, and only an earlier stage of the write's own
    /// flush carries it on, to the version that stage left.
    VersionConditioned(Version),
    /// The Transaction-Time start its caller states a temporal object's
    /// current milestone stands at where the write's window starts, which
    /// never changes: a claim's condition records where an earlier stage of
    /// its flush continued it.
    TxStartConditioned(Timestamp),
}

impl WriteAuthority {
    /// The version the write starts from, which a gate compares and an
    /// update advances.
    fn version(self) -> Option<Version> {
        match self {
            Self::StateObserved(version) | Self::VersionConditioned(version) => Some(version),
            Self::UnversionedLocked | Self::TxStartConditioned(_) => None,
            Self::InsertionAuthorized(_, version) => version,
        }
    }

    fn is_conditioned(self) -> bool {
        matches!(
            self,
            Self::VersionConditioned(_) | Self::TxStartConditioned(_)
        )
    }

    /// The Transaction-Time start a stated target's caller states.
    fn stated_start(self) -> Option<Timestamp> {
        match self {
            Self::TxStartConditioned(start) => Some(start),
            _ => None,
        }
    }

    /// The insertion that licenses the write, where one does.
    fn insertion(self) -> Option<InsertionAuthority> {
        match self {
            Self::InsertionAuthorized(insertion, _) => Some(insertion),
            _ => None,
        }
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

/// The verb a source-backed write was handed to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Verb {
    Amend,
    Delete,
}

/// A write judged and ready to buffer, beside what a write under the Locking
/// strategy needs first: a stated target's participation in its object's
/// stored state, proved by a pending write of that state or by an
/// acquisition.
#[derive(Debug)]
pub(crate) struct Prepared<'e> {
    entity: EntityMetadata<'e>,
    write: PendingWrite,
    /// Whether the write must participate in its object's stored state
    /// before it is buffered.
    participates: bool,
    /// The settled count of changes when the read that proved that state was
    /// asked for: none before such a read, or where a flush was in flight
    /// then.
    proved_at_changes: Option<u64>,
}

/// Whether the buffer took a prepared write, or its target's stored row has
/// to be read first.
#[derive(Debug)]
pub(crate) enum BufferOutcome<'e> {
    /// The buffer coalesced the write with what it held, which can leave
    /// nothing of it pending.
    Buffered,
    /// Nothing proves the stored state the write starts from: the stored row
    /// is read under the shared lock, and the write offered again once
    /// [`UnitOfWork::proved`] holds what that read found.
    NeedsTargetRow(Box<TargetReadRequest<'e>>),
}

/// A request to read the stored row of a prepared write's stated target.
#[derive(Debug)]
pub(crate) struct TargetReadRequest<'e> {
    prepared: Prepared<'e>,
    /// The settled count of changes when the read was asked for, none where a
    /// flush was in flight: the row it finds proves the target only while the
    /// count stands.
    settled_changes: Option<u64>,
    /// The counter value drawn when the read was asked for, which orders it
    /// against each later change of the row.
    requested: ProcessCounterValue,
}

impl<'e> TargetReadRequest<'e> {
    pub(crate) fn entity(&self) -> EntityMetadata<'e> {
        self.prepared.entity
    }

    /// The key values of the object whose row is read.
    pub(crate) fn key(&self) -> &[Value] {
        self.prepared.write.key.values()
    }

    /// The Valid-Time instant a bitemporal target's row is read at: the
    /// start of its window.
    pub(crate) fn valid_from(&self) -> Option<Timestamp> {
        self.prepared
            .write
            .temporal
            .as_ref()
            .and_then(|temporal| temporal.claims.first())
            .and_then(|claim| claim.window)
            .map(|window| window.start())
    }
}

/// An insertion still standing: the authority it granted, the lineage it
/// opened, and the parts of that lineage's Valid-Time window the writes
/// buffered since destroy.
#[derive(Debug, Clone)]
struct Standing {
    authority: InsertionAuthority,
    lineage: Option<NewLineage>,
    destroyed: Vec<TemporalInterval>,
}

impl Standing {
    /// The Valid-Time start every write the insertion authorizes starts
    /// at, on a bitemporal entity.
    fn anchor(&self) -> Option<Timestamp> {
        self.lineage.and_then(NewLineage::anchor)
    }

    /// Whether `write` leaves nothing of what the insertion opened, noting
    /// what of it the write destroys: a removal of part of a bitemporal
    /// insertion's window, or of an interior gap, removes nothing until
    /// the writes buffered beside it destroy the rest.
    fn removed_by(&mut self, write: &PendingWrite, edits_opening: bool) -> bool {
        let window = self.lineage.and_then(NewLineage::valid);
        let (Some(window), Some(temporal)) = (window, &write.temporal) else {
            return write.kind == WriteKind::Delete && !edits_opening;
        };
        // A write of the pending opening reaches all of it, and one a read
        // authorized only the rows it holds.
        let reached: Vec<TemporalInterval> = if temporal.held.is_empty() {
            vec![window]
        } else {
            temporal
                .held
                .iter()
                .filter_map(|held| {
                    held.row
                        .intervals()
                        .and_then(TemporalIntervals::valid_interval)
                })
                .collect()
        };
        self.destroyed
            .extend(temporal.transform.destroyed().flat_map(|extent| {
                reached
                    .iter()
                    .filter_map(move |row| row.intersection(extent))
            }));
        covers(self.destroyed.iter().copied(), window)
    }
}

/// One writable attempt's buffered writes, in the order their verbs admitted
/// them, with the insertions still standing, every object an insertion of
/// this attempt opened, what its completed writes left, the flush in flight,
/// how many changes flushes completed, and the source writes and flushes
/// waiting for the flush in flight to end.
#[derive(Debug)]
pub(crate) struct UnitOfWork {
    attempt: AttemptId,
    /// One slot per buffered write. A cancelled write empties its slot, so
    /// every other write keeps its position.
    pending: Vec<Option<PendingWrite>>,
    /// The ascending positions of each object's live slots, by its family's
    /// key, from which every question about an object's pending writes is
    /// answered.
    by_object: HashMap<FamilyKey, Vec<usize>>,
    /// What each slot performs and follows, and where, built by the first
    /// write of an object that a write authored since separates from the
    /// object's latest one, and kept current from then on: most buffers
    /// never build it. Object identity is `by_object`'s.
    order: Option<SlotOrder>,
    rules: Arc<WriteOrderRules>,
    standing: HashMap<ModelObjectKey, Standing>,
    opened: HashSet<ModelObjectKey>,
    ownership: WriteOwnership,
    /// Present from the moment a flush claims its turn until the turn ends.
    flush_in_flight: Option<FlushInFlight>,
    changes: u64,
    waiting: Vec<Waker>,
}

/// The one flush whose turn it is: the stages it has yet to settle, none
/// before it plans, and what its completed stages left for those to continue
/// from.
#[derive(Debug)]
struct FlushInFlight {
    later_stages: VecDeque<FlushStage<PendingWrite>>,
    continuation: FlushContinuation,
}

impl UnitOfWork {
    pub(crate) fn new(attempt: AttemptId, rules: Arc<WriteOrderRules>) -> Self {
        Self {
            attempt,
            rules,
            pending: Vec::new(),
            by_object: HashMap::new(),
            order: None,
            standing: HashMap::new(),
            opened: HashSet::new(),
            ownership: WriteOwnership::default(),
            flush_in_flight: None,
            changes: 0,
            waiting: Vec::new(),
        }
    }

    /// Whether no buffered write is live.
    pub(crate) fn is_empty(&self) -> bool {
        self.by_object.is_empty()
    }

    /// The count of completed changes while no flush is in flight, the only
    /// time an acquisition proves a stored state: a change in flight may run
    /// on either side of the acquisition's read.
    fn settled_changes(&self) -> Option<u64> {
        self.flush_in_flight.is_none().then_some(self.changes)
    }

    /// Ready once no flush is in flight, since a source's admission judges it
    /// against what this attempt's completed changes left of its object.
    /// Until then `waker` is woken when the flush in flight ends or the
    /// attempt is doomed.
    pub(crate) fn poll_settled(&mut self, waker: &Waker) -> Poll<()> {
        if self.flush_in_flight.is_none() {
            return Poll::Ready(());
        }
        if !self.waiting.iter().any(|waiting| waiting.will_wake(waker)) {
            self.waiting.push(waker.clone());
        }
        Poll::Pending
    }

    /// Claims the turn of the asking flush once no other is in flight, which
    /// it then holds until [`Self::end_flush`]. Until then `waker` is woken
    /// as [`Self::poll_settled`] wakes it.
    pub(crate) fn poll_begin_flush(&mut self, waker: &Waker) -> Poll<()> {
        self.poll_settled(waker).map(|()| {
            self.flush_in_flight = Some(FlushInFlight {
                later_stages: VecDeque::new(),
                continuation: FlushContinuation::new(),
            });
        })
    }

    /// Ends the turn of the flush in flight, dropping any stage it did not
    /// reach, and wakes whatever waits for it.
    pub(crate) fn end_flush(&mut self) {
        self.flush_in_flight = None;
        self.wake();
    }

    /// Wakes everything waiting for the flush in flight to end, which ended
    /// or whose attempt is doomed.
    pub(crate) fn wake(&mut self) {
        self.waiting.drain(..).for_each(Waker::wake);
    }

    /// Judges an insertion of `payload` into `entity` over the Valid-Time
    /// window `[valid_from, until)`: its target, then that window, then the
    /// row it opens, a key its key sequence allocates named among its
    /// fields.
    pub(crate) fn open(
        entity: EntityMetadata<'_>,
        (valid_from, until): (Option<Timestamp>, Option<Timestamp>),
        payload: impl FnOnce() -> AuthoredPayload,
    ) -> Result<AdmittedInsertion, Error> {
        writable(entity)?;
        let lineage = lineage(entity, valid_from, until)?;
        let payload = payload();
        let allocated = entity.sequenced_key().map(|key| key.attribute().name());
        family_judged(entity, Some(&payload), allocated)?;
        let (row, written) = opening(entity, payload)?;
        Ok(AdmittedInsertion {
            row,
            written,
            lineage,
        })
    }

    /// Buffers `insertion`, whose key it holds, answering the row it opens
    /// and the authority it grants.
    pub(crate) fn insert(
        &mut self,
        entity: EntityMetadata<'_>,
        insertion: AdmittedInsertion,
    ) -> Result<(EntityRow, InsertionAuthority), Error> {
        let AdmittedInsertion {
            row,
            written,
            lineage,
        } = insertion;
        let key = ModelObjectKey::of(entity, &row).unwrap_or_else(|| unreachable!());
        if self.standing.contains_key(&key) {
            return Err(refusal(
                "write-value-already-stored",
                entity,
                &key,
                "is already inserted by this transaction: amend it instead",
            ));
        }
        let authority = InsertionAuthority::grant(self.attempt);
        self.standing.insert(
            key.clone(),
            Standing {
                authority,
                lineage,
                destroyed: Vec::new(),
            },
        );
        self.opened.insert(key.clone());
        let family = FamilyKey::of(&key, entity);
        let write = PendingWrite {
            key,
            kind: WriteKind::Insert,
            gate: None,
            row: row.clone().without(|field| !written.contains(field)),
            authority: WriteAuthority::InsertionAuthorized(authority, None),
            opens: lineage,
            authorized_by_insertion: false,
            assigns_unique_key: false,
            temporal: None,
        };
        self.push(family, write);
        Ok((row, authority))
    }

    /// Judges a write of an existing object under the attempt's concurrency
    /// `preference`, over the Valid-Time window `[valid_from, until)` its
    /// author stated: a source's provenance, where its read stood and the
    /// Valid-Time start it licenses, then the write itself as
    /// [`judge_keyed`] judges it with its window after its profile, a
    /// stated target's revision judged between its key and its payload,
    /// then the evidence a source holds, which for a temporal object a read
    /// observed is the milestone the read observed, or the rows this
    /// attempt's completed writes left in its place. An amendment that
    /// assigns nothing comes to nothing once its evidence is admitted.
    pub(crate) fn prepare<'e>(
        &self,
        root: RootId,
        preference: Concurrency,
        evidence: WriteEvidence<'e>,
        (valid_from, until): (Option<Timestamp>, Option<Timestamp>),
        intent: WriteIntent<'_>,
    ) -> Result<Option<Prepared<'e>>, Error> {
        let verb = match intent {
            WriteIntent::Amend(_) | WriteIntent::Replace(_) => Verb::Amend,
            WriteIntent::Delete | WriteIntent::Terminate => Verb::Delete,
        };
        let named = intent.name();
        let (entity, key, judged, authority, observed) = match evidence {
            WriteEvidence::Source(source) => {
                let entity = source.entity;
                let key = ModelObjectKey::of(entity, source.row).unwrap_or_else(|| unreachable!());
                self.provenance(root, source, &key, verb)?;
                pinned(entity, source.pin)?;
                let start = self.source_start(source, &key, valid_from)?;
                let (key, judged) = keyed(
                    entity,
                    || Ok(key),
                    || window(entity, named, start, until),
                    intent,
                )?;
                let authority = self.admit(root, source, &key)?;
                let observed = self.observed(source, &key)?;
                (entity, key, judged, authority, observed)
            }
            WriteEvidence::Stated {
                entity,
                key,
                revision,
            } => {
                let (key, judged) = keyed(
                    entity,
                    || conditioned(entity, key, revision),
                    || window(entity, named, valid_from, until),
                    intent,
                )?;
                let (authority, observed) = revision.authority();
                (entity, key, judged, authority, observed)
            }
        };
        let Some(KeyedChange {
            kind,
            effect,
            window,
        }) = judged
        else {
            return Ok(None);
        };
        let gate = gate(entity, preference);
        let (row, temporal) = match observed {
            Some(Observed { held, scope }) => {
                let claim = Claim {
                    window,
                    destroys: effect == SegmentEffect::Destroy,
                    replaces: matches!(effect, SegmentEffect::Replace(_)),
                    scope,
                    anchored: matches!(authority, WriteAuthority::InsertionAuthorized(..)),
                    condition: authority.stated_start(),
                    continued: None,
                    held: held
                        .iter()
                        .filter_map(|held| held.row.intervals().copied())
                        .collect(),
                };
                let transform = CoverageTransform::over(window, effect);
                (
                    EntityRow::default(),
                    Some(TemporalChange {
                        transform,
                        held,
                        claims: vec![claim],
                        retained: Vec::new(),
                    }),
                )
            }
            None => (effect.into_row(), None),
        };
        Ok(Some(Prepared {
            entity,
            participates: authority.is_conditioned() && gate.is_none(),
            write: PendingWrite {
                key,
                kind,
                gate,
                row,
                authority,
                opens: None,
                authorized_by_insertion: false,
                assigns_unique_key: false,
                temporal,
            },
            proved_at_changes: None,
        }))
    }

    /// The Valid-Time start of a write `source` licenses of the object
    /// `key`: on a bitemporal entity, the anchor of the standing insertion
    /// that published it, or the finite Valid-Time instant its read stood
    /// at; none on any other.
    ///
    /// # Errors
    ///
    /// `write-instruction-invalid` of kind [`ErrorKind::Usage`] where the
    /// write restates a start as `valid_from`, where its source was read at
    /// Valid-Time Latest, and where the insertion that published it no
    /// longer stands.
    fn source_start(
        &self,
        source: WriteSource<'_>,
        key: &ModelObjectKey,
        valid_from: Option<Timestamp>,
    ) -> Result<Option<Timestamp>, Error> {
        let entity = source.entity;
        let refused = |why: &str| {
            Error::new(
                ErrorKind::Usage,
                "write-instruction-invalid",
                format!("{}: {why}", entity.family_root().identity()),
            )
        };
        if valid_from.is_some() {
            return Err(refused(
                "a write through a read or inserted object starts where its source stands, so it \
                 takes no valid_from: read the object at the Valid-Time instant to start from",
            ));
        }
        if entity.temporality() != Temporality::Bitemporal {
            return Ok(None);
        }
        if let ObjectOrigin::Inserted(authority) = source.origin {
            return self
                .standing
                .get(key)
                .filter(|standing| standing.authority == authority)
                .and_then(Standing::anchor)
                .map(Some)
                .ok_or_else(|| {
                    refused(
                        "the write starts where its source was inserted, and no insertion this \
                         transaction admitted anchors it any longer",
                    )
                });
        }
        // A read of a bitemporal entity always selects its Valid Time.
        match source.pin.and_then(|pin| pin.valid_time()) {
            Some(TemporalCoordinate::At(instant)) => Ok(Some(instant)),
            _ => Err(refused(
                "the write starts where its source was read, and this source was read at \
                 Valid-Time Latest, which selects the open-ended milestone rather than naming an \
                 instant to start from; read the object at a finite Valid-Time instant and \
                 write what that read returns",
            )),
        }
    }

    /// What a write of the temporal object `key` that `source` licenses
    /// starts from: each milestone it holds, complete, with the part of it
    /// the source holds, which is the row a read observed or the rows this
    /// attempt's completed writes left in its place since that read, none
    /// where an insertion published the source, whose pending opening the
    /// write edits or whose coverage its flush reads; and the milestone
    /// state its source observed. None for a non-temporal object.
    fn observed(
        &self,
        source: WriteSource<'_>,
        key: &ModelObjectKey,
    ) -> Result<Option<Observed>, Error> {
        let entity = source.entity;
        if entity.temporality() == Temporality::Nontemporal {
            return Ok(None);
        }
        // Admission licensed the source, so it is this attempt's read or
        // insertion.
        let ObjectOrigin::TransactionAttempt(read) = source.origin else {
            return Ok(Some(Observed {
                held: Vec::new(),
                scope: None,
            }));
        };
        let intervals = source.row.intervals().unwrap_or_else(|| unreachable!());
        let state = ObjectStateKey::milestone(key.clone(), intervals);
        let held = match self.ownership.continued(&state, read.read_at()) {
            None => vec![Held {
                row: source.row.clone(),
                share: None,
            }],
            Some(rows) => {
                let held: Vec<Held> = rows
                    .into_iter()
                    .map(|(row, share)| Held {
                        row: row.clone(),
                        share,
                    })
                    .collect();
                let pin = source.pin.and_then(|pin| match pin.valid_time() {
                    Some(TemporalCoordinate::At(instant)) => Some(instant),
                    _ => None,
                });
                let survives = pin.map_or(!held.is_empty(), |pin| {
                    held.iter()
                        .filter_map(|held| held.share)
                        .any(|share| share.contains(pin))
                });
                if !survives {
                    return Err(refusal(
                        "write-evidence-consumed",
                        entity,
                        key,
                        "was terminated by this transaction where the value was read, after the \
                         read",
                    ));
                }
                held
            }
        };
        Ok(Some(Observed {
            held,
            scope: Some(state),
        }))
    }

    /// Coalesces a prepared write with what the buffer holds for its object,
    /// or refuses it, leaving the buffer as it was. A write that must
    /// participate in its object's stored state is buffered only once a
    /// pending write of that state stands in, or an acquisition proved it
    /// with no change in flight when its read was asked for and none taken
    /// since; until then the buffer is left as it was and the read is asked
    /// for.
    pub(crate) fn buffer<'e>(
        &mut self,
        prepared: Prepared<'e>,
    ) -> Result<BufferOutcome<'e>, Error> {
        let family = FamilyKey::of(&prepared.write.key, prepared.entity);
        let coalescing = self.coalescing(prepared.entity, &family, &prepared.write)?;
        let proved = prepared.proved_at_changes.is_some()
            && prepared.proved_at_changes == self.settled_changes();
        if prepared.participates && !proved && !self.stands_in(&family, &prepared.write) {
            return Ok(BufferOutcome::NeedsTargetRow(Box::new(TargetReadRequest {
                prepared,
                settled_changes: self.settled_changes(),
                requested: ProcessCounterValue::next(),
            })));
        }
        self.apply(family, prepared.write, coalescing);
        Ok(BufferOutcome::Buffered)
    }

    /// Whether a pending write of the stored state `write` starts from
    /// proves that state: a write of the same version, or a write of the
    /// temporal object over exactly `write`'s window, which composition
    /// admitted only from the same starting milestone. A write over
    /// another window starts elsewhere.
    fn stands_in(&self, family: &FamilyKey, write: &PendingWrite) -> bool {
        self.writes_of(family)
            .map(|(_, pending)| pending)
            .filter(|pending| pending.key == write.key && pending.kind != WriteKind::Insert)
            .any(|pending| match (&pending.temporal, &write.temporal) {
                (Some(pending), Some(arriving)) => pending.claims.iter().any(|held| {
                    arriving
                        .claims
                        .iter()
                        .any(|claim| claim.window == held.window)
                }),
                _ => pending.authority.version() == write.authority.version(),
            })
    }

    /// The write `request` is for, offered again once the read of its
    /// stored row found `stored`, the one row standing where its caller
    /// addresses it: a temporal target's current milestone holding its
    /// window's start, which the write retains as its starting row.
    ///
    /// # Errors
    ///
    /// `write-precondition-failed` of kind [`ErrorKind::Precondition`] where
    /// no row stands at the revision the caller states.
    pub(crate) fn proved(
        request: TargetReadRequest<'_>,
        stored: Option<StoredRow>,
    ) -> Result<Prepared<'_>, Error> {
        let valid_from = request.valid_from();
        let TargetReadRequest {
            mut prepared,
            settled_changes,
            requested,
        } = request;
        let (entity, key) = (prepared.entity, &prepared.write.key);
        match prepared.write.authority {
            WriteAuthority::TxStartConditioned(stated) => {
                let milestone = stored
                    .as_ref()
                    .and_then(|stored| stored.attributes.intervals())
                    .copied();
                let start = milestone.map(|intervals| intervals.tx_interval().start());
                let milestone = milestone
                    .filter(|_| start == Some(stated))
                    .ok_or_else(|| stated_start_failed(entity, key, stated, valid_from, start))?;
                let row = stored.and_then(|stored| stored.completed);
                let completed = row.unwrap_or_else(|| unreachable!("a temporal row is read whole"));
                let temporal = prepared.write.temporal.as_mut();
                let change = temporal.unwrap_or_else(|| unreachable!("a target composes a change"));
                change.retained.push(Retained {
                    milestone,
                    completed,
                    read: requested,
                });
            }
            authority => {
                let stated = authority.version();
                let stored = stored.and_then(|stored| {
                    entity
                        .version_field()
                        .and_then(|version| stored.attributes.scalar(version))
                        .and_then(Version::of)
                });
                if stored != stated {
                    let stated = stated.map_or(0, Version::get);
                    let found = stored.map_or_else(
                        || "no row stands".to_owned(),
                        |stored| format!("its row stands at version {stored}"),
                    );
                    return Err(precondition_failed(
                        entity,
                        key,
                        &format!("version {stated}"),
                        &found,
                    ));
                }
            }
        }
        Ok(Prepared {
            proved_at_changes: settled_changes,
            ..prepared
        })
    }

    /// Refuses a source an amendment or replacement of the object `key` was
    /// handed for its provenance alone: a value another database read, or an
    /// inserted one whose insertion no longer stands.
    fn provenance(
        &self,
        root: RootId,
        source: WriteSource<'_>,
        key: &ModelObjectKey,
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
            ObjectOrigin::Inserted(authority)
                if self.standing_authority(key) != Some(authority) =>
            {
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
        source: WriteSource<'_>,
        key: &ModelObjectKey,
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
            ObjectOrigin::Standalone | ObjectOrigin::ReadOnlyTransaction => Err(unavailable()),
            ObjectOrigin::TransactionAttempt(evidence) if evidence.attempt() != self.attempt => {
                Err(unavailable())
            }
            ObjectOrigin::TransactionAttempt(evidence) => self
                .ownership
                .destroyed(key)
                .is_none_or(|deleted| !evidence.precedes(deleted))
                .then_some(())
                .ok_or_else(consumed),
            ObjectOrigin::Inserted(authority)
                if self.standing_authority(key) == Some(authority) =>
            {
                Ok(())
            }
            ObjectOrigin::Inserted(authority) if authority.attempt() != self.attempt => {
                Err(unavailable())
            }
            ObjectOrigin::Inserted(_) => Err(consumed()),
        }?;
        let authority = match (entity.version_field(), source.origin) {
            (None, ObjectOrigin::Inserted(authority)) => {
                WriteAuthority::InsertionAuthorized(authority, None)
            }
            (None, _) => WriteAuthority::UnversionedLocked,
            (Some(_), ObjectOrigin::Inserted(authority)) => WriteAuthority::InsertionAuthorized(
                authority,
                Some(self.ownership.reached(key, Version::INITIAL)),
            ),
            (Some(version), _) => {
                let observed = source
                    .row
                    .scalar(version)
                    .and_then(Version::of)
                    .ok_or_else(unavailable)?;
                WriteAuthority::StateObserved(self.ownership.reached(key, observed))
            }
        };
        Ok(authority)
    }

    /// The authority the standing insertion of the object `key` granted.
    fn standing_authority(&self, key: &ModelObjectKey) -> Option<InsertionAuthority> {
        self.standing.get(key).map(|standing| standing.authority)
    }

    /// How `write` coalesces with what the buffer holds for its object, or its
    /// refusal. A write its caller conditioned is refused for an object this
    /// attempt inserted. An insertion claims nothing, but while one is pending
    /// a write a read authorized is refused beside it for its family's key,
    /// except on a Bitemporal object, whose read changes the stored coverage
    /// beside the opening.
    ///
    /// A write is judged against every pending write of its object. A write of
    /// a versioned Non-Temporal object claims the state it starts from, and
    /// where its caller conditioned it, it is refused beside a pending write
    /// of another state, as a write of another state is beside it. A write of
    /// an unversioned one claims the object. Two writes of a temporal object
    /// are judged by [`pending::Claim::admits`], which can admit writes of
    /// different states over disjoint windows, conditioned or not.
    ///
    /// A write combines only with the object's latest: where a write of the
    /// object stands after the one it would combine with, it opens a write of
    /// its own. A repeated destruction adds nothing at its first's place, and
    /// a destruction its insertion authorized of a Non-Temporal or
    /// Transaction-Time-only object still cancels the pending insertion,
    /// unless a write buffered since follows it for a reason other than
    /// writing its object. The deletion then writes the row the insertion
    /// opens: it combines with the object's latest write where that is an edit
    /// standing apart from the insertion, and otherwise opens a write of its
    /// own.
    fn coalescing(
        &mut self,
        entity: EntityMetadata<'_>,
        family: &FamilyKey,
        write: &PendingWrite,
    ) -> Result<WriteCoalescing, Error> {
        let already_claimed = || already_claimed(entity, &write.key);
        if write.authority.is_conditioned() && self.opened.contains(&write.key) {
            return Err(refusal(
                "write-evidence-inserted",
                entity,
                &write.key,
                "was inserted by this transaction, so no caller's version describes it: \
                 write it through the inserted object or a read of it",
            ));
        }
        if self.beside_pending_insertion(entity, family, write) {
            return Err(refusal(
                "write-evidence-already-claimed",
                entity,
                &write.key,
                "has an insertion pending in this transaction, which a write a read authorized \
                 cannot join: write the inserted row through the inserted object",
            ));
        }
        let opening = write.authority.insertion().and_then(|insertion| {
            self.writes_of(family)
                .find(|(_, pending)| {
                    pending.key == write.key
                        && pending.kind == WriteKind::Insert
                        && pending.authority.insertion() == Some(insertion)
                })
                .map(|(position, _)| position)
        });
        if let Some(temporal) = &write.temporal {
            let opening = opening.map(|position| (position, self.live(position)));
            return self.temporal_coalescing(entity, family, write, temporal, opening);
        }
        let cancels = write.kind == WriteKind::Delete
            && opening.is_some_and(|position| !self.insertion_followed(position));
        let latest = self
            .writes_of(family)
            .next_back()
            .map(|(position, _)| position);
        let object = self
            .writes_of(family)
            .filter(|(_, pending)| pending.key == write.key);
        let rival = object.clone().any(|(_, pending)| {
            pending.kind != WriteKind::Insert
                && pending.authority.version() != write.authority.version()
                && (pending.authority.is_conditioned() || write.authority.is_conditioned())
        });
        if rival {
            return Err(already_claimed());
        }
        let combined = |pending, combination| WriteCoalescing::Combine {
            pending,
            combination,
            arriving_change: None,
        };
        match (opening, write.kind) {
            (Some(index), WriteKind::Delete) if cancels => {
                return Ok(WriteCoalescing::CancelOpening(index));
            }
            (Some(index), WriteKind::Update) if Some(index) == latest => {
                return Ok(combined(index, WriteCombination::Overlay));
            }
            _ => {}
        }
        // A write its insertion authorized writes the row that insertion
        // opens, so no write before it, of a row it replaced, is held.
        let held = object.clone().rfind(|&(index, pending)| {
            pending.kind != WriteKind::Insert
                && pending.authority.version() == write.authority.version()
                && opening.is_none_or(|opening| index > opening)
        });
        match (
            held.map(|(index, pending)| (index, pending.kind)),
            write.kind,
        ) {
            (None, _) => Ok(WriteCoalescing::Open(None)),
            (Some((index, WriteKind::Delete)), WriteKind::Delete) => {
                Ok(WriteCoalescing::Repeat(index))
            }
            (Some((_, WriteKind::Delete)), _) | (Some(_), WriteKind::Insert) => {
                Err(already_claimed())
            }
            (Some((index, _)), _) if Some(index) != latest => Ok(WriteCoalescing::Open(None)),
            (Some((index, _)), WriteKind::Update) => Ok(combined(index, WriteCombination::Overlay)),
            (Some((index, _)), WriteKind::Delete) => {
                Ok(combined(index, WriteCombination::Supersede))
            }
        }
    }

    /// How `write`, of a temporal object, coalesces with what the buffer holds
    /// for it, its `opening` the pending insertion that authorized it where
    /// one is pending: as [`Self::coalescing`] says, its change judged against
    /// every other pending write of its object and the opening.
    fn temporal_coalescing(
        &self,
        entity: EntityMetadata<'_>,
        family: &FamilyKey,
        write: &PendingWrite,
        temporal: &TemporalChange,
        opening: Option<(usize, &PendingWrite)>,
    ) -> Result<WriteCoalescing, Error> {
        let latest = self
            .writes_of(family)
            .next_back()
            .map(|(position, _)| position);
        let mut object = self
            .writes_of(family)
            .filter(|(_, pending)| pending.key == write.key);
        // Only a write its insertion authorized edits that insertion's
        // pending opening; one a read authorized changes the stored
        // coverage beside it, and an opening whose insertion no longer
        // stands takes no write at all.
        let arriving = opening.map_or_else(
            || temporal.clone(),
            |(position, pending)| {
                let composed = pending
                    .temporal
                    .as_ref()
                    .and_then(|held| held.transform.window());
                let apart = object
                    .clone()
                    .filter(|&(index, _)| index > position)
                    .filter_map(|(_, written)| written.temporal.as_ref())
                    .flat_map(|change| &change.claims)
                    .filter(|claim| claim.anchored && claim.replaces)
                    .filter_map(|claim| claim.window);
                temporal
                    .clone()
                    .editing(pending.opens, composed.into_iter().chain(apart))
            },
        );
        let admitted = object
            .clone()
            .filter(|(_, pending)| pending.kind != WriteKind::Insert)
            .chain(opening)
            .filter_map(|(_, pending)| pending.temporal.as_ref())
            .all(|held| held.admits(&arriving));
        if !admitted {
            return Err(already_claimed(entity, &write.key));
        }
        let removes_whole =
            entity.temporality() != Temporality::Bitemporal && arriving.transform.destroys();
        let folds = |index: usize| Some(index) == latest || removes_whole;
        if let Some((index, pending)) = opening.filter(|&(index, _)| folds(index)) {
            let composed = pending
                .temporal
                .as_ref()
                .map_or_else(|| arriving.clone(), |held| held.then(&arriving));
            let window = pending.opens.and_then(NewLineage::valid);
            let cancels = composed.transform.successors(window).is_empty()
                && window.is_none_or(|window| {
                    composed
                        .transform
                        .window()
                        .is_none_or(|reach| reach.end() <= window.end())
                });
            return Ok(if cancels {
                WriteCoalescing::CancelOpening(index)
            } else {
                WriteCoalescing::Combine {
                    pending: index,
                    combination: WriteCombination::Compose(composed),
                    arriving_change: Some(arriving),
                }
            });
        }
        Ok(match object.next_back() {
            Some((index, pending))
                if Some(index) == latest && pending.kind != WriteKind::Insert =>
            {
                let held = pending.temporal.as_ref();
                let held = held.unwrap_or_else(|| unreachable!("a temporal write composes"));
                WriteCoalescing::Combine {
                    pending: index,
                    combination: WriteCombination::Compose(held.then(&arriving)),
                    arriving_change: Some(arriving),
                }
            }
            _ => WriteCoalescing::Open(Some(arriving)),
        })
    }

    /// Whether `write` is a write a read authorized, of an object that is
    /// not Bitemporal, beside a pending insertion of its family's key.
    fn beside_pending_insertion(
        &self,
        entity: EntityMetadata<'_>,
        family: &FamilyKey,
        write: &PendingWrite,
    ) -> bool {
        matches!(
            write.authority,
            WriteAuthority::StateObserved(_) | WriteAuthority::UnversionedLocked
        ) && entity.temporality() != Temporality::Bitemporal
            && self
                .writes_of(family)
                .any(|(_, pending)| pending.kind == WriteKind::Insert)
    }

    /// Buffers `write` as `coalescing` says, at the place [`Self::placement`]
    /// decides where it combines with a pending write. A write that folds
    /// into a pending one passes on its caller's condition, so a gated
    /// shortfall of the folded write is that caller's failed precondition.
    /// A write of a non-temporal object its insertion authorized that does
    /// not fold into that insertion's insert keeps a statement of its own.
    /// The insertion of the object stops standing once the writes buffered
    /// for it remove everything it opened.
    fn apply(&mut self, family: FamilyKey, write: PendingWrite, coalescing: WriteCoalescing) {
        let key = write.key.clone();
        let edits_opening = matches!(
            coalescing,
            WriteCoalescing::Combine {
                pending,
                combination: WriteCombination::Compose(_),
                ..
            } if self.live(pending).kind == WriteKind::Insert
        );
        let lapses = matches!(coalescing, WriteCoalescing::CancelOpening(_))
            || self
                .standing
                .get_mut(&key)
                .is_some_and(|standing| standing.removed_by(&write, edits_opening));
        let apart = |write: PendingWrite, change: Option<TemporalChange>| PendingWrite {
            authorized_by_insertion: matches!(
                write.authority,
                WriteAuthority::InsertionAuthorized(..)
            ) && write.temporal.is_none(),
            temporal: change.or(write.temporal),
            ..write
        };
        match coalescing {
            WriteCoalescing::Open(change) => {
                let assigns_nothing = write.kind == WriteKind::Update
                    && write.temporal.is_none()
                    && write.authority.version().is_none()
                    && write.row.present().next().is_none();
                if !assigns_nothing {
                    self.push(family, apart(write, change));
                }
            }
            WriteCoalescing::CancelOpening(index) => self.cancel_opening(&family, index),
            WriteCoalescing::Repeat(index) => {
                if write.authority.is_conditioned() {
                    self.live_mut(index).authority = write.authority;
                }
            }
            WriteCoalescing::Combine {
                pending,
                combination,
                arriving_change,
            } => {
                let arriving = apart(write, arriving_change);
                self.combine_at(family, pending, arriving, combination);
            }
        }
        if lapses {
            self.standing.remove(&key);
        }
    }

    /// Combines `arriving` with its object's latest pending write, at
    /// `position`, as `combination` says, at the place
    /// [`Self::placement`] decides, or buffers it apart after it.
    fn combine_at(
        &mut self,
        family: FamilyKey,
        position: usize,
        arriving: PendingWrite,
        combination: WriteCombination,
    ) {
        match self.placement(position, &arriving) {
            WritePlacement::Both => self.push(family, arriving),
            WritePlacement::First => {
                combine(self.live_mut(position), arriving, combination);
                self.rewritten(position);
            }
            WritePlacement::Second => {
                let mut pending = self.take(&family, position);
                combine(&mut pending, arriving, combination);
                self.push(family, pending);
            }
        }
    }

    /// Drops the pending insertion at `position`, with every write of its
    /// object standing apart after it, each of which its insertion
    /// authorized.
    fn cancel_opening(&mut self, family: &FamilyKey, position: usize) {
        let key = self.live(position).key.clone();
        let cancelled: Vec<usize> = self
            .writes_of(family)
            .filter(|&(slot, write)| slot >= position && write.key == key)
            .map(|(slot, _)| slot)
            .collect();
        for slot in cancelled {
            self.vacate(family, slot);
        }
    }

    /// Records a Write Group the flush completed, once every one of its
    /// steps met its count, even where its writes needed none: what each
    /// of its writes published, and, while a later stage of the flush is to
    /// settle, what it advanced and opened for that stage to continue
    /// from.
    pub(crate) fn completed(&mut self, group: &WriteGroup) {
        self.changes += group.write_count() as u64;
        self.ownership.complete(group.effects());
        if let Some(flush) = &mut self.flush_in_flight
            && !flush.later_stages.is_empty()
        {
            flush.continuation.record(group.effects(), group.openings());
        }
    }
}
