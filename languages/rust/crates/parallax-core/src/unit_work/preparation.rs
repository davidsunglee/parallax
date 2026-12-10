//! Preparation: judging the members a write states into the managed row it
//! carries, names before values.

use crate::error::{Error, ErrorKind};
use crate::model::{AttributeMetadata, EntityMetadata, MemberPosition};
use crate::value::{EntityRow, Inadmissible, Value};
use crate::value_types::ConversionError;
use crate::version::Version;

use super::Payload;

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
    fn of(payload: &Payload) -> Self {
        match payload {
            Payload::Positioned(_) => Self::Typed,
            Payload::Named(_) => Self::Wire,
        }
    }
}

/// The complete row an insertion opens, and the members its statement
/// writes. Every member is judged in declaration order, a nullable one Wire
/// input omits stated empty, and an explicit version opened at its initial
/// version; the statement writes every member but one the input omits and
/// the framework does not supply.
pub(super) fn opening(
    entity: EntityMetadata<'_>,
    payload: Payload,
) -> Result<(EntityRow, EntityRow), Error> {
    let members = entity.attributes().count();
    let ingress = Ingress::of(&payload);
    let stated = stated(entity, payload, |_| Ok(()))?.into_iter().fold(
        (0..members).map(|_| None).collect::<Vec<_>>(),
        |mut row, (member, value)| {
            row[member.index()] = Some(value);
            row
        },
    );
    entity.attributes().zip(stated).enumerate().try_fold(
        (EntityRow::absent(members), EntityRow::absent(members)),
        |(opened, written), (position, (attribute, value))| {
            let member = MemberPosition::new(position);
            let value = if attribute.optimistic_locking() {
                Version::INITIAL.value(attribute.neutral_type()).map(Ok)
            } else {
                value
            };
            let writes = value.is_some() || attribute.framework_owned();
            let value = judged(entity, ingress, attribute, value.unwrap_or(Ok(Value::Null)))?;
            let written = if writes {
                written.with(member, value.clone())
            } else {
                written
            };
            Ok((opened.with(member, value), written))
        },
    )
}

/// The members an amendment assigns, each judged in the order its author
/// stated it, with every other member absent.
pub(super) fn assignments(
    entity: EntityMetadata<'_>,
    payload: Payload,
) -> Result<EntityRow, Error> {
    let ingress = Ingress::of(&payload);
    stated(entity, payload, |attribute| {
        if attribute.is_primary_key() || attribute.read_only() {
            Err(Error::new(
                ErrorKind::Usage,
                "write-attribute-not-assignable",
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
            judged(entity, ingress, entity.member(member), value)
                .map(|value| row.with(member, value))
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
