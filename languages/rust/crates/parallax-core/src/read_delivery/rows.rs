//! Fetched rows: one row a read fetched, read field by field as each
//! field's declared type, the rows one arena's objects are decoded from,
//! and the cell reads a fetch fails with where no object's decoding covers
//! them.

use std::sync::Arc;

use crate::document_codec::FieldValue;
use crate::error::{Error, ErrorKind};
use crate::model::{EntityId, EntityMetadata, FieldPosition, Temporality};
use crate::port::{CellError, PortError, ResultSetRow};
use crate::row::{EntityRow, FetchedCell};
use crate::sql::MappedConcrete;
use crate::temporal_read::{
    self, TemporalBound, TemporalInterval, TemporalIntervals, TemporalPin, is_endpoint,
};
use crate::value::{ConversionError, Value};
use crate::version::Version;

use super::classification::{InvalidCell, ObjectKey, Revision};
use super::documents::{InvalidDocument, SharedValues, document_shape, resident};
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

    /// Each row's fields, in object order.
    pub fn rows(&self) -> impl Iterator<Item = FetchedRow<'f>> + use<'f> {
        let graph = self.graph;
        let concrete_rows = self.concrete_rows;
        (0..concrete_rows.len(&graph.fetch_rows)).map(move |object| {
            let RowLocation { fetch, row } = concrete_rows.at(read_index(object));
            graph.fetch_rows[fetch as usize].fetched_row(&graph.model, row as usize)
        })
    }
}

/// One row a read fetched, read field by field at each field's position.
pub struct FetchedRow<'f> {
    pub(super) row: &'f dyn ResultSetRow,
    pub(super) entity: EntityMetadata<'f>,
    /// Each field's cell, in field order: a document-resident field's is
    /// its shared document's.
    pub(super) cells: &'f [usize],
    /// The shared document's cell, where the entity's rows lay fields out
    /// in one.
    pub(super) shared_cell: Option<usize>,
    /// The values of the shared document's fields, once it is decoded, each
    /// until it is taken, and its root's keys no field declares.
    pub(super) shared: Option<SharedValues>,
    /// Each value a struct's decoding took that kept keys no field of its
    /// shape declares, for a temporal entity, whose write carries them.
    retained: Vec<(FieldPosition, FieldValue)>,
}

impl<'f> FetchedRow<'f> {
    pub(super) fn new(
        row: &'f dyn ResultSetRow,
        entity: EntityMetadata<'f>,
        concrete: &'f MappedConcrete,
    ) -> Self {
        Self {
            row,
            entity,
            cells: &concrete.field_cells,
            shared_cell: concrete.shared_cell,
            shared: None,
            retained: Vec::new(),
        }
    }

    /// The entity whose fields the row holds.
    #[must_use]
    pub fn entity(&self) -> EntityMetadata<'f> {
        self.entity
    }

    /// The value of `field`, read as its declared type.
    ///
    /// # Errors
    ///
    /// An [`ErrorKind::InvalidData`] error coded as the stored-data issue
    /// the stored value raises: a null in a field that is not nullable, a
    /// float that is not finite, or a cell the provider cannot read as the
    /// field's declared type.
    pub fn value(&self, field: FieldPosition) -> Result<Value, Error> {
        self.admitting(field, Self::validated)
    }

    /// The value of `field`, a value object's or a collection's among them,
    /// read as its declared type.
    ///
    /// # Errors
    ///
    /// An [`ErrorKind::InvalidData`] error coded as the first stored-data
    /// issue the stored value raises.
    pub fn field_value(&mut self, field: FieldPosition) -> Result<FieldValue, Error> {
        if let Some(resident) = resident(self.entity, field) {
            return self.resident_value(resident);
        }
        let Some(shape) = self.document_shape(field) else {
            return self.value(field).map(FieldValue::Scalar);
        };
        self.document(field, shape)
            .map_err(|invalid| match invalid {
                InvalidDocument::Unreadable(cell) => {
                    StoredDataIssue::unreadable_document(self.entity, field, self.key())
                        .refusal()
                        .caused_by(cell)
                }
                InvalidDocument::Contradicting(findings) => {
                    let first = findings.into_iter().next();
                    let first = first.unwrap_or_else(|| unreachable!("a refusal has a finding"));
                    StoredDataIssue::document(self.entity, field, self.key(), first).refusal()
                }
            })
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

    /// The row with every field present but its As-Of Axes' endpoints,
    /// which its intervals hold.
    ///
    /// # Errors
    ///
    /// An [`ErrorKind::InvalidData`] error coded as the stored-data issue
    /// the first stored value its field does not admit raises.
    pub fn entity_row(mut self) -> Result<EntityRow, Error> {
        let row: EntityRow = (0..self.cells.len())
            .map(FieldPosition::new)
            .map(|field| {
                if is_endpoint(self.entity, field) {
                    Ok(None)
                } else {
                    self.field_value(field).map(Some)
                }
            })
            .collect::<Result<_, Error>>()?;
        let undeclared = self.undeclared()?;
        Ok(row
            .with_intervals(self.intervals()?)
            .with_undeclared(undeclared))
    }

    /// The row's Attributes, each judged as a read judges it, and none of
    /// its value objects, which stay undecoded: what a Non-Temporal target
    /// write's acquisition establishes is the row's presence and revision.
    ///
    /// # Errors
    ///
    /// An [`ErrorKind::InvalidData`] error coded as the stored-data issue
    /// the first Attribute whose stored value its field does not admit
    /// raises.
    pub(crate) fn attributes(mut self) -> Result<EntityRow, Error> {
        let residents = self.resident_attributes()?;
        let entity = self.entity;
        let own: Vec<(FieldPosition, FieldValue)> = (0..self.entity.attributes().count())
            .map(FieldPosition::new)
            .filter(|&field| resident(entity, field).is_none() && !is_endpoint(entity, field))
            .map(|field| Ok((field, self.field_value(field)?)))
            .collect::<Result<_, Error>>()?;
        Ok(own
            .into_iter()
            .chain(residents)
            .collect::<EntityRow>()
            .with_intervals(self.intervals()?))
    }

    /// The row's Attributes, judged as [`attributes`](Self::attributes)
    /// judges them, beside the whole row or the refusal of the first value
    /// object whose stored data is invalid: a temporal target write's
    /// starting row, whose occurrences are judged only where its range
    /// reuses it. A valid row is decoded once, its Attributes taken from
    /// the whole row; only an invalid one has its Attributes judged alone.
    ///
    /// # Errors
    ///
    /// The refusal [`attributes`](Self::attributes) gives.
    pub(crate) fn pending(self) -> Result<(EntityRow, Result<EntityRow, Error>), Error> {
        let alone = Self {
            shared: None,
            retained: Vec::new(),
            ..self
        };
        let attributes = self.entity.attributes().count();
        match self.entity_row() {
            Ok(whole) => {
                let own = whole
                    .present()
                    .filter(|(field, _)| field.index() < attributes)
                    .map(|(field, value)| (field, value.clone()))
                    .collect::<EntityRow>()
                    .with_intervals(whole.intervals().copied());
                Ok((own, Ok(whole)))
            }
            Err(refusal) => Ok((alone.attributes()?, Err(refusal))),
        }
    }

    /// What a write starting from the struct decoded from the row carries
    /// that the struct cannot hold, once [`decoded`](Self::decoded) has
    /// taken each of its fields: for a temporal entity, each value object
    /// that kept keys no field of its shape declares, at any depth, and the
    /// keys no field declares at the root of its shared document; none
    /// where the row kept no such key or its entity is not temporal, whose
    /// updates leave such keys to the database.
    ///
    /// # Errors
    ///
    /// The refusal of a shared document no field it holds was read from
    /// whose cell the provider cannot read as JSON or that holds no JSON
    /// object.
    pub fn retained(mut self) -> Result<Option<Box<EntityRow>>, Error> {
        if self.entity.temporality() == Temporality::Nontemporal {
            return Ok(None);
        }
        let undeclared = self.undeclared()?;
        Ok(
            (!self.retained.is_empty() || undeclared.is_some()).then(|| {
                Box::new(
                    self.retained
                        .into_iter()
                        .collect::<EntityRow>()
                        .with_undeclared(undeclared),
                )
            }),
        )
    }

    /// What `read` reads of `field`, or the refusal of the stored value
    /// it says the field does not admit.
    fn admitting<T>(
        &self,
        field: FieldPosition,
        read: impl FnOnce(&Self, FieldPosition) -> Result<T, InvalidCell>,
    ) -> Result<T, Error> {
        read(self, field).map_err(|invalid| {
            let refusal = self.issue(field, &invalid).refusal();
            match invalid {
                InvalidCell::Unreadable(cell) => refusal.caused_by(cell),
                InvalidCell::Null | InvalidCell::NotFinite(_) => refusal,
            }
        })
    }

    /// The value of `field`, decoded by `decode`, which answers the
    /// conversion's failure for a value its type cannot hold. The provider
    /// reads each cell as its field's declared type, which the field's
    /// type declares, so `decode` meets no value of another type.
    ///
    /// # Errors
    ///
    /// The error [`value`](Self::value) gives for a stored value the field
    /// does not admit, and an [`ErrorKind::Usage`] error when `decode`'s
    /// type cannot hold the field's value.
    pub fn decoded<T>(
        &mut self,
        field: FieldPosition,
        decode: impl FnOnce(FieldValue) -> Result<T, ConversionError>,
    ) -> Result<T, Error> {
        let value = self.field_value(field)?;
        if self.entity.temporality() != Temporality::Nontemporal && value.holds_undeclared() {
            self.retained.push((field, value.clone()));
        }
        decode(value).map_err(|failure| {
            let name = self.entity.field_at(field).name();
            Error::new(
                ErrorKind::Usage,
                "field-value-out-of-range",
                format!("the field {name} holds a value its field's type cannot hold: {failure}"),
            )
        })
    }

    /// The value of `field` as the provider read it as its declared type,
    /// validated no further: what a fetch joins, keys and compares rows by,
    /// which leaves validating the field to the decoding of its object.
    pub(super) fn stored(&self, field: FieldPosition) -> Result<Value, CellError> {
        let neutral_type = self.entity.field(field).neutral_type();
        self.row.value(self.cells[field.index()], neutral_type)
    }

    /// What the row's cells hold for each field, in field order, an axis
    /// end as a bound and a document-resident field as its JSON text,
    /// validated no further: what two observations of one logical row are
    /// compared by.
    pub(super) fn stored_values(&self) -> Result<Box<[FetchedCell]>, CellError> {
        let texts = self.resident_texts()?;
        (0..self.cells.len())
            .map(FieldPosition::new)
            .map(|field| match resident(self.entity, field) {
                Some((_, index)) => {
                    let text = texts.as_ref().and_then(|texts| texts[index]);
                    Ok(FetchedCell::Json(text.map(Into::into)))
                }
                None => stored_cell(self.row, self.cells[field.index()], (self.entity, field)),
            })
            .collect()
    }

    /// The end `field` holds, where it is one an axis admits.
    fn bound(&self, field: FieldPosition) -> Result<TemporalBound, InvalidCell> {
        self.row
            .temporal_bound(self.cells[field.index()])
            .map_err(InvalidCell::Unreadable)?
            .ok_or(InvalidCell::Null)
    }

    /// The value of `field`, where it is one of the field's declared
    /// type: the stored value's type is the column's to keep, and a null or
    /// a float that is not finite is all a column of that type can hold
    /// that the field does not admit.
    fn validated(&self, field: FieldPosition) -> Result<Value, InvalidCell> {
        match self.stored(field).map_err(InvalidCell::Unreadable)? {
            Value::Null if self.entity.field(field).nullable() => Ok(Value::Null),
            Value::Null => Err(InvalidCell::Null),
            float @ (Value::Float32(_) | Value::Float64(_)) => float
                .clone()
                .admitted()
                .ok_or(InvalidCell::NotFinite(float)),
            value => Ok(value),
        }
    }

    /// Whether `field`'s stored value is one it admits, an axis end's as
    /// a bound.
    fn admitted(&self, field: FieldPosition) -> Result<(), InvalidCell> {
        if self.entity.ends_as_of_axis(self.entity.field(field)) {
            self.bound(field).map(drop)
        } else {
            self.validated(field).map(drop)
        }
    }

    /// The issue each field's stored value raises where the field does
    /// not admit it, in field order.
    pub(super) fn stored_data_issues(&self) -> Vec<StoredDataIssue> {
        let mut issues: Vec<(FieldPosition, StoredDataIssue)> = (0..self.cells.len())
            .map(FieldPosition::new)
            .filter(|&field| resident(self.entity, field).is_none())
            .flat_map(|field| {
                let issues = match self.document_shape(field) {
                    Some(shape) => self.document_issues(field, shape),
                    None => self
                        .admitted(field)
                        .err()
                        .map(|invalid| self.issue(field, &invalid))
                        .into_iter()
                        .collect(),
                };
                issues.into_iter().map(move |issue| (field, issue))
            })
            .chain(self.shared_issues())
            .collect();
        issues.sort_by_key(|&(field, _)| field.index());
        issues.into_iter().map(|(_, issue)| issue).collect()
    }

    /// The issue of `field`, whose stored value `invalid` says the field
    /// does not admit.
    fn issue(&self, field: FieldPosition, invalid: &InvalidCell) -> StoredDataIssue {
        StoredDataIssue::invalid_cell(self.entity, field, self.key(), invalid)
    }

    /// The row's key values in key order, where each is one a key holds:
    /// none where the provider cannot read one or a null stands in one.
    pub(super) fn key(&self) -> Option<Arc<[Value]>> {
        self.entity
            .key_fields()
            .map(|field| {
                self.stored(field)
                    .ok()
                    .filter(|value| *value != Value::Null)
            })
            .collect()
    }

    /// The row's object, by its concrete entity and its key values: none
    /// where [`key`](Self::key) is.
    pub(super) fn object_key(&self) -> Option<ObjectKey> {
        self.key()
            .map(|values| ObjectKey::new(self.entity.identity().clone(), values))
    }

    /// The revision the row holds: a temporal entity's milestone, its own
    /// start on each axis, read apart from the ends and none where a start
    /// is not one its field admits, or else an explicitly versioned
    /// entity's version, none where it is not one.
    pub(super) fn revision(&self) -> Option<Revision> {
        if self.entity.temporality() == Temporality::Nontemporal {
            let version = self.validated(self.entity.version_field()?).ok()?;
            Version::of(&version).map(Revision::Version)
        } else {
            let edge = temporal_read::edge(self.entity, |start| {
                self.validated(start)
                    .ok()
                    .and_then(|start| start.timestamp())
                    .ok_or(())
            });
            let edge = edge.ok().flatten()?;
            Some(Revision::Milestone(TemporalPin::milestone(edge)))
        }
    }

    /// Whether the provider reads every field's stored value, so that the
    /// row compares with another observation of its logical row.
    pub(super) fn readable(&self) -> bool {
        self.stored_values().is_ok()
    }
}

/// What `row`'s cell at `cell` holds for `field` of `entity`, read as the
/// field's declared type and never admitted: a document as its JSON text,
/// an As-Of Axis end as a bound, or a null where it holds none.
pub(super) fn stored_cell(
    row: &dyn ResultSetRow,
    cell: usize,
    (entity, field): (EntityMetadata<'_>, FieldPosition),
) -> Result<FetchedCell, CellError> {
    if document_shape(entity, field).is_some() {
        row.json(cell)
            .map(|text| FetchedCell::Json(text.map(Into::into)))
    } else if entity.ends_as_of_axis(entity.field(field)) {
        Ok(row
            .temporal_bound(cell)?
            .map_or(FetchedCell::Value(Value::Null), FetchedCell::TemporalBound))
    } else {
        row.value(cell, entity.field(field).neutral_type())
            .map(FetchedCell::Value)
    }
}

/// The error a fetch fails with for a cell the provider cannot read that
/// no object's decoding covers.
pub(super) fn cell_refusal(cell: CellError) -> Error {
    Error::from(PortError::Cell(cell))
}
