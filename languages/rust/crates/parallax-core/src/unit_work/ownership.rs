//! Ownership: what the attempt's completed writes left, which judges the
//! writes admitted after them.

use std::collections::{HashMap, HashSet};

use crate::planned_step::{MilestoneTarget, ObjectStateKey, WriteEffects};
use crate::provenance::Stamp;
use crate::value::ObjectKey;
use crate::version::Version;

/// The one record of what an attempt's completed writes did: the version
/// each completed update carried a state to, when each object's deletion
/// completed, and the address of each milestone an opening stored.
#[derive(Debug, Default)]
pub(super) struct WriteOwnership {
    advanced: HashMap<ObjectStateKey, Version>,
    destroyed: HashMap<ObjectKey, Stamp>,
    opened: HashSet<MilestoneTarget>,
}

impl WriteOwnership {
    /// The version a source that observed `observed` of the object `key`
    /// reaches: the one completed updates carried that state to, through
    /// any number of them.
    pub(super) fn reached(&self, key: &ObjectKey, observed: Version) -> Version {
        std::iter::successors(Some(observed), |version| {
            self.advanced
                .get(&ObjectStateKey::new(key.clone(), *version))
                .copied()
        })
        .last()
        .unwrap_or(observed)
    }

    /// When the deletion of the object `key` completed, where one did.
    pub(super) fn destroyed(&self, key: &ObjectKey) -> Option<Stamp> {
        self.destroyed.get(key).copied()
    }

    /// Records what a Write Group's writes published once the whole group
    /// succeeded: each advance, each deletion, which ends every state its
    /// object reached, and each opened milestone's address.
    pub(super) fn complete<'e>(&mut self, published: impl IntoIterator<Item = &'e WriteEffects>) {
        let completed = Stamp::now();
        for effects in published {
            self.advanced.extend(effects.advances().iter().cloned());
            for key in effects.destructions() {
                self.destroyed.insert(key.clone(), completed);
                self.advanced.retain(|state, _| state.key() != key);
            }
            self.opened.extend(effects.openings().iter().cloned());
        }
    }
}
