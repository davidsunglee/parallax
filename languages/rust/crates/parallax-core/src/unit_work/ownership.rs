//! Ownership: what the attempt's completed writes left, which judges the
//! writes admitted after them.

use std::collections::HashMap;

use crate::object_key::ModelObjectKey;
use crate::planned_step::{MilestoneTarget, ObjectStateKey, PlannedStep, WriteEffects};
use crate::provenance::ProcessCounterValue;
use crate::row::EntityRow;
use crate::temporal_read::{TemporalInterval, TemporalIntervals};
use crate::value::Timestamp;
use crate::version::Version;

/// The one record of what an attempt's completed writes did: the version
/// each completed update carried a state to, when each object's deletion
/// completed, the intervals each milestone the attempt opened and still
/// holds was opened at, and for each milestone state its writes changed,
/// when and into which states, beside each current row they left.
#[derive(Debug, Default)]
pub(super) struct WriteOwnership {
    advanced: Advances,
    destroyed: HashMap<ModelObjectKey, ProcessCounterValue>,
    opened: HashMap<MilestoneTarget, TemporalIntervals>,
    /// Each change of a milestone state, in completion order: when it
    /// completed and the states it left in its place, each with the Valid
    /// Time of the part of it the changed state became, none where it ended
    /// the coverage.
    derived: HashMap<ObjectStateKey, Vec<(ProcessCounterValue, Vec<Part>)>>,
    /// The complete row of each current milestone the attempt's writes
    /// left, held only until a later write changes it, since a source that
    /// observed what it replaced continues into it.
    held: HashMap<ObjectStateKey, EntityRow>,
}

impl WriteOwnership {
    /// The version a source that observed `observed` of the object `key`
    /// reaches: the one completed updates carried that state to, through
    /// any number of them.
    pub(super) fn reached(&self, key: &ModelObjectKey, observed: Version) -> Version {
        self.advanced.reached(key, observed)
    }

    /// When the deletion of the object `key` completed, where one did.
    pub(super) fn destroyed(&self, key: &ModelObjectKey) -> Option<ProcessCounterValue> {
        self.destroyed.get(key).copied()
    }

    /// Whether the attempt opened the milestone of the object `key` that
    /// holds `intervals` and still holds it: its address recorded with
    /// those very intervals, so no milestone that only shares its address
    /// is taken for it.
    pub(super) fn owns(&self, key: &ModelObjectKey, intervals: &TemporalIntervals) -> bool {
        self.opened
            .get(&MilestoneTarget::of(key.clone(), intervals))
            == Some(intervals)
    }

    /// Whether a write of the attempt that completed after `read` changed
    /// the milestone state `state`, whatever it left in its place; a write
    /// that kept it unchanged did not.
    pub(super) fn changed_since(&self, state: &ObjectStateKey, read: ProcessCounterValue) -> bool {
        self.derived
            .get(state)
            .is_some_and(|changes| changes.iter().any(|(changed, _)| read < *changed))
    }

    /// The current rows a source that observed the milestone state `state`
    /// in a read at `read` continues into, each with the Valid Time of its
    /// part derived from that state, the whole row on a Transaction-Time-only
    /// object: the rows the attempt's writes completed since that read left
    /// in its place, through any number of them, each part narrowed by every
    /// derivation it passed, none where they ended its coverage; `None`
    /// where no write changed it since.
    pub(super) fn continued(
        &self,
        state: &ObjectStateKey,
        read: ProcessCounterValue,
    ) -> Option<Vec<(&EntityRow, Option<TemporalInterval>)>> {
        let (changed, left) = self
            .derived
            .get(state)?
            .iter()
            .find(|(changed, _)| read < *changed)?;
        Some(
            left.iter()
                .flat_map(|(successor, share)| {
                    self.continued(successor, *changed)
                        .unwrap_or_else(|| {
                            self.held
                                .get(successor)
                                .map(|row| (row, None))
                                .into_iter()
                                .collect()
                        })
                        .into_iter()
                        .filter_map(move |deeper| narrowed(*share, deeper))
                })
                .collect(),
        )
    }

    /// Records what a Write Group's writes published once the whole group
    /// succeeded: each advance, each deletion, which ends every state its
    /// object reached, each opened milestone's address and intervals, each
    /// removed one's address, and each milestone change with the rows it
    /// left.
    pub(super) fn complete<'e>(&mut self, published: impl IntoIterator<Item = &'e WriteEffects>) {
        let completed = ProcessCounterValue::next();
        for effects in published {
            self.advanced.record(effects.advances());
            for key in effects.destructions() {
                self.destroyed.insert(key.clone(), completed);
                self.advanced.forget(key);
            }
            for removed in effects.removals() {
                self.opened.remove(removed);
            }
            self.opened.extend(effects.openings().iter().cloned());
            for derivation in effects.derivations() {
                self.held.remove(derivation.predecessor());
                let left = derivation
                    .rows()
                    .iter()
                    .map(|(row, share)| {
                        let intervals = row.intervals().unwrap_or_else(|| unreachable!());
                        let state = ObjectStateKey::milestone(
                            derivation.predecessor().key().clone(),
                            intervals,
                        );
                        self.held.insert(state.clone(), row.clone());
                        (state, *share)
                    })
                    .collect();
                self.derived
                    .entry(derivation.predecessor().clone())
                    .or_default()
                    .push((completed, left));
            }
        }
    }
}

/// A row with the Valid Time of the part `inner` of a part `outer` of one
/// state, each the whole where none: their intersection, none where they do
/// not meet.
pub(super) fn narrowed<R>(
    outer: Option<TemporalInterval>,
    (row, inner): (R, Option<TemporalInterval>),
) -> Option<(R, Option<TemporalInterval>)> {
    match (outer, inner) {
        (Some(outer), Some(inner)) => outer.intersection(inner).map(|part| (row, Some(part))),
        (part, None) | (None, part) => Some((row, part)),
    }
}

/// What the completed stages of one flush advanced, which a write of a later
/// stage continues from: each versioned state a completed update advanced,
/// with the version it produced, until a completed deletion of its object
/// ends every state it reached; each temporal object's milestone a
/// completed write changed, by its Transaction-Time start; and each row a
/// completed insert opened, by its object. Two writes of one object in one
/// flush were both admitted against the state standing before it, so the
/// later starts from what the earlier left, a caller's stated revision
/// included. What an earlier flush changed is no part of it: a write
/// admitted after that flush already starts from what it left.
#[derive(Debug)]
pub(super) struct FlushContinuation {
    /// When the flush began, which every change it made follows.
    since: ProcessCounterValue,
    advanced: Advances,
    replaced: HashMap<ModelObjectKey, Vec<ObjectStateKey>>,
    opened: HashMap<ModelObjectKey, Vec<EntityRow>>,
}

impl FlushContinuation {
    pub(super) fn new() -> Self {
        Self {
            since: ProcessCounterValue::next(),
            advanced: Advances::default(),
            replaced: HashMap::new(),
            opened: HashMap::new(),
        }
    }

    /// Records what one completed Write Group of the flush `published`,
    /// with the rows its `opened` insert steps stored. A deletion forgets
    /// what its object's updates advanced, so a reinsertion's row starts
    /// from the version its insert stores.
    pub(super) fn record<'g>(
        &mut self,
        published: impl IntoIterator<Item = &'g WriteEffects>,
        opened: impl IntoIterator<Item = &'g PlannedStep>,
    ) {
        for effects in published {
            self.advanced.record(effects.advances());
            for key in effects.destructions() {
                self.advanced.forget(key);
            }
            for derivation in effects.derivations() {
                let predecessor = derivation.predecessor();
                self.replaced
                    .entry(predecessor.key().clone())
                    .or_default()
                    .push(predecessor.clone());
            }
        }
        for step in opened {
            self.opened
                .entry(step.key().clone())
                .or_default()
                .push(step.row().clone());
        }
    }

    /// When the flush began.
    pub(super) fn since(&self) -> ProcessCounterValue {
        self.since
    }

    /// The version the flush's completed updates carried the object `key`
    /// at `version` to, through any number of them. Where it reaches is
    /// remembered for `version`, so each later stage continuing from it
    /// walks only the updates completed since.
    pub(super) fn version(&mut self, key: &ModelObjectKey, version: Version) -> Version {
        let reached = self.advanced.reached(key, version);
        if reached != version {
            let started = ObjectStateKey::versioned(key.clone(), version);
            self.advanced.record(&[(started, reached)]);
        }
        reached
    }

    /// Whether a completed write of the flush changed a milestone of the
    /// temporal object `key` standing at the Transaction-Time start `start`.
    pub(super) fn replaced(&self, key: &ModelObjectKey, start: Timestamp) -> bool {
        self.replaced
            .get(key)
            .is_some_and(|states| states.iter().any(|state| state.starts_at(start)))
    }

    /// The rows the flush's completed inserts opened of the object `key`.
    pub(super) fn opened(&self, key: &ModelObjectKey) -> &[EntityRow] {
        self.opened.get(key).map_or(&[], Vec::as_slice)
    }
}

/// The versions completed updates carried each versioned object's states
/// to, by object, so a deletion forgets its object's at once.
#[derive(Debug, Default)]
struct Advances(HashMap<ModelObjectKey, HashMap<ObjectStateKey, Version>>);

impl Advances {
    fn record(&mut self, advances: &[(ObjectStateKey, Version)]) {
        for (state, produced) in advances {
            self.0
                .entry(state.key().clone())
                .or_default()
                .insert(state.clone(), *produced);
        }
    }

    fn forget(&mut self, key: &ModelObjectKey) {
        self.0.remove(key);
    }

    /// The version the recorded updates carried the object `key` at
    /// `version` to, through any number of them.
    fn reached(&self, key: &ModelObjectKey, version: Version) -> Version {
        let Some(advances) = self.0.get(key) else {
            return version;
        };
        std::iter::successors(Some(version), |version| {
            advances
                .get(&ObjectStateKey::versioned(key.clone(), *version))
                .copied()
        })
        .last()
        .unwrap_or(version)
    }
}

/// A milestone state one change left, with the Valid Time of the part of it
/// the changed state became: the whole row where none.
type Part = (ObjectStateKey, Option<TemporalInterval>);
