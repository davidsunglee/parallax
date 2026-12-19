//! Breaking changes between two resolved bindings: what a later binding
//! moves or changes that an earlier one also places.

use std::fmt;

use super::{ResolvedBinding, ResolvedSequence, ResolvedTable};
use crate::model::{DomainModel, EntityIdentity, EntityMetadata};

/// A mapping owner both bindings hold, placed at another physical table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TableRelocated {
    owner: EntityIdentity,
    earlier: ResolvedTable,
    later: ResolvedTable,
}

impl TableRelocated {
    #[must_use]
    pub fn owner(&self) -> &EntityIdentity {
        &self.owner
    }

    #[must_use]
    pub fn earlier(&self) -> &ResolvedTable {
        &self.earlier
    }

    #[must_use]
    pub fn later(&self) -> &ResolvedTable {
        &self.later
    }
}

/// A logical allocator both bindings declare, placed at another physical
/// sequence.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SequenceRelocated {
    allocator: String,
    earlier: ResolvedSequence,
    later: ResolvedSequence,
}

impl SequenceRelocated {
    #[must_use]
    pub fn allocator(&self) -> &str {
        &self.allocator
    }

    #[must_use]
    pub fn earlier(&self) -> &ResolvedSequence {
        &self.earlier
    }

    #[must_use]
    pub fn later(&self) -> &ResolvedSequence {
        &self.later
    }
}

/// A logical allocator both bindings declare whose batch size, increment
/// size or key range differs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AllocatorSettingsChanged {
    allocator: String,
    earlier: ResolvedSequence,
    later: ResolvedSequence,
}

impl AllocatorSettingsChanged {
    #[must_use]
    pub fn allocator(&self) -> &str {
        &self.allocator
    }

    #[must_use]
    pub fn earlier(&self) -> &ResolvedSequence {
        &self.earlier
    }

    #[must_use]
    pub fn later(&self) -> &ResolvedSequence {
        &self.later
    }
}

/// One change to a physical object two bindings both place, which
/// invalidates what a root holds against it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BreakingChange {
    TableRelocated(TableRelocated),
    SequenceRelocated(SequenceRelocated),
    AllocatorSettingsChanged(AllocatorSettingsChanged),
}

impl fmt::Display for BreakingChange {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let location = |qualifier: &[String], name: &str| {
            qualifier
                .iter()
                .map(String::as_str)
                .chain([name])
                .collect::<Vec<_>>()
                .join(".")
        };
        let settings = |sequence: &ResolvedSequence| {
            let range = sequence.key_range();
            format!(
                "batch size {}, increment size {}, key range [{}, {}]",
                sequence.declared().batch_size(),
                sequence.declared().increment_size(),
                range.start(),
                range.end()
            )
        };
        match self {
            Self::TableRelocated(change) => write!(
                formatter,
                "{} from {} to {}",
                change.owner,
                location(change.earlier.qualifier(), change.earlier.name()),
                location(change.later.qualifier(), change.later.name())
            ),
            Self::SequenceRelocated(change) => write!(
                formatter,
                "sequence {:?} from {} to {}",
                change.allocator,
                location(change.earlier.qualifier(), change.earlier.name()),
                location(change.later.qualifier(), change.later.name())
            ),
            Self::AllocatorSettingsChanged(change) => write!(
                formatter,
                "allocator {:?} settings from {} to {}",
                change.allocator,
                settings(&change.earlier),
                settings(&change.later)
            ),
        }
    }
}

/// Every breaking change from `earlier` to `later`, each side a model with
/// the binding resolved over it, for two bindings of one backend: each
/// table relocation in canonical owner order, then each allocator in
/// codepoint order, its sequence relocation before its settings change. An
/// owner or allocator only one side places, and a changed initial value,
/// break nothing.
pub(crate) fn breaking_changes(
    (earlier_model, earlier): (&DomainModel, &ResolvedBinding),
    (later_model, later): (&DomainModel, &ResolvedBinding),
) -> Vec<BreakingChange> {
    let tables = later_model
        .entities()
        .filter(EntityMetadata::owns_table)
        .filter_map(|owner| {
            let held = earlier_model
                .entity(owner.identity())
                .and_then(|surviving| earlier.table(surviving))?;
            let placed = later.table(owner)?;
            ((held.qualifier(), held.name()) != (placed.qualifier(), placed.name())).then(|| {
                BreakingChange::TableRelocated(TableRelocated {
                    owner: owner.identity().clone(),
                    earlier: held.clone(),
                    later: placed.clone(),
                })
            })
        });
    let mut allocators: Vec<(&String, &ResolvedSequence)> = later.sequences.iter().collect();
    allocators.sort_unstable_by_key(|(allocator, _)| *allocator);
    let sequences = allocators.into_iter().flat_map(|(allocator, placed)| {
        let held = earlier.sequence(allocator);
        let relocated = held
            .filter(|held| (held.qualifier(), held.name()) != (placed.qualifier(), placed.name()))
            .map(|held| {
                BreakingChange::SequenceRelocated(SequenceRelocated {
                    allocator: allocator.clone(),
                    earlier: held.clone(),
                    later: placed.clone(),
                })
            });
        let resettled = held
            .filter(|held| held.allocation_settings() != placed.allocation_settings())
            .map(|held| {
                BreakingChange::AllocatorSettingsChanged(AllocatorSettingsChanged {
                    allocator: allocator.clone(),
                    earlier: held.clone(),
                    later: placed.clone(),
                })
            });
        relocated.into_iter().chain(resettled)
    });
    tables.chain(sequences).collect()
}
