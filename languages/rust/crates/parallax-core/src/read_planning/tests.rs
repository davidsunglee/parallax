use super::{Continuation, ReadPlan, RootBind};
use crate::error::Error;
use crate::neutral_type::NeutralType;
use crate::object_query::{IncludePath, ObjectQuery, SortKey, UnbuiltClause};
use crate::port::Bind;
use crate::predicate::{Comparison, Operand, Path, Predicate};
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
    assert_eq!(typed.root_fetch(), built.root_fetch());
    assert_eq!(
        typed.binds(&[RootBind::Operands]),
        [Bind::Scalar(Value::Int64(1))],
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
        .binds(&[RootBind::Rows])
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
        let binds = plan.binds(&[RootBind::Operands, RootBind::Rows, RootBind::Offset]);
        let reads = plan.reads_roots();
        (binds, reads, plan.kept(usize::MAX))
    };
    let counts = |counts: [i64; 2]| {
        counts
            .map(|count| Bind::Scalar(Value::Int64(count)))
            .to_vec()
    };
    assert_eq!(window(None, 2, 0), (counts([3, 0]), true, 2));
    assert_eq!(window(None, 2, 7), (counts([3, 7]), true, 2));
    assert_eq!(window(Some(5), 2, 1), (counts([3, 1]), true, 2));
    assert_eq!(window(Some(5), 2, 3), (counts([2, 3]), true, 2));
    assert_eq!(window(Some(5), 2, 5), (counts([0, 5]), false, 2));
    assert_eq!(window(Some(5), 2, 9), (counts([0, 9]), false, 2));
    assert_eq!(
        window(None, u64::MAX, u64::MAX),
        (counts([i64::MAX, i64::MAX]), true, usize::MAX),
        "a window past what a statement binds reads every root there is"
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
                coordinate: Box::new([Value::Int64(9)]),
            }),
        };
        let rows = plan.binds(&[RootBind::Rows]);
        (rows, plan.reads_roots(), plan.kept(usize::MAX))
    };
    let rows = |rows: i64| vec![Bind::Scalar(Value::Int64(rows))];
    assert_eq!(window(None, 2, 0), (rows(3), true, 2));
    assert_eq!(window(None, 2, 6), (rows(3), true, 2));
    assert_eq!(window(Some(5), 2, 2), (rows(3), true, 2));
    assert_eq!(window(Some(5), 2, 4), (rows(1), true, 2));
    assert_eq!(window(Some(4), 2, 4), (rows(0), false, 2));
    assert_eq!(
        stream(None, 2)
            .unwrap()
            .continued(Continuation {
                delivered: 2,
                coordinate: Box::new([Value::Int64(9)]),
            })
            .binds(&[RootBind::Carrier(0)]),
        [Bind::Scalar(Value::Int64(9))],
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
            coordinate: Box::new([Value::Int64(9)]),
        }),
        paged,
        "a continuation leaves a page the page it was"
    );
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
                    Cardinality::OneToMany,
                    "id",
                    EntityReference::Exact(ITEM),
                    "orderId",
                    false,
                ),
                RelationshipDeclaration::defining(
                    "notes",
                    Cardinality::OneToMany,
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

fn including(paths: &[&[&'static str]]) -> Result<ReadPlan, Error> {
    included(
        paths
            .iter()
            .map(|segments| IncludePath {
                segments: segments.iter().copied().map(Path::member).collect(),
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

/// How many of the plan's tree positions take a fetch.
fn fetches(plan: &ReadPlan) -> usize {
    (0..plan.includes().len())
        .filter(|&tree_position| plan.fetch(tree_position).is_some())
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
        segments: vec![Path::member("address")],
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
        segments: vec![Path::through(["items", "order"])],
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
    assert!(plan.fetch(2).is_none());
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
        tree.depths().collect::<Vec<_>>(),
        [1..3, 3..4],
        "breadth first"
    );
}

#[test]
fn a_clause_parallax_does_not_execute_yet_is_refused_once_the_query_is_diagnosed() {
    let model = model();
    let unbuilt = |clause, predicate| {
        planned(
            &model,
            ObjectQuery {
                unbuilt: Some(clause),
                ..ObjectQuery::filtered(predicate)
            },
        )
        .map(|_| ())
        .unwrap_err()
    };
    for (clause, named) in [
        (UnbuiltClause::ResultNarrowing, "`narrowTo`"),
        (UnbuiltClause::TemporalSelection, "`temporal`"),
        (UnbuiltClause::PredicateNarrowing, "`narrow`"),
        (UnbuiltClause::SourceGuard, "`appliesTo`"),
        (
            UnbuiltClause::SegmentNarrowing,
            "segment narrowing `narrowTo`",
        ),
    ] {
        let error = unbuilt(clause, Predicate::Constant(true));
        assert_eq!(error.code(), "query-feature-unsupported");
        assert!(error.to_string().contains(named), "{error}");
    }
    let undiagnosed = Predicate::NullCheck {
        subject: Path::member("owner"),
        is_null: true,
    };
    assert_eq!(
        unbuilt(UnbuiltClause::TemporalSelection, undiagnosed).code(),
        "path-unknown-member"
    );
}
