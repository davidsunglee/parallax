//! Pending writes, their temporal claims and how they compose in the
//! buffer's slots.

use crate::edit::follow;
use crate::error::Error;
use crate::model::FieldPosition;
use crate::object_key::ModelObjectKey;
use crate::planned_step::ObjectStateKey;
use crate::provenance::ProcessCounterValue;
use crate::row::EntityRow;
use crate::temporal_read::{TemporalInterval, TemporalIntervals};
use crate::temporal_write::{CoverageTransform, NewLineage};
use crate::value::Timestamp;

use super::write_order::{WriteActions, WritePositions};
use super::{FamilyKey, UnitOfWork, WriteAuthority, WriteOrderRules};

/// What a buffered write does to its object's row, which decides the
/// batches it can join.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(super) enum WriteKind {
    Insert,
    /// Assigns fields: a temporal object's amendment or replacement.
    Update,
    /// Removes the row: a temporal object's termination.
    Delete,
}

#[derive(Debug)]
pub(super) struct PendingWrite {
    /// The only holder of the object's entity and key.
    pub(super) key: ModelObjectKey,
    pub(super) kind: WriteKind,
    /// The field the write's gate compares: the version field, or a
    /// temporal object's Transaction-Time start.
    pub(super) gate: Option<FieldPosition>,
    /// The fields the write states beside its key, each with its value:
    /// an insertion's opening, or a non-temporal object's write; none for
    /// any other write of a temporal object, whose transform holds them.
    pub(super) row: EntityRow,
    pub(super) authority: WriteAuthority,
    /// The lineage an insertion of a temporal entity opens, which planning
    /// stamps at the attempt's Transaction Instant.
    pub(super) opens: Option<NewLineage>,
    /// Whether the write is a write of a non-temporal object its insertion
    /// authorized that does not fold into that insertion's insert, which
    /// keeps a statement of its own whatever its neighbours.
    pub(super) authorized_by_insertion: bool,
    /// Whether the write is an update assigning a field of a unique key
    /// other than the primary key, whose value one object may hand another,
    /// so that it keeps its authored place among the updates of its batch.
    pub(super) assigns_unique_key: bool,
    /// What the composed writes of a temporal object do to it, and the
    /// milestones they observed; for an insertion of a temporal entity,
    /// what the writes it authorized do to its pending opening, where any.
    pub(super) temporal: Option<TemporalChange>,
}

/// The composed writes of one temporal object: what they do to its
/// coverage, each milestone their sources observed in the order their
/// writes were authored, what each write claims, and each starting row a
/// Locking stated target's acquisition retained, in the order their calls
/// read them. Writes an insertion authorized observed none: they edit its
/// pending opening.
#[derive(Debug, Clone)]
pub(super) struct TemporalChange {
    pub(super) transform: CoverageTransform,
    pub(super) held: Vec<Held>,
    pub(super) claims: Vec<Claim>,
    pub(super) retained: Vec<Retained>,
}

/// The current milestone a Locking stated target's acquisition read whole
/// under the shared lock, kept with its write as data, not evidence: its
/// coverage reuses it while no write of the attempt that completed after
/// `read`, when that read was asked for, has changed that milestone.
/// Its value objects are judged only where it is reused: `completed` is
/// the whole row, or the refusal of the first whose stored data is invalid.
#[derive(Debug, Clone)]
pub(super) struct Retained {
    pub(super) milestone: TemporalIntervals,
    pub(super) completed: Result<EntityRow, Error>,
    pub(super) read: ProcessCounterValue,
}

/// The row a stated target's acquisition found, as the call judges it: its
/// Attributes and a temporal milestone's intervals, and for a temporal
/// target the whole row as [`Retained`] keeps it.
#[derive(Debug)]
pub(crate) struct StoredRow {
    pub(crate) attributes: EntityRow,
    pub(crate) completed: Option<Result<EntityRow, Error>>,
}

/// A stated target's condition: the milestone holding its window's start,
/// its current one on a Transaction-Time-only object, stands at the
/// Transaction-Time start its caller states, or at the instant `continued`
/// names where an earlier stage of the flush replaced the stated milestone
/// and opened its successors then.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Condition {
    pub(super) window: Option<TemporalInterval>,
    pub(super) start: Timestamp,
    pub(super) continued: Option<Timestamp>,
}

impl Condition {
    /// Whether the stored milestone at `intervals` holds the condition's
    /// window start, which any current milestone of an object without
    /// Valid Time does.
    pub(super) fn reaches(self, intervals: &TemporalIntervals) -> bool {
        match (self.window, intervals.valid_interval()) {
            (Some(window), Some(valid)) => valid.contains(window.start()),
            _ => true,
        }
    }

    /// Whether a milestone standing at the Transaction-Time start `found`
    /// meets the condition.
    pub(super) fn holds(self, found: Timestamp) -> bool {
        found == self.start || Some(found) == self.continued
    }
}

/// A milestone a source observed, complete, with the Valid Time of the part
/// of it the source holds: the whole row where none.
#[derive(Debug, Clone)]
pub(super) struct Held {
    pub(super) row: EntityRow,
    pub(super) share: Option<TemporalInterval>,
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
pub(super) struct Claim {
    pub(super) window: Option<TemporalInterval>,
    pub(super) destroys: bool,
    pub(super) replaces: bool,
    pub(super) scope: Option<ObjectStateKey>,
    pub(super) anchored: bool,
    pub(super) condition: Option<Timestamp>,
    pub(super) continued: Option<Timestamp>,
    pub(super) held: Vec<TemporalIntervals>,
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
    pub(super) fn admits(&self, arriving: &Self) -> bool {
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

    pub(super) fn observed_admits(&self, arriving: &Self) -> bool {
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
    pub(super) fn starting(&self, window: Option<TemporalInterval>) -> Option<Timestamp> {
        self.condition
            .or_else(|| self.held_at(window).map(|held| held.tx_interval().start()))
    }

    /// The milestone the write's source holds where `window` starts.
    pub(super) fn held_at(&self, window: Option<TemporalInterval>) -> Option<&TemporalIntervals> {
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
    pub(super) fn agrees(&self, other: &Self) -> bool {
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
    pub(super) fn admits(&self, later: &Self) -> bool {
        later
            .claims
            .iter()
            .all(|arriving| self.claims.iter().all(|held| held.admits(arriving)))
    }

    /// This change followed by `later`'s, its observations after this
    /// one's.
    pub(super) fn then(&self, later: &Self) -> Self {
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
    pub(super) fn conditions(&self) -> Vec<Condition> {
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

    pub(super) fn kind(&self) -> WriteKind {
        if self.transform.destroys() {
            WriteKind::Delete
        } else {
            WriteKind::Update
        }
    }

    /// Where the anchored write starts: the Valid-Time start of its first
    /// write an insertion authorized, the current milestone itself on a
    /// Transaction-Time-only object; none where no insertion authorized one.
    pub(super) fn anchor(&self) -> Option<Anchor> {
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
    pub(super) fn editing(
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
pub(super) enum Anchor {
    /// The object's current milestone: it has no Valid Time.
    Current,
    /// A current milestone holding this Valid-Time instant.
    At(Timestamp),
}

impl Anchor {
    /// Whether a current milestone at `intervals` holds the anchor.
    pub(super) fn held_by(self, intervals: &TemporalIntervals) -> bool {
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
pub(super) struct Observed {
    pub(super) held: Vec<Held>,
    pub(super) scope: Option<ObjectStateKey>,
}

impl PendingWrite {
    pub(super) fn keeps_own_statement(&self) -> bool {
        self.authorized_by_insertion || self.assigns_unique_key
    }

    /// Whether the write inserts rows of its own, rather than only the
    /// successors a write of existing coverage opens.
    pub(super) fn inserts(&self) -> bool {
        self.kind == WriteKind::Insert
    }

    /// Whether the write writes existing state: every write but an
    /// insertion does, and so does a Bitemporal opening whose composed
    /// writes reach stored coverage past its window.
    pub(super) fn writes_existing(&self) -> bool {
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

    /// Whether the write assigns `field`, through its row or its
    /// transform.
    pub(super) fn assigns(&self, field: FieldPosition) -> bool {
        self.temporal.as_ref().map_or_else(
            || self.row.fields().contains(field),
            |temporal| temporal.transform.assigns(field),
        )
    }

    /// Whether `next` collapses with this write when it follows it in one
    /// batch: two updates or deletions of one non-temporal entity and one
    /// shape, neither of which keeps a statement of its own or starts from a
    /// version.
    pub(super) fn collapses_with(&self, next: &Self) -> bool {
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
            && self.row.fields() == next.row.fields()
    }
}
/// How an admitted write coalesces with what the buffer holds for its
/// object, each pending write named by its position.
#[derive(Debug)]
pub(super) enum WriteCoalescing {
    /// It combines with no pending write. A write of a temporal object holds
    /// the change it makes of the object's coverage, which
    /// [`TemporalChange::editing`] bounds where the write edits a
    /// still-pending opening.
    Open(Option<TemporalChange>),
    /// It cancels the pending insertion of its object: it deletes the object,
    /// and no write buffered since follows the insertion for a reason other
    /// than writing that object, or it destroys all of the coverage the
    /// insertion opens.
    CancelOpening(usize),
    /// It deletes an object whose deletion is already pending.
    Repeat(usize),
    /// It combines as `combination` says with its object's latest write, at
    /// `pending`, unless [`UnitOfWork::placement`] keeps the two apart.
    /// `arriving_change` is the change a write of a temporal object then
    /// makes on its own.
    Combine {
        pending: usize,
        combination: WriteCombination,
        arriving_change: Option<TemporalChange>,
    },
}

/// Where an admitted write and the pending write it combines with go: the
/// combination at the pending write's place, the combination at the
/// arriving write's own place, or both writes apart, each at its own.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum WritePlacement {
    First,
    Second,
    Both,
}

/// The actions of each buffer slot, a vacated one's none, and where the
/// slots performing and following each action stand.
#[derive(Debug, Default)]
pub(super) struct SlotOrder {
    pub(super) actions: Vec<WriteActions>,
    pub(super) positions: WritePositions,
}

impl SlotOrder {
    /// The order of every slot of `pending`, a buffer of the model `rules`
    /// compiled.
    pub(super) fn over(rules: &WriteOrderRules, pending: &[Option<PendingWrite>]) -> Self {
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
    /// Each live write of the object `family` names, with its position, in
    /// the order their verbs admitted them.
    pub(super) fn writes_of<'u>(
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
    pub(super) fn live(&self, position: usize) -> &PendingWrite {
        let slot = self.pending[position].as_ref();
        slot.unwrap_or_else(|| unreachable!("the index holds only live slots"))
    }

    pub(super) fn live_mut(&mut self, position: usize) -> &mut PendingWrite {
        let slot = self.pending[position].as_mut();
        slot.unwrap_or_else(|| unreachable!("the index holds only live slots"))
    }

    /// Buffers `write`, of the object `family` names, after every write
    /// pending.
    pub(super) fn push(&mut self, family: FamilyKey, write: PendingWrite) {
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
    pub(super) fn take(&mut self, family: &FamilyKey, position: usize) -> PendingWrite {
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
    pub(super) fn vacate(&mut self, family: &FamilyKey, position: usize) {
        drop(self.take(family, position));
    }

    /// Keeps the order of the slot at `position` current once its write was
    /// rewritten in place.
    pub(super) fn rewritten(&mut self, position: usize) {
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
    pub(super) fn placement(&mut self, position: usize, arriving: &PendingWrite) -> WritePlacement {
        if self.pending.iter().rposition(Option::is_some) == Some(position) {
            return WritePlacement::First;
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
            WritePlacement::First
        } else if !authored_since(
            order
                .positions
                .last_follower(order.actions[position].performs()),
        ) {
            WritePlacement::Second
        } else {
            WritePlacement::Both
        }
    }

    /// Whether a write buffered after the pending insertion at `position`
    /// follows it for a reason other than writing its object.
    pub(super) fn insertion_followed(&mut self, position: usize) -> bool {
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
    pub(super) fn drain(&mut self) -> Vec<Option<PendingWrite>> {
        self.by_object.clear();
        self.order = None;
        std::mem::take(&mut self.pending)
    }
}

/// How a pending write and a later write of its object become one: the
/// later one's row overlaid on the pending one's, its row in place of it,
/// or the temporal change the two compose into.
#[derive(Debug)]
pub(super) enum WriteCombination {
    Overlay,
    Supersede,
    Compose(TemporalChange),
}

/// `pending` combined with `arriving`, a later write of its object, as
/// `combination` says.
pub(super) fn combine(
    pending: &mut PendingWrite,
    arriving: PendingWrite,
    combination: WriteCombination,
) {
    let fold = |pending: &mut PendingWrite, arriving: &PendingWrite| {
        pending.authorized_by_insertion |= arriving.authorized_by_insertion;
        if arriving.authority.is_conditioned() {
            pending.authority = arriving.authority;
        }
    };
    match combination {
        WriteCombination::Overlay => {
            follow(&mut pending.row, &arriving.row);
            if pending.kind != WriteKind::Insert {
                fold(pending, &arriving);
            }
        }
        WriteCombination::Supersede => {
            fold(pending, &arriving);
            (pending.kind, pending.gate, pending.row) =
                (arriving.kind, arriving.gate, arriving.row);
        }
        WriteCombination::Compose(composed) => {
            if pending.kind != WriteKind::Insert {
                pending.kind = composed.kind();
            }
            pending.temporal = Some(composed);
        }
    }
}
