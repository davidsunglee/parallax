//! Planning: the Write Plan a flush runs, from the buffered writes in the
//! order their verbs admitted them to the Write Groups they settle into,
//! in mutation order, each write with what its success publishes.

use crate::error::{Error, ErrorKind};
use crate::model::{DomainModel, EntityMetadata, IndexMetadata};
use crate::planned_step::{
    ChangeKind, EffectShape, EffectSpan, MilestoneTarget, ObjectStateKey, PlannedStep,
    SettledWrite, WriteEffects,
};
use crate::temporal_write::opening;
use crate::value::ObjectKey;
use crate::value_types::Timestamp;
use crate::version::Version;

use super::{PendingWrite, UnitOfWork};

impl UnitOfWork {
    /// Settles every buffered write into the flush's Write Plan, draining
    /// the buffer. Each surviving update's version advance is derived
    /// first, and a refusal of one leaves the buffer as it was, so the
    /// caller may supersede the update with a delete. Only once coalescing
    /// has left the writes that survive is `instant` read, and only where
    /// one of them opens a lineage, which every milestone the plan opens
    /// takes.
    pub(crate) fn plan(
        &mut self,
        model: &DomainModel,
        instant: impl FnOnce() -> Timestamp,
    ) -> Result<WritePlan, Error> {
        for write in &mut self.pending {
            let entity = model.entity_by_id(write.key.entity());
            if write.change == ChangeKind::Update {
                advance(entity, write)?;
            }
            write.hands_unique_value = hands_unique_value(entity, write.shape());
        }
        let units = memberships(self.pending.drain(..));
        let instant = units
            .iter()
            .flatten()
            .any(|write| write.opens.is_some())
            .then(instant);
        let same_row = |left: &ObjectKey, right: &ObjectKey| same_row(model, left, right);
        let groups: Vec<WriteGroup> = phases(
            units,
            |unit| model.entity_by_id(unit[0].key.entity()).referential_rank(),
            same_row,
        )
        .into_iter()
        .flat_map(|phase| groups(phase, same_row))
        .map(|units| WriteGroup::of(model, units, instant))
        .collect();
        self.planned += groups
            .iter()
            .map(|group| group.steps.len() as u64)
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

/// Writes that run and complete together: their steps, one each, the spans
/// of adjacent steps each statement submits, and what each write's success
/// publishes.
#[derive(Debug)]
pub(crate) struct WriteGroup {
    steps: Box<[PlannedStep]>,
    spans: Box<[EffectSpan]>,
    effects: Box<[WriteEffects]>,
}

impl WriteGroup {
    /// The group of `units`, in order, each write settled with `instant`,
    /// the attempt's Transaction Instant where one of the plan's writes
    /// opens a lineage. A membership and a barrier are each a span of their
    /// own; any other write joins the span before it where that span's
    /// writes are of its entity and shape and take another.
    fn of(model: &DomainModel, units: Vec<Unit>, instant: Option<Timestamp>) -> Self {
        let mut steps: Vec<PlannedStep> = Vec::new();
        let mut spans: Vec<EffectSpan> = Vec::new();
        let mut effects: Vec<WriteEffects> = Vec::new();
        let mut open = false;
        for unit in units {
            let start = steps.len();
            let membership = unit.len() > 1;
            let alone = membership || unit[0].keeps_place();
            let like = open && !alone && {
                let previous = &steps[start - 1];
                previous.entity() == unit[0].key.entity() && previous.shape() == unit[0].shape()
            };
            for write in unit {
                let entity = model.entity_by_id(write.key.entity());
                let (settled, published) = settle(entity, write, instant).into_parts();
                steps.extend(settled);
                effects.push(published);
            }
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
            effects: effects.into(),
        }
    }

    pub(crate) fn spans(&self) -> &[EffectSpan] {
        &self.spans
    }

    /// The steps `span` submits.
    pub(crate) fn steps(&self, span: &EffectSpan) -> &[PlannedStep] {
        &self.steps[span.steps()]
    }

    pub(super) fn step_count(&self) -> usize {
        self.steps.len()
    }

    /// What the group's success publishes, write by write.
    pub(super) fn effects(&self) -> &[WriteEffects] {
        &self.effects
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

/// The write of an object of `entity` settled: its one step, its shortfall
/// classified by its authority and gate, an opening stamped as a milestone
/// opened at `instant`, and what its success publishes: the version a
/// versioned update carries the state it starts from to, the object a
/// deletion removes, or the milestone an opening stores.
fn settle(
    entity: EntityMetadata<'_>,
    write: PendingWrite,
    instant: Option<Timestamp>,
) -> SettledWrite {
    let PendingWrite {
        key,
        change,
        gate,
        row,
        authority,
        opens,
        ..
    } = write;
    let row = match opens {
        Some(lineage) => opening(
            row,
            lineage,
            instant.unwrap_or_else(|| unreachable!("a plan opening a lineage reads its instant")),
        ),
        None => row,
    };
    let effects = match change {
        ChangeKind::Insert => row
            .intervals()
            .map_or_else(WriteEffects::default, |opened| {
                WriteEffects::opened(MilestoneTarget::of(key.clone(), opened))
            }),
        ChangeKind::Update => authority
            .version()
            .zip(
                entity
                    .version_member()
                    .and_then(|member| row.get(member))
                    .and_then(Version::of),
            )
            .map_or_else(WriteEffects::default, |(start, next)| {
                WriteEffects::advanced(ObjectStateKey::new(key.clone(), start), next)
            }),
        ChangeKind::Delete => WriteEffects::destroyed(key.clone()),
    };
    let on_shortfall = authority.shortfall(gate.is_some());
    let step = PlannedStep::new(key, (change, gate), row, authority.version(), on_shortfall);
    SettledWrite::new(vec![step], effects)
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
