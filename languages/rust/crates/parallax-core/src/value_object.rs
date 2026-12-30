//! Value Object's Rule Set: every occurrence's shape has a finite document
//! form, at most [`MAX_DEPTH`] levels deep.

use crate::model::{CandidateDomainModel, Issue, ModelElement, Occurrence, ShapeId, issue_codes};

issue_codes! {
    pub(crate) enum ValueObjectCode {
        ContainmentCycle => "value-object-containment-cycle",
        NestingTooDeep => "value-object-nesting-too-deep",
    }
}

/// The deepest level an occurrence may sit at, counting a top-level
/// occurrence as level 1.
const MAX_DEPTH: usize = 32;

type ValueObjectIssue = Issue<ValueObjectCode>;

/// An occurrence still to be judged, and the occurrences that enclose it,
/// outermost first, each with the shape it introduced.
struct Pending<'m> {
    occurrence: Occurrence<'m>,
    enclosing: Vec<(ShapeId, ModelElement)>,
}

/// Every containment cycle below each entity's own occurrences, and every
/// occurrence nested past [`MAX_DEPTH`]. A shape that already encloses its own
/// occurrence closes a cycle, which the walk reports once at that occurrence
/// and does not enter again. The depth issue names the first occurrence past
/// the limit on each path, and the walk goes on below it so that a cycle
/// longer than the limit is still reported. A worklist walks without
/// recursion.
pub(crate) fn validate(candidate: &CandidateDomainModel) -> Vec<ValueObjectIssue> {
    let mut pending: Vec<Pending<'_>> = candidate
        .entities()
        .flat_map(|entity| entity.declared_value_objects())
        .map(|value_object| Pending {
            occurrence: value_object.occurrence(),
            enclosing: Vec::new(),
        })
        .collect();
    let mut issues = Vec::new();
    while let Some(Pending {
        occurrence,
        enclosing,
    }) = pending.pop()
    {
        let element = occurrence.element();
        let shape = occurrence.shape_id();
        if let Some(start) = enclosing
            .iter()
            .position(|(enclosing, _)| *enclosing == shape)
        {
            issues.push(Issue::new(
                ValueObjectCode::ContainmentCycle,
                element,
                enclosing[start..]
                    .iter()
                    .map(|(_, element)| element.clone())
                    .collect(),
                "this occurrence expands a shape that already contains it".to_owned(),
            ));
            continue;
        }
        if enclosing.len() == MAX_DEPTH {
            issues.push(Issue::new(
                ValueObjectCode::NestingTooDeep,
                element.clone(),
                Vec::new(),
                format!(
                    "this occurrence is nested {} levels deep, and a value object nests at most \
                     {MAX_DEPTH}",
                    MAX_DEPTH + 1
                ),
            ));
        }
        let below: Vec<(ShapeId, ModelElement)> =
            enclosing.into_iter().chain([(shape, element)]).collect();
        pending.extend(occurrence.value_objects().map(|nested| Pending {
            occurrence: nested.into_occurrence(),
            enclosing: below.clone(),
        }));
    }
    issues
}

#[cfg(test)]
mod tests;
