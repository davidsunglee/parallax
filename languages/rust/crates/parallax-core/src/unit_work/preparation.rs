//! Preparation: judging the members a write states into the managed row it
//! carries, names before values.

use crate::error::{Error, ErrorKind};
use crate::model::{AttributeMetadata, EntityMetadata, MemberPosition};
use crate::temporal_read::is_endpoint;
use crate::value::{EntityRow, Inadmissible, MemberMask, ObjectKey, Value};
use crate::value_types::ConversionError;
use crate::version::Version;

use super::{AuthoredMembers, StatedKey};

/// A member's stated value, or why Parallax cannot store the value it was
/// given.
type Stated = Result<Value, ConversionError>;

/// The surface a payload arrived through, which decides how a value no
/// member admits is refused: a Typed field's in the binding's own words, and
/// a Wire value as core refuses a serialized one.
#[derive(Debug, Clone, Copy)]
enum Ingress {
    Typed,
    Wire,
}

impl Ingress {
    fn of(payload: &AuthoredMembers) -> Self {
        match payload {
            AuthoredMembers::ByPosition(_) => Self::Typed,
            AuthoredMembers::ByName(_) => Self::Wire,
        }
    }
}

/// The complete row an insertion opens, and the members beside its key
/// that its statement writes. Every member is judged in declaration order,
/// a nullable one Wire input omits stated empty, and an explicit version
/// opened at its initial version; the statement writes every member but
/// one the input omits and the framework does not supply. A key the input
/// omits whose key sequence allocates it is absent, since a key is supplied
/// or omitted by whether its member was stated and never by its value. An
/// As-Of Axis endpoint is no part of the row: the milestone the insertion
/// opens holds it once planning stamps it.
pub(super) fn opening(
    entity: EntityMetadata<'_>,
    payload: AuthoredMembers,
) -> Result<(EntityRow, MemberMask), Error> {
    let ingress = Ingress::of(&payload);
    let stated = by_member(entity, stated(entity, payload, |_| Ok(()))?);
    let opened = entity
        .attributes()
        .zip(stated)
        .enumerate()
        .filter(|(position, (attribute, value))| {
            (value.is_some() || attribute.key_sequence().is_none())
                && !is_endpoint(entity, MemberPosition::new(*position))
        })
        .map(|(position, (attribute, value))| {
            let value = if attribute.optimistic_locking() {
                Version::INITIAL.value(attribute.neutral_type()).map(Ok)
            } else {
                value
            };
            let writes =
                (value.is_some() || attribute.framework_owned()) && !attribute.is_primary_key();
            let value = judged(entity, ingress, attribute, value.unwrap_or(Ok(Value::Null)))?;
            Ok((MemberPosition::new(position), value, writes))
        })
        .collect::<Result<Vec<_>, Error>>()?;
    let written = opened
        .iter()
        .filter(|(_, _, writes)| *writes)
        .map(|(member, _, _)| *member)
        .collect();
    let row = opened
        .into_iter()
        .map(|(member, value, _)| (member, value))
        .collect();
    Ok((row, written))
}

/// The members an amendment assigns, each judged in the order its author
/// stated it, with every other member absent.
pub(super) fn assignments(
    entity: EntityMetadata<'_>,
    payload: AuthoredMembers,
) -> Result<EntityRow, Error> {
    let ingress = Ingress::of(&payload);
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
    .map(|(member, value)| {
        judged(entity, ingress, entity.member(member), value).map(|value| (member, value))
    })
    .collect()
}

/// The key a stated target addresses its object by: the value its caller
/// states for the entity's one key member, judged as that member's value, so
/// that a null key or one of another type names no object.
pub(super) fn address(entity: EntityMetadata<'_>, key: StatedKey) -> Result<ObjectKey, Error> {
    let (ingress, value) = match key {
        StatedKey::Typed(value) => (Ingress::Typed, value),
        StatedKey::Wire(value) => (Ingress::Wire, Ok(value)),
    };
    let mut value = Some(value);
    ObjectKey::read(entity, |member| {
        let stated = value.take().unwrap_or(Ok(Value::Null));
        judged(entity, ingress, entity.member(member), stated)
    })
}

/// The complete writable state a replacement of the object `key` addresses
/// states, judged in member order once the payload's names are: every
/// writable member it omits is completed, a nullable one as null and a
/// required one refused. A framework-owned or read-only member is no part of
/// that state: a struct carries one, which is passed over, while Wire input
/// that names one is refused. A key member the payload states must be the
/// one the write addresses.
pub(super) fn replacement(
    entity: EntityMetadata<'_>,
    key: &ObjectKey,
    payload: AuthoredMembers,
) -> Result<EntityRow, Error> {
    let ingress = Ingress::of(&payload);
    let stated = by_member(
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
        .key_members()
        .zip(key.values())
        .try_for_each(|(member, addressed)| {
            let Some(value) = stated[member.index()].clone() else {
                return Ok(());
            };
            let attribute = entity.member(member);
            let restated = judged(entity, ingress, attribute, value)?;
            (restated == *addressed)
                .then_some(())
                .ok_or_else(|| not_assignable(entity, attribute, "the key the write addresses"))
        })?;
    entity
        .attributes()
        .zip(stated)
        .enumerate()
        .filter(|(_, (attribute, _))| {
            !(attribute.is_primary_key() || attribute.read_only() || attribute.framework_owned())
        })
        .map(|(position, (attribute, value))| {
            let value = judged(entity, ingress, attribute, value.unwrap_or(Ok(Value::Null)))?;
            Ok((MemberPosition::new(position), value))
        })
        .collect()
}

/// The members `stated` gives, each at its member's position, a member
/// stated twice holding its later value.
fn by_member(
    entity: EntityMetadata<'_>,
    stated: Vec<(MemberPosition, Stated)>,
) -> Vec<Option<Stated>> {
    stated.into_iter().fold(
        (0..entity.attributes().count()).map(|_| None).collect(),
        |mut row, (member, value)| {
            row[member.index()] = Some(value);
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
            "the member {} of {} is {why}, so no write assigns it",
            attribute.name(),
            entity.identity(),
        ),
    )
}

/// The members `payload` states, by position, in the order its author
/// stated them; a named payload's names are resolved by [`named`].
fn stated(
    entity: EntityMetadata<'_>,
    payload: AuthoredMembers,
    assignable: impl Fn(AttributeMetadata<'_>) -> Result<(), Error>,
) -> Result<Vec<(MemberPosition, Stated)>, Error> {
    match payload {
        AuthoredMembers::ByPosition(members) => Ok(members),
        AuthoredMembers::ByName(members) => named(entity, members, assignable),
    }
}

/// Resolves each authored name to its member, judging every name before
/// any value: an undeclared member, then one the framework supplies, then
/// what `assignable` refuses.
fn named(
    entity: EntityMetadata<'_>,
    members: Vec<(String, Value)>,
    assignable: impl Fn(AttributeMetadata<'_>) -> Result<(), Error>,
) -> Result<Vec<(MemberPosition, Stated)>, Error> {
    members
        .into_iter()
        .map(|(name, value)| {
            let position = entity.member_named(&name).ok_or_else(|| {
                Error::new(
                    ErrorKind::Usage,
                    "write-name-undeclared",
                    format!("{} has no member {name}", entity.identity()),
                )
            })?;
            let attribute = entity.member(position);
            if attribute.framework_owned() {
                return Err(Error::new(
                    ErrorKind::Usage,
                    "framework-owned-member-assigned",
                    format!(
                        "the member {name} of {} is supplied by the framework, so no write states it",
                        entity.identity()
                    ),
                ));
            }
            assignable(attribute)?;
            Ok((position, Ok(value)))
        })
        .collect()
}

/// The managed value a member stores for `value`: null only where the
/// member is nullable and not a key, which addresses its object whatever its
/// declared nullability, otherwise a member of its type's value space, a
/// float's zero positive.
fn judged(
    entity: EntityMetadata<'_>,
    ingress: Ingress,
    attribute: AttributeMetadata<'_>,
    value: Stated,
) -> Result<Value, Error> {
    let refused = |code, why: &dyn std::fmt::Display| {
        Error::new(
            ErrorKind::Usage,
            code,
            format!(
                "the member {} of {} {why}",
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
        let (code, stated) = match (ingress, inadmissible) {
            (Ingress::Typed, _) => ("field-value-unstorable", "not one"),
            (Ingress::Wire, Inadmissible::TypeMismatch) => {
                ("neutral-literal-type-mismatch", "of another type")
            }
            (Ingress::Wire, Inadmissible::OutOfSpace) => (
                "neutral-literal-out-of-space",
                "outside that type's value space",
            ),
        };
        refused(
            code,
            &format_args!("holds {neutral_type:?} values, and the value stated for it is {stated}"),
        )
    })
}
