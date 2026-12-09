//! Preparation: judging the members a write states into the managed row it
//! carries, names before values.

use crate::error::{Error, ErrorKind};
use crate::model::{AttributeMetadata, EntityMetadata, MemberPosition};
use crate::value::{EntityRow, Value};
use crate::value_types::ConversionError;
use crate::version::Version;

use super::Payload;

/// A member's stated value, or why Parallax cannot store the value it was
/// given.
type Stated = Result<Value, ConversionError>;

/// The complete row an insertion opens: every member judged in declaration
/// order, a nullable one Wire input omits stated empty, and an explicit
/// version opened at its initial version.
pub(super) fn opening(entity: EntityMetadata<'_>, payload: Payload) -> Result<EntityRow, Error> {
    let members = entity.attributes().count();
    let stated = stated(entity, payload, |_| Ok(()))?.into_iter().fold(
        (0..members).map(|_| None).collect::<Vec<_>>(),
        |mut row, (member, value)| {
            row[member.index()] = Some(value);
            row
        },
    );
    entity
        .attributes()
        .zip(stated)
        .map(|(attribute, value)| {
            let value = if attribute.optimistic_locking() {
                Version::INITIAL.value(attribute.neutral_type()).map(Ok)
            } else {
                value
            };
            judged(entity, attribute, value.unwrap_or(Ok(Value::Null))).map(Some)
        })
        .collect()
}

/// The members an amendment assigns, each judged in the order its author
/// stated it, with every other member absent.
pub(super) fn assignments(
    entity: EntityMetadata<'_>,
    payload: Payload,
) -> Result<EntityRow, Error> {
    stated(entity, payload, |attribute| {
        if attribute.is_primary_key() || attribute.read_only() {
            Err(Error::new(
                ErrorKind::Usage,
                "member-not-assignable",
                format!(
                    "the member {} of {} is {}, so no amendment assigns it",
                    attribute.name(),
                    entity.identity(),
                    if attribute.is_primary_key() {
                        "its key"
                    } else {
                        "read-only"
                    }
                ),
            ))
        } else {
            Ok(())
        }
    })?
    .into_iter()
    .try_fold(
        EntityRow::absent(entity.attributes().count()),
        |row, (member, value)| {
            judged(entity, entity.member(member), value).map(|value| row.with(member, value))
        },
    )
}

/// The members `payload` states, by position, in the order its author
/// stated them; a named payload's names are resolved by [`named`].
fn stated(
    entity: EntityMetadata<'_>,
    payload: Payload,
    assignable: impl Fn(AttributeMetadata<'_>) -> Result<(), Error>,
) -> Result<Vec<(MemberPosition, Stated)>, Error> {
    match payload {
        Payload::Positioned(members) => Ok(members),
        Payload::Named(members) => named(entity, members, assignable),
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
            let position = entity
                .attributes()
                .position(|attribute| attribute.name() == name)
                .ok_or_else(|| {
                    Error::new(
                        ErrorKind::Usage,
                        "member-not-in-entity",
                        format!("{} has no member {name}", entity.identity()),
                    )
                })?;
            let attribute = entity.member(MemberPosition::new(position));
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
            Ok((MemberPosition::new(position), Ok(value)))
        })
        .collect()
}

/// The managed value a member stores for `value`: null only where the
/// member is nullable and not a key, which addresses its object whatever its
/// declared nullability, otherwise a member of its type's value space, a
/// float's zero positive.
fn judged(
    entity: EntityMetadata<'_>,
    attribute: AttributeMetadata<'_>,
    value: Stated,
) -> Result<Value, Error> {
    let value = value.map_err(|refused| {
        Error::new(
            ErrorKind::Usage,
            "member-value-invalid",
            format!(
                "the member {} of {} is given a value Parallax cannot store: {refused}",
                attribute.name(),
                entity.identity()
            ),
        )
    })?;
    if value == Value::Null {
        let admits_null = attribute.nullable() && !attribute.is_primary_key();
        return admits_null.then_some(Value::Null).ok_or_else(|| {
            Error::new(
                ErrorKind::Usage,
                "write-required-attribute-missing",
                format!(
                    "the member {} of {} is required, so a write states a value for it",
                    attribute.name(),
                    entity.identity()
                ),
            )
        });
    }
    let neutral_type = attribute.neutral_type();
    value
        .admitted_as(neutral_type)
        .ok_or_else(|| {
            Error::new(
                ErrorKind::Usage,
                "member-value-invalid",
                format!(
                    "the member {} of {} holds {neutral_type:?} values, and the value stated for it is not one",
                    attribute.name(),
                    entity.identity()
                ),
            )
        })
}
