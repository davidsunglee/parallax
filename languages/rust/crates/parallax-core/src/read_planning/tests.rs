use super::{ReadPlan, entity_named};
use crate::neutral_type::NeutralType;
use crate::object_query::ObjectQuery;
use crate::port::Bind;
use crate::predicate::{Comparison, Operand, Path, Predicate};
use crate::value::Value;
use crate::wire::Literal;
use crate::{
    AttributeDeclaration, DomainModel, EntityDeclaration, EntityIdentity, Error,
    PrimaryKeyGeneration, form_model,
};

const SALES: EntityIdentity = EntityIdentity::new(Some("sales"), "Wallet");

fn wallet(identity: EntityIdentity) -> EntityDeclaration {
    EntityDeclaration::new(identity)
        .table(Some("wallet"))
        .attributes([
            AttributeDeclaration::new("id", NeutralType::Int64, None)
                .primary_key(Some(PrimaryKeyGeneration::ApplicationAssigned)),
            AttributeDeclaration::new("owner", NeutralType::String, None),
            AttributeDeclaration::new("balance", NeutralType::numeric(4, 2).unwrap(), None),
        ])
}

fn model() -> DomainModel {
    form_model(vec![wallet(SALES)]).unwrap()
}

fn planned(model: &DomainModel, predicate: Predicate) -> Result<ReadPlan, Error> {
    ReadPlan::new(model.entity(&SALES).unwrap(), ObjectQuery { predicate })
}

fn eq(subject: Path, operand: Operand) -> Predicate {
    Predicate::Compare {
        operator: Comparison::Eq,
        subject,
        operand,
    }
}

fn plan(model: &DomainModel, subject: Path, operand: Operand) -> ReadPlan {
    planned(model, eq(subject, operand)).unwrap()
}

fn code(refused: Result<impl std::fmt::Debug, Error>) -> &'static str {
    refused.unwrap_err().code()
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
        Operand::Serialized(Literal::Integer(2)),
    );
    let canonical = plan(
        &model,
        Path::parse("sales.Wallet.id").unwrap(),
        Operand::Serialized(Literal::Float(2.0)),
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

#[test]
fn an_operand_the_member_cannot_hold_is_refused_before_any_statement() {
    let model = model();
    let refused = |operand| code(planned(&model, eq(Path::named("balance"), operand)));
    assert_eq!(
        refused(Operand::Managed(Value::Int64(1))),
        "operand-invalid"
    );
    assert_eq!(
        refused(Operand::Managed(Value::Numeric("123.45".parse().unwrap()))),
        "operand-invalid"
    );
    assert_eq!(
        refused(Operand::Serialized(Literal::String("123.45".to_owned()))),
        "neutral-literal-out-of-space"
    );
    let empty = Predicate::Membership {
        subject: Path::named("id"),
        operands: Vec::new(),
    };
    assert_eq!(code(planned(&model, empty)), "operand-invalid");
}

#[test]
fn a_bare_entity_name_two_namespaces_share_names_no_entity() {
    let model = form_model(vec![
        wallet(SALES),
        wallet(EntityIdentity::new(Some("audit"), "Wallet")).table(Some("audit_wallet")),
    ])
    .unwrap();
    let path = |text| {
        eq(
            Path::parse(text).unwrap(),
            Operand::Serialized(Literal::Integer(1)),
        )
    };
    assert_eq!(
        code(planned(&model, path("Wallet.id"))),
        "reference-ambiguous-entity-name"
    );
    assert_eq!(
        code(planned(&model, path("audit.Wallet.id"))),
        "attribute-outside-active-position"
    );
    assert!(planned(&model, path("sales.Wallet.id")).is_ok());
    assert_eq!(
        code(entity_named(&model, "Wallet")),
        "reference-ambiguous-entity-name"
    );
    assert!(entity_named(&model, "audit.Wallet").is_ok());
}
