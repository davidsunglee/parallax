//! The unit of work: one writable attempt's buffered writes, the admission
//! each keyed write passes at its verb, and the Write Plan a flush runs.

mod acquisition;
mod ownership;
mod planning;
mod preparation;
mod write_order;

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;
use std::task::{Poll, Waker};

use crate::concurrency::{Concurrency, VersionSource};
use crate::edit::follow;
use crate::error::{Error, ErrorKind, WriteEffect};
use crate::inheritance::judge_write;
use crate::model::{EntityMetadata, MemberPosition, PersistenceMode, SequencedKey, Temporality};
use crate::planned_step::{ObjectStateKey, PlannedStep, Shortfall};
use crate::provenance::{AttemptId, InsertionAuthority, Origin, RootId, Stamp};
use crate::supported::write_target;
use crate::temporal_read::{
    TemporalCoordinate, TemporalInterval, TemporalIntervals, TemporalPin, covers,
};
use crate::temporal_write::{CoverageTransform, NewLineage, SegmentEffect, lineage, window};
use crate::value::{EntityRow, FamilyKey, MemberMask, ObjectKey, Value};
use crate::value_types::{ConversionError, Timestamp};
use crate::version::Version;

pub(crate) use crate::temporal_write::TEMPORAL_CONFLICT;
pub(crate) use acquisition::AcquisitionSpan;
use ownership::{FlushContinuation, WriteOwnership};
pub(crate) use planning::{PlanEntry, WriteGroup, WritePlan};
use preparation::{address, assignments, opening, replacement};
pub(crate) use write_order::WriteOrderRules;
use write_order::{FlushStage, WriteActions, WritePositions};

/// The value a source-backed write was handed: the root and read or
/// insertion that published it, a row holding at least its key and the
/// version a read of a versioned object observed, a temporal object's
/// complete row with its milestone's intervals, and where the read of a
/// temporal object stood.
/// Its entity is the one the publishing root's model holds, so a value
/// another root published is judged by its own model.
#[derive(Debug, Clone, Copy)]
pub struct Source<'s> {
    root: RootId,
    origin: Origin,
    entity: EntityMetadata<'s>,
    row: &'s EntityRow,
    pin: Option<TemporalPin>,
}

impl<'s> Source<'s> {
    #[must_use]
    pub fn new(
        root: RootId,
        origin: Origin,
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
    /// Removes a non-temporal object's row.
    Delete,
    /// Ends a temporal object's current milestone, opening none after it.
    Terminate,
}

/// An insertion's row once preparation admitted it, the members beside its
/// key that its statement writes, and the lineage it opens on a temporal
/// entity. A key its key sequence allocates is absent until the allocation
/// keys the opening.
#[derive(Debug)]
pub struct Opening {
    row: EntityRow,
    written: MemberMask,
    lineage: Option<NewLineage>,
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

/// What a buffered write does to its object's row, which decides the
/// batches it can join.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum WriteKind {
    Insert,
    /// Assigns members: a temporal object's amendment or replacement.
    Update,
    /// Removes the row: a temporal object's termination.
    Delete,
}

#[derive(Debug)]
struct PendingWrite {
    /// The only holder of the object's entity and key.
    key: ObjectKey,
    kind: WriteKind,
    /// The member the write's gate compares: the version member, or a
    /// temporal object's Transaction-Time start.
    gate: Option<MemberPosition>,
    /// The members the write states beside its key, each with its value:
    /// an insertion's opening, or a non-temporal object's write; none for
    /// any other write of a temporal object, whose transform holds them.
    row: EntityRow,
    authority: WriteAuthority,
    /// The lineage an insertion of a temporal entity opens, which planning
    /// stamps at the attempt's Transaction Instant.
    opens: Option<NewLineage>,
    /// Whether the write is a write of a non-temporal object its insertion
    /// authorized that does not fold into that insertion's insert, which
    /// keeps a statement of its own whatever its neighbours.
    authorized_by_insertion: bool,
    /// Whether the write is an update assigning a member of a unique key
    /// other than the primary key, whose value one object may hand another,
    /// so that it keeps its authored place among the updates of its batch.
    assigns_unique_key: bool,
    /// What the composed writes of a temporal object do to it, and the
    /// milestones they observed; for an insertion of a temporal entity,
    /// what the writes it authorized do to its pending opening, where any.
    temporal: Option<TemporalChange>,
}

/// The composed writes of one temporal object: what they do to its
/// coverage, each milestone their sources observed in the order their
/// writes were authored, what each write claims, and each starting row a
/// Locking stated target's acquisition retained, in the order their calls
/// read them. Writes an insertion authorized observed none: they edit its
/// pending opening.
#[derive(Debug, Clone)]
struct TemporalChange {
    transform: CoverageTransform,
    held: Vec<Held>,
    claims: Vec<Claim>,
    retained: Vec<Retained>,
}

/// The current milestone a Locking stated target's acquisition read whole
/// under the shared lock, kept with its write as data, not evidence: its
/// coverage reuses it while no write of the attempt that completed after
/// `read`, when that read was asked for, has changed that milestone.
#[derive(Debug, Clone)]
struct Retained {
    row: EntityRow,
    read: Stamp,
}

/// A stated target's condition: the milestone holding its window's start,
/// its current one on a Transaction-Time-only object, stands at the
/// Transaction-Time start its caller states, or at the instant `continued`
/// names where an earlier stage of the flush replaced the stated milestone
/// and opened its successors then.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Condition {
    window: Option<TemporalInterval>,
    start: Timestamp,
    continued: Option<Timestamp>,
}

impl Condition {
    /// Whether the stored milestone at `intervals` holds the condition's
    /// window start, which any current milestone of an object without
    /// Valid Time does.
    fn reaches(self, intervals: &TemporalIntervals) -> bool {
        match (self.window, intervals.valid_interval()) {
            (Some(window), Some(valid)) => valid.contains(window.start()),
            _ => true,
        }
    }

    /// Whether a milestone standing at the Transaction-Time start `found`
    /// meets the condition.
    fn holds(self, found: Timestamp) -> bool {
        found == self.start || Some(found) == self.continued
    }
}

/// A milestone a source observed, complete, with the Valid Time of the part
/// of it the source holds: the whole row where none.
#[derive(Debug, Clone)]
struct Held {
    row: EntityRow,
    share: Option<TemporalInterval>,
}

/// What one write of a temporal object claims: its Valid-Time window, none
/// on a Transaction-Time-only object, whether it destroys coverage, whether
/// it states a complete state, the milestone state its source observed,
/// none for a write an insertion authorized or its caller stated, whether
/// an insertion authorized it, so that it starts at that insertion's
/// anchor, the Transaction-Time start a stated target's caller requires of
/// the milestone holding the window's start, the instant that milestone's
/// successors start at where an earlier stage of the flush replaced it, and
/// the intervals of each milestone its source holds.
#[derive(Debug, Clone, PartialEq)]
struct Claim {
    window: Option<TemporalInterval>,
    destroys: bool,
    replaces: bool,
    scope: Option<ObjectStateKey>,
    anchored: bool,
    condition: Option<Timestamp>,
    continued: Option<Timestamp>,
    held: Vec<TemporalIntervals>,
}

impl Claim {
    /// Whether `arriving` composes after this intent. Between writes no
    /// caller stated, no assignment follows a destruction sharing its scope
    /// or window, and a destruction sharing either with this intent states
    /// exactly its window. Where a caller stated either, the two compose
    /// over one window only from one starting state, no assignment
    /// following a destruction, and over disjoint windows only where
    /// neither's source holds the other's start at another
    /// Transaction-Time start than its caller states; never over any other
    /// overlapping window.
    fn admits(&self, arriving: &Self) -> bool {
        if self.condition.is_none() && arriving.condition.is_none() {
            return self.observed_admits(arriving);
        }
        match (self.window, arriving.window) {
            (held, window) if held == window => {
                (!self.destroys || arriving.destroys)
                    && arriving
                        .starting(window)
                        .is_some_and(|start| self.starting(window) == Some(start))
            }
            (Some(held), Some(window)) if held.overlaps(window) => false,
            _ => self.agrees(arriving) && arriving.agrees(self),
        }
    }

    fn observed_admits(&self, arriving: &Self) -> bool {
        let same_scope = arriving.scope.is_some() && self.scope == arriving.scope;
        let overlapping = match (self.window, arriving.window) {
            (Some(held), Some(arriving)) => held.overlaps(arriving),
            _ => true,
        };
        let shared = same_scope || overlapping;
        if arriving.destroys {
            !shared || self.window == arriving.window
        } else {
            !(self.destroys && shared)
        }
    }

    /// The Transaction-Time start the write requires of the milestone
    /// holding `window`'s start, its current one where none: its caller's,
    /// or that of the milestone its source holds there; none for a write an
    /// insertion authorized.
    fn starting(&self, window: Option<TemporalInterval>) -> Option<Timestamp> {
        self.condition
            .or_else(|| self.held_at(window).map(|held| held.tx_interval().start()))
    }

    /// The milestone the write's source holds where `window` starts.
    fn held_at(&self, window: Option<TemporalInterval>) -> Option<&TemporalIntervals> {
        self.held
            .iter()
            .find(|held| match (window, held.valid_interval()) {
                (Some(window), Some(valid)) => valid.contains(window.start()),
                _ => true,
            })
    }

    /// Whether `other`'s source holds no milestone where this write's
    /// window starts at another Transaction-Time start than its caller
    /// states, which no current coverage could satisfy.
    fn agrees(&self, other: &Self) -> bool {
        self.condition.is_none_or(|stated| {
            other
                .held_at(self.window)
                .is_none_or(|held| held.tx_interval().start() == stated)
        })
    }
}

impl TemporalChange {
    /// Whether every write of `later` composes after every write of this
    /// change.
    fn admits(&self, later: &Self) -> bool {
        later
            .claims
            .iter()
            .all(|arriving| self.claims.iter().all(|held| held.admits(arriving)))
    }

    /// This change followed by `later`'s, its observations after this
    /// one's.
    fn then(&self, later: &Self) -> Self {
        {
            let held = self
                .held
                .iter()
                .filter(|kept| {
                    !later.held.iter().any(|held| {
                        held.row.intervals() == kept.row.intervals() && held.share == kept.share
                    })
                })
                .chain(&later.held)
                .cloned()
                .collect();
            Self {
                transform: self.transform.clone().followed_by(later.transform.clone()),
                held,
                claims: self.claims.iter().chain(&later.claims).cloned().collect(),
                retained: self
                    .retained
                    .iter()
                    .chain(&later.retained)
                    .cloned()
                    .collect(),
            }
        }
    }

    /// The distinct conditions the change's stated targets require, in the
    /// order their callers stated them: writes over one window compose
    /// only from one starting state, so each condition is one operation's.
    fn conditions(&self) -> Vec<Condition> {
        self.claims
            .iter()
            .filter_map(|claim| {
                claim.condition.map(|start| Condition {
                    window: claim.window,
                    start,
                    continued: claim.continued,
                })
            })
            .fold(Vec::new(), |mut conditions, condition| {
                if !conditions.contains(&condition) {
                    conditions.push(condition);
                }
                conditions
            })
    }

    fn kind(&self) -> WriteKind {
        if self.transform.destroys() {
            WriteKind::Delete
        } else {
            WriteKind::Update
        }
    }

    /// Where the anchored write starts: the Valid-Time start of its first
    /// write an insertion authorized, the current milestone itself on a
    /// Transaction-Time-only object; none where no insertion authorized one.
    fn anchor(&self) -> Option<Anchor> {
        self.claims
            .iter()
            .find(|claim| claim.anchored)
            .map(|claim| {
                claim
                    .window
                    .map_or(Anchor::Current, |window| Anchor::At(window.start()))
            })
    }

    /// The change, a write the insertion of `lineage` authorized and so
    /// starting at that opening's start, as an edit of its pending opening:
    /// an amendment or termination ends where the opening's coverage does,
    /// as far as the replacements that insertion authorized reach past its
    /// window, and so reaches no stored coverage a replacement does not.
    /// `written` holds the windows the insertion's other writes reach: the
    /// writes composed over the opening, and each replacement standing
    /// apart after it; only a replacement writes past the opening.
    fn editing(
        self,
        lineage: Option<NewLineage>,
        written: impl IntoIterator<Item = TemporalInterval>,
    ) -> Self {
        let Some(opening) = lineage.and_then(NewLineage::valid) else {
            return self;
        };
        if self.transform.replaces() {
            return self;
        }
        let reach = written
            .into_iter()
            .map(|reach| reach.end())
            .fold(opening.end(), Ord::max);
        Self {
            transform: self.transform.clipped(reach),
            ..self
        }
    }
}

/// Where a write an insertion authorized requires current coverage once
/// that insertion has flushed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Anchor {
    /// The object's current milestone: it has no Valid Time.
    Current,
    /// A current milestone holding this Valid-Time instant.
    At(Timestamp),
}

impl Anchor {
    /// Whether a current milestone at `intervals` holds the anchor.
    fn held_by(self, intervals: &TemporalIntervals) -> bool {
        match self {
            Self::Current => true,
            Self::At(start) => intervals
                .valid_interval()
                .is_some_and(|valid| valid.contains(start)),
        }
    }
}

/// What a write of a temporal object starts from, as
/// [`UnitOfWork::observed`] finds it.
#[derive(Debug)]
struct Observed {
    held: Vec<Held>,
    scope: Option<ObjectStateKey>,
}

impl PendingWrite {
    fn keeps_own_statement(&self) -> bool {
        self.authorized_by_insertion || self.assigns_unique_key
    }

    /// Whether the write inserts rows of its own, rather than only the
    /// successors a write of existing coverage opens.
    fn inserts(&self) -> bool {
        self.kind == WriteKind::Insert
    }

    /// Whether the write writes existing state: every write but an
    /// insertion does, and so does a Bitemporal opening whose composed
    /// writes reach stored coverage past its window.
    fn writes_existing(&self) -> bool {
        self.kind != WriteKind::Insert
            || self
                .opens
                .and_then(NewLineage::valid)
                .zip(
                    self.temporal
                        .as_ref()
                        .and_then(|change| change.transform.window()),
                )
                .is_some_and(|(opened, reach)| reach.end() > opened.end())
    }

    /// Whether the write assigns `member`, through its row or its
    /// transform.
    fn assigns(&self, member: MemberPosition) -> bool {
        self.temporal.as_ref().map_or_else(
            || self.row.members().contains(member),
            |temporal| temporal.transform.assigns(member),
        )
    }

    /// Whether `next` collapses with this write when it follows it in one
    /// batch: two updates or deletions of one non-temporal entity and one
    /// shape, neither of which keeps a statement of its own or starts from a
    /// version.
    fn collapses_with(&self, next: &Self) -> bool {
        let collapsible = |write: &Self| {
            !write.keeps_own_statement()
                && write.kind != WriteKind::Insert
                && write.temporal.is_none()
                && write.authority.version().is_none()
        };
        collapsible(self)
            && collapsible(next)
            && self.key.entity() == next.key.entity()
            && self.kind == next.kind
            && self.gate == next.gate
            && self.row.members() == next.row.members()
    }
}

/// The verb a source-backed write was handed to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Verb {
    Amend,
    Delete,
}

/// How an admitted write joins what the buffer holds for its object.
#[derive(Debug)]
enum Join {
    /// It opens a pending write of its own, with the change it makes of a
    /// temporal object's coverage where it edits a still-pending opening.
    Open(Option<TemporalChange>),
    /// It deletes an object whose insertion is still pending, which no
    /// write buffered since follows, or destroys all of the coverage that
    /// insertion opens, which cancels that insertion.
    CancelOpening(usize),
    /// Its stated members fold over the pending write's.
    Overlay(usize),
    /// It deletes an object whose update is pending, in that update's place.
    Supersede(usize),
    /// It deletes an object whose deletion is already pending.
    Repeat(usize),
    /// It composes after the latest pending write of the temporal object it
    /// writes, or the pending opening of the insertion that authorized it,
    /// the two becoming the first change; the second is its own, which it
    /// keeps where it stays apart.
    Compose(usize, TemporalChange, TemporalChange),
}

/// Where an admitted write and the pending write it combines with go: the
/// combination at the pending write's place, the combination at the
/// arriving write's own place, or both writes apart, each at its own.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Place {
    First,
    Second,
    Both,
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
/// read was asked for, and when that was.
#[derive(Debug)]
pub(crate) struct Acquisition<'e> {
    prepared: Prepared<'e>,
    at: Option<u64>,
    asked: Stamp,
}

impl<'e> Acquisition<'e> {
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
/// this attempt opened, what its completed writes left, the later stages of
/// the flush in flight and what its completed stages advanced, how many
/// changes flushes took from the buffer and how many of those completed,
/// and the source writes waiting for the changes in flight to complete.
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
    standing: HashMap<ObjectKey, Standing>,
    opened: HashSet<ObjectKey>,
    ownership: WriteOwnership,
    staged: VecDeque<FlushStage<PendingWrite>>,
    continuation: Option<FlushContinuation>,
    planned: u64,
    changes: u64,
    waiting: Vec<Waker>,
}

/// The actions of each buffer slot, a vacated one's none, and where the
/// slots performing and following each action stand.
#[derive(Debug, Default)]
struct SlotOrder {
    actions: Vec<WriteActions>,
    positions: WritePositions,
}

impl SlotOrder {
    /// The order of every slot of `pending`, a buffer of the model `rules`
    /// compiled.
    fn over(rules: &WriteOrderRules, pending: &[Option<PendingWrite>]) -> Self {
        pending
            .iter()
            .enumerate()
            .fold(Self::default(), |mut order, (position, slot)| {
                let actions = slot
                    .as_ref()
                    .map_or_else(WriteActions::default, |write| rules.actions(write));
                order.positions.add(position, &actions);
                order.actions.push(actions);
                order
            })
    }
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
            staged: VecDeque::new(),
            continuation: None,
            planned: 0,
            changes: 0,
            waiting: Vec::new(),
        }
    }

    /// Whether no buffered write is live.
    pub(crate) fn is_empty(&self) -> bool {
        self.by_object.is_empty()
    }

    /// Each live write of the object `family` names, with its position, in
    /// the order their verbs admitted them.
    fn writes_of<'u>(
        &'u self,
        family: &FamilyKey,
    ) -> impl DoubleEndedIterator<Item = (usize, &'u PendingWrite)> + Clone + 'u {
        self.by_object
            .get(family)
            .map_or(&[][..], Vec::as_slice)
            .iter()
            .map(|&position| (position, self.live(position)))
    }

    /// The live write at `position`.
    fn live(&self, position: usize) -> &PendingWrite {
        let slot = self.pending[position].as_ref();
        slot.unwrap_or_else(|| unreachable!("the index holds only live slots"))
    }

    fn live_mut(&mut self, position: usize) -> &mut PendingWrite {
        let slot = self.pending[position].as_mut();
        slot.unwrap_or_else(|| unreachable!("the index holds only live slots"))
    }

    /// Buffers `write`, of the object `family` names, after every write
    /// pending.
    fn push(&mut self, family: FamilyKey, write: PendingWrite) {
        let position = self.pending.len();
        self.by_object.entry(family).or_default().push(position);
        if let Some(order) = &mut self.order {
            let actions = self.rules.actions(&write);
            order.positions.add(position, &actions);
            order.actions.push(actions);
        }
        self.pending.push(Some(write));
    }

    /// Takes the write at `position`, of the object `family` names, out of
    /// its slot, which it leaves empty.
    fn take(&mut self, family: &FamilyKey, position: usize) -> PendingWrite {
        let write = self.pending[position].take();
        let write = write.unwrap_or_else(|| unreachable!("the index holds only live slots"));
        if let Some(order) = &mut self.order {
            let actions = std::mem::take(&mut order.actions[position]);
            order.positions.remove(position, &actions);
        }
        let positions = self.by_object.get_mut(family);
        let positions =
            positions.unwrap_or_else(|| unreachable!("the index holds every live slot"));
        positions.retain(|&held| held != position);
        if positions.is_empty() {
            self.by_object.remove(family);
        }
        if self.by_object.is_empty() {
            self.pending.clear();
            self.order = None;
        }
        write
    }

    /// Empties the slot at `position`, a write of the object `family` names.
    fn vacate(&mut self, family: &FamilyKey, position: usize) {
        drop(self.take(family, position));
    }

    /// Keeps the order of the slot at `position` current once its write was
    /// rewritten in place.
    fn rewritten(&mut self, position: usize) {
        if let Some(order) = &mut self.order {
            let write = self.pending[position].as_ref();
            let write = write.unwrap_or_else(|| unreachable!("the index holds only live slots"));
            let actions = self.rules.actions(write);
            order.positions.remove(position, &order.actions[position]);
            order.positions.add(position, &actions);
            order.actions[position] = actions;
        }
    }

    /// Where `arriving` and its object's latest pending write, at
    /// `position`, go once combined: at `position` where `arriving` need
    /// follow no write authored since, at `arriving`'s own place where no
    /// write authored since had to follow the one at `position`, and apart
    /// otherwise.
    fn placement(&mut self, position: usize, arriving: &PendingWrite) -> Place {
        if self.pending.iter().rposition(Option::is_some) == Some(position) {
            return Place::First;
        }
        let (pending, rules) = (&self.pending, &self.rules);
        let order = self
            .order
            .get_or_insert_with(|| SlotOrder::over(rules, pending));
        let authored_since = |latest: Option<usize>| latest.is_some_and(|latest| latest > position);
        if !authored_since(
            order
                .positions
                .last_performer(rules.actions(arriving).follows()),
        ) {
            Place::First
        } else if !authored_since(
            order
                .positions
                .last_follower(order.actions[position].performs()),
        ) {
            Place::Second
        } else {
            Place::Both
        }
    }

    /// Whether a write buffered after the pending insertion at `position`
    /// follows it for a reason other than writing its object.
    fn insertion_followed(&mut self, position: usize) -> bool {
        if self
            .rules
            .actions(self.live(position))
            .performs()
            .is_empty()
            || self.pending.iter().rposition(Option::is_some) == Some(position)
        {
            return false;
        }
        let (pending, rules) = (&self.pending, &self.rules);
        let order = self
            .order
            .get_or_insert_with(|| SlotOrder::over(rules, pending));
        order
            .positions
            .last_follower(order.actions[position].performs())
            .is_some_and(|follower| follower > position)
    }

    /// Every buffered write, by its slot, leaving the buffer empty.
    fn drain(&mut self) -> Vec<Option<PendingWrite>> {
        self.by_object.clear();
        self.order = None;
        std::mem::take(&mut self.pending)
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

    /// Judges an insertion of `payload` into `entity` over the Valid-Time
    /// window `[valid_from, until)`: its target, then that window, then the
    /// row it opens, a key its key sequence allocates named among its
    /// members.
    pub(crate) fn open(
        entity: EntityMetadata<'_>,
        (valid_from, until): (Option<Timestamp>, Option<Timestamp>),
        payload: impl FnOnce() -> AuthoredMembers,
    ) -> Result<Opening, Error> {
        writable(entity)?;
        write_target(entity)?;
        let lineage = lineage(entity, valid_from, until)?;
        let payload = payload();
        let allocated = entity.sequenced_key().map(|key| key.attribute().name());
        family_judged(entity, Some(&payload), allocated)?;
        let (row, written) = opening(entity, payload)?;
        Ok(Opening {
            row,
            written,
            lineage,
        })
    }

    /// Buffers the insertion `opening` judged, whose key it holds, answering
    /// the row it opens and the authority it grants.
    pub(crate) fn insert(
        &mut self,
        entity: EntityMetadata<'_>,
        opening: Opening,
    ) -> Result<(EntityRow, InsertionAuthority), Error> {
        let Opening {
            row,
            written,
            lineage,
        } = opening;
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
        self.standing.insert(
            key.clone(),
            Standing {
                authority,
                lineage,
                destroyed: Vec::new(),
            },
        );
        self.opened.insert(key.clone());
        let family = key.family(entity);
        let write = PendingWrite {
            key,
            kind: WriteKind::Insert,
            gate: None,
            row: row.clone().without(|member| !written.contains(member)),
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
                let key = ObjectKey::of(entity, source.row).unwrap_or_else(|| unreachable!());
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
            proved_at: None,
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
        source: Source<'_>,
        key: &ObjectKey,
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
        if let Origin::Inserted(authority) = source.origin {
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
    fn observed(&self, source: Source<'_>, key: &ObjectKey) -> Result<Option<Observed>, Error> {
        let entity = source.entity;
        if entity.temporality() == Temporality::Nontemporal {
            return Ok(None);
        }
        // Admission licensed the source, so it is this attempt's read or
        // insertion.
        let Origin::TxnAttempt(read) = source.origin else {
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

    /// Joins a prepared write to what the buffer holds for its object, or
    /// refuses it, leaving the buffer as it was. A write that must
    /// participate in its object's stored state joins only once a pending
    /// write of that state stands in, or an acquisition proved it with no
    /// change in flight when its read was asked for and none taken since.
    pub(crate) fn buffer<'e>(&mut self, prepared: Prepared<'e>) -> Result<Buffered<'e>, Error> {
        let family = prepared.write.key.family(prepared.entity);
        let join = self.join(prepared.entity, &family, &prepared.write)?;
        let proved = prepared.proved_at.is_some() && prepared.proved_at == self.settled();
        if prepared.participates && !proved && !self.stands_in(&family, &prepared.write) {
            return Ok(Buffered::Unproven(Box::new(Acquisition {
                prepared,
                at: self.settled(),
                asked: Stamp::now(),
            })));
        }
        self.apply(family, prepared.write, join);
        Ok(Buffered::Joined)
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

    /// The write `acquisition` asked for, offered again once the read of its
    /// stored row found `stored`, the one row standing where its caller
    /// addresses it: a temporal target's current milestone holding its
    /// window's start, which the write retains as its starting row.
    ///
    /// # Errors
    ///
    /// `write-precondition-failed` of kind [`ErrorKind::Precondition`] where
    /// no row stands at the revision the caller states.
    pub(crate) fn proved(
        acquisition: Acquisition<'_>,
        stored: Option<EntityRow>,
    ) -> Result<Prepared<'_>, Error> {
        let valid_from = acquisition.valid_from();
        let Acquisition {
            mut prepared,
            at,
            asked,
        } = acquisition;
        let (entity, key) = (prepared.entity, &prepared.write.key);
        match prepared.write.authority {
            WriteAuthority::TxStartConditioned(stated) => {
                let start = stored
                    .as_ref()
                    .and_then(EntityRow::intervals)
                    .map(|intervals| intervals.tx_interval().start());
                let row = stored
                    .filter(|_| start == Some(stated))
                    .ok_or_else(|| stated_start_failed(entity, key, stated, valid_from, start))?;
                let temporal = prepared.write.temporal.as_mut();
                let change = temporal.unwrap_or_else(|| unreachable!("a target composes a change"));
                change.retained.push(Retained { row, read: asked });
            }
            authority => {
                let stated = authority.version();
                let stored = stored.and_then(|row| {
                    entity
                        .version_member()
                        .and_then(|version| row.get(version))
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
            Origin::Inserted(authority) if self.standing_authority(key) != Some(authority) => {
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
                .ownership
                .destroyed(key)
                .is_none_or(|deleted| !evidence.precedes(deleted))
                .then_some(())
                .ok_or_else(consumed),
            Origin::Inserted(authority) if self.standing_authority(key) == Some(authority) => {
                Ok(())
            }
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
                Some(self.ownership.reached(key, Version::INITIAL)),
            ),
            (Some(version), _) => {
                let observed = source
                    .row
                    .get(version)
                    .and_then(Version::of)
                    .ok_or_else(unavailable)?;
                WriteAuthority::StateObserved(self.ownership.reached(key, observed))
            }
        };
        Ok(authority)
    }

    /// The authority the standing insertion of the object `key` granted.
    fn standing_authority(&self, key: &ObjectKey) -> Option<InsertionAuthority> {
        self.standing.get(key).map(|standing| standing.authority)
    }

    /// How `write` joins what the buffer holds for its object, or its
    /// refusal. A versioned object's write claims the state it starts from,
    /// and an insertion's pending opening is claimed by its key alone. A
    /// write its caller conditioned claims its object whole: it is refused
    /// for an object this attempt inserted, and beside a pending write of
    /// another state, as a write of another state is beside it. A write a
    /// read authorized is refused beside a pending insertion of its family's
    /// key, except on a Bitemporal object, whose read changes the stored
    /// coverage beside the opening.
    ///
    /// A write is judged against every pending write of its object, and
    /// joins only the object's latest: where a write of the object stands
    /// after the one it would join, it opens a write of its own. A repeated
    /// destruction adds nothing at its first's place, and a destruction its
    /// insertion authorized of a Non-Temporal or Transaction-Time-only
    /// object still cancels the pending insertion, unless a write buffered
    /// since follows it: the deletion then joins the object's latest write
    /// as a write of the row the insertion opens.
    fn join(
        &mut self,
        entity: EntityMetadata<'_>,
        family: &FamilyKey,
        write: &PendingWrite,
    ) -> Result<Join, Error> {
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
            return self.join_temporal(entity, family, write, temporal, opening);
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
        match (opening, write.kind) {
            (Some(index), WriteKind::Delete) if cancels => return Ok(Join::CancelOpening(index)),
            (Some(index), WriteKind::Update) if Some(index) == latest => {
                return Ok(Join::Overlay(index));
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
            (None, _) => Ok(Join::Open(None)),
            (Some((index, WriteKind::Delete)), WriteKind::Delete) => Ok(Join::Repeat(index)),
            (Some((_, WriteKind::Delete)), _) | (Some(_), WriteKind::Insert) => {
                Err(already_claimed())
            }
            (Some((index, _)), _) if Some(index) != latest => Ok(Join::Open(None)),
            (Some((index, _)), WriteKind::Update) => Ok(Join::Overlay(index)),
            (Some((index, _)), WriteKind::Delete) => Ok(Join::Supersede(index)),
        }
    }

    /// How `write`, of a temporal object, joins what the buffer holds for
    /// it, its `opening` the pending insertion that authorized it where one
    /// is pending: as [`Self::join`] says, its change judged against every
    /// other pending write of its object and the opening.
    fn join_temporal(
        &self,
        entity: EntityMetadata<'_>,
        family: &FamilyKey,
        write: &PendingWrite,
        temporal: &TemporalChange,
        opening: Option<(usize, &PendingWrite)>,
    ) -> Result<Join, Error> {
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
                Join::CancelOpening(index)
            } else {
                Join::Compose(index, composed, arriving)
            });
        }
        Ok(match object.next_back() {
            Some((index, pending))
                if Some(index) == latest && pending.kind != WriteKind::Insert =>
            {
                let held = pending.temporal.as_ref();
                let held = held.unwrap_or_else(|| unreachable!("a temporal write composes"));
                Join::Compose(index, held.then(&arriving), arriving)
            }
            _ => Join::Open(Some(arriving)),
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

    /// Buffers `write` as `join` says, at the place [`Self::placement`]
    /// decides where it combines with a pending write. A write that folds
    /// into a pending one passes on its caller's condition, so a gated
    /// shortfall of the folded write is that caller's failed precondition.
    /// A write of a non-temporal object its insertion authorized that does
    /// not fold into that insertion's insert keeps a statement of its own.
    /// The insertion of the object stops standing once the writes buffered
    /// for it remove everything it opened.
    fn apply(&mut self, family: FamilyKey, write: PendingWrite, join: Join) {
        let key = write.key.clone();
        let edits_opening = matches!(
            join,
            Join::Compose(index, ..) if self.live(index).kind == WriteKind::Insert
        );
        let lapses = matches!(join, Join::CancelOpening(_))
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
        match join {
            Join::Open(change) => {
                let assigns_nothing = write.kind == WriteKind::Update
                    && write.temporal.is_none()
                    && write.authority.version().is_none()
                    && write.row.present().next().is_none();
                if !assigns_nothing {
                    self.push(family, apart(write, change));
                }
            }
            Join::CancelOpening(index) => self.cancel_opening(&family, index),
            Join::Repeat(index) => {
                if write.authority.is_conditioned() {
                    self.live_mut(index).authority = write.authority;
                }
            }
            Join::Overlay(index) => {
                let own = apart(write, None);
                self.combine_at(family, index, own, Combination::Overlay);
            }
            Join::Supersede(index) => {
                let own = apart(write, None);
                self.combine_at(family, index, own, Combination::Supersede);
            }
            Join::Compose(index, composed, arriving) => {
                let own = apart(write, Some(arriving));
                self.combine_at(family, index, own, Combination::Compose(composed));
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
        combination: Combination,
    ) {
        match self.placement(position, &arriving) {
            Place::Both => self.push(family, arriving),
            Place::First => {
                combine(self.live_mut(position), arriving, combination);
                self.rewritten(position);
            }
            Place::Second => {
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
        if let Some(continuation) = &mut self.continuation {
            continuation.record(group.effects(), group.openings());
        }
        if self.settled().is_some() {
            self.wake();
        }
    }
}

/// The member a write of an existing row of `entity` gates on under
/// `preference`, where its strategy gates: the version member, or a
/// temporal entity's Transaction-Time start.
fn gate(entity: EntityMetadata<'_>, preference: Concurrency) -> Option<MemberPosition> {
    match entity.version_source() {
        VersionSource::Explicit(member) | VersionSource::TransactionTime(member) => {
            entity.gates(preference).then_some(member)
        }
        VersionSource::Unversioned => None,
    }
}

/// Refuses a write through a value whose read stood at a finite instant of
/// Transaction Time: the past a database knew is never rewritten.
fn pinned(entity: EntityMetadata<'_>, pin: Option<TemporalPin>) -> Result<(), Error> {
    match pin.map(|pin| pin.tx_time()) {
        Some(TemporalCoordinate::At(instant)) => Err(Error::new(
            ErrorKind::Usage,
            "transaction-time-pin-read-only",
            format!(
                "{}: the write's source was read at the finite Transaction-Time instant \
                 {instant}, which is read-only: the past the database knew is never rewritten; \
                 read the current milestone to write it",
                entity.identity()
            ),
        )),
        Some(TemporalCoordinate::Latest) | None => Ok(()),
    }
}

/// What a judged write of an existing object asks of it: the change it
/// makes, what it does to the object, which states the members it assigns
/// beside the object's key, and the Valid-Time window it does it over.
#[derive(Debug)]
pub struct KeyedChange {
    kind: WriteKind,
    effect: SegmentEffect,
    window: Option<TemporalInterval>,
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
    keyed(entity, || address(entity, key), || Ok(None), intent).map(|(_, change)| change)
}

/// Judges a write of an existing object of `entity`: its target and
/// profile, then the Valid-Time window `windowed` judges, then the object
/// `addressed` names, then what `intent` asks of it.
fn keyed(
    entity: EntityMetadata<'_>,
    addressed: impl FnOnce() -> Result<ObjectKey, Error>,
    windowed: impl FnOnce() -> Result<Option<TemporalInterval>, Error>,
    intent: WriteIntent<'_>,
) -> Result<(ObjectKey, Option<KeyedChange>), Error> {
    writable(entity)?;
    write_target(entity)?;
    profiled(entity, &intent)?;
    let window = windowed()?;
    let key = addressed()?;
    let key_name = Some(entity.primary_key().name());
    let change = match intent {
        WriteIntent::Amend(payload) => {
            let payload = payload(entity)?;
            family_judged(entity, Some(&payload), key_name)?;
            let row = assignments(entity, payload)?;
            let assigns = row.present().next().is_some();
            assigns.then_some(KeyedChange {
                kind: WriteKind::Update,
                effect: SegmentEffect::Assign(row),
                window,
            })
        }
        WriteIntent::Replace(payload) => {
            let payload = payload(entity)?;
            family_judged(entity, Some(&payload), key_name)?;
            let row = replacement(entity, &key, payload)?;
            Some(KeyedChange {
                kind: WriteKind::Update,
                effect: SegmentEffect::Replace(row),
                window,
            })
        }
        WriteIntent::Delete | WriteIntent::Terminate => {
            family_judged(entity, None, key_name)?;
            Some(KeyedChange {
                kind: WriteKind::Delete,
                effect: SegmentEffect::Destroy,
                window,
            })
        }
    };
    Ok((key, change))
}

/// Refuses a removal that does not fit `entity`'s temporal profile: a
/// deletion of a temporal object, whose history a termination keeps, and a
/// termination of a non-temporal one, which has no milestone to end.
fn profiled(entity: EntityMetadata<'_>, intent: &WriteIntent<'_>) -> Result<(), Error> {
    let temporal = entity.temporality() != Temporality::Nontemporal;
    let why = match intent {
        WriteIntent::Delete if temporal => {
            "is temporal, so no deletion removes its history: terminate it instead"
        }
        WriteIntent::Terminate if !temporal => {
            "is not temporal, so it has no milestone to terminate: delete it instead"
        }
        _ => return Ok(()),
    };
    Err(Error::new(
        ErrorKind::Usage,
        "write-instruction-invalid",
        format!("{} {why}", entity.identity()),
    ))
}

/// The object a stated target of `entity` names by `key`, refused where
/// `entity` has no revision of the kind its caller states: an explicit
/// version, or a temporal milestone's Transaction-Time start.
fn conditioned(
    entity: EntityMetadata<'_>,
    key: StatedKey,
    revision: StatedRevision,
) -> Result<ObjectKey, Error> {
    let key = address(entity, key)?;
    let temporal = entity.temporality() != Temporality::Nontemporal;
    let why = match revision {
        StatedRevision::Version(_) if entity.version_member().is_some() => return Ok(key),
        StatedRevision::TxStart(_) if temporal => return Ok(key),
        StatedRevision::Version(_) if temporal => {
            "has no version a caller could state: a stated target of a temporal object states \
             the Transaction-Time start of its current milestone"
        }
        StatedRevision::Version(_) => {
            "has no version a caller could state, so no write can tell a change since its \
             caller's read: write it through a read of this transaction instead"
        }
        StatedRevision::TxStart(_) => {
            "is not temporal, so it has no Transaction-Time start a caller could state"
        }
    };
    Err(Error::new(
        ErrorKind::Usage,
        "write-instruction-invalid",
        format!("{} {why}", entity.identity()),
    ))
}

/// Refuses a write to an entity whose persistence mode admits no write.
fn writable(entity: EntityMetadata<'_>) -> Result<(), Error> {
    if entity.persistence() == PersistenceMode::ReadOnly {
        return Err(Error::new(
            ErrorKind::Usage,
            "read-only-write-target",
            format!("{} is read-only and admits no write", entity.identity()),
        ));
    }
    Ok(())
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

/// The refusal of a write of the object `key`, of `entity`, that a pending
/// write of it already claims.
fn already_claimed(entity: EntityMetadata<'_>, key: &ObjectKey) -> Error {
    refusal(
        "write-evidence-already-claimed",
        entity,
        key,
        "is already claimed by a pending write this one cannot join",
    )
}

/// How a pending write and a later write of its object become one: the
/// later one's row overlaid on the pending one's, its row in place of it,
/// or the temporal change the two compose into.
#[derive(Debug)]
enum Combination {
    Overlay,
    Supersede,
    Compose(TemporalChange),
}

/// `pending` combined with `arriving`, a later write of its object, as
/// `combination` says.
fn combine(pending: &mut PendingWrite, arriving: PendingWrite, combination: Combination) {
    let fold = |pending: &mut PendingWrite, arriving: &PendingWrite| {
        pending.authorized_by_insertion |= arriving.authorized_by_insertion;
        if arriving.authority.is_conditioned() {
            pending.authority = arriving.authority;
        }
    };
    match combination {
        Combination::Overlay => {
            follow(&mut pending.row, &arriving.row);
            if pending.kind != WriteKind::Insert {
                fold(pending, &arriving);
            }
        }
        Combination::Supersede => {
            fold(pending, &arriving);
            (pending.kind, pending.gate, pending.row) =
                (arriving.kind, arriving.gate, arriving.row);
        }
        Combination::Compose(composed) => {
            if pending.kind != WriteKind::Insert {
                pending.kind = composed.kind();
            }
            pending.temporal = Some(composed);
        }
    }
}

fn refusal(code: &'static str, entity: EntityMetadata<'_>, key: &ObjectKey, why: &str) -> Error {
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
fn shortfall(
    entity: EntityMetadata<'_>,
    keys: &[&ObjectKey],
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
fn missing_target(entity: EntityMetadata<'_>, key: &ObjectKey) -> Error {
    shortfall(
        entity,
        &[key],
        (1, 0),
        (ErrorKind::Conflict, "missing-target"),
    )
}

const WRITE_PRECONDITION_FAILED: &str = "write-precondition-failed";

/// The refusal of a write of the object `key` of `entity` whose caller
/// states the revision `stated` and whose stored row `found` describes: the
/// caller's failed precondition, which re-running the transaction states
/// again.
fn precondition_failed(
    entity: EntityMetadata<'_>,
    key: &ObjectKey,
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
fn stated_start_failed(
    entity: EntityMetadata<'_>,
    key: &ObjectKey,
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
fn read_start_failed(
    entity: EntityMetadata<'_>,
    key: &ObjectKey,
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
    let keys: Vec<&ObjectKey> = steps.iter().map(PlannedStep::key).collect();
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
