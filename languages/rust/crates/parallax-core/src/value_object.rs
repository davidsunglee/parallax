//! Value Object's Rule Set: every occurrence's shape has a finite document
//! form, at most [`MAX_DEPTH`] levels deep.

use crate::model::{
    CandidateDomainModel, Issue, ModelLocation, NestedValueObjectMetadata, ShapeId,
    ValueObjectMetadata, issue_codes,
};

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
    enclosing: Vec<(ShapeId, ModelLocation)>,
}

enum Occurrence<'m> {
    TopLevel(ValueObjectMetadata<'m>),
    Nested(NestedValueObjectMetadata<'m>),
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
        .map(|occurrence| Pending {
            occurrence: Occurrence::TopLevel(occurrence),
            enclosing: Vec::new(),
        })
        .collect();
    let mut issues = Vec::new();
    while let Some(Pending {
        occurrence,
        enclosing,
    }) = pending.pop()
    {
        let location = occurrence.location();
        let shape = occurrence.shape();
        if let Some(start) = enclosing
            .iter()
            .position(|(enclosing, _)| *enclosing == shape)
        {
            issues.push(Issue::new(
                ValueObjectCode::ContainmentCycle,
                location,
                enclosing[start..]
                    .iter()
                    .map(|(_, location)| location.clone())
                    .collect(),
                "this occurrence expands a shape that already contains it".to_owned(),
            ));
            continue;
        }
        if enclosing.len() == MAX_DEPTH {
            issues.push(Issue::new(
                ValueObjectCode::NestingTooDeep,
                location.clone(),
                Vec::new(),
                format!(
                    "this occurrence is nested {} levels deep, and a value object nests at most \
                     {MAX_DEPTH}",
                    MAX_DEPTH + 1
                ),
            ));
        }
        let nested: Vec<NestedValueObjectMetadata<'_>> = occurrence.value_objects();
        let below: Vec<(ShapeId, ModelLocation)> =
            enclosing.into_iter().chain([(shape, location)]).collect();
        pending.extend(nested.into_iter().map(|nested| Pending {
            occurrence: Occurrence::Nested(nested),
            enclosing: below.clone(),
        }));
    }
    issues
}

impl<'m> Occurrence<'m> {
    fn location(&self) -> ModelLocation {
        match self {
            Self::TopLevel(occurrence) => occurrence.location(),
            Self::Nested(occurrence) => occurrence.location(),
        }
    }

    fn shape(&self) -> ShapeId {
        match self {
            Self::TopLevel(occurrence) => occurrence.shape(),
            Self::Nested(occurrence) => occurrence.shape(),
        }
    }

    fn value_objects(&self) -> Vec<NestedValueObjectMetadata<'m>> {
        match self {
            Self::TopLevel(occurrence) => occurrence.value_objects().collect(),
            Self::Nested(occurrence) => occurrence.value_objects().collect(),
        }
    }
}

#[cfg(test)]
mod tests;
