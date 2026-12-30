use std::borrow::Cow;
use std::num::NonZeroUsize;

use super::{InputSupplier, ReadInput, ReadInputs, ReadLock, StatementCache, StatementShape};
use crate::database_binding::{DatabaseBinding, DatabaseLocation, resolve};
use crate::dialect::Dialect;
use crate::form_model;
use crate::inheritance::SubtypeSelection;
use crate::model::{
    AttributeDeclaration, DomainModel, EntityDeclaration, EntityIdentity, EntityReference,
    Inheritance, InheritanceStrategy, Multiplicity, NestedValueObjectOccurrence, NullPlacement,
    PrimaryKeyGeneration, SortDirection, ValueObjectAttributeDeclaration, ValueObjectDeclaration,
    ValueObjectOccurrence, ValueObjectSource,
};
use crate::object_query::{ObjectQuery, SortKey};
use crate::port::Bind;
use crate::predicate::{Comparison, FieldPath, Predicate, Quantifier};
use crate::read_planning::ReadPlan;
use crate::value::{NeutralType, Value};
use crate::wire::ScalarInput;

const SALES: EntityIdentity = EntityIdentity::new(Some("sales"), "Wallet");

fn model() -> DomainModel {
    form_model(vec![
        EntityDeclaration::new(SALES)
            .table(Some("wallet"))
            .attributes([
                AttributeDeclaration::new("id", NeutralType::Int64, None)
                    .primary_key(Some(PrimaryKeyGeneration::ApplicationAssigned)),
                AttributeDeclaration::new("note", NeutralType::String, None).nullable(true),
            ]),
    ])
    .unwrap()
}

fn planned(model: &DomainModel, query: ObjectQuery) -> ReadPlan {
    ReadPlan::new(model.entity(&SALES).unwrap(), query).unwrap()
}

fn id_is(value: i64) -> Predicate {
    Predicate::Compare {
        operator: Comparison::Eq,
        subject: FieldPath::field("id"),
        operand: ScalarInput::Value(Value::Int64(value)),
    }
}

/// The statement text `plan` renders, unlocked.
fn sql(model: &DomainModel, plan: &ReadPlan) -> String {
    rendered(model, plan).0
}

/// The values `plan`'s root statement binds, in its text's order.
fn binds(model: &DomainModel, plan: &ReadPlan) -> Vec<Bind> {
    rendered(model, plan).1
}

/// The statement text `plan` renders, unlocked, and what it binds.
fn rendered(model: &DomainModel, plan: &ReadPlan) -> (String, Vec<Bind>) {
    rendered_with(model, plan, ReadLock::None)
}

/// The statement text `plan` renders under a shared lock, and what it binds.
fn locked(model: &DomainModel, plan: &ReadPlan) -> (String, Vec<Bind>) {
    rendered_with(model, plan, ReadLock::Shared)
}

fn rendered_with(model: &DomainModel, plan: &ReadPlan, lock: ReadLock) -> (String, Vec<Bind>) {
    let binding = DatabaseBinding::new(
        &Dialect::POSTGRES,
        "schema",
        Some(DatabaseLocation::new(vec!["px".to_owned()])),
        [],
        [],
        [],
    );
    let resolved = resolve(&binding, model).unwrap();
    let template = StatementCache::new(NonZeroUsize::MIN).template(
        &StatementShape::read(plan, lock),
        model,
        &resolved,
    );
    let inputs = ReadInputs {
        plan,
        parent_keys: &[],
    };
    (
        template.sql().to_string(),
        super::binds(template.read_placeholders(), &inputs),
    )
}

#[test]
fn a_read_supplies_no_document() {
    let model = model();
    let plan = planned(&model, ObjectQuery::filtered(id_is(1)));
    let inputs = ReadInputs {
        plan: &plan,
        parent_keys: &[],
    };
    assert_eq!(inputs.document(&ReadInput::Operand(0), 0), None);
}

#[test]
fn a_contained_element_binds_its_candidate_as_one_document_and_no_value() {
    let field = |name, neutral_type| {
        ValueObjectAttributeDeclaration::new(name, neutral_type, false, Multiplicity::One)
    };
    let geo = ValueObjectDeclaration::new(
        [
            field("country", NeutralType::String),
            field("score", NeutralType::Int32),
        ],
        [],
    );
    let address = ValueObjectDeclaration::new(
        [field("city", NeutralType::String)],
        [NestedValueObjectOccurrence::new(
            "geo",
            Multiplicity::One,
            false,
            ValueObjectSource::Inline(Box::new(geo)),
        )],
    );
    let model = form_model(vec![
        EntityDeclaration::new(SALES)
            .table(Some("wallet"))
            .attributes([AttributeDeclaration::new("id", NeutralType::Int64, None)
                .primary_key(Some(PrimaryKeyGeneration::ApplicationAssigned))])
            .value_objects([ValueObjectOccurrence::new(
                "addresses",
                None,
                Multiplicity::Many,
                false,
                ValueObjectSource::Inline(Box::new(address)),
            )]),
    ])
    .unwrap();
    let equals = |path, value| Predicate::Compare {
        operator: Comparison::Eq,
        subject: FieldPath::parse(path).unwrap(),
        operand: ScalarInput::Value(value),
    };
    let plan = planned(
        &model,
        ObjectQuery::filtered(Predicate::Quantified {
            quantifier: Quantifier::Any,
            path: FieldPath::parse("Wallet.addresses").unwrap(),
            condition: Some(Box::new(Predicate::And(vec![
                equals("geo.country", Value::String("NO".to_owned())),
                equals("geo.score", Value::Int32(7)),
                equals("city", Value::String("Oslo".to_owned())),
            ]))),
        }),
    );
    let inputs = ReadInputs {
        plan: &plan,
        parent_keys: &[],
    };
    assert_eq!(
        inputs.document(&ReadInput::Operand(0), 0).as_deref(),
        Some(r#"[{"geo":{"country":"NO","score":7},"city":"Oslo"}]"#)
    );
    assert_eq!(inputs.rows(&ReadInput::Operand(0)), 0);
}

#[test]
fn a_junction_joins_its_operands_as_authored_and_only_a_group_or_a_negation_parenthesizes() {
    let model = model();
    let query = Predicate::And(vec![
        Predicate::Or(vec![id_is(1), id_is(2)]),
        Predicate::Not(Box::new(Predicate::And(vec![
            id_is(3),
            Predicate::Constant(true),
        ]))),
        Predicate::Group(Box::new(Predicate::Or(vec![
            id_is(4),
            Predicate::Constant(false),
        ]))),
    ]);
    let plan = planned(&model, ObjectQuery::filtered(query));
    assert_eq!(
        sql(&model, &plan),
        "select t0.id, t0.note from px.wallet t0 \
         where t0.id = ? or t0.id = ? and not (t0.id = ? and 1 = 1) and (t0.id = ? or 1 = 0)"
    );
    assert_eq!(
        binds(&model, &plan),
        [1, 2, 3, 4].map(|id| Bind::Scalar(Value::Int64(id)))
    );
    let or = planned(
        &model,
        ObjectQuery::filtered(Predicate::Or(vec![
            id_is(1),
            Predicate::And(vec![id_is(2), id_is(3)]),
        ])),
    );
    assert!(
        sql(&model, &or).ends_with("where t0.id = ? or t0.id = ? and t0.id = ?"),
        "a conjunction binds tighter than the disjunction around it"
    );
}

fn sort(field: &'static str, direction: SortDirection, nulls: NullPlacement) -> SortKey {
    SortKey {
        attribute: FieldPath::field(field),
        direction: Some(direction),
        nulls: Some(nulls),
    }
}

fn path(text: &str) -> FieldPath {
    FieldPath::parse(text).unwrap()
}

fn quantified(
    quantifier: Quantifier,
    relationship: &str,
    condition: Option<Predicate>,
) -> Predicate {
    Predicate::Quantified {
        quantifier,
        path: path(relationship),
        condition: condition.map(Box::new),
    }
}

fn presence(relationship: &str, condition: Option<Predicate>, negated: bool) -> Predicate {
    Predicate::Presence {
        path: path(relationship),
        condition: condition.map(Box::new),
        negated,
    }
}

fn text(value: &str) -> Bind {
    Bind::Scalar(Value::String(value.to_owned()))
}

const PAYMENT: EntityIdentity = EntityIdentity::new(Some("billing"), "Payment");
const ONLINE: EntityIdentity = EntityIdentity::new(Some("billing"), "OnlinePayment");
const IN_STORE: EntityIdentity = EntityIdentity::new(Some("billing"), "InStorePayment");

/// Payments in one shared table: card and wallet payments under the abstract
/// online payment, and cash under the abstract in-store payment.
fn billing() -> DomainModel {
    let field = |name| AttributeDeclaration::new(name, NeutralType::String, None).nullable(true);
    let parent = |identity| EntityReference::Exact(identity);
    let concrete = |name, parent_identity, tag, attribute| {
        EntityDeclaration::new(EntityIdentity::new(Some("billing"), name))
            .attributes([field(attribute)])
            .inheritance(Some(Inheritance::ConcreteSubtype {
                parent: parent(parent_identity),
                tag_value: Some(Cow::Borrowed(tag)),
            }))
    };
    let abstract_subtype = |identity, attribute| {
        EntityDeclaration::new(identity)
            .attributes([field(attribute)])
            .inheritance(Some(Inheritance::AbstractSubtype {
                parent: parent(PAYMENT),
            }))
    };
    form_model(vec![
        EntityDeclaration::new(PAYMENT)
            .table(Some("payment"))
            .attributes([
                AttributeDeclaration::new("id", NeutralType::Int64, None)
                    .primary_key(Some(PrimaryKeyGeneration::ApplicationAssigned)),
                field("amount"),
            ])
            .inheritance(Some(Inheritance::Root(
                InheritanceStrategy::TablePerHierarchy {
                    tag_column: Cow::Borrowed("kind"),
                },
            ))),
        abstract_subtype(ONLINE, "gateway"),
        abstract_subtype(IN_STORE, "till"),
        concrete("CardPayment", ONLINE, "card", "network"),
        concrete("WalletPayment", ONLINE, "wallet", "provider"),
        concrete("CashPayment", IN_STORE, "cash", "tendered"),
    ])
    .unwrap()
}

fn selecting(alternatives: &[&str]) -> SubtypeSelection {
    SubtypeSelection {
        alternatives: alternatives.iter().map(|&name| name.to_owned()).collect(),
    }
}

fn narrowed(to: &[&str], operand: Predicate) -> Predicate {
    Predicate::Narrow {
        path: None,
        selection: selecting(to),
        operand: Box::new(operand),
    }
}

fn text_eq(field: &'static str, value: &str) -> Predicate {
    Predicate::Compare {
        operator: Comparison::Eq,
        subject: FieldPath::field(field),
        operand: ScalarInput::Value(Value::String(value.to_owned())),
    }
}

mod paging {
    mod tests;
}

mod navigation {
    mod tests;
}

mod shared_table {
    mod tests;
}

mod concrete_table {
    mod tests;
}
