//! The query document writer: a [`WireQuery`] that names nothing its model
//! decides, written as the document the reader reads.

use parallax_core::{
    DocumentPath, FieldPath, IncludePath, IncludeSegment, NullPlacement, Predicate, ScalarInput,
    SortDirection, SortKey, SubtypeSelection, TemporalSelection, TemporalSelections,
};
use serde::ser::{Error, SerializeMap};
use serde::{Serialize, Serializer};

use crate::read::WireQuery;

/// Writes a query document, or a query
/// [`ModelSelection::wire_query`](crate::ModelSelection::wire_query)
/// resolved. A query authored by its methods has no document before then,
/// since its field names and defaults are its entity's, and refuses to
/// serialize.
impl Serialize for WireQuery {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let Some((target, query)) = self.stated() else {
            return Err(Error::custom(UNRESOLVED));
        };
        Document {
            target,
            predicate: PredicateNode(&query.predicate),
            narrow_to: query.narrow_to.as_ref().map(selection),
            temporal: Temporal::of(&query.temporal),
            order_by: query.order_by.iter().map(Key::of).collect(),
            limit: query.limit,
            includes: query.includes.iter().map(Included::of).collect(),
        }
        .serialize(serializer)
    }
}

const UNRESOLVED: &str = "a query authored by its methods names fields and defaults its model \
                          decides, so it has a document only once `ModelSelection::wire_query` \
                          resolves it";

#[derive(Serialize)]
struct Document<'q> {
    target: &'q str,
    predicate: PredicateNode<'q>,
    #[serde(rename = "narrowTo", skip_serializing_if = "Option::is_none")]
    narrow_to: Option<&'q [String]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    temporal: Option<Temporal<'q>>,
    #[serde(rename = "orderBy", skip_serializing_if = "Vec::is_empty")]
    order_by: Vec<Key<'q>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    limit: Option<u64>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    includes: Vec<Included<'q>>,
}

fn selection(selection: &SubtypeSelection) -> &[String] {
    &selection.alternatives
}

#[derive(Serialize)]
struct Temporal<'q> {
    #[serde(rename = "valid-time", skip_serializing_if = "Option::is_none")]
    valid_time: Option<Selected<'q>>,
    #[serde(rename = "transaction-time", skip_serializing_if = "Option::is_none")]
    transaction_time: Option<Selected<'q>>,
}

impl<'q> Temporal<'q> {
    /// The clause stating `selections`; none where they name no dimension.
    fn of(selections: &'q TemporalSelections<ScalarInput>) -> Option<Self> {
        let [valid_time, transaction_time] = [&selections.valid, &selections.tx]
            .map(|selection| selection.as_ref().map(Selected::of));
        (valid_time.is_some() || transaction_time.is_some()).then_some(Self {
            valid_time,
            transaction_time,
        })
    }
}

#[derive(Serialize)]
enum Selected<'q> {
    #[serde(rename = "asOf")]
    AsOf(Coordinate<'q>),
    #[serde(rename = "asOfRange")]
    Range {
        start: &'q ScalarInput,
        end: &'q ScalarInput,
    },
    #[serde(rename = "history")]
    History {},
}

#[derive(Serialize)]
#[serde(untagged)]
enum Coordinate<'q> {
    Latest(&'static str),
    Instant(&'q ScalarInput),
}

impl<'q> Selected<'q> {
    fn of(selection: &'q TemporalSelection<ScalarInput>) -> Self {
        match selection {
            TemporalSelection::Latest => Self::AsOf(Coordinate::Latest("latest")),
            TemporalSelection::AsOf(instant) => Self::AsOf(Coordinate::Instant(instant)),
            TemporalSelection::Range(start, end) => Self::Range { start, end },
            TemporalSelection::History => Self::History {},
        }
    }
}

#[derive(Serialize)]
struct Key<'q> {
    attr: Spelled<'q>,
    #[serde(skip_serializing_if = "Option::is_none")]
    direction: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    nulls: Option<&'static str>,
}

impl<'q> Key<'q> {
    fn of(key: &'q SortKey) -> Self {
        Self {
            attr: Spelled(&key.attribute),
            direction: key.direction.map(|direction| match direction {
                SortDirection::Ascending => "asc",
                SortDirection::Descending => "desc",
            }),
            nulls: key.nulls.map(|nulls| match nulls {
                NullPlacement::NullsFirst => "first",
                NullPlacement::NullsLast => "last",
            }),
        }
    }
}

#[derive(Serialize)]
struct Included<'q> {
    #[serde(rename = "appliesTo", skip_serializing_if = "Option::is_none")]
    applies_to: Option<&'q [String]>,
    segments: Vec<Segment<'q>>,
}

impl<'q> Included<'q> {
    fn of(path: &'q IncludePath) -> Self {
        Self {
            applies_to: path.applies_to.as_ref().map(selection),
            segments: path.segments.iter().map(Segment::of).collect(),
        }
    }
}

#[derive(Serialize)]
struct Segment<'q> {
    rel: Spelled<'q>,
    #[serde(rename = "narrowTo", skip_serializing_if = "Option::is_none")]
    narrow_to: Option<&'q [String]>,
}

impl<'q> Segment<'q> {
    fn of(segment: &'q IncludeSegment) -> Self {
        Self {
            rel: Spelled(&segment.relationship),
            narrow_to: segment.narrow_to.as_ref().map(selection),
        }
    }
}

/// A path as its document's text spells it.
struct Spelled<'q>(&'q FieldPath);

impl Serialize for Spelled<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self.0.document() {
            Some(DocumentPath::Spelled(path)) => serializer.collect_str(path),
            _ => Err(Error::custom(UNRESOLVED)),
        }
    }
}

/// An operation's `path`; none for one reading the bound scalar element,
/// which omits it.
fn subject(path: &FieldPath) -> Option<Spelled<'_>> {
    (path.document() != Some(DocumentPath::BoundElement)).then_some(Spelled(path))
}

struct PredicateNode<'q>(&'q Predicate);

/// One predicate node's body, whose key its kind names.
#[derive(Serialize)]
#[serde(untagged)]
enum Body<'q> {
    Constant {},
    Compare {
        #[serde(skip_serializing_if = "Option::is_none")]
        path: Option<Spelled<'q>>,
        value: &'q ScalarInput,
    },
    Between {
        #[serde(skip_serializing_if = "Option::is_none")]
        path: Option<Spelled<'q>>,
        lower: &'q ScalarInput,
        upper: &'q ScalarInput,
    },
    NullCheck {
        path: Spelled<'q>,
    },
    Match {
        #[serde(skip_serializing_if = "Option::is_none")]
        path: Option<Spelled<'q>>,
        value: &'q str,
        #[serde(rename = "caseInsensitive", skip_serializing_if = "Option::is_none")]
        case_insensitive: Option<bool>,
    },
    Membership {
        #[serde(skip_serializing_if = "Option::is_none")]
        path: Option<Spelled<'q>>,
        values: &'q [ScalarInput],
    },
    Junction {
        operands: Vec<PredicateNode<'q>>,
    },
    Unary {
        operand: PredicateNode<'q>,
    },
    PathCondition {
        path: Spelled<'q>,
        #[serde(rename = "where", skip_serializing_if = "Option::is_none")]
        condition: Option<PredicateNode<'q>>,
    },
    Narrow {
        #[serde(skip_serializing_if = "Option::is_none")]
        path: Option<Spelled<'q>>,
        to: &'q [String],
        operand: PredicateNode<'q>,
    },
}

impl Serialize for PredicateNode<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut node = serializer.serialize_map(Some(1))?;
        node.serialize_entry(self.0.kind().key(), &Body::of(self.0))?;
        node.end()
    }
}

impl<'q> Body<'q> {
    fn of(predicate: &'q Predicate) -> Self {
        match predicate {
            Predicate::Constant(_) => Self::Constant {},
            Predicate::Compare {
                subject: path,
                operand,
                ..
            } => Self::Compare {
                path: subject(path),
                value: operand,
            },
            Predicate::Between {
                subject: path,
                lower,
                upper,
            } => Self::Between {
                path: subject(path),
                lower,
                upper,
            },
            Predicate::NullCheck { subject, .. } => Self::NullCheck {
                path: Spelled(subject),
            },
            Predicate::Match {
                subject: path,
                pattern,
                case_insensitive,
                ..
            } => Self::Match {
                path: subject(path),
                value: pattern,
                case_insensitive: *case_insensitive,
            },
            Predicate::Membership {
                subject: path,
                operands,
                ..
            } => Self::Membership {
                path: subject(path),
                values: operands,
            },
            Predicate::And(operands) | Predicate::Or(operands) => Self::Junction {
                operands: operands.iter().map(PredicateNode).collect(),
            },
            Predicate::Not(operand) | Predicate::Group(operand) => Self::Unary {
                operand: PredicateNode(operand),
            },
            Predicate::Quantified {
                path, condition, ..
            }
            | Predicate::Presence {
                path, condition, ..
            } => Self::PathCondition {
                path: Spelled(path),
                condition: condition.as_deref().map(PredicateNode),
            },
            Predicate::Narrow {
                path,
                selection: to,
                operand,
            } => Self::Narrow {
                path: path.as_ref().map(Spelled),
                to: selection(to),
                operand: PredicateNode(operand),
            },
        }
    }
}
