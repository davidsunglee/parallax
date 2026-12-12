use super::MemberCells;
use crate::error::ErrorKind;
use crate::model::MemberPosition;
use crate::neutral_type::NeutralType;
use crate::port::{CellError, ResultSetRow};
use crate::value::Value;
use crate::{
    AttributeDeclaration, EntityDeclaration, EntityIdentity, PrimaryKeyGeneration, form_model,
};

struct Row(Value);

impl ResultSetRow for Row {
    fn width(&self) -> usize {
        1
    }

    fn value(&self, _: usize, _: NeutralType) -> Result<Value, CellError> {
        Ok(self.0.clone())
    }
}

#[test]
fn a_value_the_decoder_refuses_is_invalid_data_naming_its_member() {
    let identity = EntityIdentity::new(None, "Wallet");
    let model = form_model(vec![
        EntityDeclaration::new(identity.clone())
            .table(Some("wallet"))
            .attributes([
                AttributeDeclaration::new("balance", NeutralType::Int64, None)
                    .primary_key(Some(PrimaryKeyGeneration::ApplicationAssigned)),
            ]),
    ])
    .unwrap();
    let row = Row(Value::Int64(7));
    let cells = MemberCells {
        row: &row,
        entity: model.entity(&identity).unwrap(),
        cells: &[0],
    };
    let error = cells
        .decoded(MemberPosition::new(0), |_| Err::<i64, _>(None))
        .unwrap_err();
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
