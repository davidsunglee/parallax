//! The Wire writer: every value a step states, read from its own document.

use std::rc::Rc;

use parallax::Readable as _;
use parallax::{
    AsOf, Edit, EntityMetadata, EntityRow, FieldPosition, Inserted, Latest, Node, Replacement,
    StatedTarget, TemporalDimension, Timestamp, TransactionContext, Value, Wire, WireDraft,
    WireQuery,
};
use parallax_core::{DocumentShape, DocumentValue, FieldForm, FieldShape, FieldValue, RowValue};
use parallax_yaml_json::JsonValue;

use super::Form;
use super::authored::Asked;
use super::objects::{
    Allocate, Keyed, Object, ObjectHandle, Pending, Related, Writer, Writers, published,
};
use super::row::Row;
use crate::corpus::Unassembled;
use crate::json::object;
use crate::perform::Failure;
use crate::perform::write_sequence::{Condition, Mutation, Write, key};
use crate::set_up::PreparedModel;
use crate::wire;

/// The writer of every entity, by the names a document states.
pub(super) struct WireWriter;

fn held(node: Node<Wire>, writers: &Rc<Writers>) -> Rc<dyn Object> {
    let pin = node.temporal_pin();
    published(node, pin, writers)
}

/// The read of the rows `keyed` states: as of its instant on Valid Time where it
/// states one, and at Latest on every other dimension.
fn query(keyed: &Keyed) -> WireQuery {
    let rows = Wire::query(&keyed.entity).is_in(&keyed.key, keyed.keys.iter().cloned());
    keyed
        .dimensions
        .iter()
        .fold(rows, |rows, dimension| match (dimension, keyed.valid_at) {
            (TemporalDimension::ValidTime, Some(instant)) => rows.valid_time(AsOf(instant)),
            (TemporalDimension::ValidTime, None) => rows.valid_time(Latest),
            (TemporalDimension::TransactionTime, _) => rows.tx_time(Latest),
        })
}

/// What `value`, which a field of `shape` holds, is as a member, a value object's
/// own members with no value as null besides. A value of another form than the
/// field's is refused, since [`Wire`]'s projection can read it as null.
fn held_by(shape: &FieldShape, value: &FieldValue) -> Result<JsonValue, Unassembled> {
    let members = |shape: &DocumentShape, document: &DocumentValue| {
        let fields = shape.fields().iter().zip(document.fields());
        let members = fields.map(|(shape, value)| Ok((shape.name(), held_by(shape, value)?)));
        members.collect::<Result<Vec<_>, _>>().map(object)
    };
    match (shape.form(), value) {
        (FieldForm::Scalar(_), FieldValue::Scalar(value)) => Ok(wire::literal(value)),
        (FieldForm::Scalars(_), FieldValue::Scalars(values)) => Ok(JsonValue::Sequence(
            values.iter().map(wire::literal).collect(),
        )),
        (FieldForm::Document(_), FieldValue::Document(None)) => Ok(JsonValue::Null),
        (FieldForm::Document(shape), FieldValue::Document(Some(document))) => {
            members(shape, document)
        }
        (FieldForm::Documents(shape), FieldValue::Documents(documents)) => {
            let documents = documents.iter().map(|document| members(shape, document));
            documents.collect::<Result<_, _>>().map(JsonValue::Sequence)
        }
        _ => Err(format!(
            "the row holds {} in another form than its field's",
            shape.name()
        )),
    }
}

/// `$request` over the Valid-Time window a write states: the start only a
/// stated target or an insertion may state, and the end any may.
macro_rules! over {
    ($request:expr, $valid_from:expr, $until:expr) => {{
        let request = $request;
        let request = match $valid_from {
            Some(start) => request.valid_from(start),
            None => request,
        };
        match $until {
            Some(end) => request.until(end),
            None => request,
        }
    }};
}

impl Writer<Wire> for WireWriter {
    fn writes(&self, _: &str) -> bool {
        true
    }

    fn draft(&self, assigned: &Row) -> Result<WireDraft, Unassembled> {
        let mut draft = WireDraft::default();
        draft.set_all(assigned.inputs()?);
        Ok(draft)
    }

    fn members(
        &self,
        entity: EntityMetadata<'_>,
        row: &EntityRow,
    ) -> Result<JsonValue, Unassembled> {
        let mapping = entity
            .mapping()
            .ok_or_else(|| format!("{} holds no rows", entity.identity()))?;
        let fields = (0..entity.field_count()).map(FieldPosition::new);
        let members = fields.map(|field| {
            let shape = mapping.shape(field);
            let member = match row.row_value(entity, field) {
                Some(RowValue::Field(value)) => held_by(shape, value)?,
                Some(RowValue::TemporalBound(bound)) => wire::bound(bound),
                None => return Err(format!("the row lacks {}", shape.name())),
            };
            Ok((shape.name(), member))
        });
        members.collect::<Result<Vec<_>, _>>().map(object)
    }

    fn related(
        &self,
        node: &Node<Wire>,
        relationship: &str,
        writers: &Rc<Writers>,
    ) -> Result<Option<Related>, Unassembled> {
        let one = node.one(relationship).map(|reached| {
            let reached = reached.map(|node| held(node, writers));
            Related::One(reached)
        });
        let related = one.or_else(|_| {
            node.many(relationship).map(|reached| {
                let reached = reached.iter().map(|node| held(node, writers));
                Related::Many(reached.collect())
            })
        });
        Ok(related.ok())
    }

    fn asked(&self, keyed: &Keyed, model: &PreparedModel) -> Result<Asked, Failure> {
        model.asked(Form::Wire, || Ok(query(keyed)))
    }

    fn current<'a>(
        &'a self,
        tx: &'a TransactionContext,
        keyed: &'a Keyed,
        writers: &'a Rc<Writers>,
    ) -> Pending<'a, Vec<Rc<dyn Object>>> {
        Box::pin(async move {
            let found = tx.find(query(keyed)).await?;
            Ok(found.iter().map(|node| held(node, writers)).collect())
        })
    }

    fn allocation(&self) -> Result<Allocate, Unassembled> {
        Ok(|tx, entity| {
            Box::pin(async move {
                let allocated = tx.next_key_of(entity.identity().to_string()).await?;
                Ok(wire::carried(key(entity)?.neutral_type(), &allocated)?)
            })
        })
    }

    fn insert<'a>(
        &self,
        tx: &'a TransactionContext,
        write: &Write,
    ) -> Result<Pending<'a, Inserted<Wire>>, Unassembled> {
        let object = Wire::object(write.entity.clone()).set_all(write.row.inputs()?);
        let insert = over!(tx.insert(object), write.valid_from, write.until);
        Ok(Box::pin(async move { Ok(insert.await?) }))
    }

    fn target<'a>(
        &self,
        tx: &'a TransactionContext,
        write: &Write,
    ) -> Result<Pending<'a, ()>, Unassembled> {
        let (start, end) = (write.valid_from, write.until);
        Ok(match write.mutation {
            Mutation::Insert => return Err("an insertion states no revision".to_owned()),
            Mutation::Amend => {
                let draft = self.draft(&write.assigned())?;
                let edit = target(write)?.edit(|assigned| *assigned = draft);
                let amend = over!(tx.amend(edit), start, end);
                Box::pin(async move { Ok(amend.await?) })
            }
            Mutation::Replace => {
                let object = Wire::object(write.entity.clone()).set_all(write.row.inputs()?);
                let replace = over!(tx.replace(target(write)?.with(object)), start, end);
                Box::pin(async move { Ok(replace.await?) })
            }
            Mutation::Delete => {
                let delete = tx.delete(target(write)?);
                Box::pin(async move { Ok(delete.await?) })
            }
            Mutation::Terminate => {
                let terminate = over!(tx.terminate(target(write)?), start, end);
                Box::pin(async move { Ok(terminate.await?) })
            }
        })
    }

    fn amend<'a>(
        &self,
        tx: &'a TransactionContext,
        edit: Edit<Wire>,
        until: Option<Timestamp>,
    ) -> Result<Pending<'a, ()>, Unassembled> {
        let amend = over!(tx.amend(edit), None, until);
        Ok(Box::pin(async move { Ok(amend.await?) }))
    }

    fn replace<'a>(
        &self,
        tx: &'a TransactionContext,
        edit: Edit<Wire>,
        until: Option<Timestamp>,
    ) -> Result<Pending<'a, ()>, Unassembled> {
        let replace = over!(tx.replace(Replacement::from(edit)), None, until);
        Ok(Box::pin(async move { Ok(replace.await?) }))
    }

    fn delete<'a>(
        &self,
        tx: &'a TransactionContext,
        handle: &ObjectHandle<Wire>,
    ) -> Result<Pending<'a, ()>, Unassembled> {
        let delete = handle.delete(tx);
        Ok(Box::pin(async move { Ok(delete.await?) }))
    }

    fn terminate<'a>(
        &self,
        tx: &'a TransactionContext,
        handle: &ObjectHandle<Wire>,
        until: Option<Timestamp>,
    ) -> Result<Pending<'a, ()>, Unassembled> {
        let terminate = over!(handle.terminate(tx), None, until);
        Ok(Box::pin(async move { Ok(terminate.await?) }))
    }
}

/// The target `write` states by its key and its caller's revision.
fn target(write: &Write) -> Result<StatedTarget<Wire>, Unassembled> {
    let entity = write.entity.clone();
    let key = write.key_value().cloned().unwrap_or(Value::Null);
    match write.condition {
        Some(Condition::Version(version)) => Ok(Wire::if_version(entity, key, version)),
        Some(Condition::TxStart(start)) => Ok(Wire::if_tx_start(entity, key, start)),
        None => Err("a target write states no revision".to_owned()),
    }
}
