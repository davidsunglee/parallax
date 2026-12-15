//! Planning: the Write Plan a flush runs, from the buffered writes in the
//! order their verbs admitted them to the Write Groups and acquisition
//! spans they settle into, in mutation order, each write with what its
//! success publishes.

use crate::error::{Error, ErrorKind};
use crate::model::{DomainModel, EntityId, EntityMetadata, IndexMetadata};
use crate::planned_step::{
    EffectSpan, MilestoneTarget, ObjectStateKey, PlannedStep, SettledWrite, StepKind, WriteEffects,
};
use crate::temporal_write::opening;
use crate::value::ObjectKey;
use crate::value_types::Timestamp;
use crate::version::Version;

use super::acquisition::{AcquisitionSpan, DeferredWrite};
use super::ownership::WriteOwnership;
use super::{Change, PendingWrite, UnitOfWork};

impl UnitOfWork {
    /// Settles every buffered write into the flush's Write Plan, draining
    /// the buffer. Each surviving update's version advance is derived
    /// first; a refusal leaves the buffer as it was, so the caller may
    /// supersede the update with a delete. A temporal write whose held rows
    /// cover what it reaches settles at once, and any other is deferred to
    /// its acquisition span, which reads the coverage they leave inside the
    /// flush. Only once coalescing has left the writes that survive is
    /// `instant` read, and only where one of them opens or closes a
    /// milestone, each of which takes it.
    ///
    /// # Errors
    ///
    /// `version-exhausted` as above; the `missing-target` of a write an
    /// insertion authorized whose held rows leave its anchor uncovered; and
    /// the `temporal-conflict` of a close `instant` cannot follow, each of
    /// which leaves the buffer drained.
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
            write.hands_unique_value = hands_unique_value(entity, write);
        }
        let units = memberships(self.pending.drain(..));
        let same_row = |left: &ObjectKey, right: &ObjectKey| same_row(model, left, right);
        let mut planned = Planned::default();
        for phase in phases(
            units,
            |unit| model.entity_by_id(unit[0].key.entity()).referential_rank(),
            same_row,
            |write, key| references(model, write, key),
        ) {
            for unit in phase {
                match settled(model, unit, (&instant, &self.ownership))? {
                    Settlement::Now(unit) => planned.settled(unit, same_row),
                    Settlement::Deferred(write) => planned.deferred(*write),
                }
            }
            planned.close_phase(same_row);
        }
        let plan = WritePlan {
            entries: planned.entries,
        };
        self.planned += plan
            .entries
            .iter()
            .map(|entry| match entry {
                PlanEntry::Group(group) => group.write_count(),
                PlanEntry::Span(span) => span.len(),
            } as u64)
            .sum::<u64>();
        Ok(plan)
    }
}

/// The most writes one Write Group holds.
const WRITES_PER_GROUP: usize = 1024;

/// One flush's Write Groups and acquisition spans, in the order they run.
#[derive(Debug)]
pub(crate) struct WritePlan {
    entries: Vec<PlanEntry>,
}

impl WritePlan {
    pub(crate) fn into_entries(self) -> Vec<PlanEntry> {
        self.entries
    }
}

/// One entry of a Write Plan.
#[derive(Debug)]
pub(crate) enum PlanEntry {
    /// Settled writes that run and complete together.
    Group(WriteGroup),
    /// Deferred writes whose coverage is read together, each settled and
    /// run as its turn comes.
    Span(AcquisitionSpan),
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

/// The settled writes of one unit, with the objects they write, whether
/// they are one membership, and whether the unit keeps statements of its
/// own.
#[derive(Debug)]
pub(super) struct SettledUnit {
    pub(super) keys: Vec<ObjectKey>,
    pub(super) writes: Vec<SettledWrite>,
    pub(super) membership: bool,
    pub(super) alone: bool,
}

impl WriteGroup {
    /// The group of `units`, in order. A membership and a unit standing
    /// alone are each a span of their own; any other step joins the span
    /// before it where that span's steps are of its entity and shape and
    /// take another.
    pub(super) fn of(units: Vec<SettledUnit>) -> Self {
        let mut effects = Laid::default();
        let mut inserts = Laid::default();
        let mut published = Vec::new();
        for unit in units {
            let (mut opening, mut affecting) = (Vec::new(), Vec::new());
            for write in unit.writes {
                let (steps, effect) = write.into_parts();
                published.push(effect);
                let (opened, affected): (Vec<_>, Vec<_>) = steps
                    .into_iter()
                    .partition(|step| step.kind() == StepKind::Insert);
                opening.extend(opened);
                affecting.extend(affected);
            }
            effects.lay(affecting, unit.membership, unit.alone);
            inserts.lay(opening, unit.membership, unit.alone);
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
        Self {
            steps: effects.steps.into_iter().chain(inserts.steps).collect(),
            spans,
            effects: published.into(),
        }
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

/// A unit settled at planning, or a temporal write deferred to its
/// acquisition span.
enum Settlement {
    Now(SettledUnit),
    Deferred(Box<DeferredWrite>),
}

/// A Write Plan as its units settle, in flush order: every entry closed so
/// far, the open group's units, and the unbroken run of deferred writes.
#[derive(Default)]
struct Planned {
    entries: Vec<PlanEntry>,
    group: Vec<SettledUnit>,
    run: Vec<DeferredWrite>,
}

impl Planned {
    /// `unit` joins the open group once the run of deferred writes before
    /// it closes; a group that cannot take as many more writes, or already
    /// writes one of the unit's objects, closes first.
    fn settled(&mut self, unit: SettledUnit, same_row: impl Fn(&ObjectKey, &ObjectKey) -> bool) {
        self.close_run(&same_row);
        let held = self
            .group
            .iter()
            .map(|unit| unit.writes.len())
            .sum::<usize>();
        let shares = self
            .group
            .iter()
            .flat_map(|held| &held.keys)
            .any(|held| unit.keys.iter().any(|key| same_row(key, held)));
        if held + unit.writes.len() > WRITES_PER_GROUP || shares {
            self.close_group();
        }
        self.group.push(unit);
    }

    /// `write` closes the open group and extends the run of deferred
    /// writes.
    fn deferred(&mut self, write: DeferredWrite) {
        self.close_group();
        self.run.push(write);
    }

    /// A mutation phase ends: no group or span crosses it.
    fn close_phase(&mut self, same_row: impl Fn(&ObjectKey, &ObjectKey) -> bool) {
        self.close_run(&same_row);
        self.close_group();
    }

    fn close_run(&mut self, same_row: &impl Fn(&ObjectKey, &ObjectKey) -> bool) {
        let run = std::mem::take(&mut self.run);
        self.entries
            .extend(AcquisitionSpan::formed(run, same_row).map(PlanEntry::Span));
    }

    fn close_group(&mut self) {
        let group = std::mem::take(&mut self.group);
        if !group.is_empty() {
            self.entries.push(PlanEntry::Group(WriteGroup::of(group)));
        }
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
/// descending rank, each a phase unless empty. An insertion of a row whose
/// deletion its run still holds opens a later run of phases, and so does an
/// insertion following a removal of its row, a deletion or an earlier opening
/// the writes composed into it removed, wherever its run holds that opening,
/// or an update or a deletion and no insertion that `references` its row.
/// Such an insertion follows everything authored before it while what
/// follows it orders with it, and it still orders by rank among the
/// insertions of its run; one an insertion of its run references stays
/// there ahead of it, since a new run would insert the referencing row
/// first.
fn phases(
    units: Vec<Unit>,
    rank: impl Fn(&Unit) -> u32,
    same_row: impl Fn(&ObjectKey, &ObjectKey) -> bool,
    references: impl Fn(&PendingWrite, &ObjectKey) -> bool,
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
        let holds_row = |units: &[Unit]| {
            units
                .iter()
                .flatten()
                .any(|write| same_row(&write.key, &unit[0].key))
        };
        let phase = match unit[0].change {
            Change::Insert
                if holds_row(&region[2])
                    || unit[0].barrier
                        && (holds_row(&region[0])
                            || (!region[1].is_empty() || !region[2].is_empty())
                                && !region[0]
                                    .iter()
                                    .flatten()
                                    .any(|held| references(held, &unit[0].key))) =>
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

/// `unit` settled: a temporal write at once where the rows it holds cover
/// what it reaches, and otherwise deferred to its acquisition span; any
/// other unit write by write.
fn settled(
    model: &DomainModel,
    unit: Unit,
    (instant, ownership): (&dyn Fn() -> Timestamp, &WriteOwnership),
) -> Result<Settlement, Error> {
    let membership = unit.len() > 1;
    let alone = membership || unit[0].keeps_place();
    let keys = unit.iter().map(|write| write.key.clone()).collect();
    if let [write] = &unit[..]
        && write.temporal.is_some()
    {
        let write = unit.into_iter().next().unwrap_or_else(|| unreachable!());
        let entity = model.entity_by_id(write.key.entity());
        let deferred = DeferredWrite::of(write);
        if deferred.is_deferred() {
            return Ok(Settlement::Deferred(Box::new(deferred)));
        }
        let settled = deferred.bind(entity, &[], ownership, instant)?;
        return Ok(Settlement::Now(SettledUnit {
            keys,
            writes: vec![settled],
            membership,
            alone,
        }));
    }
    let writes = unit
        .into_iter()
        .map(|write| settle(model.entity_by_id(write.key.entity()), write, instant))
        .collect();
    Ok(Settlement::Now(SettledUnit {
        keys,
        writes,
        membership,
        alone,
    }))
}

/// The non-temporal write of an object of `entity`, or a temporal entity's
/// insertion no write composes over, settled as its one step, its shortfall
/// classified by its authority and gate and an opening stamped as a
/// milestone opened at the attempt's Transaction Instant `instant`,
/// publishing the version a versioned update carries the state it starts
/// from to, the object a deletion removes, or the milestone an opening
/// stores.
fn settle(
    entity: EntityMetadata<'_>,
    write: PendingWrite,
    instant: &dyn Fn() -> Timestamp,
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
    SettledWrite::new(vec![step], effects)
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

/// Whether the row `write` inserts references the row `key` names: a
/// relationship either of their entities has, its own or inherited, joins a
/// member the insertion states to a key member of `key`'s family, and the
/// two hold one value.
fn references(model: &DomainModel, write: &PendingWrite, key: &ObjectKey) -> bool {
    let (held, keyed) = (
        model.entity_by_id(write.key.entity()),
        model.entity_by_id(key.entity()),
    );
    let root = |entity: EntityId| model.entity_by_id(entity).family_root().id();
    let joins = |from: EntityMetadata<'_>, to: EntityMetadata<'_>| {
        from.relationships()
            .map(|relationship| relationship.navigation())
            .filter(|navigation| root(navigation.target_entity()) == root(to.id()))
            .collect::<Vec<_>>()
    };
    joins(held, keyed)
        .into_iter()
        .map(|navigation| (navigation.source_member(), navigation.target_member()))
        .chain(
            joins(keyed, held)
                .into_iter()
                .map(|navigation| (navigation.target_member(), navigation.source_member())),
        )
        .any(|(stated, keying)| {
            keyed
                .key_members()
                .position(|member| member == keying)
                .is_some_and(|at| write.row.get(stated) == Some(&key.values()[at]))
        })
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
