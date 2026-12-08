//! Primary-Key Generation's Rule Set: declarations that share a logical
//! allocator agree on everything it hands out.

use std::collections::HashMap;

use crate::model::{AttributeMetadata, CandidateDomainModel, Issue, IssueCode, KeySequence};

#[derive(Debug, Clone, Copy)]
pub(crate) enum PkGenCode {
    KeySequenceConflict,
    KeySequenceSubtypeOverride,
}

impl IssueCode for PkGenCode {
    fn code(self) -> &'static str {
        match self {
            Self::KeySequenceConflict => "pk-gen-key-sequence-conflict",
            Self::KeySequenceSubtypeOverride => "pk-gen-key-sequence-subtype-override",
        }
    }
}

/// Every allocator disagreement and every key sequence a subtype declares.
/// Only an entity's own attributes are read, so a family's key counts once
/// however many positions inherit it.
pub(crate) fn validate(candidate: &CandidateDomainModel) -> Vec<Issue<PkGenCode>> {
    conflicts(candidate)
        .into_iter()
        .chain(subtype_overrides(candidate))
        .collect()
}

/// An issue at each key-sequence declaration that disagrees with the first
/// declaration of its allocator, in canonical entity order and then
/// declaration order.
fn conflicts(candidate: &CandidateDomainModel) -> Vec<Issue<PkGenCode>> {
    let mut first_by_name: HashMap<&str, (AttributeMetadata<'_>, &KeySequence)> = HashMap::new();
    candidate
        .entities()
        .flat_map(|entity| entity.declared_attributes())
        .filter_map(|attribute| {
            attribute
                .key_sequence()
                .map(|sequence| (attribute, sequence))
        })
        .filter_map(|(attribute, sequence)| {
            let &mut (first, first_sequence) = first_by_name
                .entry(sequence.name())
                .or_insert((attribute, sequence));
            (allocator_terms(attribute, sequence) != allocator_terms(first, first_sequence))
                .then(|| conflict(attribute, first, sequence))
        })
        .collect()
}

/// What an allocator hands out: its key range and how it steps through it.
fn allocator_terms(
    attribute: AttributeMetadata<'_>,
    sequence: &KeySequence,
) -> (i64, i64, i64, crate::NeutralType) {
    (
        sequence.batch_size(),
        sequence.initial_value(),
        sequence.increment_size(),
        attribute.neutral_type(),
    )
}

fn conflict(
    attribute: AttributeMetadata<'_>,
    first: AttributeMetadata<'_>,
    sequence: &KeySequence,
) -> Issue<PkGenCode> {
    let first_location = first.location();
    Issue::new(
        PkGenCode::KeySequenceConflict,
        attribute.location(),
        vec![first_location.clone()],
        format!(
            "the allocator {} is already declared by {first_location} with another batch size, initial value, increment size or key type",
            sequence.name()
        ),
    )
}

/// An issue at each key sequence a subtype declares for itself: a family
/// allocates its keys from the one declaration that introduces its key.
fn subtype_overrides(candidate: &CandidateDomainModel) -> Vec<Issue<PkGenCode>> {
    candidate
        .entities()
        .filter(|entity| entity.inheritance().and_then(|inheritance| inheritance.parent()).is_some())
        .flat_map(|entity| entity.declared_attributes())
        .filter(|attribute| attribute.key_sequence().is_some())
        .map(|attribute| {
            Issue::new(
                PkGenCode::KeySequenceSubtypeOverride,
                attribute.location(),
                Vec::new(),
                "a subtype declares a key sequence; a family's key and its generation are declared once, where the family introduces its key".to_owned(),
            )
        })
        .collect()
}
