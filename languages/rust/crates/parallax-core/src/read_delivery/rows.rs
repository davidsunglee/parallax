//! Fetched rows: one row a read fetched, read member by member as each
//! member's declared type, the rows one arena's objects are decoded from,
//! and the cell reads a fetch fails with where no object's decoding covers
//! them.

use std::sync::Arc;

use crate::error::{Error, ErrorKind};
use crate::model::{EntityId, EntityMetadata, MemberPosition};
use crate::port::{CellError, PortError, ResultSetRow};
use crate::temporal_read::{self, TemporalBound, TemporalInterval, TemporalIntervals, is_endpoint};
use crate::value::{EntityRow, StoredValue, Value};
use crate::value_types::ConversionError;

use super::classification::InvalidCell;
use super::grouping::{ConcreteRows, RowLocation};
use super::{FetchedGraph, StoredDataIssue, read_index};

/// The rows of one concrete entity a read fetched, which one arena's
/// objects are decoded from.
#[derive(Clone, Copy)]
pub struct FetchedConcreteRows<'f> {
    pub(super) graph: &'f FetchedGraph,
    pub(super) concrete_rows: &'f ConcreteRows,
}

impl<'f> FetchedConcreteRows<'f> {
    #[must_use]
    pub fn entity(&self) -> EntityId {
        self.concrete_rows.entity
    }

    /// Each row's members, in object order.
    pub fn rows(&self) -> impl Iterator<Item = FetchedRow<'f>> + use<'f> {
        let graph = self.graph;
        let concrete_rows = self.concrete_rows;
        (0..concrete_rows.len(&graph.fetch_rows)).map(move |object| {
            let RowLocation { fetch, row } = concrete_rows.at(read_index(object));
            graph.fetch_rows[fetch as usize].fetched_row(&graph.model, row as usize)
        })
    }
}

/// One row a read fetched, read member by member at each member's position.
pub struct FetchedRow<'f> {
    pub(super) row: &'f dyn ResultSetRow,
    pub(super) entity: EntityMetadata<'f>,
    /// Each member's cell, in member order.
    pub(super) cells: &'f [usize],
}

impl<'f> FetchedRow<'f> {
    /// The entity whose members the row holds.
    #[must_use]
    pub fn entity(&self) -> EntityMetadata<'f> {
        self.entity
    }

    /// The value of `member`, read as its declared type.
    ///
    /// # Errors
    ///
    /// An [`ErrorKind::InvalidData`] error coded as the stored-data issue
    /// the stored value raises: a null in a member that is not nullable, a
    /// float that is not finite, or a cell the provider cannot read as the
    /// member's declared type.
    pub fn value(&self, member: MemberPosition) -> Result<Value, Error> {
        self.admitting(member, Self::validated)
    }

    /// The stored milestone's intervals: none for an entity with no As-Of
    /// Axis.
    ///
    /// # Errors
    ///
    /// An [`ErrorKind::InvalidData`] error coded as the stored-data issue
    /// the first endpoint its axis does not admit raises: a null, a start
    /// that is no instant, or an end no milestone holds.
    pub fn intervals(&self) -> Result<Option<TemporalIntervals>, Error> {
        temporal_read::intervals(self.entity, |axis| {
            let start = self.value(axis.start)?.timestamp();
            let start = start.unwrap_or_else(|| unreachable!("a start reads as a Timestamp"));
            let end = self.admitting(axis.end, Self::bound)?;
            Ok(TemporalInterval::new(start, end))
        })
    }

    /// The row with every member present but its As-Of Axes' endpoints,
    /// which its intervals hold.
    ///
    /// # Errors
    ///
    /// An [`ErrorKind::InvalidData`] error coded as the stored-data issue
    /// the first stored value its member does not admit raises.
    pub fn entity_row(self) -> Result<EntityRow, Error> {
        let row: EntityRow = (0..self.cells.len())
            .map(MemberPosition::new)
            .map(|member| {
                if is_endpoint(self.entity, member) {
                    Ok(None)
                } else {
                    self.value(member).map(Some)
                }
            })
            .collect::<Result<_, Error>>()?;
        Ok(row.with_intervals(self.intervals()?))
    }

    /// What `read` reads of `member`, or the refusal of the stored value
    /// it says the member does not admit.
    fn admitting<T>(
        &self,
        member: MemberPosition,
        read: impl FnOnce(&Self, MemberPosition) -> Result<T, InvalidCell>,
    ) -> Result<T, Error> {
        read(self, member).map_err(|invalid| {
            let refusal = self.issue(member, &invalid).refusal();
            match invalid {
                InvalidCell::Unreadable(cell) => refusal.caused_by(cell),
                InvalidCell::Null | InvalidCell::NotFinite(_) => refusal,
            }
        })
    }

    /// The value of `member`, decoded by `decode`, which answers the
    /// conversion's failure for a value its type cannot hold. The provider
    /// reads each cell as its member's declared type, which the field's
    /// type declares, so `decode` meets no value of another type.
    ///
    /// # Errors
    ///
    /// The error [`value`](Self::value) gives for a stored value the member
    /// does not admit, and an [`ErrorKind::Usage`] error when `decode`'s
    /// type cannot hold the member's value.
    pub fn decoded<T>(
        &self,
        member: MemberPosition,
        decode: impl FnOnce(Value) -> Result<T, ConversionError>,
    ) -> Result<T, Error> {
        decode(self.value(member)?).map_err(|failure| {
            let name = self.entity.member(member).name();
            Error::new(
                ErrorKind::Usage,
                "field-value-out-of-range",
                format!("the member {name} holds a value its field's type cannot hold: {failure}"),
            )
        })
    }

    /// The value of `member` as the provider read it as its declared type,
    /// validated no further: what a fetch joins, keys and compares rows by,
    /// which leaves validating the member to the decoding of its object.
    pub(super) fn stored(&self, member: MemberPosition) -> Result<Value, CellError> {
        let neutral_type = self.entity.member(member).neutral_type();
        self.row.value(self.cells[member.index()], neutral_type)
    }

    /// What the row's cell holds for `member`, an axis end as a bound,
    /// validated no further: what two observations of one logical row are
    /// compared by.
    pub(super) fn stored_value(&self, member: MemberPosition) -> Result<StoredValue, CellError> {
        stored_cell(self.row, self.cells[member.index()], (self.entity, member))
    }

    /// The end `member` holds, where it is one an axis admits.
    fn bound(&self, member: MemberPosition) -> Result<TemporalBound, InvalidCell> {
        self.row
            .temporal_bound(self.cells[member.index()])
            .map_err(InvalidCell::Unreadable)?
            .ok_or(InvalidCell::Null)
    }

    /// The value of `member`, where it is one of the member's declared
    /// type: the stored value's type is the column's to keep, and a null or
    /// a float that is not finite is all a column of that type can hold
    /// that the member does not admit.
    fn validated(&self, member: MemberPosition) -> Result<Value, InvalidCell> {
        match self.stored(member).map_err(InvalidCell::Unreadable)? {
            Value::Null if self.entity.member(member).nullable() => Ok(Value::Null),
            Value::Null => Err(InvalidCell::Null),
            float @ (Value::Float32(_) | Value::Float64(_)) => float
                .clone()
                .admitted()
                .ok_or(InvalidCell::NotFinite(float)),
            value => Ok(value),
        }
    }

    /// Whether `member`'s stored value is one it admits, an axis end's as
    /// a bound.
    fn admitted(&self, member: MemberPosition) -> Result<(), InvalidCell> {
        if self.entity.ends_as_of_axis(self.entity.member(member)) {
            self.bound(member).map(drop)
        } else {
            self.validated(member).map(drop)
        }
    }

    /// The issue each member's stored value raises where the member does
    /// not admit it, in member order.
    pub(super) fn stored_data_issues(&self) -> Vec<StoredDataIssue> {
        (0..self.cells.len())
            .map(MemberPosition::new)
            .filter_map(|member| {
                let invalid = self.admitted(member).err()?;
                Some(self.issue(member, &invalid))
            })
            .collect()
    }

    /// The issue of `member`, whose stored value `invalid` says the member
    /// does not admit.
    fn issue(&self, member: MemberPosition, invalid: &InvalidCell) -> StoredDataIssue {
        StoredDataIssue::invalid_cell(self.entity, member, self.key(), invalid)
    }

    /// The row's key values in key order, where each is one a key holds:
    /// none where the provider cannot read one or a null stands in one.
    fn key(&self) -> Option<Arc<[Value]>> {
        self.entity
            .key_members()
            .map(|member| {
                self.stored(member)
                    .ok()
                    .filter(|value| *value != Value::Null)
            })
            .collect()
    }

    /// Whether the provider reads every member's stored value, so that the
    /// row compares with another observation of its logical row.
    pub(super) fn readable(&self) -> bool {
        (0..self.cells.len()).all(|member| self.stored_value(MemberPosition::new(member)).is_ok())
    }
}

/// What `row`'s cell at `cell` holds for `member` of `entity`, read as the
/// member's declared type and never admitted: an As-Of Axis end as a bound,
/// or a null where it holds none.
pub(super) fn stored_cell(
    row: &dyn ResultSetRow,
    cell: usize,
    (entity, member): (EntityMetadata<'_>, MemberPosition),
) -> Result<StoredValue, CellError> {
    if entity.ends_as_of_axis(entity.member(member)) {
        Ok(row
            .temporal_bound(cell)?
            .map_or(StoredValue::Value(Value::Null), StoredValue::TemporalBound))
    } else {
        row.value(cell, entity.member(member).neutral_type())
            .map(StoredValue::Value)
    }
}

/// The error a fetch fails with for a cell the provider cannot read that
/// no object's decoding covers.
pub(super) fn cell_refusal(cell: CellError) -> Error {
    Error::from(PortError::Cell(cell))
}
