//! Ownership: what the attempt's completed writes left, which judges the
//! writes admitted after them.

use std::collections::HashMap;

use crate::planned_step::{MilestoneTarget, ObjectStateKey, WriteEffects};
use crate::provenance::Stamp;
use crate::temporal_read::{TemporalInterval, TemporalIntervals};
use crate::value::{EntityRow, ObjectKey};
use crate::version::Version;

/// The one record of what an attempt's completed writes did: the version
/// each completed update carried a state to, when each object's deletion
/// completed, the intervals each milestone the attempt opened and still
/// holds was opened at, and for each milestone state its writes changed,
/// when and into which states, beside each current row they left.
#[derive(Debug, Default)]
pub(super) struct WriteOwnership {
    advanced: HashMap<ObjectStateKey, Version>,
    destroyed: HashMap<ObjectKey, Stamp>,
    opened: HashMap<MilestoneTarget, TemporalIntervals>,
    /// Each change of a milestone state, in completion order: when it
    /// completed and the states it left in its place, each with the Valid
    /// Time of the part of it the changed state became, none where it ended
    /// the coverage.
    derived: HashMap<ObjectStateKey, Vec<(Stamp, Vec<Part>)>>,
    /// The complete row of each current milestone the attempt's writes
    /// left, held only until a later write changes it, since a source that
    /// observed what it replaced continues into it.
    held: HashMap<ObjectStateKey, EntityRow>,
}

impl WriteOwnership {
    /// The version a source that observed `observed` of the object `key`
    /// reaches: the one completed updates carried that state to, through
    /// any number of them.
    pub(super) fn reached(&self, key: &ObjectKey, observed: Version) -> Version {
        std::iter::successors(Some(observed), |version| {
            self.advanced
                .get(&ObjectStateKey::versioned(key.clone(), *version))
                .copied()
        })
        .last()
        .unwrap_or(observed)
    }

    /// When the deletion of the object `key` completed, where one did.
    pub(super) fn destroyed(&self, key: &ObjectKey) -> Option<Stamp> {
        self.destroyed.get(key).copied()
    }

    /// Whether the attempt opened the milestone of the object `key` that
    /// holds `intervals` and still holds it: its address recorded with
    /// those very intervals, so no milestone that only shares its address
    /// is taken for it.
    pub(super) fn owns(&self, key: &ObjectKey, intervals: &TemporalIntervals) -> bool {
        self.opened
            .get(&MilestoneTarget::of(key.clone(), intervals))
            == Some(intervals)
    }

    /// Whether a write of the attempt that completed after `read` changed
    /// the milestone state `state`, whatever it left in its place; a write
    /// that kept it unchanged did not.
    pub(super) fn changed_since(&self, state: &ObjectStateKey, read: Stamp) -> bool {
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
        read: Stamp,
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
                        .filter_map(move |(row, deeper)| match (*share, deeper) {
                            (Some(outer), Some(inner)) => {
                                outer.intersection(inner).map(|part| (row, Some(part)))
                            }
                            (part, None) | (None, part) => Some((row, part)),
                        })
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
        let completed = Stamp::now();
        for effects in published {
            self.advanced.extend(effects.advances().iter().cloned());
            for key in effects.destructions() {
                self.destroyed.insert(key.clone(), completed);
                self.advanced.retain(|state, _| state.key() != key);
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

/// A milestone state one change left, with the Valid Time of the part of it
/// the changed state became: the whole row where none.
type Part = (ObjectStateKey, Option<TemporalInterval>);
