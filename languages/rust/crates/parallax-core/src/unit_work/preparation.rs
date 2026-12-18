//! Preparation: judging the fields a write states into the managed row it
//! carries, names before values.

use crate::document_codec::FieldValue;
use crate::document_codec::{PlacedInput, Refusal, RefusalKind, place};
use crate::error::{Error, ErrorKind};
use crate::model::{
    AttributeMetadata, EntityMetadata, FieldForm, FieldMetadata, FieldPosition, FieldShape,
    Multiplicity,
};
use crate::object_key::ModelObjectKey;
use crate::row::{EntityRow, FieldSet};
use crate::temporal_read::is_endpoint;
use crate::value::{ConversionError, Inadmissible, Value};
use crate::version::Version;
use crate::wire::WireInput;

use super::{AuthoredFields, StatedKey};

/// A field's stated value, as it arrived: a Typed field's value, or why
/// Parallax cannot store the value it was given, or Wire input with its
/// names resolved, which the field judges as core judges a serialized
/// value.
#[derive(Debug, Clone)]
enum Stated {
    Typed(Result<FieldValue, ConversionError>),
    Wire(PlacedInput),
}

impl Stated {
    fn ingress(&self) -> Ingress {
        match self {
            Self::Typed(_) => Ingress::Typed,
            Self::Wire(_) => Ingress::Wire,
        }
    }
}

/// The surface a payload arrived through, which decides how a value no
/// field admits is refused: a Typed field's in the binding's own words, and
/// a Wire value as core refuses a serialized one.
#[derive(Debug, Clone, Copy)]
enum Ingress {
    Typed,
    Wire,
}

/// The complete row an insertion opens, and the fields beside its key
/// that its statement writes. Every field is judged in declaration order,
/// a nullable one Wire input omits stated empty, a collection it omits
/// stated as the empty one, and an explicit version opened at its initial
/// version; the statement writes every field but one the input omits and
/// the framework does not supply, and every collection.
/// A key the input omits whose key sequence allocates it is absent, since
/// a key is supplied or omitted by whether its field was stated and never
/// by its value. An As-Of Axis endpoint is no part of the row: the
/// milestone the insertion opens holds it once planning stamps it.
pub(super) fn opening(
    entity: EntityMetadata<'_>,
    payload: AuthoredFields,
) -> Result<(EntityRow, FieldSet), Error> {
    let stated = by_field(entity, stated(entity, payload, |_| Ok(()))?);
    let opened = entity
        .fields()
        .zip(stated)
        .enumerate()
        .map(|(position, (field, value))| (FieldPosition::new(position), field, value))
        .filter(|(position, field, value)| match field {
            FieldMetadata::Attribute(attribute) => {
                (value.is_some() || attribute.key_sequence().is_none())
                    && !is_endpoint(entity, *position)
            }
            FieldMetadata::ValueObject(_) => true,
        })
        .map(|(position, field, value)| {
            let value = match field {
                FieldMetadata::Attribute(attribute) if attribute.optimistic_locking() => {
                    let initial = Version::INITIAL.value(attribute.neutral_type());
                    initial.map(|version| Stated::Typed(Ok(FieldValue::Scalar(version))))
                }
                _ => value,
            };
            let writes = match field {
                FieldMetadata::Attribute(attribute) => {
                    (value.is_some()
                        || attribute.framework_owned()
                        || attribute.multiplicity() == Multiplicity::Many)
                        && !attribute.is_primary_key()
                }
                FieldMetadata::ValueObject(occurrence) => {
                    value.is_some() || occurrence.multiplicity() == Multiplicity::Many
                }
            };
            let value = judged(entity, position, value)?;
            Ok((position, value, writes))
        })
        .collect::<Result<Vec<_>, Error>>()?;
    let written = opened
        .iter()
        .filter(|(_, _, writes)| *writes)
        .map(|(field, _, _)| *field)
        .collect();
    let row = opened
        .into_iter()
        .map(|(field, value, _)| (field, value))
        .collect();
    Ok((row, written))
}

/// The fields an amendment assigns, each judged in the order its author
/// stated it, with every other field absent.
pub(super) fn assignments(
    entity: EntityMetadata<'_>,
    payload: AuthoredFields,
) -> Result<EntityRow, Error> {
    stated(entity, payload, |attribute| {
        if attribute.is_primary_key() {
            Err(not_assignable(entity, attribute, "its key"))
        } else if attribute.read_only() {
            Err(not_assignable(entity, attribute, "read-only"))
        } else {
            Ok(())
        }
    })?
    .into_iter()
    .map(|(field, value)| judged(entity, field, Some(value)).map(|value| (field, value)))
    .collect()
}

/// The key a stated target addresses its object by: the value its caller
/// states for the entity's one key field, judged as that field's value, so
/// that a null key or one of another type names no object.
pub(super) fn address(entity: EntityMetadata<'_>, key: StatedKey) -> Result<ModelObjectKey, Error> {
    let (ingress, value) = match key {
        StatedKey::Typed(value) => (Ingress::Typed, value),
        StatedKey::Wire(value) => (Ingress::Wire, Ok(value)),
    };
    let mut value = Some(value);
    ModelObjectKey::read(entity, |field| {
        let stated = value.take().unwrap_or(Ok(Value::Null));
        judged_scalar(entity, ingress, entity.field(field), stated)
    })
}

/// The complete writable state a replacement of the object `key` addresses
/// states, judged in field order once the payload's names are: every
/// writable field it omits is completed, a nullable one as null and a
/// required one refused. A framework-owned or read-only field is no part of
/// that state: a struct carries one, which is passed over, while Wire input
/// that names one is refused. A key field the payload states must be the
/// one the write addresses.
pub(super) fn replacement(
    entity: EntityMetadata<'_>,
    key: &ModelObjectKey,
    payload: AuthoredFields,
) -> Result<EntityRow, Error> {
    let stated = by_field(
        entity,
        stated(entity, payload, |attribute| {
            if attribute.read_only() && !attribute.is_primary_key() {
                Err(not_assignable(entity, attribute, "read-only"))
            } else {
                Ok(())
            }
        })?,
    );
    entity
        .key_fields()
        .zip(key.values())
        .try_for_each(|(field, addressed)| {
            let Some(value) = stated[field.index()].clone() else {
                return Ok(());
            };
            let restated = judged(entity, field, Some(value))?;
            (restated.scalar() == Some(addressed))
                .then_some(())
                .ok_or_else(|| {
                    not_assignable(entity, entity.field(field), "the key the write addresses")
                })
        })?;
    entity
        .fields()
        .zip(stated)
        .enumerate()
        .filter(|(_, (field, _))| {
            field.attribute().is_none_or(|attribute| {
                !(attribute.is_primary_key()
                    || attribute.read_only()
                    || attribute.framework_owned())
            })
        })
        .map(|(position, (_, value))| {
            let position = FieldPosition::new(position);
            Ok((position, judged(entity, position, value)?))
        })
        .collect()
}

/// The fields `stated` gives, each at its field's position, a field
/// stated twice holding its later value.
fn by_field(
    entity: EntityMetadata<'_>,
    stated: Vec<(FieldPosition, Stated)>,
) -> Vec<Option<Stated>> {
    stated.into_iter().fold(
        (0..entity.field_count()).map(|_| None).collect(),
        |mut row, (field, value)| {
            row[field.index()] = Some(value);
            row
        },
    )
}

fn not_assignable(
    entity: EntityMetadata<'_>,
    attribute: AttributeMetadata<'_>,
    why: &str,
) -> Error {
    Error::new(
        ErrorKind::Usage,
        "write-attribute-not-assignable",
        format!(
            "the field {} of {} is {why}, so no write assigns it",
            attribute.name(),
            entity.identity(),
        ),
    )
}

/// The fields `payload` states, by position, in the order its author
/// stated them; a named payload's names are resolved by [`named`].
fn stated(
    entity: EntityMetadata<'_>,
    payload: AuthoredFields,
    assignable: impl Fn(AttributeMetadata<'_>) -> Result<(), Error>,
) -> Result<Vec<(FieldPosition, Stated)>, Error> {
    match payload {
        AuthoredFields::ByPosition(fields) => Ok(fields
            .into_iter()
            .map(|(field, value)| (field, Stated::Typed(value)))
            .collect()),
        AuthoredFields::ByName(fields) => named(entity, fields, assignable),
    }
}

/// Resolves each authored name to its field, judging every name before
/// any value: an undeclared field, a value object's among them, then one
/// the framework supplies, then what `assignable` refuses.
fn named(
    entity: EntityMetadata<'_>,
    fields: Vec<(String, WireInput)>,
    assignable: impl Fn(AttributeMetadata<'_>) -> Result<(), Error>,
) -> Result<Vec<(FieldPosition, Stated)>, Error> {
    fields
        .into_iter()
        .map(|(name, value)| {
            let position = entity.any_field_named(&name).ok_or_else(|| {
                Error::new(
                    ErrorKind::Usage,
                    "write-name-undeclared",
                    format!("{} has no field {name}", entity.identity()),
                )
            })?;
            let placed = shape(entity, position)
                .names(value)
                .map_err(|refusal| refused(entity, position, Ingress::Wire, &refusal))?;
            let Some(attribute) = entity.attribute_at(position) else {
                return Ok((position, Stated::Wire(placed)));
            };
            if attribute.framework_owned() {
                return Err(Error::new(
                    ErrorKind::Usage,
                    "framework-owned-member-assigned",
                    format!(
                        "the field {name} of {} is supplied by the framework, so no write states it",
                        entity.identity()
                    ),
                ));
            }
            assignable(attribute)?;
            Ok((position, Stated::Wire(placed)))
        })
        .collect()
}

fn shape(entity: EntityMetadata<'_>, field: FieldPosition) -> &FieldShape {
    #[expect(clippy::expect_used, reason = "only a row-owning entity is written")]
    let mapping = entity
        .mapping()
        .expect("a write addresses a row-owning entity");
    mapping.shape(field)
}

/// The managed value `field` stores for what its author stated, `None`
/// where they omitted it: a scalar attribute's as [`judged_scalar`] judges
/// it, and a value object's or a collection's as its shape does.
fn judged(
    entity: EntityMetadata<'_>,
    field: FieldPosition,
    stated: Option<Stated>,
) -> Result<FieldValue, Error> {
    let shape = shape(entity, field);
    if let (Some(attribute), FieldForm::Scalar(neutral_type)) =
        (entity.attribute_at(field), shape.form())
    {
        let (ingress, value) = match stated {
            None => (Ingress::Wire, Ok(Value::Null)),
            Some(Stated::Typed(Ok(FieldValue::Scalar(value)))) => (Ingress::Typed, Ok(value)),
            Some(Stated::Typed(Err(conversion))) => (Ingress::Typed, Err(conversion)),
            Some(Stated::Wire(PlacedInput::Value(value))) => (Ingress::Wire, Ok(value)),
            Some(other) => {
                let kind = RefusalKind::Inadmissible(*neutral_type, Inadmissible::TypeMismatch);
                return Err(refused(
                    entity,
                    field,
                    other.ingress(),
                    &Refusal::at_field(kind),
                ));
            }
        };
        return judged_scalar(entity, ingress, attribute, value).map(FieldValue::Scalar);
    }
    let (ingress, judged) = match stated {
        None => (Ingress::Wire, shape.omitted()),
        Some(Stated::Wire(input)) => (Ingress::Wire, shape.authored(input)),
        Some(Stated::Typed(Ok(value))) => (Ingress::Typed, shape.admitted(value)),
        Some(Stated::Typed(Err(conversion))) => {
            return Err(Error::new(
                ErrorKind::Usage,
                "field-value-unstorable",
                format!(
                    "the field {} of {} is given a value Parallax cannot store: {conversion}",
                    entity.field_at(field).name(),
                    entity.identity()
                ),
            ));
        }
    };
    judged.map_err(|refusal| refused(entity, field, ingress, &refusal))
}

/// The refusal of the value stated for `field` that `refusal` describes,
/// placed at the value's path below the field.
fn refused(
    entity: EntityMetadata<'_>,
    field: FieldPosition,
    ingress: Ingress,
    refusal: &Refusal,
) -> Error {
    let place = place(entity.field_at(field).name(), &refusal.path);
    let entity = entity.identity();
    let (code, message) = match &refusal.kind {
        RefusalKind::RequiredAttributeMissing => (
            "write-required-attribute-missing",
            format!("the field {place} of {entity} is required, so a write states a value for it"),
        ),
        RefusalKind::RequiredValueObjectMissing => (
            "write-required-value-object-missing",
            format!(
                "the value object {place} of {entity} is required, so a write states one for it"
            ),
        ),
        RefusalKind::ValueTypeMismatch => (
            "write-value-type-mismatch",
            format!(
                "the field {place} of {entity} holds value objects, and the value stated for it \
                 is of another kind"
            ),
        ),
        RefusalKind::NameUndeclared(name) => (
            "write-name-undeclared",
            format!("the value object {place} of {entity} has no field {name}"),
        ),
        RefusalKind::Inadmissible(neutral_type, inadmissible) => {
            let (code, stated) = inadmissible_value(ingress, *inadmissible);
            (
                code,
                format!(
                    "the field {place} of {entity} holds {neutral_type:?} values, and the value \
                     stated for it is {stated}"
                ),
            )
        }
    };
    Error::new(ErrorKind::Usage, code, message)
}

/// The code of a value no type of its field admits, by the surface it
/// arrived through, and what the value stated is.
fn inadmissible_value(
    ingress: Ingress,
    inadmissible: Inadmissible,
) -> (&'static str, &'static str) {
    match (ingress, inadmissible) {
        (Ingress::Typed, _) => ("field-value-unstorable", "not one"),
        (Ingress::Wire, Inadmissible::TypeMismatch) => {
            ("neutral-literal-type-mismatch", "of another type")
        }
        (Ingress::Wire, Inadmissible::OutOfSpace) => (
            "neutral-literal-out-of-space",
            "outside that type's value space",
        ),
    }
}

/// The managed value a scalar field stores for `value`: null only where
/// the field is nullable and not a key, which addresses its object
/// whatever its declared nullability, otherwise a member of its type's
/// value space, a float's zero positive.
fn judged_scalar(
    entity: EntityMetadata<'_>,
    ingress: Ingress,
    attribute: AttributeMetadata<'_>,
    value: Result<Value, ConversionError>,
) -> Result<Value, Error> {
    let refused = |code, why: &dyn std::fmt::Display| {
        Error::new(
            ErrorKind::Usage,
            code,
            format!(
                "the field {} of {} {why}",
                attribute.name(),
                entity.identity()
            ),
        )
    };
    let value = value.map_err(|conversion| {
        refused(
            "field-value-unstorable",
            &format_args!("is given a value Parallax cannot store: {conversion}"),
        )
    })?;
    if value == Value::Null {
        let admits_null = attribute.nullable() && !attribute.is_primary_key();
        return admits_null.then_some(Value::Null).ok_or_else(|| {
            refused(
                "write-required-attribute-missing",
                &"is required, so a write states a value for it",
            )
        });
    }
    let neutral_type = attribute.neutral_type();
    value.admitted_as(neutral_type).map_err(|inadmissible| {
        let (code, stated) = inadmissible_value(ingress, inadmissible);
        refused(
            code,
            &format_args!("holds {neutral_type:?} values, and the value stated for it is {stated}"),
        )
    })
}
