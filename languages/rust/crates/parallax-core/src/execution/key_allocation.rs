//! Key allocation: the reservations a root holds of its key sequences, and
//! the judgement of the block a refill reserved. The attempt that needs a
//! key runs the refill.

use std::collections::HashMap;
use std::ops::RangeInclusive;
use std::sync::{Mutex, PoisonError};

use crate::database_binding::{ResolvedBinding, ResolvedSequence};
use crate::dialect::Dialect;
use crate::error::{Error, ErrorKind};
use crate::model::{EntityMetadata, KeySequence, MemberPosition};
use crate::neutral_type::NeutralType;
use crate::port::{Bind, ResultSet, Statement};
use crate::value::Value;

/// What one key is allocated from: a logical allocator's physical sequence,
/// under the declaration's batch size and increment size, for a key of one
/// type and the keys its range holds.
pub(super) struct Allocation<'a> {
    allocator: &'a str,
    sequence: &'a ResolvedSequence,
    batch_size: i64,
    increment_size: i64,
    key_type: NeutralType,
    key_range: RangeInclusive<i64>,
}

impl<'a> Allocation<'a> {
    /// The allocation of `entity`'s key member `key`, whose declaration
    /// names the allocator `binding` placed, in the range of keys its
    /// dialect's sequences hold.
    pub(super) fn of<'m: 'a>(
        entity: EntityMetadata<'m>,
        key: MemberPosition,
        binding: &'a ResolvedBinding,
    ) -> Self {
        let attribute = entity.member(key);
        let declared: &'m KeySequence = attribute.key_sequence().unwrap_or_else(|| unreachable!());
        let placed = binding.sequence(declared.name());
        let sequence = placed.unwrap_or_else(|| unreachable!());
        let key_type = attribute.neutral_type();
        Self {
            allocator: declared.name(),
            sequence,
            batch_size: declared.batch_size(),
            increment_size: declared.increment_size(),
            key_type,
            key_range: binding.dialect().key_range(key_type),
        }
    }

    /// The statement that reserves the next block, in `dialect`.
    pub(super) fn statement(&self, dialect: &Dialect) -> Statement {
        Statement::new(
            dialect.reservation(),
            vec![Bind::Scalar(Value::String(
                self.sequence.sql_reference().to_owned(),
            ))],
        )
    }

    /// The block a reservation answered with `rows`, clipped to the key
    /// range, once the live definition it read back is one the declaration
    /// allocates from: its increment one block's span, its bounds inside the
    /// key range, and no cycling.
    ///
    /// # Errors
    ///
    /// `key-sequence-missing` where no sequence answered,
    /// `key-sequence-mismatch` where its definition differs, and
    /// `key-reservation-invalid` of kind [`ErrorKind::Internal`] for a row of
    /// a shape the statement never answers.
    pub(super) fn block(&self, rows: &dyn ResultSet) -> Result<RangeInclusive<i64>, Error> {
        if rows.is_empty() {
            return Err(self.refused(
                "key-sequence-missing",
                "finds no sequence there; create it where the binding places it before \
                 inserting without a key",
            ));
        }
        let read = (rows.len() == 1 && rows.row(0).width() == 6).then(|| {
            let row = rows.row(0);
            let integer = |column| match row.value(column, NeutralType::Int64) {
                Ok(Value::Int64(value)) => Some(value),
                _ => None,
            };
            let cycles = match row.value(4, NeutralType::Boolean) {
                Ok(Value::Boolean(cycles)) => Some(cycles),
                _ => None,
            };
            let data_type = match row.value(5, NeutralType::String) {
                Ok(Value::String(data_type)) => Some(data_type),
                _ => None,
            };
            Some((
                integer(0)?,
                integer(1)?,
                integer(2)?,
                integer(3)?,
                cycles?,
                data_type?,
            ))
        });
        let Some(Some((first, increment, minimum, maximum, cycles, data_type))) = read else {
            return Err(Error::new(
                ErrorKind::Internal,
                "key-reservation-invalid",
                format!(
                    "reserving from {} answered a row of a shape it never answers",
                    self.sequence.sql_reference()
                ),
            ));
        };
        let span = i128::from(self.batch_size) * i128::from(self.increment_size);
        let (low, high) = (*self.key_range.start(), *self.key_range.end());
        let problems: Vec<String> = [
            (i128::from(increment) != span).then(|| format!("it steps by {increment}, not {span}")),
            cycles.then(|| "it cycles".to_owned()),
            (!matches!(data_type.as_str(), "smallint" | "integer" | "bigint"))
                .then(|| format!("it holds {data_type} values")),
            (minimum < low || maximum > high).then(|| {
                format!("its bounds [{minimum}, {maximum}] leave the key range [{low}, {high}]")
            }),
        ]
        .into_iter()
        .flatten()
        .collect();
        if !problems.is_empty() {
            return Err(self.refused(
                "key-sequence-mismatch",
                &format!(
                    "cannot serve it with batch size {} and increment size {}: {}; the block \
                     it reserved is abandoned",
                    self.batch_size,
                    self.increment_size,
                    problems.join("; ")
                ),
            ));
        }
        let last = (i128::from(first)
            + i128::from(self.batch_size - 1) * i128::from(self.increment_size))
        .min(i128::from(high));
        Ok(first..=i64::try_from(last).unwrap_or_else(|_| unreachable!()))
    }

    /// The refusal of a reservation that met `failure`: a sequence past the
    /// key range is exhausted, and every other failure is the reservation's
    /// own.
    pub(super) fn failed(&self, failure: Error, dialect: &Dialect) -> Error {
        let exhausted = failure
            .as_database_error()
            .and_then(|database| database.native_code())
            .is_some_and(|code| dialect.reports_sequence_exhaustion(code));
        if exhausted {
            let (low, high) = (self.key_range.start(), self.key_range.end());
            self.refused(
                "key-sequence-exhausted",
                &format!("has reserved every key the allocator may hand out in [{low}, {high}]"),
            )
        } else {
            failure
        }
    }

    fn refused(&self, code: &'static str, why: &str) -> Error {
        Error::new(
            ErrorKind::Usage,
            code,
            format!(
                "the sequence {} of allocator {:?} {why}",
                self.sequence.sql_reference(),
                self.allocator
            ),
        )
    }

    /// `key` as a value of the key's type, which the key range holds.
    fn key(&self, key: i64) -> Value {
        match self.key_type {
            NeutralType::Int32 => {
                Value::Int32(i32::try_from(key).unwrap_or_else(|_| unreachable!()))
            }
            _ => Value::Int64(key),
        }
    }

    fn reservation(&self) -> ReservationKey {
        ReservationKey {
            qualifier: self.sequence.qualifier().to_vec(),
            name: self.sequence.name().to_owned(),
            batch_size: self.batch_size,
            increment_size: self.increment_size,
            key_range: (*self.key_range.start(), *self.key_range.end()),
        }
    }
}

/// What a reservation is held under: the physical sequence and the
/// settings its blocks depend on, so that every allocator placed at one
/// sequence under the same settings shares one block. The initial value only
/// places a new sequence and is no part of them.
#[derive(Debug, PartialEq, Eq, Hash)]
struct ReservationKey {
    qualifier: Vec<String>,
    name: String,
    batch_size: i64,
    increment_size: i64,
    key_range: (i64, i64),
}

/// The keys a root still holds of one block: the next to hand out, none once
/// past the key type's last value, and the block's last.
#[derive(Debug)]
struct KeyReservation {
    next_key: Option<i64>,
    last_key: i64,
}

/// One root's key reservations, shared by everything it runs. It holds state
/// and runs nothing, and its lock is never held across an await.
#[derive(Debug, Default)]
pub(super) struct KeyAllocator {
    reservations: Mutex<HashMap<ReservationKey, KeyReservation>>,
}

impl KeyAllocator {
    /// The next key the reservation `allocation` is held under still holds,
    /// handed out, or none where it holds none.
    pub(super) fn take(&self, allocation: &Allocation<'_>) -> Option<Value> {
        let mut reservations = self
            .reservations
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let reservation = reservations.get_mut(&allocation.reservation())?;
        let key = reservation
            .next_key
            .filter(|key| *key <= reservation.last_key)?;
        reservation.next_key = key.checked_add(allocation.increment_size);
        Some(allocation.key(key))
    }

    /// Publishes `block` as the reservation `allocation` is held under and
    /// hands out its first key.
    pub(super) fn publish(&self, allocation: &Allocation<'_>, block: RangeInclusive<i64>) -> Value {
        let (first, last_key) = block.into_inner();
        self.reservations
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(
                allocation.reservation(),
                KeyReservation {
                    next_key: first.checked_add(allocation.increment_size),
                    last_key,
                },
            );
        allocation.key(first)
    }
}

#[cfg(test)]
mod tests;
