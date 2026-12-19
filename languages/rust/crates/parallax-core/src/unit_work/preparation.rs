//! Preparation: positioning the fields a write states by resolving their
//! names, then judging their values into the managed row it carries.

use crate::document_codec::FieldValue;
use crate::document_codec::{PositionedInput, Refusal, RefusalKind, place};
use crate::error::{Error, ErrorKind};
use crate::model::{
    AttributeMetadata, EntityMetadata, FieldForm, FieldMetadata, FieldPosition, FieldShape,
    Multiplicity,
};
use crate::object_key::ModelObjectKey;
use crate::row::{EntityRow, FieldSet};
use crate::temporal_read::is_endpoint;
use crate::value::{ConversionError, Value};
use crate::version::Version;
use crate::wire::{LiteralRefusal, ScalarInput, WireFieldInput, WireInputs};

use super::{AuthoredPayload, StatedKey};

/// One positioned field's input, not yet judged: a Typed field's value, or
/// why Parallax cannot store the value it was given, or Wire input with its
/// names resolved, which the field judges as core judges a serialized
/// value.
#[derive(Debug)]
enum AuthoredInput {
    Typed(Result<FieldValue, ConversionError>),
    Wire(PositionedInput),
}

impl AuthoredInput {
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
    payload: AuthoredPayload,
) -> Result<(EntityRow, FieldSet), Error> {
    let inputs = complete_inputs(entity, payload, |_| Ok(()))?;
    let opened = entity
        .fields()
        .zip(inputs)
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
                    initial.map(|version| AuthoredInput::Typed(Ok(FieldValue::Scalar(version))))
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
    payload: AuthoredPayload,
) -> Result<EntityRow, Error> {
    partial_inputs(entity, payload, |attribute| {
        if attribute.is_primary_key() {
            Err(not_assignable(entity, attribute, "its key"))
        } else if attribute.read_only() {
            Err(not_assignable(entity, attribute, "read-only"))
        } else {
            Ok(())
        }
    })?
    .into_iter()
    .map(|(field, input)| judged(entity, field, Some(input)).map(|value| (field, value)))
    .collect()
}

/// The key a stated target addresses its object by: the value its caller
/// states for the entity's one key field, judged as that field's value, so
/// that a null key or one of another type names no object.
pub(super) fn address(entity: EntityMetadata<'_>, key: StatedKey) -> Result<ModelObjectKey, Error> {
    let mut stated = Some(match key {
        StatedKey::Typed(value) => StatedScalar::Typed(value),
        StatedKey::Wire(value) => StatedScalar::Wire(ScalarInput::Value(value)),
    });
    ModelObjectKey::read(entity, |field| {
        let stated = stated
            .take()
            .unwrap_or(StatedScalar::Wire(ScalarInput::Value(Value::Null)));
        judged_scalar(entity, entity.field(field), stated)
    })
}

/// The complete writable state a replacement of the object `key` addresses
/// states, judged in field order once the payload's names are: every
/// writable field it omits is completed, a nullable one as null and a
/// required one refused. A framework-owned field, or a read-only one other
/// than the primary key, is no part of that state: a struct carries one,
/// which is passed over, while Wire input that names one is refused. A key
/// field the payload states, read-only or not, must be the one the write
/// addresses.
pub(super) fn replacement(
    entity: EntityMetadata<'_>,
    key: &ModelObjectKey,
    payload: AuthoredPayload,
) -> Result<EntityRow, Error> {
    let mut inputs = complete_inputs(entity, payload, |attribute| {
        if attribute.read_only() && !attribute.is_primary_key() {
            Err(not_assignable(entity, attribute, "read-only"))
        } else {
            Ok(())
        }
    })?;
    entity
        .key_fields()
        .zip(key.values())
        .try_for_each(|(field, addressed)| {
            let Some(input) = inputs[field.index()].take() else {
                return Ok(());
            };
            let restated = judged(entity, field, Some(input))?;
            (restated.scalar() == Some(addressed))
                .then_some(())
                .ok_or_else(|| {
                    not_assignable(entity, entity.field(field), "the key the write addresses")
                })
        })?;
    entity
        .fields()
        .zip(inputs)
        .enumerate()
        .filter(|(_, (field, _))| {
            field.in_writable_state()
                && field
                    .attribute()
                    .is_none_or(|attribute| !attribute.is_primary_key())
        })
        .map(|(position, (_, input))| {
            let position = FieldPosition::new(position);
            Ok((position, judged(entity, position, input)?))
        })
        .collect()
}

/// One slot for each field `entity` declares, in field order, holding what
/// `payload` states for it, or none where the payload omits it.
fn complete_inputs(
    entity: EntityMetadata<'_>,
    payload: AuthoredPayload,
    assignable: impl Fn(AttributeMetadata<'_>) -> Result<(), Error>,
) -> Result<Vec<Option<AuthoredInput>>, Error> {
    positioned(entity, payload, assignable).try_fold(
        (0..entity.field_count()).map(|_| None).collect(),
        |mut slots: Vec<Option<AuthoredInput>>, positioned| {
            let (field, input) = positioned?;
            slots[field.index()] = Some(input);
            Ok(slots)
        },
    )
}

/// The fields `payload` states, each at its position, in the order its
/// author stated them.
fn partial_inputs(
    entity: EntityMetadata<'_>,
    payload: AuthoredPayload,
    assignable: impl Fn(AttributeMetadata<'_>) -> Result<(), Error>,
) -> Result<Vec<(FieldPosition, AuthoredInput)>, Error> {
    positioned(entity, payload, assignable).collect()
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

/// The fields `payload` states, each at its position, in the order its
/// author stated them, which a collector gathers before any value is
/// judged: a Typed payload's fields are positioned already, and a Wire
/// payload's names resolve as [`named`] resolves them.
fn positioned(
    entity: EntityMetadata<'_>,
    payload: AuthoredPayload,
    assignable: impl Fn(AttributeMetadata<'_>) -> Result<(), Error>,
) -> impl Iterator<Item = Result<(FieldPosition, AuthoredInput), Error>> {
    let (typed, wire) = match payload {
        AuthoredPayload::Typed(fields) => (fields, WireInputs::default()),
        AuthoredPayload::Wire(fields) => (Vec::new(), fields),
    };
    let typed = typed
        .into_iter()
        .map(|(field, value)| Ok((field, AuthoredInput::Typed(value))));
    let wire = wire.into_fields().map(move |(name, input)| {
        named(entity, &name, input, &assignable)
            .map(|(field, input)| (field, AuthoredInput::Wire(input)))
    });
    typed.chain(wire)
}

/// The field an authored name resolves to, with its input's nested names
/// resolved, refusing an undeclared field, a value object's among them,
/// then one the framework supplies, then what `assignable` refuses.
fn named(
    entity: EntityMetadata<'_>,
    name: &str,
    input: WireFieldInput,
    assignable: impl Fn(AttributeMetadata<'_>) -> Result<(), Error>,
) -> Result<(FieldPosition, PositionedInput), Error> {
    let position = entity.any_field_named(name).ok_or_else(|| {
        Error::new(
            ErrorKind::Usage,
            "write-name-undeclared",
            format!("{} has no field {name}", entity.identity()),
        )
    })?;
    let positioned = shape(entity, position)
        .positioned(input)
        .map_err(|refusal| refused(entity, position, Ingress::Wire, &refusal))?;
    let Some(attribute) = entity.attribute_at(position) else {
        return Ok((position, positioned));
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
    Ok((position, positioned))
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
    input: Option<AuthoredInput>,
) -> Result<FieldValue, Error> {
    let shape = shape(entity, field);
    if let (Some(attribute), FieldForm::Scalar(neutral_type)) =
        (entity.attribute_at(field), shape.form())
    {
        let stated = match input {
            None => StatedScalar::Wire(ScalarInput::Value(Value::Null)),
            Some(AuthoredInput::Typed(Ok(FieldValue::Scalar(value)))) => {
                StatedScalar::Typed(Ok(value))
            }
            Some(AuthoredInput::Typed(Err(conversion))) => StatedScalar::Typed(Err(conversion)),
            Some(AuthoredInput::Wire(PositionedInput::Scalar(input))) => StatedScalar::Wire(input),
            Some(other) => {
                let kind = RefusalKind::Inadmissible(*neutral_type, LiteralRefusal::TypeMismatch);
                return Err(refused(
                    entity,
                    field,
                    other.ingress(),
                    &Refusal::at_field(kind),
                ));
            }
        };
        return judged_scalar(entity, attribute, stated).map(FieldValue::Scalar);
    }
    let (ingress, judged) = match input {
        None => (Ingress::Wire, shape.omitted()),
        Some(AuthoredInput::Wire(input)) => (Ingress::Wire, shape.authored(input)),
        Some(AuthoredInput::Typed(Ok(value))) => (Ingress::Typed, shape.admitted(value)),
        Some(AuthoredInput::Typed(Err(conversion))) => {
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
        RefusalKind::Inadmissible(neutral_type, refusal) => {
            let (code, stated) = inadmissible_value(ingress, *refusal);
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

/// The code of a value its field's type does not admit, by the surface it
/// arrived through, and what the value stated is.
fn inadmissible_value(ingress: Ingress, refusal: LiteralRefusal) -> (&'static str, &'static str) {
    let stated = match refusal {
        LiteralRefusal::TypeMismatch => "of another type",
        LiteralRefusal::OutOfSpace => "outside that type's value space",
        LiteralRefusal::Noncanonical => "a noncanonical spelling of one",
    };
    match ingress {
        Ingress::Typed => ("field-value-unstorable", "not one"),
        Ingress::Wire => (refusal.code(), stated),
    }
}

/// A scalar field's value as its author stated it: a Typed field's, or why
/// Parallax cannot store the value it was given, or Wire input, which the
/// field judges as core judges a serialized value.
enum StatedScalar {
    Typed(Result<Value, ConversionError>),
    Wire(ScalarInput),
}

/// The managed value a scalar field stores for what its author stated:
/// null only where the field is nullable and not a key, which addresses
/// its object whatever its declared nullability, otherwise a member of its
/// type's value space, a float's zero positive.
fn judged_scalar(
    entity: EntityMetadata<'_>,
    attribute: AttributeMetadata<'_>,
    stated: StatedScalar,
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
    let (ingress, input) = match stated {
        StatedScalar::Typed(value) => (
            Ingress::Typed,
            ScalarInput::Value(value.map_err(|conversion| {
                refused(
                    "field-value-unstorable",
                    &format_args!("is given a value Parallax cannot store: {conversion}"),
                )
            })?),
        ),
        StatedScalar::Wire(input) => (Ingress::Wire, input),
    };
    if matches!(input, ScalarInput::Value(Value::Null)) {
        let admits_null = attribute.nullable() && !attribute.is_primary_key();
        return admits_null.then_some(Value::Null).ok_or_else(|| {
            refused(
                "write-required-attribute-missing",
                &"is required, so a write states a value for it",
            )
        });
    }
    let neutral_type = attribute.neutral_type();
    input.admitted_as(neutral_type).map_err(|refusal| {
        let (code, stated) = inadmissible_value(ingress, refusal);
        refused(
            code,
            &format_args!("holds {neutral_type:?} values, and the value stated for it is {stated}"),
        )
    })
}
