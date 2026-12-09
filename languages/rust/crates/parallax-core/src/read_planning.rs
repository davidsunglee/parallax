//! Read planning: an object query lowered to the shape a read's statement
//! takes and the values it binds.

use crate::error::{Error, ErrorKind};
use crate::model::{DomainModel, EntityIdentity, EntityMetadata, MemberPosition};
use crate::port::Bind;
use crate::supported::plain;
use crate::value::Value;

/// Which rows a read selects.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum Filter {
    All,
    /// The rows whose member equals one bound value.
    Equals(MemberPosition),
    /// The rows whose member equals one of a bound array's values.
    In(MemberPosition),
}

/// An object query over one entity, lowered.
#[derive(Debug, Clone, PartialEq)]
pub struct ReadPlan {
    entity: crate::model::EntityId,
    filter: Filter,
    operand: Option<Bind>,
}

/// The query a reader states, before it is lowered against a model.
#[derive(Debug, Clone, PartialEq)]
pub enum ObjectQuery {
    /// Every row of the entity.
    All,
    /// The rows whose member of this name equals the value.
    Equals(String, Value),
    /// The rows whose member of this name equals one of the values.
    In(String, Vec<Value>),
}

impl ReadPlan {
    /// The plan of `query` over `entity`.
    ///
    /// # Errors
    ///
    /// A [`ErrorKind::Usage`] error when the entity is not one this read
    /// path can deliver yet, the query names a member it lacks, compares
    /// with a float that is not finite, or compares with an empty list.
    pub fn new(entity: EntityMetadata<'_>, query: ObjectQuery) -> Result<Self, Error> {
        plain(entity)?;
        let member = |name: &str| {
            entity
                .attributes()
                .position(|attribute| attribute.name() == name)
                .map(MemberPosition::new)
                .ok_or_else(|| {
                    Error::new(
                        ErrorKind::Usage,
                        "path-unknown-member",
                        format!("{} has no member {name}", entity.identity()),
                    )
                })
        };
        let invalid = |name: &str, why: &str| {
            Error::new(
                ErrorKind::Usage,
                "operand-invalid",
                format!("{name} is compared with {why}"),
            )
        };
        let not_finite = |name: &str| invalid(name, "a float that is not finite");
        let (filter, operand) = match query {
            ObjectQuery::All => (Filter::All, None),
            ObjectQuery::Equals(name, value) => {
                let member = member(&name)?;
                let value = value.admitted().ok_or_else(|| not_finite(&name))?;
                (Filter::Equals(member), Some(Bind::Scalar(value)))
            }
            ObjectQuery::In(name, values) => {
                let member = member(&name)?;
                if values.is_empty() {
                    return Err(invalid(&name, "an empty list"));
                }
                let values = values
                    .into_iter()
                    .map(|value| value.admitted().ok_or_else(|| not_finite(&name)))
                    .collect::<Result<_, _>>()?;
                let element = entity.member(member).neutral_type();
                (Filter::In(member), Some(Bind::Array(element, values)))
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

    pub(crate) fn operand(&self) -> Option<&Bind> {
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
