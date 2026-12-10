use std::num::NonZeroU64;

use super::ReadPlan;
use crate::error::Error;
use crate::neutral_type::NeutralType;
use crate::object_query::{ObjectQuery, SortKey};
use crate::port::Bind;
use crate::predicate::{Comparison, Operand, Path, Predicate, Quantifier};
use crate::value::Value;
use crate::wire::{Literal, LiteralNumber};
use crate::{
    AttributeDeclaration, Cardinality, DomainModel, EntityDeclaration, EntityIdentity,
    EntityReference, Multiplicity, NullPlacement, PrimaryKeyGeneration, RelationshipDeclaration,
    SortDirection, ValueObjectAttributeDeclaration, ValueObjectDeclaration, ValueObjectOccurrence,
    ValueObjectSource, form_model,
};

const SALES: EntityIdentity = EntityIdentity::new(Some("sales"), "Wallet");
const TAGGED: EntityIdentity = EntityIdentity::new(Some("sales"), "Tagged");

fn model() -> DomainModel {
    form_model(vec![
        EntityDeclaration::new(SALES)
            .table(Some("wallet"))
            .attributes([
                AttributeDeclaration::new("id", NeutralType::Int64, None)
                    .primary_key(Some(PrimaryKeyGeneration::ApplicationAssigned)),
                AttributeDeclaration::new("note", NeutralType::String, None).nullable(true),
            ]),
        EntityDeclaration::new(TAGGED)
            .table(Some("tagged"))
            .attributes([
                AttributeDeclaration::new("id", NeutralType::Int64, None)
                    .primary_key(Some(PrimaryKeyGeneration::ApplicationAssigned)),
                AttributeDeclaration::new("tags", NeutralType::String, None)
                    .multiplicity(Multiplicity::Many),
            ]),
    ])
    .unwrap()
}

fn planned(model: &DomainModel, query: ObjectQuery) -> Result<ReadPlan, Error> {
    ReadPlan::new(model.entity(&SALES).unwrap(), query)
}

fn compare(operator: Comparison, subject: Path, operand: Operand) -> Predicate {
    Predicate::Compare {
        operator,
        subject,
        operand,
    }
}

#[test]
fn every_surface_reaches_one_shape_and_binds_its_operand_apart_from_it() {
    let model = model();
    let plan = |subject, operand| {
        planned(
            &model,
            ObjectQuery::filtered(compare(Comparison::Eq, subject, operand)),
        )
        .unwrap()
    };
    let typed = plan(Path::member("id"), Operand::Managed(Value::Int64(1)));
    let built = plan(Path::named("id"), Operand::Managed(Value::Int64(2)));
    let documented = plan(
        Path::parse("Wallet.id").unwrap(),
        Operand::Serialized(Literal::Number(LiteralNumber::integer(2))),
    );
    let canonical = plan(
        Path::parse("sales.Wallet.id").unwrap(),
        Operand::Serialized(Literal::Number(LiteralNumber::binary64(2.0))),
    );
    assert_eq!(typed.select(), built.select());
    assert_eq!(
        typed.binds(),
        [Bind::Scalar(Value::Int64(1))],
        "the shape holds no operand"
    );
    assert_eq!(built, documented);
    assert_eq!(documented, canonical);
}

#[test]
fn a_cap_for_strict_cardinality_keeps_a_tighter_authored_cap() {
    let model = model();
    let capped = |limit| {
        planned(
            &model,
            ObjectQuery {
                limit,
                ..ObjectQuery::filtered(Predicate::Constant(true))
            },
        )
        .unwrap()
        .capped(NonZeroU64::new(2).unwrap())
        .binds()
    };
    assert_eq!(capped(None), [Bind::Scalar(Value::Int64(2))]);
    assert_eq!(capped(Some(1)), [Bind::Scalar(Value::Int64(1))]);
    assert_eq!(capped(Some(9)), [Bind::Scalar(Value::Int64(2))]);
    let refused = planned(
        &model,
        ObjectQuery {
            limit: Some(0),
            ..ObjectQuery::filtered(Predicate::Constant(true))
        },
    );
    assert_eq!(refused.unwrap_err().code(), "query-clause-invalid");
}

#[test]
fn a_sort_key_repeating_an_attribute_in_any_spelling_is_refused() {
    let model = model();
    let ordered = |keys: Vec<(Path, SortDirection, NullPlacement)>| {
        planned(
            &model,
            ObjectQuery {
                order_by: keys
                    .into_iter()
                    .map(|(attribute, direction, nulls)| SortKey {
                        attribute,
                        direction,
                        nulls,
                    })
                    .collect(),
                ..ObjectQuery::filtered(Predicate::Constant(true))
            },
        )
    };
    let refused = ordered(vec![
        (
            Path::parse("sales.Wallet.id").unwrap(),
            SortDirection::Descending,
            NullPlacement::NullsLast,
        ),
        (
            Path::member("note"),
            SortDirection::Ascending,
            NullPlacement::NullsLast,
        ),
        (
            Path::parse("Wallet.id").unwrap(),
            SortDirection::Ascending,
            NullPlacement::NullsFirst,
        ),
    ]);
    assert_eq!(refused.unwrap_err().code(), "sort-key-duplicate-attribute");
    assert!(
        ordered(vec![
            (
                Path::member("id"),
                SortDirection::Ascending,
                NullPlacement::NullsLast
            ),
            (
                Path::member("note"),
                SortDirection::Ascending,
                NullPlacement::NullsLast
            ),
        ])
        .is_ok()
    );
}

#[test]
fn a_query_is_diagnosed_before_its_entity_shape_is_judged() {
    let model = model();
    let tagged = model.entity(&TAGGED).unwrap();
    let code = |query| ReadPlan::new(tagged, query).unwrap_err().code();
    let tags = || Path::parse("Tagged.tags").unwrap();
    let eq = compare(
        Comparison::Eq,
        tags(),
        Operand::Serialized(Literal::String("urgent".to_owned())),
    );
    assert_eq!(
        code(ObjectQuery::filtered(eq)),
        "scalar-collection-unquantified"
    );
    assert_eq!(
        code(ObjectQuery::filtered(Predicate::NullCheck {
            subject: tags(),
            is_null: true,
        })),
        "null-check-non-nullable-member"
    );
    assert_eq!(
        code(ObjectQuery::filtered(compare(
            Comparison::Eq,
            Path::element(),
            Operand::Serialized(Literal::String("urgent".to_owned())),
        ))),
        "predicate-subject-outside-scope"
    );
    assert_eq!(
        code(ObjectQuery {
            order_by: vec![SortKey {
                attribute: tags(),
                direction: SortDirection::Ascending,
                nulls: NullPlacement::NullsLast,
            }],
            ..ObjectQuery::filtered(Predicate::Constant(true))
        }),
        "scalar-collection-unquantified"
    );
    assert_eq!(
        code(ObjectQuery::filtered(Predicate::Constant(true))),
        "entity-shape-unsupported"
    );
}

#[test]
fn a_range_is_refused_when_its_lower_bound_exceeds_its_upper() {
    let model = model();
    let between = |lower: i64, upper: i64| {
        planned(
            &model,
            ObjectQuery::filtered(Predicate::Between {
                subject: Path::member("id"),
                lower: Operand::Managed(Value::Int64(lower)),
                upper: Operand::Managed(Value::Int64(upper)),
            }),
        )
    };
    assert_eq!(between(5, 4).unwrap_err().code(), "between-bounds-inverted");
    assert!(between(4, 4).is_ok(), "equal bounds name one value");
}

/// An order of a customer, which holds a scalar collection and a value
/// object, so this build reads no customer.
fn ordered() -> DomainModel {
    let customer = EntityIdentity::new(None, "Customer");
    let order = EntityIdentity::new(None, "Order");
    let key = || {
        AttributeDeclaration::new("id", NeutralType::Int64, None)
            .primary_key(Some(PrimaryKeyGeneration::ApplicationAssigned))
    };
    form_model(vec![
        EntityDeclaration::new(customer.clone())
            .table(Some("customers"))
            .attributes([
                key(),
                AttributeDeclaration::new("name", NeutralType::String, None),
                AttributeDeclaration::new("tags", NeutralType::String, None)
                    .multiplicity(Multiplicity::Many),
            ])
            .relationships([RelationshipDeclaration::defining(
                "orders",
                Cardinality::OneToMany,
                "id",
                EntityReference::Exact(order.clone()),
                "customerId",
                false,
            )])
            .value_objects([ValueObjectOccurrence::new(
                "address",
                None,
                Multiplicity::One,
                false,
                ValueObjectSource::Inline(Box::new(ValueObjectDeclaration::new(
                    [ValueObjectAttributeDeclaration::new(
                        "city",
                        NeutralType::String,
                        false,
                        Multiplicity::One,
                    )],
                    [],
                ))),
            )]),
        EntityDeclaration::new(order)
            .table(Some("orders"))
            .attributes([
                key(),
                AttributeDeclaration::new("customerId", NeutralType::Int64, None).nullable(true),
                AttributeDeclaration::new("note", NeutralType::String, None).nullable(true),
            ])
            .relationships([RelationshipDeclaration::reverse(
                "customer",
                EntityReference::Exact(customer),
                "orders",
            )]),
    ])
    .unwrap()
}

/// The code refusing `predicate` over an order.
fn refused(model: &DomainModel, predicate: Predicate) -> &'static str {
    let order = model.entity(&EntityIdentity::new(None, "Order")).unwrap();
    ReadPlan::new(order, ObjectQuery::filtered(predicate))
        .unwrap_err()
        .code()
}

fn null_check(path: &str) -> Predicate {
    Predicate::NullCheck {
        subject: Path::parse(path).unwrap(),
        is_null: true,
    }
}

fn quantified(relationship: &str, condition: Option<Predicate>) -> Predicate {
    Predicate::Quantified {
        quantifier: Quantifier::Any,
        relationship: Path::parse(relationship).unwrap(),
        condition: condition.map(Box::new),
    }
}

fn presence(relationship: &str) -> Predicate {
    Predicate::Presence {
        relationship: Path::parse(relationship).unwrap(),
        condition: None,
        negated: false,
    }
}

#[test]
fn a_path_continues_only_through_to_one_relationships_and_ends_on_what_its_operation_reads() {
    let model = ordered();
    for (predicate, code) in [
        (
            null_check("Order.customer.orders.note"),
            "path-crosses-many",
        ),
        (
            null_check("Order.customer.address.city"),
            "entity-shape-unsupported",
        ),
        (
            null_check("Order.customer.address"),
            "entity-shape-unsupported",
        ),
        (null_check("Order.customer"), "path-target-kind-mismatch"),
        (null_check("Order.missing.note"), "path-unknown-member"),
        (null_check("Order.note.length"), "path-unknown-member"),
        (null_check("Order.customer.missing"), "path-unknown-member"),
        (
            quantified("Order.customer", None),
            "path-target-kind-mismatch",
        ),
        (quantified("Order.note", None), "path-target-kind-mismatch"),
        (
            quantified("Order.customer.tags", None),
            "entity-shape-unsupported",
        ),
        (
            quantified("Order.customer.address", None),
            "entity-shape-unsupported",
        ),
        (
            quantified("Order.customer.missing", None),
            "path-unknown-member",
        ),
        (
            presence("Order.customer.orders"),
            "path-target-kind-mismatch",
        ),
        (presence("Order.customer.tags"), "path-target-kind-mismatch"),
        (
            presence("Order.customer.address"),
            "entity-shape-unsupported",
        ),
    ] {
        assert_eq!(refused(&model, predicate.clone()), code, "{predicate:?}");
    }
}

#[test]
fn a_bound_scope_reads_relative_paths_and_the_queried_position_qualified_ones() {
    let model = ordered();
    for (predicate, code) in [
        (
            quantified("Order.customer.orders", Some(null_check("Order.note"))),
            "predicate-subject-outside-scope",
        ),
        (null_check("note"), "predicate-subject-outside-scope"),
        (
            null_check("Customer.name"),
            "attribute-outside-active-position",
        ),
        (null_check("Missing.name"), "entity-not-in-model"),
    ] {
        assert_eq!(refused(&model, predicate.clone()), code, "{predicate:?}");
    }
}

#[test]
fn every_entity_a_query_reaches_is_judged_after_the_query_is_diagnosed() {
    let model = ordered();
    let name_is = |operand| {
        compare(
            Comparison::Eq,
            Path::parse("Order.customer.name").unwrap(),
            operand,
        )
    };
    assert_eq!(
        refused(&model, name_is(Operand::Serialized(Literal::Boolean(true)))),
        "neutral-literal-type-mismatch"
    );
    assert_eq!(
        refused(
            &model,
            name_is(Operand::Managed(Value::String("Ada".to_owned())))
        ),
        "entity-shape-unsupported"
    );
    assert_eq!(
        refused(&model, presence("Order.customer")),
        "entity-shape-unsupported"
    );
    let order = model.entity(&EntityIdentity::new(None, "Order")).unwrap();
    let sorted = ReadPlan::new(
        order,
        ObjectQuery {
            order_by: vec![SortKey {
                attribute: Path::parse("Order.customer.name").unwrap(),
                direction: SortDirection::Ascending,
                nulls: NullPlacement::NullsLast,
            }],
            ..ObjectQuery::filtered(Predicate::Constant(true))
        },
    );
    assert_eq!(sorted.unwrap_err().code(), "query-clause-invalid");
}
