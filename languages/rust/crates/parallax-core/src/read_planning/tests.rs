use super::ReadPlan;
use crate::neutral_type::NeutralType;
use crate::object_query::ObjectQuery;
use crate::port::Bind;
use crate::predicate::{Comparison, Operand, Path, Predicate};
use crate::value::Value;
use crate::wire::{Literal, LiteralNumber};
use crate::{
    AttributeDeclaration, DomainModel, EntityDeclaration, EntityIdentity, PrimaryKeyGeneration,
    form_model,
};

const SALES: EntityIdentity = EntityIdentity::new(Some("sales"), "Wallet");

fn model() -> DomainModel {
    form_model(vec![
        EntityDeclaration::new(SALES)
            .table(Some("wallet"))
            .attributes([AttributeDeclaration::new("id", NeutralType::Int64, None)
                .primary_key(Some(PrimaryKeyGeneration::ApplicationAssigned))]),
    ])
    .unwrap()
}

fn plan(model: &DomainModel, subject: Path, operand: Operand) -> ReadPlan {
    let predicate = Predicate::Compare {
        operator: Comparison::Eq,
        subject,
        operand,
    };
    ReadPlan::new(model.entity(&SALES).unwrap(), ObjectQuery { predicate }).unwrap()
}

#[test]
fn every_surface_reaches_one_shape_and_binds_its_operand_apart_from_it() {
    let model = model();
    let typed = plan(
        &model,
        Path::member("id"),
        Operand::Managed(Value::Int64(1)),
    );
    let built = plan(&model, Path::named("id"), Operand::Managed(Value::Int64(2)));
    let documented = plan(
        &model,
        Path::parse("Wallet.id").unwrap(),
        Operand::Serialized(Literal::Number(LiteralNumber::integer(2))),
    );
    let canonical = plan(
        &model,
        Path::parse("sales.Wallet.id").unwrap(),
        Operand::Serialized(Literal::Number(LiteralNumber::binary64(2.0))),
    );
    assert_eq!(typed.select(), built.select());
    assert_eq!(
        typed.operands(),
        [Bind::Scalar(Value::Int64(1))],
        "the shape holds no operand"
    );
    assert_eq!(built, documented);
    assert_eq!(documented, canonical);
}
