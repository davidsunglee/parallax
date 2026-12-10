//! Read planning: an object query resolved against the model into the shape
//! a read's statement takes and the values it binds.

use crate::error::{Error, ErrorKind};
use crate::model::{DomainModel, EntityId, EntityMetadata, Spelled};
use crate::object_query::ObjectQuery;
use crate::port::Bind;
use crate::predicate::PredicateShape;
use crate::supported::plain;

/// An object query over one entity, resolved: what its statement's text
/// depends on, and the values it binds apart from it.
#[derive(Debug, Clone, PartialEq)]
pub struct ReadPlan {
    entity: EntityId,
    select: PredicateShape,
    operands: Vec<Bind>,
}

impl ReadPlan {
    /// The plan of `query` over `entity`.
    ///
    /// # Errors
    ///
    /// A [`ErrorKind::Usage`] error when the entity is not one this read
    /// path can deliver yet, or the query's paths or operands are not ones
    /// the entity's members admit.
    pub fn new(entity: EntityMetadata<'_>, query: ObjectQuery) -> Result<Self, Error> {
        plain(entity)?;
        let resolved = query.predicate.resolve(entity)?;
        Ok(Self {
            entity: entity.id(),
            select: resolved.shape,
            operands: resolved.binds,
        })
    }

    pub(crate) fn entity(&self) -> EntityId {
        self.entity
    }

    pub(crate) fn select(&self) -> PredicateShape {
        self.select
    }

    /// The statement's binds, in its shape's bind order.
    pub(crate) fn operands(&self) -> &[Bind] {
        &self.operands
    }
}

/// The entity a query's target spells, bare or canonical, which the model
/// must hold.
///
/// # Errors
///
/// A [`ErrorKind::Usage`] error when the model holds no such entity, or a
/// bare spelling names entities of several namespaces.
pub fn entity_named<'m>(model: &'m DomainModel, name: &str) -> Result<EntityMetadata<'m>, Error> {
    match model.entity_spelled(name) {
        Spelled::One(entity) => Ok(entity),
        Spelled::Ambiguous => Err(Error::new(
            ErrorKind::Usage,
            "reference-ambiguous-entity-name",
            format!("{name} names entities of several namespaces"),
        )),
        Spelled::Unknown => Err(Error::new(
            ErrorKind::Usage,
            "entity-not-in-model",
            format!("the model holds no entity {name}"),
        )),
    }
}

#[cfg(test)]
mod tests;
