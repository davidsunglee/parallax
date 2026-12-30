use super::{Allocation, KeyAllocator};
use crate::database_binding::{DatabaseBinding, DatabaseLocation, ResolvedBinding, resolve};
use crate::db_error::{DatabaseError, NativeFailure};
use crate::dialect::Dialect;
use crate::error::{Error, ErrorKind};
use crate::form_model;
use crate::model::{
    AttributeDeclaration, DomainModel, EntityDeclaration, EntityIdentity, KeySequence,
    PrimaryKeyGeneration,
};
use crate::port::{Bind, CellError, NativeCell, PortError, ResultSet, ResultSetRow};
use crate::temporal_read::TemporalBound;
use crate::value::{NeutralType, Value};

const BADGE: EntityIdentity = EntityIdentity::new(Some("gate"), "Badge");
const PASS: EntityIdentity = EntityIdentity::new(Some("gate"), "Pass");
const BAND: EntityIdentity = EntityIdentity::new(Some("gate"), "Band");

/// Badge and Pass share the allocator `ids`, three keys a block, five apart;
/// Band's `Int32` allocator `bands` starts two keys short of its range's
/// end.
fn model() -> DomainModel {
    let entity = |identity: EntityIdentity, key_type, sequence| {
        let table = identity.name().to_lowercase();
        EntityDeclaration::new(identity)
            .table(Some(table))
            .attributes([AttributeDeclaration::new("id", key_type, None)
                .primary_key(Some(PrimaryKeyGeneration::KeySequence(sequence)))])
    };
    form_model(vec![
        entity(
            BADGE,
            NeutralType::Int64,
            KeySequence::new("ids", Some(3), None, Some(5)),
        ),
        entity(
            PASS,
            NeutralType::Int64,
            KeySequence::new("ids", Some(3), None, Some(5)),
        ),
        entity(
            BAND,
            NeutralType::Int32,
            KeySequence::new("bands", Some(3), Some(2_147_483_646), None),
        ),
    ])
    .unwrap()
}

fn binding(model: &DomainModel) -> ResolvedBinding {
    let binding = DatabaseBinding::new(
        &Dialect::POSTGRES,
        "schema",
        Some(DatabaseLocation::new(vec!["px".to_owned()])),
        [],
        [],
        [],
    );
    resolve(&binding, model).unwrap()
}

fn allocation<'a>(
    model: &'a DomainModel,
    binding: &'a ResolvedBinding,
    entity: &EntityIdentity,
) -> Allocation<'a> {
    let entity = model.entity(entity).unwrap();
    Allocation::of(entity.sequenced_key().unwrap(), binding)
}

struct Answered(Vec<Row>);

struct Row(Vec<Value>);

impl ResultSet for Answered {
    fn len(&self) -> usize {
        self.0.len()
    }

    fn row(&self, index: usize) -> &dyn ResultSetRow {
        &self.0[index]
    }
}

impl ResultSetRow for Row {
    fn width(&self) -> usize {
        self.0.len()
    }

    fn value(&self, column: usize, neutral_type: NeutralType) -> Result<Value, CellError> {
        match (&self.0[column], neutral_type) {
            (cell @ Value::Int64(_), NeutralType::Int64)
            | (cell @ Value::Boolean(_), NeutralType::Boolean)
            | (cell @ Value::String(_), NeutralType::String) => Ok(cell.clone()),
            _ => Err(CellError::new(column, neutral_type, "another type")),
        }
    }

    fn temporal_bound(&self, column: usize) -> Result<Option<TemporalBound>, CellError> {
        Err(CellError::new(
            column,
            NeutralType::Timestamp,
            "no axis end",
        ))
    }

    fn json(&self, _: usize) -> Result<Option<&str>, CellError> {
        Ok(None)
    }

    fn native(&self, _: usize) -> Option<NativeCell> {
        None
    }
}

/// A reservation's answer: the block's first key and the live definition.
fn reserved(
    first: i64,
    increment: i64,
    bounds: (i64, i64),
    cycles: bool,
    data_type: &str,
) -> Answered {
    Answered(vec![Row(vec![
        Value::Int64(first),
        Value::Int64(increment),
        Value::Int64(bounds.0),
        Value::Int64(bounds.1),
        Value::Boolean(cycles),
        Value::String(data_type.to_owned()),
    ])])
}

#[test]
fn a_reservation_names_its_sequence_as_the_binding_places_it() {
    let model = model();
    let binding = binding(&model);
    let statement = allocation(&model, &binding, &BADGE).statement(&Dialect::POSTGRES);
    assert!(
        statement
            .sql()
            .starts_with("select pg_catalog.nextval(t0.seqrelid) first_key")
    );
    assert_eq!(
        statement.binds(),
        [Bind::Scalar(Value::String("px.ids".to_owned()))]
    );
}

#[test]
fn a_block_hands_out_its_keys_a_stride_apart_to_every_allocator_sharing_it() {
    let model = model();
    let binding = binding(&model);
    let (badge, pass) = (
        allocation(&model, &binding, &BADGE),
        allocation(&model, &binding, &PASS),
    );
    let keys = KeyAllocator::default();
    assert_eq!(keys.take(&badge), None);
    let block = badge
        .block(&reserved(1, 15, (i64::MIN, i64::MAX), false, "bigint"))
        .unwrap();
    assert_eq!(block, 1..=11);
    assert_eq!(keys.publish(&badge, block), Value::Int64(1));
    assert_eq!(keys.take(&pass), Some(Value::Int64(6)));
    assert_eq!(keys.take(&badge), Some(Value::Int64(11)));
    assert_eq!(keys.take(&pass), None);
}

#[test]
fn a_final_block_is_clipped_to_the_key_range_and_never_wraps() {
    let model = model();
    let binding = binding(&model);
    let band = allocation(&model, &binding, &BAND);
    let range = (i64::from(i32::MIN), i64::from(i32::MAX));
    let block = band
        .block(&reserved(2_147_483_646, 3, range, false, "integer"))
        .unwrap();
    assert_eq!(block, 2_147_483_646..=2_147_483_647);
    let keys = KeyAllocator::default();
    assert_eq!(keys.publish(&band, block), Value::Int32(2_147_483_646));
    assert_eq!(keys.take(&band), Some(Value::Int32(i32::MAX)));
    assert_eq!(keys.take(&band), None);

    let last = keys.publish(&band, i64::from(i32::MAX)..=i64::from(i32::MAX));
    assert_eq!(last, Value::Int32(i32::MAX));
    assert_eq!(keys.take(&band), None);
}

#[test]
fn a_block_is_refused_unless_the_live_definition_allocates_as_declared() {
    let model = model();
    let binding = binding(&model);
    let badge = allocation(&model, &binding, &BADGE);
    let wide = (i64::MIN, i64::MAX);
    for (answer, code, says) in [
        (
            Answered(Vec::new()),
            "key-sequence-missing",
            "finds no sequence",
        ),
        (
            reserved(1, 3, wide, false, "bigint"),
            "key-sequence-mismatch",
            "steps by 3, not 15",
        ),
        (
            reserved(1, 15, wide, true, "bigint"),
            "key-sequence-mismatch",
            "it cycles",
        ),
        (
            reserved(1, 15, wide, false, "numeric"),
            "key-sequence-mismatch",
            "holds numeric values",
        ),
    ] {
        let refused = badge.block(&answer).unwrap_err();
        assert_eq!((refused.kind(), refused.code()), (ErrorKind::Usage, code));
        assert!(refused.to_string().contains(says), "{refused}");
    }
    let band = allocation(&model, &binding, &BAND);
    let refused = band
        .block(&reserved(1, 3, (1, i64::MAX), false, "bigint"))
        .unwrap_err();
    assert_eq!(refused.code(), "key-sequence-mismatch");
    assert!(
        refused.to_string().contains("leave the key range"),
        "{refused}"
    );
}

#[test]
fn a_row_of_a_shape_the_reservation_never_answers_is_a_broken_adapter_contract() {
    let model = model();
    let binding = binding(&model);
    let badge = allocation(&model, &binding, &BADGE);
    let mut short = reserved(1, 15, (1, 9), false, "bigint");
    short.0[0].0.pop();
    let untyped = |column: usize, cell: Value| {
        let mut answer = reserved(1, 15, (1, 9), false, "bigint");
        answer.0[0].0[column] = cell;
        answer
    };
    let twice = Answered(
        [
            reserved(1, 15, (1, 9), false, "bigint"),
            reserved(2, 15, (1, 9), false, "bigint"),
        ]
        .into_iter()
        .flat_map(|answer| answer.0)
        .collect(),
    );
    for answer in [
        short,
        untyped(0, Value::String("1".to_owned())),
        untyped(4, Value::Int64(0)),
        untyped(5, Value::Boolean(false)),
        twice,
    ] {
        let refused = badge.block(&answer).unwrap_err();
        assert_eq!(
            (refused.kind(), refused.code()),
            (ErrorKind::Internal, "key-reservation-invalid")
        );
    }
}

#[test]
fn only_the_dialects_exhaustion_code_reports_an_exhausted_sequence() {
    let model = model();
    let binding = binding(&model);
    let band = allocation(&model, &binding, &BAND);
    let failed = |code| {
        Error::from(PortError::Database(DatabaseError::classify(
            &Dialect::POSTGRES,
            NativeFailure {
                code: Some(code),
                message: "refused",
                constraint: None,
                schema: None,
                table: None,
            },
        )))
    };
    let exhausted = band.failed(failed("2200H"), &Dialect::POSTGRES);
    assert_eq!(
        (exhausted.kind(), exhausted.code()),
        (ErrorKind::Usage, "key-sequence-exhausted")
    );
    let other = band.failed(failed("42501"), &Dialect::POSTGRES);
    assert_eq!(other.code(), "database-statement-failed");
}
