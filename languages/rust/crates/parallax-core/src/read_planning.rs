//! Read planning: an object query resolved against the model into the shape
//! a read's statement takes and the values it binds.

use std::num::NonZeroU64;
use std::sync::Arc;

use crate::error::{Error, ErrorKind};
use crate::model::{DomainModel, EntityId, EntityMetadata, Spelled};
use crate::object_query::{ObjectQuery, OrderTerm, cap};
use crate::port::Bind;
use crate::predicate::PredicateShape;
use crate::supported::plain;
use crate::value::Value;

/// An object query over one entity, resolved: what its statement's text
/// depends on, and the values it binds apart from it.
#[derive(Debug, Clone, PartialEq)]
pub struct ReadPlan {
    entity: EntityId,
    select: PredicateShape,
    order: Arc<[OrderTerm]>,
    limit: Option<u64>,
    operands: Vec<Bind>,
}

impl ReadPlan {
    /// The plan of `query` over `entity`.
    ///
    /// The query is diagnosed before the entity's shape is judged, so a
    /// query the model refuses names its own rule whatever entity it reads.
    ///
    /// # Errors
    ///
    /// A [`ErrorKind::Usage`] error when the query's paths, operands or
    /// clauses are not ones the entity's members admit, or the entity is not
    /// one this read path can deliver yet.
    pub fn new(entity: EntityMetadata<'_>, query: ObjectQuery) -> Result<Self, Error> {
        let mut operands = Vec::new();
        let select = query.predicate.resolve(entity, &mut operands)?;
        let order = query
            .order_by
            .into_iter()
            .map(|key| key.resolve(entity))
            .collect::<Result<_, _>>()?;
        let limit = cap(query.limit)?;
        plain(entity)?;
        Ok(Self {
            entity: entity.id(),
            select,
            order,
            limit,
            operands,
        })
    }

    /// The plan reading at most `cap` roots, or its own cap where that is
    /// tighter.
    #[must_use]
    pub fn capped(self, cap: NonZeroU64) -> Self {
        let cap = cap.get();
        Self {
            limit: Some(self.limit.map_or(cap, |limit| limit.min(cap))),
            ..self
        }
    }

    pub(crate) fn entity(&self) -> EntityId {
        self.entity
    }

    pub(crate) fn select(&self) -> &PredicateShape {
        &self.select
    }

    pub(crate) fn order(&self) -> &Arc<[OrderTerm]> {
        &self.order
    }

    /// Whether the statement caps its roots, with a bind of its own.
    pub(crate) fn limited(&self) -> bool {
        self.limit.is_some()
    }

    /// The statement's binds, in its shape's bind order: the predicate's
    /// operands, then the cap.
    pub(crate) fn binds(&self) -> Vec<Bind> {
        self.operands
            .iter()
            .cloned()
            .chain(
                self.limit.map(|limit| {
                    Bind::Scalar(Value::Int64(i64::try_from(limit).unwrap_or(i64::MAX)))
                }),
            )
            .collect()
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
