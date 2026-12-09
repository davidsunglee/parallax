//! Read delivery: a planned read run on a connection, its lock resolved from
//! the entity's version source and the read's origin, and its cells read back
//! as each member's declared type.

use std::sync::Arc;

use crate::concurrency::read_lock;
use crate::error::{Error, ErrorKind};
use crate::execution::Runtime;
use crate::model::{DomainModel, EntityId, EntityMetadata, MemberPosition};
use crate::port::{Bind, PortConnection, PortError, ResultSet, ResultSetRow, Statement};
use crate::provenance::Origin;
use crate::read_planning::ReadPlan;
use crate::sql::{StatementShape, StatementTemplate};
use crate::value::{EntityRow, Value};
use crate::value_types::ConversionError;

/// The rows a read fetched, and the template that says where each member's
/// cell is.
pub struct Fetched {
    model: DomainModel,
    entity: EntityId,
    template: Arc<StatementTemplate>,
    rows: Box<dyn ResultSet>,
}

impl Fetched {
    /// The entity the rows are of.
    #[must_use]
    pub fn entity(&self) -> EntityId {
        self.entity
    }

    /// How many rows the read fetched.
    #[must_use]
    pub fn rows(&self) -> usize {
        self.rows.len()
    }

    /// The members of the row at `index`, in member order.
    #[must_use]
    pub fn members(&self, index: usize) -> MemberCells<'_> {
        MemberCells {
            row: self.rows.row(index),
            entity: self.model.entity_by_id(self.entity),
            cells: self.template.member_cells(),
            next: 0,
        }
    }

    /// The row at `index` with every member present.
    ///
    /// # Errors
    ///
    /// An [`ErrorKind::InvalidData`] error when a stored value is not one
    /// its member admits.
    pub fn entity_row(&self, index: usize) -> Result<EntityRow, Error> {
        let mut members = self.members(index);
        (0..self.template.member_cells().len())
            .map(|_| members.next_value().map(Some))
            .collect()
    }
}

/// One fetched row's members, read in member order.
pub struct MemberCells<'f> {
    row: &'f dyn ResultSetRow,
    entity: EntityMetadata<'f>,
    /// Each member's cell, in member order.
    cells: &'f [usize],
    next: usize,
}

impl MemberCells<'_> {
    /// The next member's value, read as its declared type.
    ///
    /// # Errors
    ///
    /// An [`ErrorKind::InvalidData`] error when the stored value is not one
    /// the member admits, such as a null in a member that is not nullable,
    /// a float that is not finite, or a numeric wider than its declaration.
    pub fn next_value(&mut self) -> Result<Value, Error> {
        let member = self.entity.member(MemberPosition::new(self.next));
        let cell = self.cells[self.next];
        self.next += 1;
        let value = self
            .row
            .value(cell, member.neutral_type())
            .map_err(|error| Error::from(PortError::Cell(error)))?;
        match value {
            Value::Null if member.nullable() => Ok(Value::Null),
            Value::Null => Err(self.invalid("a null")),
            value => value
                .admitted_as(member.neutral_type())
                .ok_or_else(|| self.invalid("a value outside its declared type")),
        }
    }

    /// The next member's value, decoded by `decode`, which answers
    /// `Err(None)` for a value of another type and the conversion's failure
    /// for a value its type cannot hold.
    ///
    /// # Errors
    ///
    /// An [`ErrorKind::InvalidData`] error when the stored value is not one
    /// the member or `decode` admits, and an [`ErrorKind::Usage`] error when
    /// `decode`'s type cannot hold the member's value.
    pub fn next_decoded<T>(
        &mut self,
        decode: impl FnOnce(Value) -> Result<T, Option<ConversionError>>,
    ) -> Result<T, Error> {
        let value = self.next_value()?;
        decode(value).map_err(|failure| match failure {
            None => self.invalid("a value of another type"),
            Some(failure) => Error::new(
                ErrorKind::Usage,
                "field-value-out-of-range",
                format!(
                    "the member {} holds a value its field's type cannot hold: {failure}",
                    self.last_name()
                ),
            ),
        })
    }

    /// The name of the member last read.
    fn last_name(&self) -> &str {
        self.next.checked_sub(1).map_or("", |member| {
            self.entity.member(MemberPosition::new(member)).name()
        })
    }

    /// The refusal of the member last read, which held `stored`.
    fn invalid(&self, stored: &str) -> Error {
        let name = self.last_name();
        Error::new(
            ErrorKind::InvalidData,
            "stored-value-invalid",
            format!("the member {name} holds {stored}, which it does not admit"),
        )
    }
}

impl Runtime {
    /// Runs `plan` on `connection`, locking as `origin` and the entity's
    /// version source require.
    ///
    /// # Errors
    ///
    /// When the statement fails.
    pub async fn read(
        &self,
        connection: &dyn PortConnection,
        plan: &ReadPlan,
        origin: Origin,
    ) -> Result<Fetched, Error> {
        let model = self.model();
        let shape = StatementShape::Read {
            entity: plan.entity(),
            filter: plan.filter(),
            lock: read_lock(
                matches!(origin, Origin::TxnAttempt(_)),
                model.entity_by_id(plan.entity()),
            ),
        };
        let template = self.statements().template(&shape, model, self.binding());
        let binds = plan
            .operand()
            .cloned()
            .map(Bind::Scalar)
            .into_iter()
            .collect();
        let statement = Statement::new(Arc::clone(template.sql()), binds);
        let rows = connection.execute_rows(&statement).await?;
        Ok(Fetched {
            model: model.clone(),
            entity: plan.entity(),
            template,
            rows,
        })
    }
}

#[cfg(test)]
mod tests;
