//! Value Object's Rule Set: every occurrence's shape has a finite document
//! form.

use crate::model::{
    CandidateDomainModel, Issue, ModelLocation, NestedValueObjectMetadata, ShapeId,
    ValueObjectMetadata, issue_codes,
};

issue_codes! {
    pub(crate) enum ValueObjectCode {
        ContainmentCycle => "value-object-containment-cycle",
    }
}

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

/// Every containment cycle below each entity's own occurrences: a shape that
/// already encloses its own occurrence, which the walk reports once at that
/// occurrence and does not enter again. A worklist walks the rest without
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
