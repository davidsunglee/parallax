use super::ordinal_counts;
use crate::neutral_type::NeutralType;
use crate::port::{CellError, NativeCell, ResultSet, ResultSetRow};
use crate::temporal_read::TemporalBound;
use crate::value::Value;

struct Returned(Vec<Row>);

struct Row(Vec<Value>);

impl ResultSet for Returned {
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
        match (self.0.get(column), neutral_type) {
            (Some(cell @ Value::Int64(_)), NeutralType::Int64) => Ok(cell.clone()),
            _ => Err(CellError::new(column, neutral_type, "not a bigint")),
        }
    }

    fn temporal_bound(&self, column: usize) -> Result<Option<TemporalBound>, CellError> {
        Err(CellError::new(
            column,
            NeutralType::Timestamp,
            "not a bigint",
        ))
    }

    fn json(&self, _: usize) -> Result<Option<&str>, CellError> {
        Ok(None)
    }

    fn native(&self, _: usize) -> Option<NativeCell> {
        None
    }
}

fn returned(ordinals: impl IntoIterator<Item = Value>) -> Returned {
    Returned(
        ordinals
            .into_iter()
            .map(|ordinal| Row(vec![ordinal]))
            .collect(),
    )
}

#[test]
fn each_effect_counts_every_return_of_its_own_ordinal_in_any_order() {
    let rows = returned([3, 1, 3].map(Value::Int64));
    assert_eq!(ordinal_counts(&rows, 4).unwrap(), [1, 0, 2, 0]);
}

#[test]
fn a_result_naming_no_presented_effect_or_not_one_integer_is_a_broken_adapter_contract() {
    for rows in [
        Returned(vec![
            Row(vec![Value::Int64(1), Value::Int64(9)]),
            Row(vec![Value::Int64(2), Value::Int64(9)]),
        ]),
        Returned(vec![Row(Vec::new())]),
        returned([Value::Int64(1), Value::Int64(3)]),
        returned([Value::Int64(0)]),
        returned([Value::Int64(-1)]),
        returned([Value::Boolean(true)]),
    ] {
        let refused = ordinal_counts(&rows, 2).unwrap_err();
        assert_eq!(
            (refused.kind(), refused.code()),
            (
                crate::error::ErrorKind::Internal,
                "write-result-integrity-violated"
            )
        );
    }
}
