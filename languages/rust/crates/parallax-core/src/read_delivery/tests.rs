use std::sync::Arc;

use super::{MemberCell, MemberCells};
use crate::error::ErrorKind;
use crate::neutral_type::NeutralType;
use crate::port::{CellError, ResultSetRow};
use crate::value::Value;

struct Row(Value);

impl ResultSetRow for Row {
    fn value(&self, _: usize, _: NeutralType) -> Result<Value, CellError> {
        Ok(self.0.clone())
    }
}

#[test]
fn a_value_the_decoder_refuses_is_invalid_data_naming_its_member() {
    let members = [MemberCell {
        cell: 0,
        neutral_type: NeutralType::Int64,
        nullable: false,
        name: Arc::from("balance"),
    }];
    let row = Row(Value::Int64(7));
    let mut cells = MemberCells {
        row: &row,
        members: &members,
        next: 0,
    };
    let error = cells.next_decoded(|_| None::<i64>).unwrap_err();
    assert_eq!(
        (error.kind(), error.code()),
        (ErrorKind::InvalidData, "stored-value-invalid")
    );
    assert!(
        error
            .to_string()
            .contains("the member balance holds a value of another type")
    );
}
