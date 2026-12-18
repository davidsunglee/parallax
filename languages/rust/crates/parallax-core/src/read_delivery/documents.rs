//! Document cells: the stored value of a value object or a scalar
//! collection a fetched row holds, read from the cell its placement gives
//! it and decoded by its field's shape, and the shared document of a row
//! whose fields a document holds, decoded once and fanned out to them.

use std::sync::Arc;

use crate::document_codec::{Document, FieldValue, UndeclaredKeys};
use crate::document_codec::{Finding, PathStep};
use crate::error::Error;
use crate::model::{DocumentShape, EntityMetadata, FieldForm, FieldPosition, FieldShape};
use crate::port::CellError;
use crate::value::{NeutralType, Value};

use super::StoredDataIssue;
use super::rows::{FetchedRow, cell_refusal};

/// Why a document cell holds no value of its field: the provider could
/// not read it as JSON, or its document contradicts the field's shape.
pub(super) enum InvalidDocument {
    Unreadable(CellError),
    Contradicting(Vec<Finding>),
}

/// The values of a row's shared document's fields, each until it is taken,
/// and the keys no field declares at its root.
pub(super) struct SharedValues {
    values: Box<[Option<FieldValue>]>,
    undeclared: Option<Box<UndeclaredKeys>>,
}

/// The shape of `entity`'s `field` where it is stored as a document of its
/// own: a value object or a scalar collection in a column of its own.
pub(super) fn document_shape(
    entity: EntityMetadata<'_>,
    field: FieldPosition,
) -> Option<&FieldShape> {
    let mapping = entity.mapping()?;
    let shape = mapping.shape(field);
    let own = mapping.resident(field).is_none();
    (own && !matches!(shape.form(), FieldForm::Scalar(_))).then_some(shape)
}

/// The shared document of `entity`, as its shape and the entity's field
/// each of the shape's fields is, where its rows lay fields out in one.
fn shared(entity: EntityMetadata<'_>) -> Option<Shared<'_>> {
    let shared = entity.mapping()?.shared_document()?;
    Some((shared.shape, shared.fields))
}

/// A shared document's shape and the entity's field each of its fields is.
type Shared<'m> = (&'m DocumentShape, &'m [FieldPosition]);

/// The shared document of `entity` and `field`'s index among its fields,
/// where it holds `field`.
pub(super) fn resident(
    entity: EntityMetadata<'_>,
    field: FieldPosition,
) -> Option<(Shared<'_>, usize)> {
    let index = entity.mapping()?.resident(field)?;
    shared(entity).map(|shared| (shared, index))
}

impl<'f> FetchedRow<'f> {
    pub(super) fn document_shape(&self, field: FieldPosition) -> Option<&'f FieldShape> {
        document_shape(self.entity, field)
    }

    /// The JSON text `field`'s cell holds, none for no document.
    pub(super) fn document_text(&self, field: FieldPosition) -> Result<Option<&'f str>, CellError> {
        self.row.json(self.cells[field.index()])
    }

    /// The value the document `field`, of `shape`, holds.
    pub(super) fn document(
        &self,
        field: FieldPosition,
        shape: &FieldShape,
    ) -> Result<FieldValue, InvalidDocument> {
        let text = self
            .document_text(field)
            .map_err(InvalidDocument::Unreadable)?;
        shape.decode(text).map_err(InvalidDocument::Contradicting)
    }

    /// The issues the document `field`, of `shape`, raises, in the order
    /// its document holds them: none where it holds a value of the field.
    pub(super) fn document_issues(
        &self,
        field: FieldPosition,
        shape: &FieldShape,
    ) -> Vec<StoredDataIssue> {
        match self.document(field, shape) {
            Ok(_) => Vec::new(),
            Err(InvalidDocument::Unreadable(_)) => vec![StoredDataIssue::unreadable_document(
                self.entity,
                field,
                self.key(),
            )],
            Err(InvalidDocument::Contradicting(findings)) => {
                let key = self.key();
                findings
                    .into_iter()
                    .map(|finding| {
                        StoredDataIssue::document(self.entity, field, key.clone(), finding)
                    })
                    .collect()
            }
        }
    }

    /// The value of the field at `index` among `shared`'s fields, which
    /// the row's shared document holds, decoding that document the first
    /// time one of its fields is asked for. Each field is asked for once.
    pub(super) fn resident_value(
        &mut self,
        (shared, index): (Shared<'f>, usize),
    ) -> Result<FieldValue, Error> {
        if self.shared.is_none() {
            self.shared = Some(self.shared_values(shared)?);
        }
        let values = self.shared.as_mut().unwrap_or_else(|| unreachable!());
        let value = values.values[index].take();
        Ok(value.unwrap_or_else(|| unreachable!("each field is read once")))
    }

    /// The keys no field declares at the root of the row's shared document,
    /// once each of its fields is taken: the document is decoded here where
    /// no field it holds was read from it, so a document holding none keeps
    /// its keys too.
    pub(super) fn undeclared(&mut self) -> Result<Option<Box<UndeclaredKeys>>, Error> {
        let Some(shared) = shared(self.entity) else {
            return Ok(None);
        };
        let values = match self.shared.take() {
            Some(values) => values,
            None => self.shared_values(shared)?,
        };
        Ok(values.undeclared)
    }

    /// The value of each of `shared`'s fields the row's shared document
    /// holds, and the keys no field declares at its root.
    fn shared_values(&self, shared: Shared<'f>) -> Result<SharedValues, Error> {
        match self.shared_document(shared)? {
            Ok(document) => {
                let (fields, undeclared) = document.into_parts();
                Ok(SharedValues {
                    values: fields.into_vec().into_iter().map(Some).collect(),
                    undeclared,
                })
            }
            Err(findings) => {
                let first = findings.into_iter().next();
                let first = first.unwrap_or_else(|| unreachable!("a refusal has a finding"));
                Err(self.resident_issue(shared, self.key(), first).1.refusal())
            }
        }
    }

    /// The document the row's shared column holds, or every finding of
    /// it, at its path from the document's root.
    ///
    /// # Errors
    ///
    /// The refusal of a cell the provider cannot read as JSON, or that
    /// holds no JSON object, which the table's root check rules out.
    fn shared_document(
        &self,
        (shape, _): Shared<'f>,
    ) -> Result<Result<Document, Vec<Finding>>, Error> {
        let (cell, text) = self.shared_text()?;
        text.and_then(|text| shape.decode(text))
            .ok_or_else(|| no_object(cell))
    }

    /// The shared column's cell and the JSON text it holds, none for SQL
    /// NULL.
    ///
    /// # Errors
    ///
    /// The refusal of a cell the provider cannot read as JSON.
    fn shared_text(&self) -> Result<(usize, Option<&'f str>), Error> {
        let cell = self.shared_cell.unwrap_or_else(|| unreachable!());
        Ok((cell, self.row.json(cell).map_err(cell_refusal)?))
    }

    /// The value of each Attribute the row's shared document holds, judged
    /// alone: no value object it holds is decoded. None where the entity's
    /// rows lay no Attribute out in one.
    ///
    /// # Errors
    ///
    /// The refusal of a shared cell the provider cannot read as JSON or
    /// that holds no JSON object, and of the first Attribute whose stored
    /// value its shape does not admit.
    pub(super) fn resident_attributes(&self) -> Result<Vec<(FieldPosition, FieldValue)>, Error> {
        let attributes = self.entity.attributes().count();
        let Some((shape, fields)) = shared(self.entity)
            .filter(|(_, fields)| fields.iter().any(|field| field.index() < attributes))
        else {
            return Ok(Vec::new());
        };
        let (cell, text) = self.shared_text()?;
        let members = text
            .and_then(|text| shape.members(text))
            .ok_or_else(|| no_object(cell))?;
        fields
            .iter()
            .zip(shape.fields())
            .zip(members)
            .filter(|((field, _), _)| field.index() < attributes)
            .map(|((&field, resident), text)| {
                let value = resident.decode(text).map_err(|findings| {
                    let first = findings.into_iter().next();
                    let first = first.unwrap_or_else(|| unreachable!("a refusal has a finding"));
                    let finding = Finding {
                        path: std::iter::once(PathStep::Field(resident.name().into()))
                            .chain(first.path)
                            .collect(),
                        ..first
                    };
                    self.resident_issue((shape, fields), self.key(), finding)
                        .1
                        .refusal()
                })?;
                Ok((field, value))
            })
            .collect()
    }

    /// The issues the row's shared document raises, each with the field it
    /// is about, in the document's field order: none where it holds no
    /// field.
    pub(super) fn shared_issues(&self) -> Vec<(FieldPosition, StoredDataIssue)> {
        let shared = shared(self.entity).filter(|(_, fields)| !fields.is_empty());
        let Some((shared, Ok(Err(findings)))) =
            shared.map(|shared| (shared, self.shared_document(shared)))
        else {
            return Vec::new();
        };
        let key = self.key();
        findings
            .into_iter()
            .map(|finding| self.resident_issue(shared, key.clone(), finding))
            .collect()
    }

    /// The issue `finding`, at its path from the shared document's root,
    /// reports, and the field the path's first step names: a scalar field's
    /// as its own column would report it.
    fn resident_issue(
        &self,
        (shape, fields): Shared<'f>,
        key: Option<Arc<[Value]>>,
        finding: Finding,
    ) -> (FieldPosition, StoredDataIssue) {
        // A shared document's finding is below one of its fields.
        let (first, below) = finding.path.split_first().unwrap_or_else(|| unreachable!());
        let index = shape
            .fields()
            .iter()
            .position(|field| matches!(first, PathStep::Field(name) if **name == *field.name()));
        let index = index.unwrap_or_else(|| unreachable!("a declared name"));
        let field = fields[index];
        let finding = Finding {
            kind: finding.kind,
            path: below.into(),
            rejected: finding.rejected,
        };
        let issue = if matches!(shape.fields()[index].form(), FieldForm::Scalar(_)) {
            StoredDataIssue::resident_scalar(self.entity, field, key, finding)
        } else {
            StoredDataIssue::document(self.entity, field, key, finding)
        };
        (field, issue)
    }

    /// The JSON text the row's shared document holds for each of its
    /// fields, in the document's field order, validated no further: none
    /// for a field it holds no key for. None where the row holds no
    /// document, its document is no object, or the entity's rows lay no
    /// field out in one.
    pub(super) fn resident_texts(&self) -> Result<Option<Box<[Option<&'f str>]>>, CellError> {
        let Some((shape, fields)) = shared(self.entity).filter(|(_, fields)| !fields.is_empty())
        else {
            return Ok(None);
        };
        let text = self.document_text(fields[0])?;
        Ok(text.and_then(|text| shape.members(text)))
    }
}

/// The refusal of the shared column `cell`, which holds no JSON object.
fn no_object(cell: usize) -> Error {
    cell_refusal(CellError::new(
        cell,
        NeutralType::String,
        "the shared document is no JSON object",
    ))
}
