//! Planning: the Write Plan a flush runs, from the buffered writes in the
//! order their verbs admitted them to the Write Groups they settle into,
//! in mutation order, each write with what its success publishes.

use crate::error::{Error, ErrorKind};
use crate::model::{DomainModel, EntityMetadata, IndexMetadata};
use crate::planned_step::{
    EffectSpan, MilestoneTarget, ObjectStateKey, PlannedStep, SettledWrite, StepKind, WriteEffects,
};
use crate::supported::unsupported;
use crate::temporal_write::{
    ExpansionRole, PendingOpening, Predecessor, TemporalWrite, expand, opening,
};
use crate::value::{EntityRow, ObjectKey};
use crate::value_types::Timestamp;
use crate::version::Version;

use super::ownership::WriteOwnership;
use super::{Change, PendingWrite, TemporalChange, UnitOfWork};

impl UnitOfWork {
    /// Settles every buffered write into the flush's Write Plan, draining
    /// the buffer. Each surviving update's version advance is derived
    /// first, and each temporal write's reach judged against the coverage
    /// it holds; a refusal of either leaves the buffer as it was, so the
    /// caller may supersede the update with a delete. Only once coalescing
    /// has left the writes that survive is `instant` read, and only where
    /// one of them opens or closes a milestone, each of which takes it.
    ///
    /// # Errors
    ///
    /// `version-exhausted` as above; `entity-shape-unsupported` where a
    /// temporal write reaches Valid Time no milestone it holds covers, or
    /// replaces past the window of the pending opening it edits; and the
    /// `temporal-conflict` of a close `instant` cannot follow, which leaves
    /// the buffer drained.
    pub(crate) fn plan(
        &mut self,
        model: &DomainModel,
        instant: impl Fn() -> Timestamp,
    ) -> Result<WritePlan, Error> {
        for write in &mut self.pending {
            let entity = model.entity_by_id(write.key.entity());
            if write.change == Change::Update && write.temporal.is_none() {
                advance(entity, write)?;
            }
            if write
                .temporal
                .as_ref()
                .is_some_and(|temporal| temporal.uncovered(write.opens))
            {
                return Err(unsupported(entity).noting(
                    "a temporal write reaching Valid Time that no milestone its source holds \
                     covers is not supported yet: read the object where the write reaches",
                ));
            }
            write.hands_unique_value = hands_unique_value(entity, write);
        }
        let units = memberships(self.pending.drain(..));
        let same_row = |left: &ObjectKey, right: &ObjectKey| same_row(model, left, right);
        let groups = phases(
            units,
            |unit| model.entity_by_id(unit[0].key.entity()).referential_rank(),
            same_row,
        )
        .into_iter()
        .flat_map(|phase| groups(phase, same_row))
        .map(|units| WriteGroup::of(model, units, (&instant, &self.ownership)))
        .collect::<Result<Vec<WriteGroup>, Error>>()?;
        self.planned += groups
            .iter()
            .map(|group| group.write_count() as u64)
            .sum::<u64>();
        Ok(WritePlan { groups })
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

/// Writes that run and complete together: their steps, every effect before
/// every insert and each write's own in order, the spans of adjacent steps
/// each statement submits, and what each write's success publishes.
#[derive(Debug)]
pub(crate) struct WriteGroup {
    steps: Box<[PlannedStep]>,
    spans: Box<[EffectSpan]>,
    effects: Box<[WriteEffects]>,
}

impl WriteGroup {
    /// The group of `units`, in order, each write settled with the
    /// attempt's Transaction Instant and what its completed writes left. A
    /// membership and a barrier are each a span of their own; any other
    /// step joins the span before it where that span's steps are of its
    /// entity and shape and take another.
    fn of(
        model: &DomainModel,
        units: Vec<Unit>,
        settled_by: (&dyn Fn() -> Timestamp, &WriteOwnership),
    ) -> Result<Self, Error> {
        let mut effects = Laid::default();
        let mut inserts = Laid::default();
        let mut published = Vec::new();
        for unit in units {
            let membership = unit.len() > 1;
            let alone = membership || unit[0].keeps_place();
            let (mut opening, mut affecting) = (Vec::new(), Vec::new());
            for write in unit {
                let entity = model.entity_by_id(write.key.entity());
                let (steps, effect) = settle(entity, write, settled_by)?.into_parts();
                published.push(effect);
                let (opened, affected): (Vec<_>, Vec<_>) = steps
                    .into_iter()
                    .partition(|step| step.kind() == StepKind::Insert);
                opening.extend(opened);
                affecting.extend(affected);
            }
            effects.lay(affecting, membership, alone);
            inserts.lay(opening, membership, alone);
        }
        let offset = effects.steps.len();
        let spans = effects
            .spans
            .into_iter()
            .chain(inserts.spans.into_iter().map(|span| {
                let steps = span.steps();
                EffectSpan::new(
                    steps.start + offset..steps.end + offset,
                    span.is_membership(),
                )
            }))
            .collect();
        Ok(Self {
            steps: effects.steps.into_iter().chain(inserts.steps).collect(),
            spans,
            effects: published.into(),
        })
    }

    pub(crate) fn spans(&self) -> &[EffectSpan] {
        &self.spans
    }

    /// The steps `span` submits.
    pub(crate) fn steps(&self, span: &EffectSpan) -> &[PlannedStep] {
        &self.steps[span.steps()]
    }

    /// How many writes the group settles, each completing with it, whatever
    /// number of steps it took.
    pub(super) fn write_count(&self) -> usize {
        self.effects.len()
    }

    /// What the group's success publishes, write by write.
    pub(super) fn effects(&self) -> &[WriteEffects] {
        &self.effects
    }
}

/// A buffered write alone, or the writes of one membership, which share one
/// step's statement and owe one count together.
type Unit = Vec<PendingWrite>;

/// Steps of one kind of a group laid out in order, with the spans that
/// submit them, and whether the last span takes another step.
#[derive(Default)]
struct Laid {
    steps: Vec<PlannedStep>,
    spans: Vec<EffectSpan>,
    open: bool,
}

impl Laid {
    /// Lays out the steps of one unit: a membership's as one span, and any
    /// other's each joining the span before it where that span takes
    /// another step of its entity and shape. A unit standing `alone` joins
    /// no span before it, and none after it joins its own.
    fn lay(&mut self, steps: Vec<PlannedStep>, membership: bool, alone: bool) {
        if steps.is_empty() {
            return;
        }
        if membership {
            let start = self.steps.len();
            self.steps.extend(steps);
            self.spans
                .push(EffectSpan::new(start..self.steps.len(), true));
            self.open = false;
            return;
        }
        let mut joins = self.open && !alone;
        for step in steps {
            let like = joins
                && self.steps.last().is_some_and(|previous| {
                    previous.entity() == step.entity() && previous.shape() == step.shape()
                });
            self.steps.push(step);
            let end = self.steps.len();
            match self.spans.last_mut() {
                Some(span) if like => *span = EffectSpan::new(span.steps().start..end, false),
                _ => self.spans.push(EffectSpan::new(end - 1..end, false)),
            }
            joins = true;
        }
        self.open = !alone;
    }
}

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
            Change::Insert
                if region[2]
                    .iter()
                    .flatten()
                    .any(|removal| same_row(&removal.key, &unit[0].key)) =>
            {
                close(std::mem::take(&mut region));
                0
            }
            Change::Insert => 0,
            Change::Update => 1,
            Change::Delete => 2,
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

/// The write of an object of `entity` settled. A temporal object's write
/// expands over the pending opening it edits, or over the distinct
/// milestones its sources observed, each owned where the attempt opened it
/// and still holds it, and each validated where a later one it overlaps
/// describes its coverage, at the attempt's Transaction Instant. Any other
/// write takes one step, its shortfall classified by its authority and gate
/// and an opening stamped as a milestone opened at that instant, and
/// publishes the version a versioned update carries the state it starts
/// from to, the object a deletion removes, or the milestone an opening
/// stores.
fn settle(
    entity: EntityMetadata<'_>,
    write: PendingWrite,
    (instant, ownership): (&dyn Fn() -> Timestamp, &WriteOwnership),
) -> Result<SettledWrite, Error> {
    let PendingWrite {
        key,
        change,
        gate,
        row,
        authority,
        opens,
        temporal,
        ..
    } = write;
    if let Some(TemporalChange {
        transform, held, ..
    }) = &temporal
    {
        let write = TemporalWrite {
            key: &key,
            transform,
            gate,
            instant,
        };
        if let Some(lineage) = opens {
            let opening = PendingOpening { row: &row, lineage };
            return expand(entity, &write, Some(opening), &[]);
        }
        let distinct: Vec<&EntityRow> = held
            .iter()
            .enumerate()
            .filter(|&(index, observed)| {
                !held[index + 1..]
                    .iter()
                    .any(|later| later.row.intervals() == observed.row.intervals())
            })
            .map(|(_, observed)| &observed.row)
            .collect();
        let intervals = |row: &EntityRow| *row.intervals().unwrap_or_else(|| unreachable!());
        let predecessors: Vec<Predecessor<'_>> = distinct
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
                Predecessor {
                    row,
                    role: if superseded {
                        ExpansionRole::Validation
                    } else {
                        ExpansionRole::Coverage
                    },
                    owned: ownership.owns(&key, &stored),
                }
            })
            .collect();
        return expand(entity, &write, None, &predecessors);
    }
    let on_shortfall = authority.shortfall(gate.is_some());
    let step = match change {
        Change::Insert => PlannedStep::insert(
            key.clone(),
            match opens {
                Some(lineage) => opening(row, lineage, instant()),
                None => row,
            },
        ),
        Change::Update => {
            PlannedStep::update(key.clone(), gate, row, authority.version(), on_shortfall)
        }
        Change::Delete => PlannedStep::delete(key.clone(), gate, authority.version(), on_shortfall),
    };
    let effects = match change {
        Change::Insert => step
            .row()
            .intervals()
            .map_or_else(WriteEffects::default, |opened| {
                WriteEffects::temporal(
                    vec![(MilestoneTarget::of(key.clone(), opened), *opened)],
                    Vec::new(),
                    Vec::new(),
                )
            }),
        Change::Update => authority
            .version()
            .zip(
                entity
                    .version_member()
                    .and_then(|member| step.row().get(member))
                    .and_then(Version::of),
            )
            .map_or_else(WriteEffects::default, |(start, next)| {
                WriteEffects::advanced(ObjectStateKey::versioned(key.clone(), start), next)
            }),
        Change::Delete => WriteEffects::destroyed(key.clone()),
    };
    Ok(SettledWrite::new(vec![step], effects))
}

/// Whether `write` to an object of `entity` is an update assigning a member
/// of a unique key other than the primary key, its own or one an ancestor
/// declares.
fn hands_unique_value(entity: EntityMetadata<'_>, write: &PendingWrite) -> bool {
    write.change == Change::Update
        && std::iter::successors(Some(entity), |entity| {
            entity
                .inheritance()
                .and_then(|inheritance| inheritance.parent())
        })
        .flat_map(|declaring| declaring.indices())
        .filter(IndexMetadata::unique)
        .flat_map(|index| index.attributes())
        .filter(|attribute| !attribute.is_primary_key())
        .filter_map(|attribute| entity.member_named(attribute.name()))
        .any(|member| write.assigns(member))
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
