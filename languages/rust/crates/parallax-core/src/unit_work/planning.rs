//! Planning: a flush's buffered writes, in the order their verbs admitted
//! them, placed in batches and cut into stages, and each stage settled into
//! the Write Plan it runs: Write Groups and acquisition spans, each write
//! with what its success publishes.

use std::collections::VecDeque;

use crate::error::{Error, ErrorKind};
use crate::model::{DomainModel, EntityMetadata};
use crate::planned_step::{
    MilestoneTarget, ObjectStateKey, PlannedStep, SettledWrite, StatementSpan, StepKind,
    WriteEffects,
};
use crate::temporal_write::opening;
use crate::value::Timestamp;
use crate::version::Version;

use super::acquisition::{AcquisitionSpan, DeferredWrite};
use super::family_key::FamilyKey;
use super::ownership::{FlushContinuation, WriteOwnership, narrowed};
use super::write_order::{FlushStage, Placing, WriteBatch, placed};
use super::{Held, PendingWrite, UnitOfWork, WriteAuthority, WriteKind};

impl UnitOfWork {
    /// Places every buffered write in a batch and cuts the batches into the
    /// stages that settle and run in turn, then settles the first stage into
    /// its Write Plan, draining the buffer; the later stages wait for
    /// [`Self::next_stage`]. Each surviving update of the first stage
    /// derives its version advance first. A temporal write whose held rows
    /// cover what it reaches settles at once, and any other is deferred to
    /// its acquisition span, which reads the coverage they leave inside the
    /// flush. Only once coalescing has left the writes that survive is
    /// `instant` read, and only where one of them opens or closes a
    /// milestone, each of which takes it. Every write of every stage is
    /// counted as taken by the flush before any of them runs, so a source
    /// waits for the last stage to complete.
    ///
    /// # Errors
    ///
    /// `version-exhausted` as above; the `temporal-conflict` of a close
    /// `instant` cannot follow; and the `cardinality-corruption` of held
    /// milestones of which more than one stands at a caller's stated start.
    /// A refusal leaves the buffer drained, and the attempt cannot go on.
    pub(crate) fn plan(
        &mut self,
        model: &DomainModel,
        instant: impl Fn() -> Timestamp,
    ) -> Result<WritePlan, Error> {
        let stages = placed(self.pending.iter().enumerate().filter_map(|(slot, write)| {
            write.as_ref().map(|write| {
                let entity = model.entity_by_id(write.key.entity());
                let placing = Placing {
                    entity: write.key.entity(),
                    kind: write.kind,
                    family: FamilyKey::of(&write.key, entity),
                    actions: self.rules.actions(write),
                };
                (slot, placing)
            })
        }));
        let mut slots = self.drain();
        self.planned += slots.iter().flatten().count() as u64;
        let mut stages: VecDeque<FlushStage<PendingWrite>> = stages
            .into_iter()
            .map(|stage| {
                stage.map(|slot| {
                    let write = slots[slot].take();
                    let mut write =
                        write.unwrap_or_else(|| unreachable!("each slot is placed once"));
                    write.assigns_unique_key =
                        assigns_unique_key(model.entity_by_id(write.key.entity()), &write);
                    write
                })
            })
            .collect();
        stages
            .front_mut()
            .into_iter()
            .flat_map(FlushStage::writes_mut)
            .filter(|write| write.kind == WriteKind::Update && write.temporal.is_none())
            .try_for_each(|write| advance(model.entity_by_id(write.key.entity()), write))?;
        let first = stages
            .pop_front()
            .into_iter()
            .flat_map(|stage| stage.batches);
        self.continuation = (!stages.is_empty()).then(FlushContinuation::new);
        self.staged = stages;
        settled_plan(model, first, (&instant, &self.ownership))
    }

    /// The next stage of the flush in flight settled into its Write Plan,
    /// once every earlier stage completed, or none once no stage remains.
    /// Each write starts from what the earlier stages left: a versioned
    /// write from the version their updates advanced its state to, a
    /// caller's stated Transaction-Time start also met at the instant where
    /// they replaced the milestone stated at it, and a temporal write
    /// from the rows they left in place of the milestones it holds and the
    /// rows they opened of an insertion that authorized it.
    ///
    /// # Errors
    ///
    /// As [`Self::plan`] refuses a stage, after which the attempt cannot go
    /// on.
    pub(crate) fn next_stage(
        &mut self,
        model: &DomainModel,
        instant: &dyn Fn() -> Timestamp,
    ) -> Result<Option<WritePlan>, Error> {
        let Some(mut stage) = self.staged.pop_front() else {
            return Ok(None);
        };
        let continuation = self.continuation.take();
        let mut continuation =
            continuation.unwrap_or_else(|| unreachable!("a flush with later stages continues"));
        stage.writes_mut().try_for_each(|write| {
            continue_from(
                model.entity_by_id(write.key.entity()),
                write,
                (&mut continuation, &self.ownership),
                instant,
            )
        })?;
        self.continuation = (!self.staged.is_empty()).then_some(continuation);
        settled_plan(model, stage.batches, (instant, &self.ownership)).map(Some)
    }
}

/// `write`, of an object of `entity` in a later stage of its flush,
/// continued from what the flush's completed stages left, which
/// [`UnitOfWork::next_stage`] describes. A versioned update then derives
/// its version advance.
fn continue_from(
    entity: EntityMetadata<'_>,
    write: &mut PendingWrite,
    (continuation, ownership): (&mut FlushContinuation, &WriteOwnership),
    instant: &dyn Fn() -> Timestamp,
) -> Result<(), Error> {
    let key = &write.key;
    write.authority = match write.authority {
        WriteAuthority::StateObserved(version) => {
            WriteAuthority::StateObserved(continuation.version(key, version))
        }
        WriteAuthority::VersionConditioned(version) => {
            WriteAuthority::VersionConditioned(continuation.version(key, version))
        }
        WriteAuthority::InsertionAuthorized(insertion, Some(version)) => {
            WriteAuthority::InsertionAuthorized(insertion, Some(continuation.version(key, version)))
        }
        authority => authority,
    };
    if let Some(change) = &mut write.temporal {
        let since = continuation.since();
        let current = |row: &crate::row::EntityRow| {
            let intervals = row.intervals().unwrap_or_else(|| unreachable!());
            ownership.continued(&ObjectStateKey::milestone(key.clone(), intervals), since)
        };
        for claim in &mut change.claims {
            claim.continued = claim
                .condition
                .filter(|&stated| continuation.replaced(key, stated))
                .map(|_| instant());
        }
        let rebased = |held: Held| match current(&held.row) {
            None => vec![held],
            Some(rows) => rows
                .into_iter()
                .filter_map(|part| narrowed(held.share, part))
                .map(|(row, share)| Held {
                    row: row.clone(),
                    share,
                })
                .collect(),
        };
        let held: Vec<Held> = std::mem::take(&mut change.held)
            .into_iter()
            .flat_map(rebased)
            .collect();
        let anchored = write.opens.is_none() && change.claims.iter().any(|claim| claim.anchored);
        let opened: Vec<Held> = continuation
            .opened(key)
            .iter()
            .filter(|_| anchored)
            .map(|row| Held {
                row: row.clone(),
                share: None,
            })
            .flat_map(rebased)
            .filter(|row| {
                !held
                    .iter()
                    .any(|kept| kept.row.intervals() == row.row.intervals())
            })
            .collect();
        change.held = held.into_iter().chain(opened).collect();
    }
    if write.kind == WriteKind::Update && write.temporal.is_none() {
        advance(entity, write)?;
    }
    Ok(())
}

/// The `batches` of one stage settled into its Write Plan: batch by batch,
/// each run of adjacent writes that collapse with one another collapsed,
/// and each unit settled, under the attempt's `ownership` as the flush's completed stages
/// left it and at its Transaction Instant `instant`.
fn settled_plan(
    model: &DomainModel,
    batches: impl IntoIterator<Item = WriteBatch<PendingWrite>>,
    (instant, ownership): (&dyn Fn() -> Timestamp, &WriteOwnership),
) -> Result<WritePlan, Error> {
    batches
        .into_iter()
        .try_fold(Planned::default(), |mut planned, batch| {
            planned.start_batch();
            for unit in collapsed(batch.writes) {
                match settled(model, unit, (instant, ownership))? {
                    Settlement::Now(unit) => planned.settled(unit),
                    Settlement::Deferred(write) => planned.deferred(*write),
                }
            }
            Ok(planned)
        })
        .map(Planned::build)
}

/// The most writes one Write Group holds.
const WRITES_PER_GROUP: usize = 1024;

/// The most statements one ordered write invocation presents, which bounds
/// how far the database runs past a shortfall the flush has yet to enforce.
const STATEMENTS_PER_RUN: usize = 64;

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
    spans: Box<[StatementSpan]>,
    effects: Box<[WriteEffects]>,
}

/// The settled writes of one unit, the statements they take, whether the
/// unit starts a batch, and whether it inserts rows of its own and writes
/// existing state.
#[derive(Debug)]
pub(super) struct SettledUnit {
    pub(super) writes: Vec<SettledWrite>,
    pub(super) statements: UnitStatements,
    pub(super) starts_batch: bool,
    pub(super) inserts: bool,
    pub(super) writes_existing: bool,
}

/// The statements a unit's steps take beside its neighbours'.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum UnitStatements {
    /// One statement over the keys of a collapsed unit.
    Collapsed,
    /// Statements of the unit's own, which no neighbour's step joins.
    Own,
    /// Statements its steps may share with adjacent steps of their entity
    /// and shape.
    Shared,
}

impl WriteGroup {
    /// The group of `units`, in order. A collapsed unit and a unit standing
    /// alone are each a span of their own; any other step joins the span
    /// before it where that span's steps are of its entity and shape and
    /// take another. An effect joins no span of an earlier batch, so none
    /// moves ahead of a write it must follow; inserts of adjacent batches
    /// may still share one.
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
            effects.lay(affecting, unit.statements, unit.starts_batch);
            inserts.lay(opening, unit.statements, false);
        }
        let offset = effects.steps.len();
        let spans = effects
            .spans
            .into_iter()
            .chain(inserts.spans.into_iter().map(|span| {
                let steps = span.steps();
                StatementSpan::new(
                    steps.start + offset..steps.end + offset,
                    span.is_collapsed(),
                )
            }))
            .collect();
        Self {
            steps: effects.steps.into_iter().chain(inserts.steps).collect(),
            spans,
            effects: published.into(),
        }
    }

    /// The group's spans in order, cut where one ordered write invocation may
    /// end: a run of adjacent single-row effects together, up to the bound,
    /// and any other span alone.
    pub(crate) fn chunked_spans(&self) -> impl Iterator<Item = &[StatementSpan]> {
        let joins = |span: &StatementSpan| {
            let steps = self.steps(span);
            matches!(steps, [step] if step.expected_rows().is_some())
        };
        self.spans
            .chunk_by(move |earlier, later| joins(earlier) && joins(later))
            .flat_map(|adjacent| adjacent.chunks(STATEMENTS_PER_RUN))
    }

    /// The steps `span` submits.
    pub(crate) fn steps(&self, span: &StatementSpan) -> &[PlannedStep] {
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

    /// The group's steps that open a milestone, each with the complete row
    /// it stores.
    pub(super) fn openings(&self) -> impl Iterator<Item = &PlannedStep> {
        self.steps
            .iter()
            .filter(|step| step.kind() == StepKind::Insert && step.row().intervals().is_some())
    }
}

/// A unit settled at planning, or a temporal write deferred to its
/// acquisition span.
enum Settlement {
    Now(SettledUnit),
    Deferred(Box<DeferredWrite>),
}

/// A stage's Write Plan as its units settle, in flush order: every entry
/// closed so far, the open group's units and whether it holds an insertion,
/// whether the next unit starts a batch, and the unbroken run of deferred
/// writes of the current batch.
#[derive(Default)]
struct Planned {
    entries: Vec<PlanEntry>,
    group: Vec<SettledUnit>,
    inserting: bool,
    batch_starts: bool,
    run: Vec<DeferredWrite>,
}

impl Planned {
    /// A batch begins: no acquisition span crosses into it, and no effect
    /// of it joins a span of an earlier batch.
    fn start_batch(&mut self) {
        self.close_run();
        self.batch_starts = true;
    }

    /// `unit` joins the open group once the run of deferred writes before
    /// it closes; a group that cannot take as many more writes, or that
    /// holds an insertion where `unit` writes existing state, closes first,
    /// so no effect runs ahead of an insertion it may follow.
    fn settled(&mut self, unit: SettledUnit) {
        self.close_run();
        let held = self
            .group
            .iter()
            .map(|unit| unit.writes.len())
            .sum::<usize>();
        if held + unit.writes.len() > WRITES_PER_GROUP || (unit.writes_existing && self.inserting) {
            self.close_group();
        }
        self.inserting |= unit.inserts;
        self.group.push(SettledUnit {
            starts_batch: std::mem::take(&mut self.batch_starts),
            ..unit
        });
    }

    /// `write` closes the open group and extends the run of deferred
    /// writes.
    fn deferred(&mut self, write: DeferredWrite) {
        self.close_group();
        self.batch_starts = false;
        self.run.push(write);
    }

    fn build(mut self) -> WritePlan {
        self.close_run();
        self.close_group();
        WritePlan {
            entries: self.entries,
        }
    }

    fn close_run(&mut self) {
        let run = std::mem::take(&mut self.run);
        self.entries
            .extend(AcquisitionSpan::formed(run).map(PlanEntry::Span));
    }

    fn close_group(&mut self) {
        let group = std::mem::take(&mut self.group);
        if !group.is_empty() {
            self.entries.push(PlanEntry::Group(WriteGroup::of(group)));
        }
        self.inserting = false;
    }
}

/// A buffered write alone, or the writes of one collapsed unit, which share
/// one step's statement and owe one count together.
type Unit = Vec<PendingWrite>;

/// Steps of one kind of a group laid out in order, with the spans that
/// submit them, and whether the last span takes another step.
#[derive(Default)]
struct Laid {
    steps: Vec<PlannedStep>,
    spans: Vec<StatementSpan>,
    open: bool,
}

impl Laid {
    /// Lays out the steps of one unit: a collapsed unit's as one span, and
    /// any other's each joining the span before it where that span takes
    /// another step of its entity and shape. A unit taking statements of its
    /// own joins no span before it and lets none after it join its own; one
    /// that `breaks` the layout only joins none before it. Only effects of
    /// distinct objects group, so an effect never joins a span holding one
    /// of its own object's, while an insert's rows may share a statement.
    fn lay(&mut self, steps: Vec<PlannedStep>, statements: UnitStatements, breaks: bool) {
        if steps.is_empty() {
            return;
        }
        let alone = statements != UnitStatements::Shared;
        if statements == UnitStatements::Collapsed {
            let start = self.steps.len();
            self.steps.extend(steps);
            self.spans
                .push(StatementSpan::new(start..self.steps.len(), true));
            self.open = false;
            return;
        }
        let mut joins = self.open && !breaks && !alone;
        for step in steps {
            let like = joins
                && self.steps.last().is_some_and(|previous| {
                    previous.entity() == step.entity() && previous.shape() == step.shape()
                })
                && (step.kind() == StepKind::Insert
                    || self.spans.last().is_none_or(|span| {
                        self.steps[span.steps()]
                            .iter()
                            .all(|grouped| grouped.key() != step.key())
                    }));
            self.steps.push(step);
            let end = self.steps.len();
            match self.spans.last_mut() {
                Some(span) if like => *span = StatementSpan::new(span.steps().start..end, false),
                _ => self.spans.push(StatementSpan::new(end - 1..end, false)),
            }
            joins = true;
        }
        self.open = !alone;
    }
}

/// `writes`, one batch's in authored order, each run of adjacent writes
/// that collapse with one another one collapsed unit, unless it is a run of
/// updates that do not all assign the same values, whose writes then stand
/// alone.
fn collapsed(writes: impl IntoIterator<Item = PendingWrite>) -> Vec<Unit> {
    writes
        .into_iter()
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

/// `unit` settled: a temporal write at once where the rows it holds cover
/// what it reaches, and otherwise deferred to its acquisition span; any
/// other unit write by write.
fn settled(
    model: &DomainModel,
    unit: Unit,
    (instant, ownership): (&dyn Fn() -> Timestamp, &WriteOwnership),
) -> Result<Settlement, Error> {
    let statements = if unit.len() > 1 {
        UnitStatements::Collapsed
    } else if unit[0].keeps_own_statement() {
        UnitStatements::Own
    } else {
        UnitStatements::Shared
    };
    let inserts = unit.iter().any(PendingWrite::inserts);
    let writes_existing = unit.iter().any(PendingWrite::writes_existing);
    let settled = |writes| SettledUnit {
        writes,
        statements,
        starts_batch: false,
        inserts,
        writes_existing,
    };
    if let [write] = &unit[..]
        && write.temporal.is_some()
    {
        let write = unit.into_iter().next().unwrap_or_else(|| unreachable!());
        let entity = model.entity_by_id(write.key.entity());
        let deferred = DeferredWrite::of(write);
        if deferred.is_deferred() {
            return Ok(Settlement::Deferred(Box::new(deferred)));
        }
        let write = deferred.bind(entity, &[], ownership, instant)?;
        return Ok(Settlement::Now(settled(vec![write])));
    }
    let writes = unit
        .into_iter()
        .map(|write| settle(model.entity_by_id(write.key.entity()), write, instant))
        .collect();
    Ok(Settlement::Now(settled(writes)))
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
        kind,
        gate,
        row,
        authority,
        opens,
        ..
    } = write;
    let on_shortfall = authority.shortfall(gate.is_some());
    let step = match kind {
        WriteKind::Insert => PlannedStep::insert(
            key.clone(),
            match opens {
                Some(lineage) => opening(row, lineage, instant()),
                None => row,
            },
        ),
        WriteKind::Update => {
            PlannedStep::update(key.clone(), gate, row, authority.version(), on_shortfall)
        }
        WriteKind::Delete => {
            PlannedStep::delete(key.clone(), gate, authority.version(), on_shortfall)
        }
    };
    let effects = match kind {
        WriteKind::Insert => step
            .row()
            .intervals()
            .map_or_else(WriteEffects::default, |opened| {
                WriteEffects::temporal(
                    vec![(MilestoneTarget::of(key.clone(), opened), *opened)],
                    Vec::new(),
                    Vec::new(),
                )
            }),
        WriteKind::Update => authority
            .version()
            .zip(
                entity
                    .version_field()
                    .and_then(|field| step.row().scalar(field))
                    .and_then(Version::of),
            )
            .map_or_else(WriteEffects::default, |(start, next)| {
                WriteEffects::advanced(ObjectStateKey::versioned(key.clone(), start), next)
            }),
        WriteKind::Delete => WriteEffects::destroyed(key.clone()),
    };
    SettledWrite::new(vec![step], effects)
}

/// Whether `write` to an object of `entity` is an update assigning a field
/// of a unique key other than the primary key, its own or one an ancestor
/// declares.
fn assigns_unique_key(entity: EntityMetadata<'_>, write: &PendingWrite) -> bool {
    write.kind == WriteKind::Update
        && entity
            .secondary_unique_keys()
            .flat_map(|(_, _, index)| index.attributes())
            .filter(|attribute| !attribute.is_primary_key())
            .filter_map(|attribute| entity.field_named(attribute.name()))
            .any(|field| write.assigns(field))
}

/// `write` assigning one past the version it starts from, which its
/// versioned `entity`'s field must hold.
fn advance(entity: EntityMetadata<'_>, write: &mut PendingWrite) -> Result<(), Error> {
    let Some(field) = entity.version_field() else {
        return Ok(());
    };
    let start = write.authority.version();
    let next = start
        .and_then(Version::next)
        .and_then(|next| next.value(entity.field(field).neutral_type()))
        .ok_or_else(|| {
            Error::new(
                ErrorKind::Usage,
                "version-exhausted",
                format!(
                    "the {} observed at version {} has no greater version its field holds",
                    entity.identity(),
                    start.map_or(0, Version::get)
                ),
            )
        })?;
    write.row.overlay(&std::iter::once((field, next)).collect());
    Ok(())
}
