//! Acquisition: a temporal write settled over the coverage it reaches, at
//! planning where the rows it holds cover its window, and otherwise at its
//! turn in an acquisition span, once the span has read the parts they leave
//! uncovered.

use std::collections::VecDeque;

use crate::error::{Error, ErrorKind};
use crate::model::{DomainModel, EntityMetadata, FieldPosition};
use crate::object_key::ModelObjectKey;
use crate::planned_step::{ObjectStateKey, SettledWrite};
use crate::row::EntityRow;
use crate::temporal_read::{
    CoverageReadKey, CoverageTerm, TemporalBound, TemporalInterval, TemporalIntervals, uncovered,
};
use crate::temporal_write::{
    CoverageTransform, ExpansionRole, NewLineage, PendingOpening, Predecessor, PredecessorState,
    TemporalWrite, expand,
};
use crate::value::Timestamp;

use super::ownership::WriteOwnership;
use super::planning::{SettledUnit, UnitStatements, WriteGroup};
use super::{
    Anchor, Condition, PendingWrite, Retained, TemporalChange, UnitOfWork, missing_target,
    read_start_failed,
};

/// The most deferred writes one acquisition span holds: how many objects'
/// coverage is read ahead of their writes' turns.
const WRITES_PER_SPAN: usize = 32;

/// The most uncovered parts one coverage read names: each Valid-Time
/// window, and each Transaction-Time-only object's current milestone, is
/// one.
const PARTS_PER_READ: usize = 64;

/// One object's composed temporal write as planning settled it, before any
/// step exists: what it does to the object's coverage, the field its
/// closes gate on, the milestones its sources observed, each in the role
/// its expansion takes it in, the conditions its stated targets' callers
/// state, in the order they stated them, the starting rows their Locking
/// acquisitions retained, the milestone a readless stated target names by
/// its stated start alone, where an insertion that authorized it requires
/// current coverage, the pending opening it edits, whether it keeps
/// statements of its own, and the parts of its window none of those rows
/// covers, which its acquisition span reads.
#[derive(Debug)]
pub(crate) struct DeferredWrite {
    key: ModelObjectKey,
    transform: CoverageTransform,
    gate: Option<FieldPosition>,
    held: Vec<(EntityRow, ExpansionRole)>,
    conditions: Vec<Condition>,
    retained: Vec<Retained>,
    stated: Option<TemporalIntervals>,
    anchor: Option<Anchor>,
    opening: Option<(EntityRow, NewLineage)>,
    alone: bool,
    uncovered: Option<CoverageTerm>,
}

impl DeferredWrite {
    /// The temporal `write` as settled data: each distinct milestone its
    /// sources observed, the last observation of each, validated alone
    /// where a later distinct one it overlaps describes its coverage. A
    /// gated termination of a Transaction-Time-only object its caller
    /// stated, which nothing else observed, needs no cell of its current
    /// milestone but its key and that start, so it settles on the start
    /// its caller states and reads nothing.
    pub(super) fn of(write: PendingWrite) -> Self {
        let alone = write.keeps_own_statement();
        let PendingWrite {
            key,
            gate,
            row,
            opens,
            temporal,
            ..
        } = write;
        let change = temporal.unwrap_or_else(|| unreachable!("a temporal write composes a change"));
        let anchor = opens.is_none().then(|| change.anchor()).flatten();
        let conditions = change.conditions();
        let TemporalChange {
            transform,
            held,
            retained,
            ..
        } = change;
        let intervals = |row: &EntityRow| *row.intervals().unwrap_or_else(|| unreachable!());
        let distinct: Vec<EntityRow> = held
            .iter()
            .enumerate()
            .filter(|&(index, observed)| {
                !held[index + 1..]
                    .iter()
                    .any(|later| later.row.intervals() == observed.row.intervals())
            })
            .map(|(_, observed)| observed.row.clone())
            .collect();
        let held: Vec<(EntityRow, ExpansionRole)> = distinct
            .iter()
            .enumerate()
            .map(|(index, row)| {
                let stored = intervals(row);
                let superseded = distinct[index + 1..].iter().any(|later| {
                    let later = intervals(later);
                    later != stored
                        && match (later.valid_interval(), stored.valid_interval()) {
                            (Some(later), Some(stored)) => later.overlaps(stored),
                            _ => true,
                        }
                });
                let role = if superseded {
                    ExpansionRole::Validation
                } else {
                    ExpansionRole::Coverage
                };
                (row.clone(), role)
            })
            .collect();
        let opening = opens.map(|lineage| (row, lineage));
        let readless = gate.is_some()
            && conditions
                .iter()
                .all(|condition| condition.continued.is_none())
            && transform.window().is_none()
            && transform.destroys()
            && held.is_empty()
            && anchor.is_none()
            && opening.is_none();
        let stated = conditions.first().filter(|_| readless).map(|condition| {
            TemporalIntervals::new(
                TemporalInterval::new(condition.start, TemporalBound::Infinity),
                None,
            )
        });
        let uncovered = stated
            .is_none()
            .then(|| Self::missing(&key, &transform, &held, opening.as_ref(), &[]))
            .flatten();
        Self {
            key,
            transform,
            gate,
            held,
            conditions,
            retained,
            stated,
            anchor,
            opening,
            alone,
            uncovered,
        }
    }

    /// The coverage `transform` needs that neither the `held` rows its
    /// expansion covers, the starting rows it `reused`, nor a pending
    /// `opening`'s window holds: the ordered stretches of its Valid-Time
    /// window, or a Transaction-Time-only object's current milestone where
    /// nothing is held; none where nothing remains to read.
    fn missing(
        key: &ModelObjectKey,
        transform: &CoverageTransform,
        held: &[(EntityRow, ExpansionRole)],
        opening: Option<&(EntityRow, NewLineage)>,
        reused: &[EntityRow],
    ) -> Option<CoverageTerm> {
        let term = |windows| CoverageTerm {
            key: key.clone(),
            windows,
        };
        let Some(window) = transform.window() else {
            return (held.is_empty() && opening.is_none() && reused.is_empty()).then(|| term(None));
        };
        let covered = held
            .iter()
            .filter(|(_, role)| *role == ExpansionRole::Coverage)
            .map(|(row, _)| row)
            .chain(reused)
            .filter_map(valid)
            .chain(opening.and_then(|(_, lineage)| lineage.valid()));
        let missing = uncovered(covered, window);
        (!missing.is_empty()).then(|| term(Some(missing)))
    }

    /// The write at its span's turn, taking each distinct starting row its
    /// stated targets retained that no write of the attempt completed since
    /// its read has changed: those it reuses as coverage, which leave
    /// uncovered only what none of its rows holds. A stale one is dropped
    /// unjudged.
    ///
    /// # Errors
    ///
    /// The refusal of the first reused row holding a value object whose
    /// stored data is invalid.
    fn reusing(mut self, ownership: &WriteOwnership) -> Result<(Self, Vec<EntityRow>), Error> {
        let reused = std::mem::take(&mut self.retained)
            .into_iter()
            .filter(|retained| {
                let state = ObjectStateKey::milestone(self.key.clone(), &retained.milestone);
                !ownership.changed_since(&state, retained.read)
            })
            .fold(Vec::<Retained>::new(), |mut reused, retained| {
                if !reused
                    .iter()
                    .any(|kept| kept.milestone == retained.milestone)
                {
                    reused.push(retained);
                }
                reused
            })
            .into_iter()
            .map(|retained| retained.completed)
            .collect::<Result<Vec<_>, _>>()?;
        if !reused.is_empty() {
            self.uncovered = Self::missing(
                &self.key,
                &self.transform,
                &self.held,
                self.opening.as_ref(),
                &reused,
            );
        }
        Ok((self, reused))
    }

    /// Whether the write waits for a coverage read.
    pub(super) fn is_deferred(&self) -> bool {
        self.uncovered.is_some()
    }

    /// The write settled over the rows it holds and the current milestones
    /// `acquired` for it, under the attempt's `ownership` as it stands and
    /// at its Transaction Instant `instant`: each acquired milestone
    /// joins the held ones unless it ends where one of them does, the
    /// covered ones expanded in Valid-Time order after the validated ones,
    /// and a replacement opening every gap they and a pending opening's
    /// window leave in its extent.
    ///
    /// # Errors
    ///
    /// `missing-target` of kind [`ErrorKind::Conflict`](crate::error::ErrorKind)
    /// where an insertion authorized the write and no milestone holds its
    /// anchor, and what [`expand`] refuses.
    pub(super) fn bind(
        &self,
        entity: EntityMetadata<'_>,
        acquired: &[EntityRow],
        ownership: &WriteOwnership,
        instant: &dyn Fn() -> Timestamp,
    ) -> Result<SettledWrite, Error> {
        let covering = || {
            self.held
                .iter()
                .filter(|(_, role)| *role == ExpansionRole::Coverage)
                .map(|(row, _)| row)
        };
        let ends: Vec<Option<TemporalBound>> = covering()
            .map(|row| valid(row).map(|valid| valid.end()))
            .collect();
        let mut coverage: Vec<&EntityRow> = covering()
            .chain(
                acquired
                    .iter()
                    .filter(|row| !ends.contains(&valid(row).map(|valid| valid.end()))),
            )
            .collect();
        coverage.sort_by_key(|row| valid(row).map(|valid| valid.start()));
        if let Some(anchor) = self.anchor
            && !coverage.iter().any(|row| anchor.held_by(milestone(row)))
        {
            return Err(missing_target(entity, &self.key));
        }
        let starts = self.starts(entity, &coverage, acquired)?;
        let owned = |intervals: &TemporalIntervals| ownership.owns(&self.key, intervals);
        let row = |row, role| Predecessor {
            state: PredecessorState::Row(row),
            role,
            owned: owned(milestone(row)),
        };
        let predecessors: Vec<Predecessor<'_>> = self
            .stated
            .iter()
            .map(|intervals| Predecessor {
                state: PredecessorState::StatedStart(*intervals),
                role: ExpansionRole::Starting,
                owned: owned(intervals),
            })
            .chain(
                starts
                    .iter()
                    .map(|start| row(start, ExpansionRole::Starting)),
            )
            .chain(
                self.held
                    .iter()
                    .filter(|(_, role)| *role == ExpansionRole::Validation)
                    .map(|(held, role)| row(held, *role)),
            )
            .chain(
                coverage
                    .iter()
                    .filter(|covered| {
                        !starts
                            .iter()
                            .any(|start| start.intervals() == covered.intervals())
                    })
                    .map(|covered| row(covered, ExpansionRole::Coverage)),
            )
            .collect();
        let covered: Vec<TemporalInterval> = coverage
            .iter()
            .filter_map(|row| valid(row))
            .chain(
                self.opening
                    .as_ref()
                    .and_then(|(_, lineage)| lineage.valid()),
            )
            .collect();
        let gaps = self.transform.gaps(&covered);
        let write = TemporalWrite {
            key: &self.key,
            transform: &self.transform,
            gate: self.gate,
            instant,
        };
        let opening = self.opening.as_ref().map(|(row, lineage)| PendingOpening {
            row,
            lineage: *lineage,
        });
        expand(entity, &write, opening, &predecessors, &gaps)
    }

    /// The distinct milestones of `coverage` the write's conditions start
    /// from, in the order their callers stated them, once each is shown to
    /// stand at its caller's Transaction-Time start; one milestone may hold
    /// several starts. A readless write's milestone is the stated start
    /// itself, which its gate judges. Under the Locking strategy every row of `coverage`
    /// is current, so more than one holding a condition's start is
    /// Cardinality Corruption; under Optimistic only the rows `acquired`
    /// for the write are current evidence, a held one being left to its own
    /// gate.
    ///
    /// # Errors
    ///
    /// `cardinality-corruption` of kind [`ErrorKind::Internal`] as above,
    /// judged for every condition first, and then the first condition no
    /// milestone of `coverage` stands at, `write-precondition-failed` of
    /// kind [`ErrorKind::Precondition`].
    fn starts<'r>(
        &self,
        entity: EntityMetadata<'_>,
        coverage: &[&'r EntityRow],
        acquired: &[EntityRow],
    ) -> Result<Vec<&'r EntityRow>, Error> {
        if self.stated.is_some() {
            return Ok(Vec::new());
        }
        let current: Vec<&EntityRow> = if self.gate.is_some() {
            acquired.iter().collect()
        } else {
            coverage.to_vec()
        };
        if let Some((condition, count)) = self
            .conditions
            .iter()
            .map(|condition| {
                let count = current
                    .iter()
                    .filter(|row| condition.reaches(milestone(row)))
                    .count();
                (condition, count)
            })
            .find(|&(_, count)| count > 1)
        {
            return Err(Error::new(
                ErrorKind::Internal,
                "cardinality-corruption",
                format!(
                    "{count} current milestones of the {} of key {} hold the Transaction-Time \
                     start {} its caller states",
                    entity.identity(),
                    self.key,
                    condition.start,
                ),
            ));
        }
        self.conditions
            .iter()
            .try_fold(Vec::<&EntityRow>::new(), |mut starts, condition| {
                let holding = coverage
                    .iter()
                    .copied()
                    .find(|row| condition.reaches(milestone(row)));
                let found = holding.map(|row| milestone(row).tx_interval().start());
                let start = holding
                    .filter(|_| found.is_some_and(|found| condition.holds(found)))
                    .ok_or_else(|| {
                        read_start_failed(
                            entity,
                            &self.key,
                            condition.start,
                            condition.window.map(|window| window.start()),
                            found,
                        )
                    })?;
                if !starts
                    .iter()
                    .any(|held| held.intervals() == start.intervals())
                {
                    starts.push(start);
                }
                Ok(starts)
            })
    }
}

/// The intervals of the stored milestone `row`.
fn milestone(row: &EntityRow) -> &TemporalIntervals {
    row.intervals().unwrap_or_else(|| unreachable!())
}

/// The Valid-Time interval of the stored milestone `row`.
fn valid(row: &EntityRow) -> Option<TemporalInterval> {
    milestone(row).valid_interval()
}

/// Consecutive deferred writes of one batch whose coverage is read
/// together: one concrete entity and lock decision, at most
/// [`WRITES_PER_SPAN`] of them, each of an object no other names.
#[derive(Debug)]
pub(crate) struct AcquisitionSpan {
    read: CoverageReadKey,
    writes: Vec<DeferredWrite>,
}

impl AcquisitionSpan {
    /// `run`, an unbroken run of deferred writes of one batch, as the spans
    /// it forms, in order: each ends at the bound, and before a write of
    /// another entity or lock decision. A batch writes each object once, so
    /// no span holds two writes of one object.
    pub(super) fn formed(run: Vec<DeferredWrite>) -> impl Iterator<Item = Self> {
        run.into_iter()
            .fold(Vec::<Self>::new(), |mut spans, write| {
                let read = CoverageReadKey {
                    entity: write.key.entity(),
                    locked: write.gate.is_none(),
                };
                match spans.last_mut() {
                    Some(span) if span.read == read && span.writes.len() < WRITES_PER_SPAN => {
                        span.writes.push(write);
                    }
                    _ => spans.push(Self {
                        read,
                        writes: vec![write],
                    }),
                }
                spans
            })
            .into_iter()
    }

    /// The span at its turn, under the attempt's `ownership` as its
    /// completed groups left it: each write first reuses its still-current
    /// starting rows, then every write's uncovered parts are packed, in
    /// write order and a bitemporal object's in Valid-Time order, into
    /// coverage reads of at most [`PARTS_PER_READ`] parts each. A current
    /// milestone is never split, and an object's windows that do not fit
    /// continue in the next read.
    ///
    /// # Errors
    ///
    /// What reusing a write's starting rows refuses.
    fn begin(self, ownership: &WriteOwnership) -> Result<Acquiring, Error> {
        let mut packed = Packed::default();
        let waiting = self
            .writes
            .into_iter()
            .map(|write| {
                let (mut write, reused) = write.reusing(ownership)?;
                let after = write.uncovered.take().map_or(0, |term| {
                    let parts: Vec<Option<TemporalInterval>> = term.windows.map_or_else(
                        || vec![None],
                        |windows| windows.into_iter().map(Some).collect(),
                    );
                    parts
                        .into_iter()
                        .map(|window| packed.place(&term.key, window))
                        .last()
                        .unwrap_or(0)
                });
                Ok(Waiting {
                    write,
                    after,
                    acquired: reused,
                })
            })
            .collect::<Result<_, Error>>()?;
        Ok(Acquiring {
            read: self.read,
            waiting,
            reads: packed.reads.into(),
            done: 0,
        })
    }
}

/// Coverage reads as packing fills them, and the room the last one has
/// left.
#[derive(Default)]
struct Packed {
    reads: Vec<Vec<CoverageTerm>>,
    room: usize,
}

impl Packed {
    /// Places one uncovered part of the object `key`, a Valid-Time window
    /// or its current milestone where none, in the last read, or in a new
    /// one where it has no room left, answering how many reads the parts
    /// placed so far take.
    fn place(&mut self, key: &ModelObjectKey, window: Option<TemporalInterval>) -> usize {
        if self.room == 0 {
            self.reads.push(Vec::new());
            self.room = PARTS_PER_READ;
        }
        self.room -= 1;
        let read = self.reads.last_mut().unwrap_or_else(|| unreachable!());
        match (read.last_mut(), window) {
            (
                Some(CoverageTerm {
                    key: held,
                    windows: Some(windows),
                }),
                Some(window),
            ) if held == key => windows.push(window),
            _ => read.push(CoverageTerm {
                key: key.clone(),
                windows: window.map(|window| vec![window]),
            }),
        }
        self.reads.len()
    }
}

/// An acquisition span between its turn and its last write's: the writes
/// still to bind, each with the rows read for it so far, and the coverage
/// reads still to run.
#[derive(Debug)]
pub(crate) struct Acquiring {
    read: CoverageReadKey,
    waiting: VecDeque<Waiting>,
    reads: VecDeque<Vec<CoverageTerm>>,
    /// How many of the span's coverage reads have succeeded.
    done: usize,
}

/// A deferred write waiting for its coverage: ready once the first `after`
/// reads of its span have succeeded, whatever they returned.
#[derive(Debug)]
struct Waiting {
    write: DeferredWrite,
    after: usize,
    acquired: Vec<EntityRow>,
}

impl Acquiring {
    /// The leading writes whose coverage is read, taken from the span: none
    /// where the next write still waits for a read.
    fn ready(&mut self) -> Vec<Waiting> {
        std::iter::from_fn(|| {
            self.waiting
                .front()
                .is_some_and(|waiting| waiting.after <= self.done)
                .then(|| self.waiting.pop_front())
                .flatten()
        })
        .collect()
    }

    /// The next coverage read, by the span's read key, with the terms it
    /// names; none once every write's coverage is read.
    pub(crate) fn next_read(&mut self) -> Option<(CoverageReadKey, Vec<CoverageTerm>)> {
        self.reads.pop_front().map(|terms| (self.read, terms))
    }

    /// Records that the last coverage read succeeded with `rows`, each a
    /// current milestone of `entity` handed to the waiting write of the
    /// object its own key names, once however many reads return it.
    pub(crate) fn received(&mut self, entity: EntityMetadata<'_>, rows: Vec<EntityRow>) {
        self.done += 1;
        for row in rows {
            let key = ModelObjectKey::of(entity, &row);
            let waiting = self
                .waiting
                .iter_mut()
                .find(|waiting| Some(&waiting.write.key) == key.as_ref());
            if let Some(waiting) = waiting
                && !waiting
                    .acquired
                    .iter()
                    .any(|acquired| acquired.intervals() == row.intervals())
            {
                waiting.acquired.push(row);
            }
        }
    }
}

impl UnitOfWork {
    /// `span` at its turn, judged against what the attempt's completed
    /// groups left, as [`AcquisitionSpan::begin`] begins it.
    ///
    /// # Errors
    ///
    /// What [`AcquisitionSpan::begin`] refuses.
    pub(crate) fn begin(&self, span: AcquisitionSpan) -> Result<Acquiring, Error> {
        span.begin(&self.ownership)
    }

    /// The leading writes of `acquiring` whose coverage is read, each bound
    /// over what it holds and was read for it under the ownership the
    /// attempt's completed groups left, as one Write Group; none where the
    /// next write still waits for a read. Every write binds before any of
    /// the group's steps runs.
    ///
    /// # Errors
    ///
    /// The first write's refusal to bind, as [`DeferredWrite::bind`]
    /// refuses.
    pub(crate) fn bound(
        &self,
        model: &DomainModel,
        acquiring: &mut Acquiring,
        instant: &dyn Fn() -> Timestamp,
    ) -> Result<Option<WriteGroup>, Error> {
        let ready = acquiring.ready();
        if ready.is_empty() {
            return Ok(None);
        }
        let units = ready
            .into_iter()
            .map(
                |Waiting {
                     write, acquired, ..
                 }| {
                    let entity = model.entity_by_id(write.key.entity());
                    let settled = write.bind(entity, &acquired, &self.ownership, instant)?;
                    Ok(SettledUnit {
                        writes: vec![settled],
                        statements: if write.alone {
                            UnitStatements::Own
                        } else {
                            UnitStatements::Shared
                        },
                        starts_batch: false,
                        inserts: false,
                        writes_existing: true,
                    })
                },
            )
            .collect::<Result<Vec<_>, Error>>()?;
        Ok(Some(WriteGroup::of(units)))
    }
}

#[cfg(test)]
mod tests;
