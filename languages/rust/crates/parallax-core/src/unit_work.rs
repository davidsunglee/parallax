//! The unit of work: one writable attempt's buffered writes, the admission
//! each keyed write passes at its verb, and the Write Plan a flush runs.

mod acquisition;
mod ownership;
mod planning;
mod preparation;

use std::collections::{HashMap, HashSet};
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
use ownership::WriteOwnership;
pub(crate) use planning::{PlanEntry, WriteGroup, WritePlan};
use preparation::{address, assignments, opening, replacement};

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
    /// The version its caller states the object stands at, which never
    /// changes: no read or completed write of this attempt replaces it.
    VersionConditioned(Version),
    /// The Transaction-Time start its caller states a temporal object's
    /// current milestone stands at where the write's window starts, which
    /// never changes either.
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

/// What a buffered write does to its object's row, which decides its
/// mutation phase.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Change {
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
    change: Change,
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
    /// Whether the write keeps a statement of its own, in its authored
    /// place, whatever its neighbours, for how it was admitted: a
    /// reinsertion, which follows every write authored before it, or a
    /// write of a non-temporal object its insertion authorized.
    barrier: bool,
    /// Whether the write is an update assigning a member of a unique key
    /// other than the primary key, whose value one object may hand another,
    /// so that it keeps its authored place as a barrier does.
    hands_unique_value: bool,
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
/// Transaction-Time start its caller states.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Condition {
    window: Option<TemporalInterval>,
    start: Timestamp,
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
}

/// A milestone a source observed, complete, with the Valid Time of the part
/// of it the source holds: the whole row where none.
#[derive(Debug, Clone)]
struct Held {
    row: EntityRow,
    share: Option<TemporalInterval>,
}

/// What one write of a temporal object claims: its Valid-Time window, none
/// on a Transaction-Time-only object, whether it destroys coverage, the
/// milestone state its source observed, none for a write an insertion
/// authorized or its caller stated, whether an insertion authorized it, so
/// that it starts at that insertion's anchor, the Transaction-Time start a
/// stated target's caller requires of the milestone holding the window's
/// start, and the intervals of each milestone its source holds.
#[derive(Debug, Clone, PartialEq)]
struct Claim {
    window: Option<TemporalInterval>,
    destroys: bool,
    scope: Option<ObjectStateKey>,
    anchored: bool,
    condition: Option<Timestamp>,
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
    /// This change followed by `later`'s, its observations after this
    /// one's; none where a write of `later` does not compose after one of
    /// this change.
    fn followed_by(&self, later: &Self) -> Option<Self> {
        let admitted = later
            .claims
            .iter()
            .all(|arriving| self.claims.iter().all(|held| held.admits(arriving)));
        admitted.then(|| {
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
        })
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
                })
            })
            .fold(Vec::new(), |mut conditions, condition| {
                if !conditions.contains(&condition) {
                    conditions.push(condition);
                }
                conditions
            })
    }

    fn change(&self) -> Change {
        if self.transform.destroys() {
            Change::Delete
        } else {
            Change::Update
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
    /// as far as the replacements composed over it reach past its window,
    /// and so reaches no stored coverage a replacement does not.
    fn editing(self, held: Option<&Self>, lineage: Option<NewLineage>) -> Self {
        let Some(opening) = lineage.and_then(NewLineage::valid) else {
            return self;
        };
        if self.transform.replaces() {
            return self;
        }
        let reach = held
            .and_then(|held| held.transform.window())
            .map_or(opening.end(), |reach| reach.end().max(opening.end()));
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
    fn keeps_place(&self) -> bool {
        self.barrier || self.hands_unique_value
    }

    /// Whether the write removes any of its object: an insertion, which no
    /// longer stands once a later one is admitted, a deletion, or a
    /// temporal change destroying some of the coverage it reaches.
    fn removes_any(&self) -> bool {
        self.change != Change::Update
            || self
                .temporal
                .as_ref()
                .is_some_and(|temporal| temporal.transform.destroys_any())
    }

    /// Whether the write assigns `member`, through its row or its
    /// transform.
    fn assigns(&self, member: MemberPosition) -> bool {
        self.temporal.as_ref().map_or_else(
            || self.row.members().contains(member),
            |temporal| temporal.transform.assigns(member),
        )
    }

    /// Whether `next` joins this write's membership when it follows it: two
    /// updates or deletions of one non-temporal entity and one shape,
    /// neither of which is a barrier or starts from a version.
    fn collapses_with(&self, next: &Self) -> bool {
        let collapsible = |write: &Self| {
            !write.keeps_place()
                && write.change != Change::Insert
                && write.temporal.is_none()
                && write.authority.version().is_none()
        };
        collapsible(self)
            && collapsible(next)
            && self.key.entity() == next.key.entity()
            && self.change == next.change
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
    /// It opens a pending write of its own.
    Open,
    /// It deletes an object whose insertion is still pending, or destroys
    /// all of the coverage that insertion opens, which cancels that
    /// insertion.
    CancelOpening(usize),
    /// Its stated members fold over the pending write's.
    Overlay(usize),
    /// It deletes an object whose update is pending, in that update's place.
    Supersede(usize),
    /// It deletes an object whose deletion is already pending.
    Repeat(usize),
    /// It composes after the pending write of the temporal object it
    /// writes, or the pending opening of the insertion that authorized it,
    /// the two becoming this change.
    Compose(usize, TemporalChange),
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
            return write.change == Change::Delete && !edits_opening;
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
/// this attempt opened, what its completed writes left, how many changes
/// flushes took from the buffer and how many of those completed, and the
/// source writes waiting for the changes in flight to complete.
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
    standing: HashMap<ObjectKey, Standing>,
    opened: HashSet<ObjectKey>,
    ownership: WriteOwnership,
    planned: u64,
    changes: u64,
    waiting: Vec<Waker>,
}

impl UnitOfWork {
    pub(crate) fn new(attempt: AttemptId) -> Self {
        Self {
            attempt,
            pending: Vec::new(),
            by_object: HashMap::new(),
            standing: HashMap::new(),
            opened: HashSet::new(),
            ownership: WriteOwnership::default(),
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
        self.by_object
            .entry(family)
            .or_default()
            .push(self.pending.len());
        self.pending.push(Some(write));
    }

    /// Empties the slot at `position`, a write of the object `family` names.
    fn vacate(&mut self, family: &FamilyKey, position: usize) {
        self.pending[position] = None;
        let positions = self.by_object.get_mut(family);
        let positions =
            positions.unwrap_or_else(|| unreachable!("the index holds every live slot"));
        positions.retain(|&held| held != position);
        if positions.is_empty() {
            self.by_object.remove(family);
        }
        if self.by_object.is_empty() {
            self.pending.clear();
        }
    }

    /// Every buffered write, in the order their verbs admitted them, leaving
    /// the buffer empty.
    fn drain(&mut self) -> impl Iterator<Item = PendingWrite> + '_ {
        self.by_object.clear();
        self.pending.drain(..).flatten()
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
        // A pending write removing any of the object, of its stored rows or
        // of an earlier insertion's opening, makes this a reinsertion.
        let barrier = self
            .writes_of(&family)
            .any(|(_, pending)| pending.removes_any());
        let write = PendingWrite {
            key,
            change: Change::Insert,
            gate: None,
            row: row.clone().without(|member| !written.contains(member)),
            authority: WriteAuthority::InsertionAuthorized(authority, None),
            opens: lineage,
            barrier,
            hands_unique_value: false,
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
            change,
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
                    scope,
                    anchored: matches!(authority, WriteAuthority::InsertionAuthorized(..)),
                    condition: authority.stated_start(),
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
                change,
                gate,
                row,
                authority,
                opens: None,
                barrier: false,
                hands_unique_value: false,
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
            .filter(|pending| pending.key == write.key && pending.change != Change::Insert)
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
    fn join(
        &self,
        entity: EntityMetadata<'_>,
        family: &FamilyKey,
        write: &PendingWrite,
    ) -> Result<Join, Error> {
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
        if self.beside_pending_insertion(entity, family, write) {
            return Err(refusal(
                "write-evidence-already-claimed",
                entity,
                &write.key,
                "has an insertion pending in this transaction, which a write a read authorized \
                 cannot join: write the inserted row through the inserted object",
            ));
        }
        let mut object = self
            .writes_of(family)
            .filter(|(_, pending)| pending.key == write.key);
        if let Some(temporal) = &write.temporal {
            // Only a write its insertion authorized edits that insertion's
            // pending opening; one a read authorized changes the stored
            // coverage beside it, and an opening whose insertion no longer
            // stands takes no write at all.
            let held = write
                .authority
                .insertion()
                .and_then(|insertion| {
                    object.clone().find(|(_, pending)| {
                        pending.change == Change::Insert
                            && pending.authority.insertion() == Some(insertion)
                    })
                })
                .or_else(|| object.rfind(|(_, pending)| pending.change != Change::Insert));
            let Some((index, pending)) = held else {
                return Ok(Join::Open);
            };
            let opening = pending.opens;
            let arriving = temporal.clone().editing(pending.temporal.as_ref(), opening);
            let composed = match &pending.temporal {
                Some(held) => held.followed_by(&arriving),
                // Only a pending opening holds no change yet.
                None => Some(arriving),
            }
            .ok_or_else(already_claimed)?;
            let window = opening.and_then(NewLineage::valid);
            let cancels = pending.change == Change::Insert
                && composed.transform.successors(window).is_empty()
                && window.is_none_or(|window| {
                    composed
                        .transform
                        .window()
                        .is_none_or(|reach| reach.end() <= window.end())
                });
            return Ok(if cancels {
                Join::CancelOpening(index)
            } else {
                Join::Compose(index, composed)
            });
        }
        let rival = object.clone().any(|(_, pending)| {
            pending.change != Change::Insert
                && pending.authority.version() != write.authority.version()
                && (pending.authority.is_conditioned() || write.authority.is_conditioned())
        });
        if rival {
            return Err(already_claimed());
        }
        let held = object.rfind(|(_, pending)| {
            pending.change == Change::Insert
                || pending.authority.version() == write.authority.version()
        });
        match (
            held.map(|(index, pending)| (index, pending.change)),
            write.change,
        ) {
            (None, _) => Ok(Join::Open),
            (Some((index, Change::Insert)), Change::Delete) => Ok(Join::CancelOpening(index)),
            (Some((index, Change::Insert | Change::Update)), Change::Update) => {
                Ok(Join::Overlay(index))
            }
            (Some((index, Change::Update)), Change::Delete) => Ok(Join::Supersede(index)),
            (Some((index, Change::Delete)), Change::Delete) => Ok(Join::Repeat(index)),
            (Some(_), _) => Err(already_claimed()),
        }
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
                .any(|(_, pending)| pending.change == Change::Insert)
    }

    /// Buffers `write` as `join` says. A write that folds into a pending
    /// one passes on its caller's condition, so a gated shortfall of the
    /// folded write is that caller's failed precondition. The insertion of
    /// the object stops standing once the writes buffered for it remove
    /// everything it opened.
    fn apply(&mut self, family: FamilyKey, write: PendingWrite, join: Join) {
        let authorized = matches!(write.authority, WriteAuthority::InsertionAuthorized(..));
        let key = write.key.clone();
        let edits_opening = matches!(
            join,
            Join::Compose(index, _) if self.live(index).change == Change::Insert
        );
        let lapses = matches!(join, Join::CancelOpening(_))
            || self
                .standing
                .get_mut(&key)
                .is_some_and(|standing| standing.removed_by(&write, edits_opening));
        let change = write.change;
        let fold = |pending: &mut PendingWrite, authority: WriteAuthority| {
            pending.barrier |= authorized;
            if authority.is_conditioned() {
                pending.authority = authority;
            }
        };
        match join {
            Join::Open => {
                if change == Change::Update
                    && write.temporal.is_none()
                    && write.authority.version().is_none()
                    && write.row.present().next().is_none()
                {
                    return;
                }
                self.push(
                    family,
                    PendingWrite {
                        barrier: authorized && write.temporal.is_none(),
                        ..write
                    },
                );
            }
            Join::CancelOpening(index) => self.vacate(&family, index),
            Join::Overlay(index) => {
                let pending = self.live_mut(index);
                follow(&mut pending.row, &write.row);
                if pending.change != Change::Insert {
                    fold(pending, write.authority);
                }
            }
            Join::Supersede(index) => {
                let pending = self.live_mut(index);
                (pending.change, pending.gate, pending.row) = (write.change, write.gate, write.row);
                fold(pending, write.authority);
            }
            Join::Repeat(index) => {
                if write.authority.is_conditioned() {
                    self.live_mut(index).authority = write.authority;
                }
            }
            Join::Compose(index, composed) => {
                let pending = self.live_mut(index);
                if pending.change != Change::Insert {
                    pending.change = composed.change();
                }
                pending.temporal = Some(composed);
            }
        }
        if lapses {
            self.standing.remove(&key);
        }
    }

    /// Records a Write Group the flush completed, once every one of its
    /// steps met its count, even where its writes needed none: what each
    /// of its writes published.
    pub(crate) fn completed(&mut self, group: &WriteGroup) {
        self.changes += group.write_count() as u64;
        self.ownership.complete(group.effects());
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
    change: Change,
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
                change: Change::Update,
                effect: SegmentEffect::Assign(row),
                window,
            })
        }
        WriteIntent::Replace(payload) => {
            let payload = payload(entity)?;
            family_judged(entity, Some(&payload), key_name)?;
            let row = replacement(entity, &key, payload)?;
            Some(KeyedChange {
                change: Change::Update,
                effect: SegmentEffect::Replace(row),
                window,
            })
        }
        WriteIntent::Delete | WriteIntent::Terminate => {
            family_judged(entity, None, key_name)?;
            Some(KeyedChange {
                change: Change::Delete,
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

/// Whether `left` and `right` name one object by their family's key.
/// `entity` is any entity of their model.
fn same_family_object(entity: EntityMetadata<'_>, left: &ObjectKey, right: &ObjectKey) -> bool {
    left.values() == right.values() && left.family(entity) == right.family(entity)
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
