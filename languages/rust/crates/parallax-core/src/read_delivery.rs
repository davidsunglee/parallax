//! Read delivery: a planned read run on a connection, its lock resolved from
//! the entity's version source and the read's origin, and its cells read back
//! as each member's declared type.

use std::sync::Arc;

use crate::concurrency::read_lock;
use crate::error::{Error, ErrorKind};
use crate::execution::{Origin, Runtime};
use crate::model::{AttributeMetadata, EntityId, MemberPosition};
use crate::neutral_type::NeutralType;
use crate::port::{Bind, PortConnection, PortError, ResultSet, ResultSetRow, Statement};
use crate::read_planning::ReadPlan;
use crate::sql::StatementShape;
use crate::value::{EntityRow, Value};

/// Where one member's value is in a fetched row, and what it must be.
struct MemberCell {
    cell: usize,
    neutral_type: NeutralType,
    nullable: bool,
    name: Arc<str>,
}

impl MemberCell {
    fn of(cell: usize, attribute: AttributeMetadata<'_>) -> Self {
        Self {
            cell,
            neutral_type: attribute.neutral_type(),
            nullable: attribute.nullable(),
            name: attribute.name().into(),
        }
    }
}

/// The rows a read fetched, with each member's cell.
pub struct Fetched {
    entity: EntityId,
    rows: Box<dyn ResultSet>,
    members: Arc<[MemberCell]>,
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
            members: &self.members,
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
        (0..self.members.len())
            .map(|_| members.next_value().map(Some))
            .collect()
    }
}

/// One fetched row's members, read in member order.
pub struct MemberCells<'f> {
    row: &'f dyn ResultSetRow,
    members: &'f [MemberCell],
    next: usize,
}

impl MemberCells<'_> {
    /// The next member's value, read as its declared type.
    ///
    /// # Errors
    ///
    /// An [`ErrorKind::InvalidData`] error when the stored value is not one
    /// the member admits, such as a null in a member that is not nullable.
    pub fn next_value(&mut self) -> Result<Value, Error> {
        let member = &self.members[self.next];
        self.next += 1;
        let value = self
            .row
            .value(member.cell, member.neutral_type)
            .map_err(|error| Error::from(PortError::Cell(error)))?;
        if value == Value::Null && !member.nullable {
            return Err(self.invalid("a null"));
        }
        Ok(value)
    }

    /// The next member's value, decoded by `decode`, which answers `None`
    /// for a value it does not admit.
    ///
    /// # Errors
    ///
    /// An [`ErrorKind::InvalidData`] error when the stored value is not one
    /// the member or `decode` admits.
    pub fn next_decoded<T>(&mut self, decode: impl FnOnce(Value) -> Option<T>) -> Result<T, Error> {
        let value = self.next_value()?;
        decode(value).ok_or_else(|| self.invalid("a value of another type"))
    }

    /// The refusal of the member last read, which held `stored`.
    fn invalid(&self, stored: &str) -> Error {
        let name = self
            .next
            .checked_sub(1)
            .map_or("", |member| &*self.members[member].name);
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
        let entity = model.entity_by_id(plan.entity());
        let shape = StatementShape::Read {
            entity: plan.entity(),
            filter: plan.filter(),
            lock: read_lock(matches!(origin, Origin::TxnAttempt(_)), entity),
        };
        let template = self.statements().template(&shape, model, self.binding());
        let layout = entity.layout();
        let members = entity
            .attributes()
            .enumerate()
            .map(|(position, attribute)| {
                let cell = layout
                    .and_then(|layout| layout.slot_of(MemberPosition::new(position)))
                    .and_then(|slot| template.cell_of(slot));
                cell.map_or_else(|| unreachable!(), |cell| MemberCell::of(cell, attribute))
            })
            .collect();
        let binds = plan
            .operand()
            .cloned()
            .map(Bind::Scalar)
            .into_iter()
            .collect();
        let statement = Statement::new(Arc::clone(template.sql()), binds);
        let rows = connection.execute_rows(&statement).await?;
        Ok(Fetched {
            entity: plan.entity(),
            rows,
            members,
        })
    }
}

#[cfg(test)]
mod tests;
