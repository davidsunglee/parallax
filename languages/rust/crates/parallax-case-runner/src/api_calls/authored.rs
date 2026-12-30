//! The Object Query document of a Typed query as its author stated it. Nothing
//! judges it here, so a query the model refuses has a document too. A form this
//! module does not spell is an error.

use std::collections::BTreeSet;

use parallax::{
    DomainModel, EntityIdentity, EntityMetadata, NestedValueObjectMetadata, NeutralType,
    NullPlacement, ScalarInput, SortDirection, Value, ValueObjectAttributeMetadata,
    ValueObjectMetadata, WireQuery,
};
use parallax_core::{
    DocumentPath, FieldPath, IncludePath, ObjectQuery, Predicate, SortKey, SubtypeSelection,
    TemporalSelection, TemporalSelections,
};
use parallax_yaml_json::{JsonValue, to_value};

use crate::corpus::{self, Unassembled};
use crate::grade::canonical;
use crate::json::{object, string};
use crate::perform::Failure;

/// What spells the document of a query over an entity of a model.
pub(super) type Speller =
    fn(&DomainModel, &EntityIdentity, ObjectQuery) -> Result<JsonValue, Unassembled>;

/// A query a call reads with.
pub(crate) struct Asked {
    /// The entity of a Typed query and the query as its author stated it, judged
    /// by nothing. None for a Wire one, which states its own document.
    pub(crate) stated: Option<(EntityIdentity, ObjectQuery)>,
    /// What the public export answers for the query.
    pub(crate) exported: Result<WireQuery, parallax::Error>,
}

impl Asked {
    /// The [`canonical`] document of the query. A Typed one's is what `speller`
    /// writes under `model`, which the one the public export writes must equal.
    /// The export may refuse it only where `refusable`.
    pub(super) fn document(
        self,
        model: &DomainModel,
        speller: Speller,
        refusable: bool,
    ) -> Result<JsonValue, Failure> {
        let Some((entity, query)) = self.stated else {
            return Ok(written(&self.exported?)?);
        };
        let authored = canonical(&speller(model, &entity, query)?);
        let exported = match self.exported {
            Err(_) if refusable => return Ok(authored),
            exported => written(&exported?)?,
        };
        if authored == exported {
            Ok(authored)
        } else {
            Err(Failure::Case(format!(
                "the runner spells the typed query {authored:?}, and `wire_query` {exported:?}"
            )))
        }
    }
}

/// The [`canonical`] document `query` serializes as.
fn written(query: &WireQuery) -> Result<JsonValue, Unassembled> {
    let document = to_value(query).map_err(|error| error.to_string())?;
    Ok(canonical(&document))
}

/// The document of `query` over `entity`, one of `model`. Names and literals
/// take their canonical spelling, and the Include Paths the set they denote.
pub(super) fn document(
    model: &DomainModel,
    entity: &EntityIdentity,
    query: ObjectQuery,
) -> Result<JsonValue, Unassembled> {
    let ObjectQuery {
        predicate,
        order_by,
        limit,
        narrow_to,
        includes,
        temporal,
    } = query;
    if narrow_to.is_some() {
        return Err(unspelled(&"narrowing of the result"));
    }
    let target = entity.to_string();
    let root = Scope {
        model,
        place: Place::Entity(corpus::entity(model, &target)?),
        queried: true,
    };
    let keys = order_by
        .into_iter()
        .map(|key| root.sort_key(&key))
        .collect::<Result<Vec<_>, _>>()?;
    let limit = limit.map(|limit| spelled(&limit)).transpose()?;
    let clauses = [
        Some(("target", string(target))),
        Some(("predicate", root.predicate(predicate)?)),
        self::temporal(temporal)?.map(|temporal| ("temporal", temporal)),
        listed("orderBy", keys),
        limit.map(|limit| ("limit", limit)),
        listed("includes", root.includes(includes)?),
    ];
    Ok(object(clauses.into_iter().flatten()))
}

/// Where a path is read.
struct Scope<'m> {
    model: &'m DomainModel,
    place: Place<'m>,
    /// Whether it is the queried position, whose paths name their entity.
    queried: bool,
}

/// What a path reaches, or an element of it where it reaches several.
#[derive(Clone)]
enum Place<'m> {
    Entity(EntityMetadata<'m>),
    ValueObject(ValueObjectMetadata<'m>),
    Nested(NestedValueObjectMetadata<'m>),
    Scalar(NeutralType),
}

impl<'m> Place<'m> {
    /// What the field `name` reaches, and the entity declaring it where one
    /// does.
    fn field(&self, name: &str) -> Option<(Option<&'m EntityIdentity>, Self)> {
        let nested = |attribute: Option<ValueObjectAttributeMetadata<'m>>,
                      value_object: Option<_>| {
            attribute
                .map(|attribute| Self::Scalar(attribute.neutral_type()))
                .or(value_object.map(Self::Nested))
                .map(|place| (None, place))
        };
        match self {
            Self::Entity(entity) => {
                let relationship = entity.relationship(name).map(|relationship| {
                    let declaring = relationship.entity().identity();
                    (declaring, Self::Entity(relationship.target()))
                });
                let attribute = || {
                    let attribute = entity.attribute(name)?;
                    Some((attribute.entity(), Self::Scalar(attribute.neutral_type())))
                };
                let value_object = || {
                    let value_object = entity.value_object(name)?;
                    Some((value_object.entity(), Self::ValueObject(value_object)))
                };
                relationship
                    .or_else(attribute)
                    .or_else(value_object)
                    .map(|(declaring, place)| (Some(declaring), place))
            }
            Self::ValueObject(holder) => nested(holder.attribute(name), holder.value_object(name)),
            Self::Nested(holder) => nested(holder.attribute(name), holder.value_object(name)),
            Self::Scalar(_) => None,
        }
    }
}

/// An Include Path by its spelling: each segment's relationship and the subtype
/// it narrows to, then the subtype the path's root is guarded by.
type Included = (Vec<(String, Option<String>)>, Option<String>);

impl<'m> Scope<'m> {
    /// The scope of `place`, which a path read in this one reaches.
    fn bound(&self, place: Place<'m>) -> Self {
        Self {
            model: self.model,
            place,
            queried: false,
        }
    }

    fn entity(&self, name: &str) -> Result<Place<'m>, Unassembled> {
        corpus::entity(self.model, name).map(Place::Entity)
    }

    /// The text of `path` and what it reaches.
    fn path(&self, path: &FieldPath) -> Result<(String, Place<'m>), Unassembled> {
        let names = path.to_string();
        let mut fields = names.split('.');
        let first = fields.next().and_then(|name| self.place.field(name));
        let reached = first.and_then(|(declaring, place)| {
            let place = fields.try_fold(place, |place, name| place.field(name).map(|(_, at)| at));
            place.map(|place| (declaring, place))
        });
        let (declaring, place) = reached.ok_or_else(|| unspelled(path))?;
        Ok(match declaring.filter(|_| self.queried) {
            Some(declaring) => (format!("{declaring}.{names}"), place),
            None => (names, place),
        })
    }

    /// The text of the subject `path` and what it reaches. The scalar element a
    /// quantifier binds has no text.
    fn subject(&self, path: &FieldPath) -> Result<(Option<String>, Place<'m>), Unassembled> {
        match (path.document(), &self.place) {
            (Some(DocumentPath::BoundElement), Place::Scalar(_)) => Ok((None, self.place.clone())),
            _ => self.path(path).map(|(text, place)| (Some(text), place)),
        }
    }

    fn predicate(&self, predicate: Predicate) -> Result<JsonValue, Unassembled> {
        let key = predicate.kind().key();
        let stated = match predicate {
            Predicate::Constant(_) => body(None, []),
            Predicate::Compare {
                subject, operand, ..
            } => {
                let (path, place) = self.subject(&subject)?;
                body(path, [("value", literal(operand, &place)?)])
            }
            Predicate::Between {
                subject,
                lower,
                upper,
            } => {
                let (path, place) = self.subject(&subject)?;
                let [lower, upper] = [literal(lower, &place)?, literal(upper, &place)?];
                body(path, [("lower", lower), ("upper", upper)])
            }
            Predicate::NullCheck { subject, .. } => body(self.subject(&subject)?.0, []),
            Predicate::Match {
                subject,
                pattern,
                case_insensitive,
                ..
            } => {
                let ignored =
                    case_insensitive.map(|ignored| ("caseInsensitive", JsonValue::Bool(ignored)));
                let value = [("value", string(pattern))];
                body(self.subject(&subject)?.0, value.into_iter().chain(ignored))
            }
            Predicate::Membership {
                subject, operands, ..
            } => {
                let (path, place) = self.subject(&subject)?;
                let values = operands.into_iter().map(|operand| literal(operand, &place));
                let values = values.collect::<Result<_, _>>()?;
                body(path, [("values", JsonValue::Sequence(values))])
            }
            Predicate::And(operands) | Predicate::Or(operands) => {
                let operands = operands.into_iter().map(|operand| self.predicate(operand));
                let operands = operands.collect::<Result<_, _>>()?;
                body(None, [("operands", JsonValue::Sequence(operands))])
            }
            Predicate::Not(operand) | Predicate::Group(operand) => {
                body(None, [("operand", self.predicate(*operand)?)])
            }
            Predicate::Quantified {
                path, condition, ..
            }
            | Predicate::Presence {
                path, condition, ..
            } => {
                let (path, place) = self.path(&path)?;
                let scope = self.bound(place);
                let condition = condition.map(|condition| scope.predicate(*condition));
                let condition = condition.transpose()?;
                body(Some(path), condition.map(|condition| ("where", condition)))
            }
            Predicate::Narrow {
                path,
                selection,
                operand,
            } => {
                let to = subtype(selection)?;
                let place = self.entity(&to)?;
                let (path, scope) = match path {
                    Some(path) => (Some(self.path(&path)?.0), self.bound(place)),
                    None => (None, Self { place, ..*self }),
                };
                let operand = scope.predicate(*operand)?;
                body(path, [("to", alone(to)), ("operand", operand)])
            }
        };
        Ok(object([(key, stated)]))
    }

    fn sort_key(&self, key: &SortKey) -> Result<JsonValue, Unassembled> {
        let direction = key.direction.map(|direction| match direction {
            SortDirection::Ascending => "asc",
            SortDirection::Descending => "desc",
        });
        let nulls = key.nulls.map(|nulls| match nulls {
            NullPlacement::NullsFirst => "first",
            NullPlacement::NullsLast => "last",
        });
        let members = [
            Some(("attr", self.path(&key.attribute)?.0)),
            direction.map(|direction| ("direction", direction.to_owned())),
            nulls.map(|nulls| ("nulls", nulls.to_owned())),
        ];
        let members = members.into_iter().flatten();
        Ok(object(members.map(|(name, text)| (name, string(text)))))
    }

    /// The set `paths` denote: each once, in the order of their spellings, less
    /// any that another one extends.
    fn includes(&self, paths: Vec<IncludePath>) -> Result<Vec<JsonValue>, Unassembled> {
        let paths = paths.into_iter().map(|path| self.include(path));
        let paths = paths.collect::<Result<BTreeSet<Included>, _>>()?;
        let extended = |(segments, guard): &Included| {
            paths.iter().any(|(longer, other)| {
                guard == other && longer.len() > segments.len() && longer.starts_with(segments)
            })
        };
        let maximal = paths.iter().filter(|path| !extended(path));
        let spelled = maximal.map(|(segments, guard)| {
            let narrowed = |key, to: &Option<String>| to.clone().map(|to| (key, alone(to)));
            let segments = segments.iter().map(|(rel, to)| {
                let rel = [("rel", string(rel))];
                object(rel.into_iter().chain(narrowed("narrowTo", to)))
            });
            let segments = [("segments", JsonValue::Sequence(segments.collect()))];
            object(segments.into_iter().chain(narrowed("appliesTo", guard)))
        });
        Ok(spelled.collect())
    }

    fn include(&self, path: IncludePath) -> Result<Included, Unassembled> {
        let guard = path.applies_to.map(subtype).transpose()?;
        let start = match &guard {
            Some(guard) => self.entity(guard)?,
            None => self.place.clone(),
        };
        let mut segments = Vec::with_capacity(path.segments.len());
        let mut source = Self {
            place: start,
            ..*self
        };
        for segment in path.segments {
            let (relationship, target) = source.path(&segment.relationship)?;
            let narrow_to = segment.narrow_to.map(subtype).transpose()?;
            source.place = match &narrow_to {
                Some(to) => self.entity(to)?,
                None => target,
            };
            segments.push((relationship, narrow_to));
        }
        Ok((segments, guard))
    }
}

/// The Temporal Selections of a query, none where it names no dimension.
fn temporal(selections: TemporalSelections<ScalarInput>) -> Result<Option<JsonValue>, Unassembled> {
    let selected = |selection| {
        let instant = |instant| literal(instant, &Place::Scalar(NeutralType::Timestamp));
        Ok::<_, Unassembled>(match selection {
            TemporalSelection::Latest => object([("asOf", string("latest"))]),
            TemporalSelection::AsOf(at) => object([("asOf", instant(at)?)]),
            TemporalSelection::Range(start, end) => {
                let window = object([("start", instant(start)?), ("end", instant(end)?)]);
                object([("asOfRange", window)])
            }
            TemporalSelection::History => object([("history", body(None, []))]),
        })
    };
    let dimensions = [
        ("valid-time", selections.valid),
        ("transaction-time", selections.tx),
    ];
    let dimensions = dimensions
        .into_iter()
        .filter_map(|(name, selection)| selection.map(|selection| (name, selection)))
        .map(|(name, selection)| Ok((name, selected(selection)?)))
        .collect::<Result<Vec<_>, Unassembled>>()?;
    Ok((!dimensions.is_empty()).then(|| object(dimensions)))
}

/// The members of one predicate node, after the text of its path where it
/// states one.
fn body(
    path: Option<String>,
    members: impl IntoIterator<Item = (&'static str, JsonValue)>,
) -> JsonValue {
    let path = path.map(|path| ("path", string(path)));
    object(path.into_iter().chain(members))
}

/// `operand` in the Wire form of the scalar at `place`, which need not admit
/// it.
fn literal(operand: ScalarInput, place: &Place<'_>) -> Result<JsonValue, Unassembled> {
    match (operand, place) {
        (ScalarInput::Value(value), Place::Scalar(declared)) => {
            spelled::<Value>(&value.canonical(*declared))
        }
        (operand, _) => Err(unspelled(&format!("{operand:?}"))),
    }
}

/// The one subtype a Typed narrowing or guard names.
fn subtype(selection: SubtypeSelection) -> Result<String, Unassembled> {
    let [to] = <[String; 1]>::try_from(selection.alternatives)
        .map_err(|alternatives| unspelled(&alternatives.join(", ")))?;
    Ok(to)
}

fn alone(to: String) -> JsonValue {
    JsonValue::Sequence(vec![string(to)])
}

/// The clause `name` of `items`, which a document omits where there are none.
fn listed(name: &'static str, items: Vec<JsonValue>) -> Option<(&'static str, JsonValue)> {
    (!items.is_empty()).then_some((name, JsonValue::Sequence(items)))
}

fn spelled<T: serde::Serialize>(value: &T) -> Result<JsonValue, Unassembled> {
    to_value(value).map_err(|error| error.to_string())
}

fn unspelled(form: &dyn std::fmt::Display) -> Unassembled {
    format!("the runner spells no {form} in a typed query")
}

#[cfg(test)]
mod tests;
