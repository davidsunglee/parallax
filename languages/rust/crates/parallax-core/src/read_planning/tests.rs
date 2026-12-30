use super::{Continuation, ReadPlan};
use crate::error::Error;
use crate::object_query::{IncludePath, ObjectQuery, SortKey};
use crate::predicate::{Comparison, FieldPath, OperandValue, Predicate, Quantifier};
use crate::row::FetchedCell;
use crate::value::{NeutralType, Value};
use crate::wire::ScalarInput;
use crate::wire::{Literal, LiteralNumber};
use crate::{
    AttributeDeclaration, DomainModel, EntityDeclaration, EntityIdentity, EntityReference,
    Multiplicity, NullPlacement, PrimaryKeyGeneration, RelationshipCardinality,
    RelationshipDeclaration, SortDirection, SubtypeSelection, ValueObjectAttributeDeclaration,
    ValueObjectDeclaration, ValueObjectOccurrence, ValueObjectSource, form_model,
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

fn compare(operator: Comparison, subject: FieldPath, operand: ScalarInput) -> Predicate {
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
    let typed = plan(FieldPath::field("id"), ScalarInput::Value(Value::Int64(1)));
    let built = plan(FieldPath::named("id"), ScalarInput::Value(Value::Int64(2)));
    let documented = plan(
        FieldPath::parse("Wallet.id").unwrap(),
        ScalarInput::Literal(Literal::Number(LiteralNumber::integer(2))),
    );
    let canonical = plan(
        FieldPath::parse("sales.Wallet.id").unwrap(),
        ScalarInput::Literal(Literal::Number(LiteralNumber::binary64(2.0))),
    );
    assert_eq!(typed.root_fetch(), built.root_fetch());
    assert_eq!(
        typed.operands(),
        [OperandValue::Scalar(Value::Int64(1))],
        "the shape holds no operand"
    );
    assert_eq!(built, documented);
    assert_eq!(documented, canonical);
}

#[test]
fn a_read_of_at_most_one_root_keeps_a_tighter_authored_cap() {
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
        .at_most_one()
        .root_rows()
    };
    assert_eq!(capped(None), 2);
    assert_eq!(capped(Some(1)), 1);
    assert_eq!(capped(Some(9)), 2);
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
fn a_page_reads_one_root_past_its_size_unless_the_cap_leaves_less() {
    let model = model();
    let page = |limit, size, offset| {
        planned(
            &model,
            ObjectQuery {
                limit,
                ..ObjectQuery::filtered(Predicate::Constant(true))
            },
        )
        .unwrap()
        .paged(size, offset)
    };
    let window = |limit, size, offset| {
        let plan = page(limit, size, offset).unwrap();
        let counts = [plan.root_rows(), plan.root_offset()];
        (counts, plan.reads_roots(), plan.within_page(usize::MAX))
    };
    assert_eq!(window(None, 2, 0), ([3, 0], true, 2));
    assert_eq!(window(None, 2, 7), ([3, 7], true, 2));
    assert_eq!(window(Some(5), 2, 1), ([3, 1], true, 2));
    assert_eq!(window(Some(5), 2, 3), ([2, 3], true, 2));
    assert_eq!(window(Some(5), 2, 5), ([0, 5], false, 2));
    assert_eq!(window(Some(5), 2, 9), ([0, 9], false, 2));
    assert_eq!(
        window(None, u64::MAX, u64::MAX),
        ([u64::MAX, u64::MAX], true, usize::MAX),
        "a window past every count reads every root there is"
    );
    assert_eq!(
        page(None, 0, 0).unwrap_err().code(),
        "query-clause-invalid",
        "a page holds at least one root"
    );
}

#[test]
fn a_stream_page_reads_one_root_past_its_size_unless_the_cap_leaves_less() {
    let model = model();
    let stream = |limit, size| {
        planned(
            &model,
            ObjectQuery {
                limit,
                ..ObjectQuery::filtered(Predicate::Constant(true))
            },
        )
        .unwrap()
        .streamed(size)
    };
    let window = |limit, size, delivered| {
        let first = stream(limit, size).unwrap();
        let plan = match delivered {
            0 => first,
            delivered => first.continued(Continuation {
                delivered,
                coordinate: Box::new([FetchedCell::Value(Value::Int64(9))]),
            }),
        };
        (
            plan.root_rows(),
            plan.reads_roots(),
            plan.within_page(usize::MAX),
        )
    };
    assert_eq!(window(None, 2, 0), (3, true, 2));
    assert_eq!(window(None, 2, 6), (3, true, 2));
    assert_eq!(window(Some(5), 2, 2), (3, true, 2));
    assert_eq!(window(Some(5), 2, 4), (1, true, 2));
    assert_eq!(window(Some(4), 2, 4), (0, false, 2));
    assert_eq!(
        stream(None, 2)
            .unwrap()
            .continued(Continuation {
                delivered: 2,
                coordinate: Box::new([FetchedCell::Value(Value::Int64(9))]),
            })
            .continuation()
            .map(|after| after.coordinate.clone()),
        Some(Box::from([FetchedCell::Value(Value::Int64(9))])),
        "a carrier binds back as it was read"
    );
    assert_eq!(
        stream(None, 0).unwrap_err().code(),
        "query-clause-invalid",
        "a stream's page holds at least one root"
    );
    let paged = planned(&model, ObjectQuery::filtered(Predicate::Constant(true)))
        .unwrap()
        .paged(2, 0)
        .unwrap();
    assert_eq!(
        paged.continuation(),
        None,
        "a page resumes from no coordinate"
    );
    assert_eq!(
        paged.clone().continued(Continuation {
            delivered: 2,
            coordinate: Box::new([FetchedCell::Value(Value::Int64(9))]),
        }),
        paged,
        "a continuation leaves a page the page it was"
    );
}

#[test]
fn a_sort_key_repeating_an_attribute_in_any_spelling_is_refused() {
    let model = model();
    let ordered = |keys: Vec<(FieldPath, SortDirection, NullPlacement)>| {
        planned(
            &model,
            ObjectQuery {
                order_by: keys
                    .into_iter()
                    .map(|(attribute, direction, nulls)| SortKey {
                        attribute,
                        direction: Some(direction),
                        nulls: Some(nulls),
                    })
                    .collect(),
                ..ObjectQuery::filtered(Predicate::Constant(true))
            },
        )
    };
    let refused = ordered(vec![
        (
            FieldPath::parse("sales.Wallet.id").unwrap(),
            SortDirection::Descending,
            NullPlacement::NullsLast,
        ),
        (
            FieldPath::field("note"),
            SortDirection::Ascending,
            NullPlacement::NullsLast,
        ),
        (
            FieldPath::parse("Wallet.id").unwrap(),
            SortDirection::Ascending,
            NullPlacement::NullsFirst,
        ),
    ]);
    assert_eq!(refused.unwrap_err().code(), "sort-key-duplicate-attribute");
    assert!(
        ordered(vec![
            (
                FieldPath::field("id"),
                SortDirection::Ascending,
                NullPlacement::NullsLast
            ),
            (
                FieldPath::field("note"),
                SortDirection::Ascending,
                NullPlacement::NullsLast
            ),
        ])
        .is_ok()
    );
}

#[test]
fn a_scalar_collection_read_outside_a_quantifier_is_diagnosed() {
    let model = model();
    let tagged = model.entity(&TAGGED).unwrap();
    let code = |query| ReadPlan::new(tagged, query).unwrap_err().code();
    let tags = || FieldPath::parse("Tagged.tags").unwrap();
    let eq = compare(
        Comparison::Eq,
        tags(),
        ScalarInput::Literal(Literal::String("urgent".to_owned())),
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
            FieldPath::element(),
            ScalarInput::Literal(Literal::String("urgent".to_owned())),
        ))),
        "predicate-subject-outside-scope"
    );
    assert_eq!(
        code(ObjectQuery {
            order_by: vec![SortKey {
                attribute: tags(),
                direction: Some(SortDirection::Ascending),
                nulls: Some(NullPlacement::NullsLast),
            }],
            ..ObjectQuery::filtered(Predicate::Constant(true))
        }),
        "scalar-collection-unquantified"
    );
    assert!(ReadPlan::new(tagged, ObjectQuery::filtered(Predicate::Constant(true))).is_ok());
}

#[test]
fn a_scalar_element_has_no_field_and_is_no_entity_to_narrow() {
    let model = model();
    let tagged = model.entity(&TAGGED).unwrap();
    let within_a_tag = |condition| {
        ReadPlan::new(
            tagged,
            ObjectQuery::filtered(Predicate::Quantified {
                quantifier: Quantifier::Any,
                path: FieldPath::parse("Tagged.tags").unwrap(),
                condition: Some(Box::new(condition)),
            }),
        )
        .unwrap_err()
        .code()
    };
    assert_eq!(
        within_a_tag(Predicate::NullCheck {
            subject: FieldPath::parse("length").unwrap(),
            is_null: true,
        }),
        "predicate-subject-outside-scope"
    );
    assert_eq!(
        within_a_tag(Predicate::Narrow {
            path: None,
            selection: SubtypeSelection {
                alternatives: vec!["Tagged".to_owned()],
            },
            operand: Box::new(Predicate::Constant(true)),
        }),
        "predicate-subject-outside-scope"
    );
    assert_eq!(
        planned(
            &model,
            ObjectQuery::filtered(Predicate::Narrow {
                path: Some(FieldPath::field("note")),
                selection: SubtypeSelection {
                    alternatives: vec!["Wallet".to_owned()],
                },
                operand: Box::new(Predicate::Constant(true)),
            }),
        )
        .unwrap_err()
        .code(),
        "path-target-kind-mismatch",
        "a narrowing's path reaches a related entity"
    );
}

#[test]
fn a_range_is_refused_when_its_lower_bound_exceeds_its_upper() {
    let model = model();
    let between = |lower: i64, upper: i64| {
        planned(
            &model,
            ObjectQuery::filtered(Predicate::Between {
                subject: FieldPath::field("id"),
                lower: ScalarInput::Value(Value::Int64(lower)),
                upper: ScalarInput::Value(Value::Int64(upper)),
            }),
        )
    };
    assert_eq!(between(5, 4).unwrap_err().code(), "between-bounds-inverted");
    assert!(between(4, 4).is_ok(), "equal bounds name one value");
}

const ORDER: EntityIdentity = EntityIdentity::new(Some("sales"), "Order");
const ITEM: EntityIdentity = EntityIdentity::new(Some("sales"), "Item");
const SHIPMENT: EntityIdentity = EntityIdentity::new(Some("sales"), "Shipment");

/// Orders reaching their items, which reach their order back, and their
/// notes, which are items too; and shipments holding an address.
fn orders() -> DomainModel {
    let key = || {
        AttributeDeclaration::new("id", NeutralType::Int64, None)
            .primary_key(Some(PrimaryKeyGeneration::ApplicationAssigned))
    };
    form_model(vec![
        EntityDeclaration::new(ORDER)
            .table(Some("orders"))
            .attributes([key()])
            .relationships([
                RelationshipDeclaration::defining(
                    "items",
                    RelationshipCardinality::OneToMany,
                    "id",
                    EntityReference::Exact(ITEM),
                    "orderId",
                    false,
                ),
                RelationshipDeclaration::defining(
                    "notes",
                    RelationshipCardinality::OneToMany,
                    "id",
                    EntityReference::Exact(ITEM),
                    "orderId",
                    false,
                ),
            ]),
        EntityDeclaration::new(ITEM)
            .table(Some("item"))
            .attributes([
                key(),
                AttributeDeclaration::new("orderId", NeutralType::Int64, None),
            ])
            .relationships([RelationshipDeclaration::reverse(
                "order",
                EntityReference::Exact(ORDER),
                "items",
            )]),
        EntityDeclaration::new(SHIPMENT)
            .table(Some("shipment"))
            .attributes([key()])
            .value_objects([ValueObjectOccurrence::new(
                "address",
                None,
                Multiplicity::One,
                true,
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
    ])
    .unwrap()
}

#[test]
fn a_value_object_s_field_is_one_it_declares_and_orders_no_read() {
    let model = orders();
    let shipment = model.entity(&SHIPMENT).unwrap();
    let code = |query| ReadPlan::new(shipment, query).unwrap_err().code();
    assert_eq!(
        code(ObjectQuery::filtered(Predicate::NullCheck {
            subject: FieldPath::parse("Shipment.address.zip").unwrap(),
            is_null: true,
        })),
        "path-unknown-member"
    );
    assert_eq!(
        code(ObjectQuery {
            order_by: vec![SortKey {
                attribute: FieldPath::parse("Shipment.address.city").unwrap(),
                direction: Some(SortDirection::Ascending),
                nulls: Some(NullPlacement::NullsLast),
            }],
            ..ObjectQuery::filtered(Predicate::Constant(true))
        }),
        "query-clause-invalid"
    );
}

fn including(paths: &[&[&'static str]]) -> Result<ReadPlan, Error> {
    included(
        paths
            .iter()
            .map(|segments| IncludePath {
                applies_to: None,
                segments: segments
                    .iter()
                    .map(|name| FieldPath::field(name).into())
                    .collect(),
            })
            .collect(),
    )
}

fn included(includes: Vec<IncludePath>) -> Result<ReadPlan, Error> {
    let model = orders();
    ReadPlan::new(
        model.entity(&ORDER).unwrap(),
        ObjectQuery {
            includes,
            ..ObjectQuery::filtered(Predicate::Constant(true))
        },
    )
}

/// How many of the plan's fetches issue a statement.
fn fetches(plan: &ReadPlan) -> usize {
    plan.fetches()
        .iter()
        .filter(|fetch| fetch.request.is_some())
        .count()
}

#[test]
fn a_repeated_include_path_plans_one_tree_position() {
    let plan = including(&[&["items"], &["items"]]).unwrap();
    assert_eq!(fetches(&plan), 2);
    assert_eq!(plan.includes().included(0).len(), 1);
}

#[test]
fn every_include_path_is_diagnosed_before_one_past_a_back_reference_is_refused() {
    let code = |paths: &[&[&'static str]]| including(paths).map(|_| ()).unwrap_err().code();
    assert_eq!(
        code(&[&["items", "order", "items"]]),
        "deep-fetch-past-back-reference"
    );
    assert_eq!(
        code(&[&["items", "order", "items"], &["lines"]]),
        "path-unknown-member"
    );
    assert_eq!(code(&[&["id"]]), "path-target-kind-mismatch");
    let address = IncludePath {
        applies_to: None,
        segments: vec![FieldPath::field("address").into()],
    };
    let model = orders();
    let shipments = ReadPlan::new(
        model.entity(&SHIPMENT).unwrap(),
        ObjectQuery {
            includes: vec![address],
            ..ObjectQuery::filtered(Predicate::Constant(true))
        },
    );
    assert_eq!(
        shipments.map(|_| ()).unwrap_err().code(),
        "deep-fetch-value-object-segment"
    );
    let dotted = IncludePath {
        applies_to: None,
        segments: vec![FieldPath::through(["items", "order"]).into()],
    };
    assert_eq!(
        included(vec![dotted]).map(|_| ()).unwrap_err().code(),
        "path-target-kind-mismatch"
    );
    assert_eq!(code(&[&[]]), "query-clause-invalid");
}

#[test]
fn a_back_reference_ends_its_path_at_a_tree_position_with_no_fetch() {
    let plan = including(&[&["items", "order"]]).unwrap();
    assert_eq!(fetches(&plan), 2, "the back reference fetches nothing");
    let tree = plan.includes();
    assert_eq!(tree.len(), 3);
    assert!(plan.fetch(2).request.is_none());
    assert_eq!(tree.parent(2), Some((1, 0)));
    assert_eq!(tree.entity(2), tree.entity(0));
    assert_eq!(tree.included(2).len(), 0);
}

#[test]
fn an_include_path_set_plans_alike_however_it_is_ordered_repeated_or_prefixed() {
    let canonical = including(&[&["items", "order"], &["notes"]]).unwrap();
    for spelled in [
        &[&["notes"][..], &["items", "order"]][..],
        &[&["items"], &["notes"], &["items", "order"], &["notes"]],
        &[&["items", "order"], &["items"], &["notes"]],
    ] {
        assert_eq!(including(spelled).unwrap(), canonical, "{spelled:?}");
    }
    let tree = canonical.includes();
    let names: Vec<&str> = tree.included(0).map(|included| &*included.name).collect();
    assert_eq!(names, ["items", "notes"], "in Relationship Identity order");
    assert_eq!(
        canonical.fetch_depths().collect::<Vec<_>>(),
        [1..3, 3..4],
        "breadth first"
    );
}
