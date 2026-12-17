//! Document cells: the stored value of a value object or a scalar
//! collection a fetched row holds, read from the cell its placement gives
//! it and decoded by its field's shape.

use crate::document_codec::Finding;
use crate::model::{EntityMetadata, FieldForm, FieldPosition, FieldShape};
use crate::port::CellError;
use crate::value::FieldValue;

use super::StoredDataIssue;
use super::rows::FetchedRow;

/// Why a document cell holds no value of its field: the provider could
/// not read it as JSON, or its document contradicts the field's shape.
pub(super) enum InvalidDocument {
    Unreadable(CellError),
    Contradicting(Vec<Finding>),
}

/// The shape of `entity`'s `field` where it is stored as a document: a
/// value object or a scalar collection.
pub(super) fn document_shape(
    entity: EntityMetadata<'_>,
    field: FieldPosition,
) -> Option<&FieldShape> {
    let shape = entity.mapping()?.shape(field);
    (!matches!(shape.form(), FieldForm::Scalar(_))).then_some(shape)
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
}
