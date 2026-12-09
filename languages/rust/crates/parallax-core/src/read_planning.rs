//! Read planning: an object query lowered to the shape a read's statement
//! takes and the values it binds.

use crate::error::{Error, ErrorKind};
use crate::model::{
    DomainModel, EntityIdentity, EntityMetadata, MemberPosition, Multiplicity, StorageLayout,
    Temporality,
};
use crate::neutral_type::NeutralType;
use crate::sql::Filter;
use crate::value::Value;

/// An object query over one entity, lowered.
#[derive(Debug, Clone, PartialEq)]
pub struct ReadPlan {
    entity: crate::model::EntityId,
    filter: Filter,
    operand: Option<Value>,
}

/// The query a reader states, before it is lowered against a model.
#[derive(Debug, Clone, PartialEq)]
pub enum ObjectQuery {
    /// Every row of the entity.
    All,
    /// The rows whose member of this name equals the value.
    Equals(String, Value),
}

impl ReadPlan {
    /// The plan of `query` over `entity`.
    ///
    /// # Errors
    ///
    /// A [`ErrorKind::Usage`] error when the entity is not one this read
    /// path can deliver yet, the query names a member it lacks, or it
    /// compares with a float that is not finite.
    pub fn new(entity: EntityMetadata<'_>, query: ObjectQuery) -> Result<Self, Error> {
        readable(entity)?;
        let (filter, operand) = match query {
            ObjectQuery::All => (Filter::All, None),
            ObjectQuery::Equals(name, value) => {
                let member = entity
                    .attributes()
                    .position(|attribute| attribute.name() == name)
                    .ok_or_else(|| {
                        Error::new(
                            ErrorKind::Usage,
                            "member-not-in-entity",
                            format!("{} has no member {name}", entity.identity()),
                        )
                    })?;
                let value = value.admitted().ok_or_else(|| {
                    Error::new(
                        ErrorKind::Usage,
                        "operand-invalid",
                        format!("{name} is compared with a float that is not finite"),
                    )
                })?;
                (Filter::Equals(MemberPosition::new(member)), Some(value))
            }
        };
        Ok(Self {
            entity: entity.id(),
            filter,
            operand,
        })
    }

    pub(crate) fn entity(&self) -> crate::model::EntityId {
        self.entity
    }

    pub(crate) fn filter(&self) -> Filter {
        self.filter
    }

    pub(crate) fn operand(&self) -> Option<&Value> {
        self.operand.as_ref()
    }
}

/// The entity a canonical name such as `sales.Order` names, which the model
/// must hold.
///
/// # Errors
///
/// A [`ErrorKind::Usage`] error when the model holds no such entity.
pub fn entity_named<'m>(model: &'m DomainModel, name: &str) -> Result<EntityMetadata<'m>, Error> {
    let identity = match name.rsplit_once('.') {
        Some((namespace, local)) => {
            EntityIdentity::from_strings(Some(namespace.to_owned()), local.to_owned())
        }
        None => EntityIdentity::from_strings(None, name.to_owned()),
    };
    model.entity(&identity).ok_or_else(|| {
        Error::new(
            ErrorKind::Usage,
            "entity-not-in-model",
            format!("the model holds no entity {name}"),
        )
    })
}

/// Whether a read carries the member's values: one value of a scalar type
/// the port's cells hold.
fn carried(neutral_type: NeutralType, multiplicity: Multiplicity) -> bool {
    multiplicity == Multiplicity::One
        && matches!(
            neutral_type,
            NeutralType::Boolean
                | NeutralType::Int32
                | NeutralType::Int64
                | NeutralType::Float32
                | NeutralType::Float64
                | NeutralType::String
        )
}

/// Refuses an entity whose rows are more than one plain table's columns of
/// carried values: a family member, a temporal or versioned entity, or one
/// with value objects or a document storage policy.
fn readable(entity: EntityMetadata<'_>) -> Result<(), Error> {
    let plain = entity.inheritance().is_none()
        && entity.temporality() == Temporality::Nontemporal
        && entity.version().is_none()
        && entity.value_objects().next().is_none()
        && *entity.storage() == StorageLayout::Columns
        && entity
            .attributes()
            .all(|attribute| carried(attribute.neutral_type(), attribute.multiplicity()));
    plain.then_some(()).ok_or_else(|| {
        Error::new(
            ErrorKind::Usage,
            "entity-shape-unsupported",
            format!(
                "{} is not a plain entity of scalar members, which is all a read delivers yet",
                entity.identity()
            ),
        )
    })
}
