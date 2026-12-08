//! Value Object's Rule Set: every occurrence's shape has a finite, nonempty
//! document form, and a collection of documents is never null.

use crate::model::{
    CandidateDomainModel, Issue, ModelLocation, Multiplicity, NestedValueObjectMetadata, ShapeId,
    ValueObjectMetadata, issue_codes,
};

issue_codes! {
    pub(crate) enum ValueObjectCode {
        Empty => "value-object-empty",
        ContainmentCycle => "value-object-containment-cycle",
        ManyNullable => "value-object-many-nullable",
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

/// Every value object defect of each entity's own occurrences, at every path
/// below them. A shape that already encloses its own occurrence is a
/// containment cycle, which the walk reports once at that occurrence and
/// does not enter again; a worklist walks the rest without recursion.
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
        if occurrence.multiplicity() == Multiplicity::Many && occurrence.nullable() {
            issues.push(Issue::new(
                ValueObjectCode::ManyNullable,
                location.clone(),
                Vec::new(),
                "a Many occurrence is a possibly empty collection and is never nullable".to_owned(),
            ));
        }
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
        if nested.is_empty() && !occurrence.has_attributes() {
            issues.push(Issue::new(
                ValueObjectCode::Empty,
                location.clone(),
                Vec::new(),
                "this occurrence declares neither an attribute nor a nested occurrence".to_owned(),
            ));
        }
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

    fn multiplicity(&self) -> Multiplicity {
        match self {
            Self::TopLevel(occurrence) => occurrence.multiplicity(),
            Self::Nested(occurrence) => occurrence.multiplicity(),
        }
    }

    fn nullable(&self) -> bool {
        match self {
            Self::TopLevel(occurrence) => occurrence.nullable(),
            Self::Nested(occurrence) => occurrence.nullable(),
        }
    }

    fn has_attributes(&self) -> bool {
        match self {
            Self::TopLevel(occurrence) => occurrence.attributes().next().is_some(),
            Self::Nested(occurrence) => occurrence.attributes().next().is_some(),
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
