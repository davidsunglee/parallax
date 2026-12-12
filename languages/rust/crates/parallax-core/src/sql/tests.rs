use std::borrow::Cow;
use std::num::NonZeroUsize;

use super::{ReadInputs, ReadLock, StatementCache, StatementShape};
use crate::database_binding::{Binding, Location, resolve};
use crate::dialect::Dialect;
use crate::form_model;
use crate::model::{
    AttributeDeclaration, Cardinality, DomainModel, EntityDeclaration, EntityIdentity,
    EntityReference, IndexDeclaration, Inheritance, InheritanceStrategy, NullPlacement,
    PrimaryKeyGeneration, RelationshipDeclaration, SortDirection,
};
use crate::neutral_type::NeutralType;
use crate::object_query::{ObjectQuery, SortKey};
use crate::port::Bind;
use crate::predicate::{Comparison, Operand, Path, Predicate, Quantifier};
use crate::read_planning::{Continuation, ReadPlan};
use crate::value::Value;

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
        subject: Path::member("id"),
        operand: Operand::Managed(Value::Int64(value)),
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
    let binding = Binding::new(
        &Dialect::POSTGRES,
        "schema",
        Some(Location::new(vec!["px".to_owned()])),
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

#[test]
fn a_null_placement_orders_a_nullable_member_alone_and_the_cap_binds_last() {
    let model = model();
    let key = |member, direction, nulls| SortKey {
        attribute: Path::member(member),
        direction,
        nulls,
    };
    let ordered = |keys: Vec<SortKey>, limit| {
        planned(
            &model,
            ObjectQuery {
                order_by: keys,
                limit,
                ..ObjectQuery::filtered(id_is(1))
            },
        )
    };
    for (direction, nulls, term) in [
        (
            SortDirection::Ascending,
            NullPlacement::NullsFirst,
            "t0.note asc nulls first",
        ),
        (
            SortDirection::Descending,
            NullPlacement::NullsLast,
            "t0.note desc nulls last",
        ),
        (
            SortDirection::Descending,
            NullPlacement::NullsFirst,
            "t0.note desc",
        ),
    ] {
        let plan = ordered(
            vec![
                key("note", direction, nulls),
                key("id", SortDirection::Descending, NullPlacement::NullsLast),
            ],
            Some(5),
        );
        assert_eq!(
            sql(&model, &plan),
            format!(
                "select t0.id, t0.note from px.wallet t0 where t0.id = ? \
                 order by {term}, t0.id desc limit ?"
            )
        );
        assert_eq!(
            binds(&model, &plan),
            [Bind::Scalar(Value::Int64(1)), Bind::Scalar(Value::Int64(5))]
        );
    }
    let first = ordered(
        vec![key(
            "id",
            SortDirection::Ascending,
            NullPlacement::NullsFirst,
        )],
        None,
    );
    let last = ordered(
        vec![key(
            "id",
            SortDirection::Ascending,
            NullPlacement::NullsLast,
        )],
        None,
    );
    assert_eq!(first, last, "a member that is never null orders alike");
}

#[test]
fn a_page_orders_by_its_continuation_order_and_binds_its_window_after_its_operands() {
    let model = model();
    let paged = |order_by: Vec<SortKey>, limit, (size, offset)| {
        planned(
            &model,
            ObjectQuery {
                order_by,
                limit,
                ..ObjectQuery::filtered(id_is(1))
            },
        )
        .paged(size, offset)
        .unwrap()
    };
    let note = SortKey {
        attribute: Path::member("note"),
        direction: SortDirection::Descending,
        nulls: NullPlacement::NullsFirst,
    };
    let by_note = paged(vec![note.clone()], None, (2, 4));
    assert_eq!(
        sql(&model, &by_note),
        "select t0.id, t0.note from px.wallet t0 where t0.id = ? \
         order by t0.note desc, t0.id asc limit ? offset ?"
    );
    assert_eq!(
        binds(&model, &by_note),
        [1, 3, 4].map(|value| Bind::Scalar(Value::Int64(value))),
        "the window reads one root past the page"
    );
    let by_key = paged(
        vec![SortKey {
            attribute: Path::member("id"),
            direction: SortDirection::Descending,
            nulls: NullPlacement::NullsLast,
        }],
        Some(5),
        (2, 4),
    );
    assert_eq!(
        sql(&model, &by_key),
        "select t0.id, t0.note from px.wallet t0 where t0.id = ? \
         order by t0.id desc limit ? offset ?",
        "a Sort Key over the primary key already makes the order total"
    );
    assert_eq!(
        binds(&model, &by_key),
        [1, 1, 4].map(|value| Bind::Scalar(Value::Int64(value))),
        "the cap leaves one root past the offset, and no lookahead"
    );
    assert_eq!(
        binds(&model, &paged(Vec::new(), None, (u64::MAX, u64::MAX))),
        [1, i64::MAX, i64::MAX].map(|value| Bind::Scalar(Value::Int64(value))),
        "a window past what a statement binds binds the largest count instead"
    );
    assert_eq!(
        sql(&model, &paged(vec![note], None, (2, 0))),
        sql(&model, &by_note),
        "every page of a query shares one statement text"
    );
}

/// The stream page of `query` after the root whose coordinate is
/// `coordinate`, or its first page.
fn streamed(model: &DomainModel, query: ObjectQuery, coordinate: Option<Vec<Value>>) -> ReadPlan {
    let first = planned(model, query).streamed(2).unwrap();
    match coordinate {
        None => first,
        Some(coordinate) => first.continued(Continuation {
            delivered: 2,
            coordinate: coordinate.into(),
        }),
    }
}

fn sort(member: &'static str, direction: SortDirection, nulls: NullPlacement) -> SortKey {
    SortKey {
        attribute: Path::member(member),
        direction,
        nulls,
    }
}

#[test]
fn a_stream_page_captures_each_coordinate_and_seeks_after_the_last_root_kept() {
    let model = model();
    let by_note = |coordinate| {
        streamed(
            &model,
            ObjectQuery {
                order_by: vec![sort(
                    "note",
                    SortDirection::Descending,
                    NullPlacement::NullsFirst,
                )],
                ..ObjectQuery::filtered(Predicate::Constant(true))
            },
            coordinate,
        )
    };
    let first = by_note(None);
    assert_eq!(
        sql(&model, &first),
        "select t0.id, t0.note, t0.note parallax_seek_0, t0.id parallax_seek_1 \
         from px.wallet t0 order by t0.note desc, t0.id asc limit ?"
    );
    assert_eq!(binds(&model, &first), [Bind::Scalar(Value::Int64(3))]);
    let after = by_note(Some(vec![Value::String("b".into()), Value::Int64(4)]));
    assert_eq!(
        sql(&model, &after),
        "select t0.id, t0.note, t0.note parallax_seek_0, t0.id parallax_seek_1 \
         from px.wallet t0 where t0.note <= ? and (t0.note < ? or (t0.note = ? and \
         (t0.id > ? or t0.id is null))) order by t0.note desc, t0.id asc limit ?",
        "a descending term whose nulls come first leaves them behind the coordinate"
    );
    let note = || Bind::Scalar(Value::String("b".into()));
    assert_eq!(
        binds(&model, &after),
        [
            note(),
            note(),
            note(),
            Bind::Scalar(Value::Int64(4)),
            Bind::Scalar(Value::Int64(3))
        ]
    );
    let null = by_note(Some(vec![Value::Null, Value::Int64(4)]));
    assert_eq!(
        sql(&model, &null),
        "select t0.id, t0.note, t0.note parallax_seek_0, t0.id parallax_seek_1 \
         from px.wallet t0 where (t0.note is not null or (t0.note is null and \
         (t0.id > ? or t0.id is null))) order by t0.note desc, t0.id asc limit ?",
        "a null carrier ties as a null test and binds nothing"
    );
    assert_eq!(
        binds(&model, &null),
        [4, 3].map(|value| Bind::Scalar(Value::Int64(value)))
    );
    assert_eq!(
        sql(
            &model,
            &by_note(Some(vec![Value::String("z".into()), Value::Int64(9)]))
        ),
        sql(&model, &after),
        "every page of one null pattern shares one statement text"
    );
}

#[test]
fn a_seek_whose_leading_nulls_come_last_reads_them_in_a_branch_of_their_own() {
    let model = model();
    let after = |predicate, coordinate| {
        streamed(
            &model,
            ObjectQuery {
                order_by: vec![sort(
                    "note",
                    SortDirection::Ascending,
                    NullPlacement::NullsLast,
                )],
                limit: Some(3),
                ..ObjectQuery::filtered(predicate)
            },
            Some(coordinate),
        )
    };
    let either = Predicate::Or(vec![id_is(1), id_is(2)]);
    let page = after(either, vec![Value::String("b".into()), Value::Int64(4)]);
    let branch = |condition: &str| {
        format!(
            "select t0.id, t0.note, t0.note parallax_seek_0, t0.id parallax_seek_1 \
             from px.wallet t0 where (t0.id = ? or t0.id = ?) and {condition} \
             order by t0.note asc, t0.id asc limit ?"
        )
    };
    assert_eq!(
        sql(&model, &page),
        format!(
            "select u.id, u.note, u.parallax_seek_0, u.parallax_seek_1 from (({}) union all \
             ({})) u order by u.parallax_seek_0 asc, u.parallax_seek_1 asc limit ?",
            branch(
                "t0.note >= ? and (t0.note > ? or t0.note is null or (t0.note = ? and \
                 (t0.id > ? or t0.id is null)))"
            ),
            branch("t0.note is null"),
        ),
        "the query's disjunction is grouped beside the seek"
    );
    let int = |value| Bind::Scalar(Value::Int64(value));
    let note = || Bind::Scalar(Value::String("b".into()));
    assert_eq!(
        binds(&model, &page),
        [
            int(1),
            int(2),
            note(),
            note(),
            note(),
            int(4),
            int(1),
            int(1),
            int(2),
            int(1),
            int(1)
        ],
        "each branch binds the query's operands, the second branch after the first, and \
         every cap reads what the limit leaves after the two roots delivered"
    );
    let nested = after(
        Predicate::And(vec![Predicate::Or(vec![id_is(1), id_is(2)]), id_is(3)]),
        vec![Value::Null, Value::Int64(4)],
    );
    assert!(
        sql(&model, &nested).contains(" where (t0.id = ? or t0.id = ? and t0.id = ?) and "),
        "a conjunction holding an ungrouped disjunction is grouped whole: {}",
        sql(&model, &nested)
    );
    let single = after(id_is(1), vec![Value::Null, Value::Int64(4)]);
    assert!(
        sql(&model, &single).contains(" where t0.id = ? and (t0.note is null and "),
        "a single comparison needs no group: {}",
        sql(&model, &single)
    );
    let spent = after(Predicate::Constant(true), vec![Value::Null, Value::Null]);
    assert!(
        sql(&model, &spent).contains(" where 1 = 0 order by "),
        "a coordinate the ordering placed last is followed by nothing"
    );
}

#[test]
fn a_locking_page_or_two_branch_seek_locks_only_the_rows_it_joins_back_on_the_whole_key() {
    let model = model();
    let int = |value| Bind::Scalar(Value::Int64(value));
    let page = planned(&model, ObjectQuery::filtered(id_is(1)))
        .paged(2, 4)
        .unwrap();
    assert_eq!(
        locked(&model, &page),
        (
            "select t0.id, t0.note from (select t0.id from px.wallet t0 where t0.id = ? \
             order by t0.id asc limit ? offset ?) p join px.wallet t0 on p.id = t0.id \
             order by t0.id asc for share of t0"
                .to_owned(),
            vec![int(1), int(3), int(4)]
        ),
        "the offset skips rows in an unlocked candidate relation"
    );
    let everything = || ObjectQuery::filtered(Predicate::Constant(true));
    let first = streamed(&model, everything(), None);
    assert_eq!(
        locked(&model, &first).0,
        format!("{} for share of t0", sql(&model, &first)),
        "a first page locks its one select"
    );
    let by_note = |direction, nulls| {
        streamed(
            &model,
            ObjectQuery {
                order_by: vec![sort("note", direction, nulls)],
                ..everything()
            },
            Some(vec![Value::String("b".into()), Value::Int64(4)]),
        )
    };
    let one_branch = by_note(SortDirection::Descending, NullPlacement::NullsFirst);
    assert_eq!(
        locked(&model, &one_branch).0,
        format!("{} for share of t0", sql(&model, &one_branch)),
        "a one-branch seek locks its one select"
    );
    let two_branches = by_note(SortDirection::Ascending, NullPlacement::NullsLast);
    let (unlocked, unlocked_binds) = rendered(&model, &two_branches);
    let union = unlocked
        .strip_prefix("select u.id, u.note, u.parallax_seek_0, u.parallax_seek_1 from ")
        .and_then(|rest| {
            rest.strip_suffix(" u order by u.parallax_seek_0 asc, u.parallax_seek_1 asc limit ?")
        })
        .unwrap();
    assert_eq!(
        locked(&model, &two_branches),
        (
            format!(
                "select t0.id, t0.note, t0.note parallax_seek_0, t0.id parallax_seek_1 \
                 from {union} u join px.wallet t0 on u.id = t0.id \
                 order by t0.note asc, t0.id asc limit ? for share of t0"
            ),
            unlocked_binds
        ),
        "both branches stay unlocked, and the outer select reads, orders and caps the table's rows"
    );
}

#[test]
fn a_locking_page_joins_back_on_the_key_column_as_its_table_spells_it() {
    let model = form_model(vec![
        EntityDeclaration::new(SALES)
            .table(Some("wallet"))
            .attributes([
                AttributeDeclaration::new("id", NeutralType::Int64, Some("Wallet Id".into()))
                    .primary_key(Some(PrimaryKeyGeneration::ApplicationAssigned)),
                AttributeDeclaration::new("note", NeutralType::String, None).nullable(true),
            ]),
    ])
    .unwrap();
    let page = planned(&model, ObjectQuery::filtered(Predicate::Constant(true)))
        .paged(2, 0)
        .unwrap();
    assert_eq!(
        locked(&model, &page).0,
        "select t0.\"Wallet Id\", t0.note from (select t0.\"Wallet Id\" from px.wallet t0 \
         order by t0.\"Wallet Id\" asc limit ? offset ?) p join px.wallet t0 \
         on p.\"Wallet Id\" = t0.\"Wallet Id\" order by t0.\"Wallet Id\" asc for share of t0"
    );
}

#[test]
fn a_captured_coordinate_takes_an_alias_no_column_of_the_model_spells() {
    let model = form_model(vec![
        EntityDeclaration::new(SALES)
            .table(Some("wallet"))
            .attributes([AttributeDeclaration::new(
                "id",
                NeutralType::Int64,
                Some("parallax_seek_0".into()),
            )
            .primary_key(Some(PrimaryKeyGeneration::ApplicationAssigned))]),
    ])
    .unwrap();
    let plan = streamed(
        &model,
        ObjectQuery::filtered(Predicate::Constant(true)),
        None,
    );
    assert_eq!(
        sql(&model, &plan),
        "select t0.parallax_seek_0, t0.parallax_seek_0 parallax_seek_1 from px.wallet t0 \
         order by t0.parallax_seek_0 asc limit ?"
    );
}

const CUSTOMER: EntityIdentity = EntityIdentity::new(Some("sales"), "Customer");
const ORDER: EntityIdentity = EntityIdentity::new(Some("sales"), "Order");
const ITEM: EntityIdentity = EntityIdentity::new(Some("sales"), "Item");
const REGION: EntityIdentity = EntityIdentity::new(Some("sales"), "Region");
const COURIER: EntityIdentity = EntityIdentity::new(Some("sales"), "Courier");
const CARD: EntityIdentity = EntityIdentity::new(Some("sales"), "Card");

/// Orders of customers, each holding items. An order reaches its customer
/// and its courier by keys that prove one candidate, and its region by an
/// order reference that does not, as a customer reaches its card. A region
/// reaches its manager by a key.
fn sales() -> DomainModel {
    let key = || {
        AttributeDeclaration::new("id", NeutralType::Int64, None)
            .primary_key(Some(PrimaryKeyGeneration::ApplicationAssigned))
    };
    let text = |name| AttributeDeclaration::new(name, NeutralType::String, None);
    let reference = |name| AttributeDeclaration::new(name, NeutralType::Int64, None).nullable(true);
    let to_one = |name, cardinality, source, target: EntityIdentity, attribute| {
        RelationshipDeclaration::defining(
            name,
            cardinality,
            source,
            EntityReference::Exact(target),
            attribute,
            false,
        )
    };
    form_model(vec![
        EntityDeclaration::new(CUSTOMER)
            .table(Some("customer"))
            .attributes([key(), text("name"), text("tier").nullable(true)])
            .relationships([
                RelationshipDeclaration::reverse(
                    "orders",
                    EntityReference::Exact(ORDER),
                    "customer",
                ),
                to_one("card", Cardinality::OneToOne, "id", CARD, "customerId"),
            ]),
        EntityDeclaration::new(CARD)
            .table(Some("card"))
            .attributes([key(), reference("customerId"), text("number")]),
        EntityDeclaration::new(ORDER)
            .table(Some("orders"))
            .attributes([key(), reference("customerId"), text("status")])
            .relationships([
                to_one(
                    "customer",
                    Cardinality::ManyToOne,
                    "customerId",
                    CUSTOMER,
                    "id",
                ),
                to_one("region", Cardinality::OneToOne, "id", REGION, "orderId"),
                to_one("courier", Cardinality::OneToOne, "id", COURIER, "orderId"),
                RelationshipDeclaration::defining(
                    "items",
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
                text("sku"),
                AttributeDeclaration::new("quantity", NeutralType::Int32, None).nullable(true),
            ])
            .relationships([RelationshipDeclaration::reverse(
                "order",
                EntityReference::Exact(ORDER),
                "items",
            )]),
        EntityDeclaration::new(REGION)
            .table(Some("region"))
            .attributes([
                key(),
                reference("orderId"),
                text("label"),
                reference("managerId"),
            ])
            .relationships([to_one(
                "manager",
                Cardinality::ManyToOne,
                "managerId",
                CUSTOMER,
                "id",
            )]),
        EntityDeclaration::new(COURIER)
            .table(Some("courier"))
            .attributes([key(), reference("orderId"), text("name")])
            .indices([IndexDeclaration::new("courier_order", ["orderId"], true)]),
    ])
    .unwrap()
}

fn path(text: &str) -> Path {
    Path::parse(text).unwrap()
}

fn text_is(subject: &str, value: &str) -> Predicate {
    Predicate::Compare {
        operator: Comparison::Eq,
        subject: path(subject),
        operand: Operand::Managed(Value::String(value.to_owned())),
    }
}

fn quantified(
    quantifier: Quantifier,
    relationship: &str,
    condition: Option<Predicate>,
) -> Predicate {
    Predicate::Quantified {
        quantifier,
        relationship: path(relationship),
        condition: condition.map(Box::new),
    }
}

fn presence(relationship: &str, condition: Option<Predicate>, negated: bool) -> Predicate {
    Predicate::Presence {
        relationship: path(relationship),
        condition: condition.map(Box::new),
        negated,
    }
}

/// The `where` clause `predicate` renders over `entity`, after the joins
/// it opens, and the values it binds.
fn navigated(entity: &EntityIdentity, predicate: Predicate) -> (String, Vec<Bind>) {
    let model = sales();
    let plan = ReadPlan::new(
        model.entity(entity).unwrap(),
        ObjectQuery::filtered(predicate),
    )
    .unwrap();
    let sql = sql(&model, &plan);
    let (_, from) = sql.split_once(" from ").unwrap();
    (from.to_owned(), binds(&model, &plan))
}

fn text(value: &str) -> Bind {
    Bind::Scalar(Value::String(value.to_owned()))
}

#[test]
fn a_dotted_path_through_proven_to_one_hops_shares_one_left_join_per_hop() {
    assert_eq!(
        navigated(&ORDER, text_is("Order.customer.name", "Ada")),
        (
            "px.orders t0 left join px.customer t1 on t1.id = t0.customer_id \
             where t1.name = ?"
                .to_owned(),
            vec![text("Ada")]
        )
    );
    assert_eq!(
        navigated(
            &ITEM,
            Predicate::And(vec![
                text_is("Item.order.customer.name", "Ada"),
                text_is("Item.order.status", "open"),
                Predicate::Not(Box::new(text_is("Item.order.customer.tier", "gold"))),
            ])
        ),
        (
            "px.item t0 left join px.orders t1 on t1.id = t0.order_id \
             left join px.customer t2 on t2.id = t1.customer_id \
             where t2.name = ? and t1.status = ? and not t2.tier = ?"
                .to_owned(),
            vec![text("Ada"), text("open"), text("gold")]
        )
    );
    assert_eq!(
        navigated(&ORDER, text_is("Order.courier.name", "Swift")).0,
        "px.orders t0 left join px.courier t1 on t1.order_id = t0.id where t1.name = ?",
        "a unique index of the correlated member alone proves one candidate"
    );
}

#[test]
fn a_hop_no_key_proves_unique_reads_through_a_correlated_scalar_subquery() {
    assert_eq!(
        navigated(&ORDER, text_is("Order.region.label", "North")).0,
        "px.orders t0 where (select t1.label from px.region t1 where t1.order_id = t0.id) = ?"
    );
    assert_eq!(
        navigated(&ITEM, text_is("Item.order.region.label", "North")).0,
        "px.item t0 left join px.orders t1 on t1.id = t0.order_id \
         where (select t2.label from px.region t2 \
         where t2.order_id = t1.id and t1.id = t0.order_id) = ?",
        "past the shared hops, the subquery repeats the terms of the join it starts from"
    );
    assert_eq!(
        navigated(&ORDER, text_is("Order.region.manager.name", "Ada")).0,
        "px.orders t0 where (select (select t1.name from px.customer t1 \
         where t1.id = t2.manager_id) from px.region t2 where t2.order_id = t0.id) = ?",
        "a proven hop past an unproven one shares nothing, and aliases follow the sources"
    );
}

#[test]
fn a_quantifier_is_a_correlated_existence_and_all_takes_unknown_as_a_counterexample() {
    assert_eq!(
        navigated(
            &ORDER,
            quantified(
                Quantifier::Any,
                "Order.items",
                Some(Predicate::Or(vec![
                    text_is("sku", "a"),
                    text_is("sku", "b")
                ]))
            )
        ),
        (
            "px.orders t0 where exists (select 1 from px.item t1 \
             where t1.order_id = t0.id and (t1.sku = ? or t1.sku = ?))"
                .to_owned(),
            vec![text("a"), text("b")]
        )
    );
    assert_eq!(
        navigated(
            &ORDER,
            quantified(Quantifier::All, "Order.items", Some(text_is("sku", "a")))
        )
        .0,
        "px.orders t0 where not exists (select 1 from px.item t1 \
         where t1.order_id = t0.id and not (t1.sku = ?) is true)"
    );
    assert_eq!(
        navigated(&ORDER, quantified(Quantifier::None, "Order.items", None)).0,
        "px.orders t0 where not exists (select 1 from px.item t1 where t1.order_id = t0.id)"
    );
    assert_eq!(
        navigated(&ORDER, quantified(Quantifier::All, "Order.items", None)).0,
        "px.orders t0 where not exists (select 1 from px.item t1 \
         where t1.order_id = t0.id and not (1 = 1) is true)",
        "a universal that states no condition holds of every element"
    );
    assert_eq!(
        navigated(
            &ORDER,
            quantified(
                Quantifier::Any,
                "Order.items",
                Some(text_is("order.customer.name", "Ada"))
            )
        )
        .0,
        "px.orders t0 where exists (select 1 from px.item t1 \
         left join px.orders t2 on t2.id = t1.order_id \
         left join px.customer t3 on t3.id = t2.customer_id \
         where t1.order_id = t0.id and t3.name = ?)",
        "a quantifier's scope shares the hops its own condition reads"
    );
}

#[test]
fn a_quantifier_through_a_to_one_shares_its_hops_only_where_its_condition_reads_its_row() {
    assert_eq!(
        navigated(
            &ITEM,
            quantified(
                Quantifier::Any,
                "Item.order.items",
                Some(text_is("sku", "a"))
            )
        )
        .0,
        "px.item t0 left join px.orders t1 on t1.id = t0.order_id \
         where exists (select 1 from px.item t2 where t2.order_id = t1.id and t2.sku = ?)"
    );
    assert_eq!(
        navigated(
            &ITEM,
            quantified(
                Quantifier::None,
                "Item.order.items",
                Some(text_is("order.customer.name", "Ada"))
            )
        )
        .0,
        "px.item t0 where coalesce((select not exists (select 1 from px.item t1 \
         where t1.order_id = t4.id and (select (select t2.name from px.customer t2 \
         where t2.id = t3.customer_id) from px.orders t3 where t3.id = t1.order_id) = ?) \
         from px.orders t4 where t4.id = t0.order_id), true)",
        "inside a scalar subquery nothing is shared, and a missing hop leaves no element"
    );
    assert_eq!(
        navigated(
            &ITEM,
            quantified(
                Quantifier::None,
                "Item.order.region.manager.orders",
                Some(text_is("status", "open"))
            )
        )
        .0,
        "px.item t0 left join px.orders t1 on t1.id = t0.order_id \
         where coalesce((select coalesce((select not exists (select 1 from px.orders t2 \
         where t2.customer_id = t3.id and t2.status = ?) from px.customer t3 \
         where t3.id = t4.manager_id), true) from px.region t4 \
         where t4.order_id = t1.id and t1.id = t0.order_id), true)"
    );
}

#[test]
fn a_presence_is_a_correlated_existence_or_reads_a_join_another_operation_shares() {
    assert_eq!(
        navigated(&ORDER, presence("Order.customer", None, false)).0,
        "px.orders t0 where exists (select 1 from px.customer t1 where t1.id = t0.customer_id)"
    );
    assert_eq!(
        navigated(
            &ORDER,
            presence("Order.customer", Some(text_is("tier", "gold")), true)
        )
        .0,
        "px.orders t0 where not exists (select 1 from px.customer t1 \
         where t1.id = t0.customer_id and t1.tier = ?)"
    );
    assert_eq!(
        navigated(
            &ORDER,
            Predicate::And(vec![
                presence("Order.customer", None, true),
                presence("Order.customer", Some(text_is("tier", "gold")), false),
                presence("Order.customer", Some(text_is("tier", "gold")), true),
                presence("Order.customer", None, false),
                text_is("Order.customer.name", "Ada"),
            ])
        ),
        (
            "px.orders t0 left join px.customer t1 on t1.id = t0.customer_id \
             where t1.id is null \
             and case when t1.id is null then false else (t1.tier = ?) is true end \
             and not case when t1.id is null then false else (t1.tier = ?) is true end \
             and not t1.id is null and t1.name = ?"
                .to_owned(),
            vec![text("gold"), text("gold"), text("Ada")]
        ),
        "a presence reads the join an operation after it opens"
    );
    assert_eq!(
        navigated(
            &ORDER,
            Predicate::And(vec![
                presence(
                    "Order.customer",
                    Some(quantified(Quantifier::Any, "orders", None)),
                    false
                ),
                text_is("Order.customer.name", "Ada"),
            ])
        )
        .0,
        "px.orders t0 left join px.customer t1 on t1.id = t0.customer_id \
         where exists (select 1 from px.customer t2 where t2.id = t0.customer_id \
         and exists (select 1 from px.orders t3 where t3.customer_id = t2.id)) and t1.name = ?",
        "a match whose condition reads other rows keeps its own existence"
    );
    assert_eq!(
        navigated(&ORDER, presence("Order.region.manager", None, true)).0,
        "px.orders t0 where not coalesce((select exists (select 1 from px.customer t1 \
         where t1.id = t2.manager_id) from px.region t2 where t2.order_id = t0.id), false)"
    );
    assert_eq!(
        navigated(&ITEM, presence("Item.order.region", None, false)).0,
        "px.item t0 left join px.orders t1 on t1.id = t0.order_id \
         where exists (select 1 from px.region t2 where t2.order_id = t1.id)",
        "a presence opens no join of its own target"
    );
}

fn compared(operator: Comparison, subject: &str, value: Value) -> Predicate {
    Predicate::Compare {
        operator,
        subject: path(subject),
        operand: Operand::Managed(value),
    }
}

#[test]
fn every_operation_reads_its_field_through_the_hops_its_path_names() {
    let between = |subject: &str| Predicate::Between {
        subject: path(subject),
        lower: Operand::Managed(Value::Int64(1)),
        upper: Operand::Managed(Value::Int64(9)),
    };
    let named = |subject: &str| Predicate::Membership {
        subject: path(subject),
        operands: vec![Operand::Managed(Value::String("Ada".to_owned()))],
        negated: false,
    };
    let like = |subject: &str| Predicate::Match {
        operator: crate::predicate::StringMatch::StartsWith,
        subject: path(subject),
        pattern: "A".to_owned(),
        case_insensitive: true,
    };
    let unknown_tier = |subject: &str| Predicate::NullCheck {
        subject: path(subject),
        is_null: true,
    };
    assert_eq!(
        navigated(
            &ORDER,
            Predicate::And(vec![
                between("Order.customer.id"),
                Predicate::Or(vec![
                    unknown_tier("Order.customer.tier"),
                    like("Order.customer.name"),
                ]),
                Predicate::Group(Box::new(Predicate::Not(Box::new(named(
                    "Order.customer.name"
                ))))),
                named("Order.region.label"),
                Predicate::Constant(true),
            ])
        )
        .0,
        "px.orders t0 left join px.customer t1 on t1.id = t0.customer_id \
         where t1.id between ? and ? and t1.tier is null or lower(t1.name) like lower(?) \
         and (not t1.name = any(cast(? as text[]))) \
         and (select t2.label from px.region t2 where t2.order_id = t0.id) \
         = any(cast(? as text[])) and 1 = 1"
    );
    assert_eq!(
        navigated(
            &ITEM,
            compared(
                Comparison::Eq,
                "Item.order.customer.card.number",
                Value::String("1".to_owned())
            )
        )
        .0,
        "px.item t0 left join px.orders t1 on t1.id = t0.order_id \
         left join px.customer t2 on t2.id = t1.customer_id \
         where (select t3.number from px.card t3 \
         where t3.customer_id = t2.id and t1.id = t0.order_id and t2.id = t1.customer_id) = ?",
        "a confined subquery repeats the terms of every join it is reached through, in join order"
    );
}

#[test]
fn a_match_reads_a_shared_join_only_where_its_condition_reads_that_row_alone() {
    let status = || text_is("Item.order.status", "open");
    let joined = |condition| {
        navigated(
            &ITEM,
            Predicate::And(vec![
                status(),
                presence("Item.order", Some(condition), false),
            ]),
        )
        .0
    };
    assert_eq!(
        joined(Predicate::And(vec![
            Predicate::Or(vec![
                text_is("status", "open"),
                Predicate::Not(Box::new(Predicate::Group(Box::new(text_is(
                    "status", "shut"
                ))))),
            ]),
            presence("customer", None, false),
            Predicate::Constant(true),
        ])),
        "px.item t0 left join px.orders t1 on t1.id = t0.order_id \
         where t1.status = ? and case when t1.id is null then false \
         else (t1.status = ? or not (t1.status = ?) and exists (select 1 from px.customer t2 \
         where t2.id = t1.customer_id) and 1 = 1) is true end"
    );
    for (condition, reads) in [
        (
            presence("customer", Some(text_is("tier", "gold")), false),
            "a match",
        ),
        (text_is("customer.name", "Ada"), "a further hop"),
        (quantified(Quantifier::Any, "items", None), "a quantifier"),
    ] {
        let sql = joined(condition);
        assert!(
            sql.contains("and exists (select 1 from px.orders t2") && !sql.contains("case when"),
            "a condition reading {reads} keeps the match's own existence: {sql}"
        );
    }
    assert_eq!(
        navigated(
            &ITEM,
            Predicate::And(vec![
                presence("Item.order.customer", None, true),
                text_is("Item.order.customer.name", "Ada"),
            ])
        )
        .0,
        "px.item t0 left join px.orders t1 on t1.id = t0.order_id \
         left join px.customer t2 on t2.id = t1.customer_id \
         where t2.id is null and t2.name = ?",
        "a presence past a shared hop reads the join of its target from that hop's join"
    );
}

const PAYMENT: EntityIdentity = EntityIdentity::new(Some("billing"), "Payment");
const ONLINE: EntityIdentity = EntityIdentity::new(Some("billing"), "OnlinePayment");
const IN_STORE: EntityIdentity = EntityIdentity::new(Some("billing"), "InStorePayment");

/// Payments in one shared table: card and wallet payments under the abstract
/// online payment, and cash under the abstract in-store payment.
fn billing() -> DomainModel {
    let member = |name| AttributeDeclaration::new(name, NeutralType::String, None).nullable(true);
    let parent = |identity| EntityReference::Exact(identity);
    let concrete = |name, parent_identity, tag, attribute| {
        EntityDeclaration::new(EntityIdentity::new(Some("billing"), name))
            .attributes([member(attribute)])
            .inheritance(Some(Inheritance::ConcreteSubtype {
                parent: parent(parent_identity),
                tag_value: Some(Cow::Borrowed(tag)),
            }))
    };
    let abstract_subtype = |identity, attribute| {
        EntityDeclaration::new(identity)
            .attributes([member(attribute)])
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
                member("amount"),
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

fn family_read(entity: &EntityIdentity) -> (String, Vec<Bind>) {
    let model = billing();
    let plan = ReadPlan::new(
        model.entity(entity).unwrap(),
        ObjectQuery::filtered(Predicate::Constant(true)),
    )
    .unwrap();
    rendered(&model, &plan)
}

#[test]
fn an_abstract_read_projects_its_concretes_columns_and_the_tag_and_guards_below_the_root() {
    assert_eq!(
        family_read(&PAYMENT),
        (
            "select t0.id, t0.kind, t0.amount, t0.gateway, t0.till, t0.network, t0.tendered, \
             t0.provider from px.payment t0"
                .to_owned(),
            vec![]
        )
    );
    assert_eq!(
        family_read(&ONLINE),
        (
            "select t0.id, t0.kind, t0.amount, t0.gateway, t0.network, t0.provider from \
             px.payment t0 where t0.kind in (?, ?)"
                .to_owned(),
            vec![text("card"), text("wallet")]
        )
    );
    assert_eq!(
        family_read(&IN_STORE),
        (
            "select t0.id, t0.kind, t0.amount, t0.till, t0.tendered from px.payment t0 \
             where t0.kind = ?"
                .to_owned(),
            vec![text("cash")]
        )
    );
}

const DOCUMENT: EntityIdentity = EntityIdentity::new(Some("docs"), "Document");
const FINANCIAL: EntityIdentity = EntityIdentity::new(Some("docs"), "FinancialDocument");
const INVOICE: EntityIdentity = EntityIdentity::new(Some("docs"), "Invoice");

/// Documents in tables of their own: invoices and receipts under the
/// abstract financial document, and memos directly under the root.
fn documents() -> DomainModel {
    let text = |name, length| {
        AttributeDeclaration::new(name, NeutralType::String, None).max_length(Some(length))
    };
    let amount = |name| {
        AttributeDeclaration::new(name, NeutralType::numeric(18, 2).unwrap(), None).nullable(true)
    };
    let concrete = |name, table, parent, attribute| {
        EntityDeclaration::new(EntityIdentity::new(Some("docs"), name))
            .table(Some(table))
            .attributes([attribute])
            .inheritance(Some(Inheritance::ConcreteSubtype {
                parent: EntityReference::Exact(parent),
                tag_value: None,
            }))
    };
    form_model(vec![
        EntityDeclaration::new(DOCUMENT)
            .attributes([
                AttributeDeclaration::new("id", NeutralType::Int64, None)
                    .primary_key(Some(PrimaryKeyGeneration::ApplicationAssigned)),
                text("title", 64),
                AttributeDeclaration::new("folderId", NeutralType::Int64, None).nullable(true),
            ])
            .inheritance(Some(Inheritance::Root(
                InheritanceStrategy::TablePerConcreteSubtype,
            ))),
        EntityDeclaration::new(FINANCIAL)
            .attributes([text("currency", 3)])
            .inheritance(Some(Inheritance::AbstractSubtype {
                parent: EntityReference::Exact(DOCUMENT),
            })),
        concrete("Invoice", "invoice", FINANCIAL, amount("amountDue")),
        concrete("Receipt", "receipt", FINANCIAL, amount("paidAmount")),
        concrete("Memo", "memo", DOCUMENT, text("body", 64).nullable(true)),
    ])
    .unwrap()
}

fn documents_read(entity: &EntityIdentity, query: ObjectQuery) -> (DomainModel, ReadPlan) {
    let model = documents();
    let plan = ReadPlan::new(model.entity(entity).unwrap(), query).unwrap();
    (model, plan)
}

const INVOICE_CELLS: &str = "t0.id, t0.title, t0.folder_id, t0.currency, t0.amount_due, \
     cast(null as varchar(64)) body, cast(null as decimal(18, 2)) paid_amount, \
     'Invoice' family_variant from px.invoice t0";
const MEMO_CELLS: &str = "t0.id, t0.title, t0.folder_id, cast(null as varchar(3)) currency, \
     cast(null as decimal(18, 2)) amount_due, t0.body, cast(null as decimal(18, 2)) paid_amount, \
     'Memo' family_variant from px.memo t0";
const RECEIPT_CELLS: &str = "t0.id, t0.title, t0.folder_id, t0.currency, \
     cast(null as decimal(18, 2)) amount_due, cast(null as varchar(64)) body, t0.paid_amount, \
     'Receipt' family_variant from px.receipt t0";

#[test]
fn a_read_of_concretes_in_tables_of_their_own_unions_one_padded_branch_per_table() {
    let everything = || ObjectQuery::filtered(Predicate::Constant(true));
    let (model, root) = documents_read(&DOCUMENT, everything());
    assert_eq!(
        rendered(&model, &root),
        (
            format!(
                "select {INVOICE_CELLS} union all select {MEMO_CELLS} union all select \
                 {RECEIPT_CELLS}"
            ),
            vec![]
        ),
        "each branch projects every cell in tier and declaration order, a typed null where \
         its table stores none, and its concrete's variant spelling"
    );
    let (model, financial) = documents_read(
        &FINANCIAL,
        ObjectQuery::filtered(Predicate::Compare {
            operator: Comparison::Eq,
            subject: Path::member("currency"),
            operand: Operand::Managed(Value::String("EUR".into())),
        }),
    );
    assert_eq!(
        rendered(&model, &financial),
        (
            "select t0.id, t0.title, t0.folder_id, t0.currency, t0.amount_due, \
             cast(null as decimal(18, 2)) paid_amount, 'Invoice' family_variant from px.invoice \
             t0 where t0.currency = ? union all select t0.id, t0.title, t0.folder_id, \
             t0.currency, cast(null as decimal(18, 2)) amount_due, t0.paid_amount, 'Receipt' \
             family_variant from px.receipt t0 where t0.currency = ?"
                .to_owned(),
            vec![text("EUR"), text("EUR")]
        ),
        "an abstract subtype reads its own concretes' tables, each binding the condition"
    );
    let (model, invoice) = documents_read(&INVOICE, everything());
    assert_eq!(
        sql(&model, &invoice),
        "select t0.id, t0.title, t0.folder_id, t0.currency, t0.amount_due from px.invoice t0",
        "a concrete reads its own table alone"
    );
}

#[test]
fn an_ordered_or_capped_union_is_ordered_and_capped_outside_its_branches() {
    let title = SortKey {
        attribute: Path::member("title"),
        direction: SortDirection::Descending,
        nulls: NullPlacement::NullsFirst,
    };
    let union = format!(
        "(select {INVOICE_CELLS} union all select {MEMO_CELLS} union all select \
         {RECEIPT_CELLS}) u"
    );
    let through = "select u.id, u.title, u.folder_id, u.currency, u.amount_due, u.body, \
         u.paid_amount, u.family_variant from";
    let (model, capped) = documents_read(
        &DOCUMENT,
        ObjectQuery {
            order_by: vec![title.clone()],
            limit: Some(2),
            ..ObjectQuery::filtered(Predicate::Constant(true))
        },
    );
    assert_eq!(
        rendered(&model, &capped),
        (
            format!("{through} {union} order by u.title desc limit ?"),
            vec![Bind::Scalar(Value::Int64(2))]
        )
    );
    let (model, limited) = documents_read(
        &DOCUMENT,
        ObjectQuery {
            limit: Some(2),
            ..ObjectQuery::filtered(Predicate::Constant(true))
        },
    );
    assert_eq!(
        sql(&model, &limited),
        format!("{through} {union} limit ?"),
        "an unordered cap caps the union whole"
    );
    let (model, ordered) = documents_read(
        &DOCUMENT,
        ObjectQuery {
            order_by: vec![title.clone()],
            ..ObjectQuery::filtered(Predicate::Constant(true))
        },
    );
    assert_eq!(
        sql(&model, &ordered),
        format!("{through} {union} order by u.title desc")
    );
    let (model, page) = documents_read(
        &DOCUMENT,
        ObjectQuery {
            order_by: vec![title],
            ..ObjectQuery::filtered(Predicate::Constant(true))
        },
    );
    let page = page.paged(1, 1).unwrap();
    assert_eq!(
        rendered(&model, &page),
        (
            format!("{through} {union} order by u.title desc, u.id asc limit ? offset ?"),
            [2, 1].map(|value| Bind::Scalar(Value::Int64(value))).into()
        ),
        "a page windows the union, and its count and offset bind after every branch"
    );
}

#[test]
fn a_union_stream_page_seeks_in_each_branch_and_reads_the_null_tail_in_a_branch_per_table() {
    let (model, plan) = documents_read(
        &FINANCIAL,
        ObjectQuery {
            order_by: vec![sort(
                "folderId",
                SortDirection::Ascending,
                NullPlacement::NullsLast,
            )],
            ..ObjectQuery::filtered(Predicate::Constant(true))
        },
    );
    let first = plan.streamed(2).unwrap();
    let invoice = "t0.id, t0.title, t0.folder_id, t0.currency, t0.amount_due, \
         cast(null as decimal(18, 2)) paid_amount, 'Invoice' family_variant, \
         t0.folder_id parallax_seek_0, t0.id parallax_seek_1 from px.invoice t0";
    let receipt = "t0.id, t0.title, t0.folder_id, t0.currency, \
         cast(null as decimal(18, 2)) amount_due, t0.paid_amount, 'Receipt' family_variant, \
         t0.folder_id parallax_seek_0, t0.id parallax_seek_1 from px.receipt t0";
    let outer = "select u.id, u.title, u.folder_id, u.currency, u.amount_due, u.paid_amount, \
         u.family_variant, u.parallax_seek_0, u.parallax_seek_1 from";
    let order = "order by u.folder_id asc, u.id asc limit ?";
    assert_eq!(
        sql(&model, &first),
        format!("{outer} (select {invoice} union all select {receipt}) u {order}")
    );
    let after = first.continued(Continuation {
        delivered: 2,
        coordinate: [Value::Int64(100), Value::Int64(4)].into(),
    });
    let seek = "t0.folder_id >= ? and (t0.folder_id > ? or t0.folder_id is null or \
         (t0.folder_id = ? and (t0.id > ? or t0.id is null)))";
    let (text, binds) = rendered(&model, &after);
    assert_eq!(
        text,
        format!(
            "{outer} (select {invoice} where {seek} union all select {receipt} where {seek} \
             union all select {invoice} where t0.folder_id is null union all select {receipt} \
             where t0.folder_id is null) u {order}"
        ),
        "each table's branch seeks, and each reads the nulls its range leaves out after them"
    );
    let int = |value| Bind::Scalar(Value::Int64(value));
    assert_eq!(
        binds,
        [100, 100, 100, 4, 100, 100, 100, 4, 3].map(int),
        "every branch binds its own carriers, and the cap binds last"
    );
}

#[test]
fn a_union_cell_keeps_its_column_name_only_where_no_other_cell_spells_it() {
    const RECORD: EntityIdentity = EntityIdentity::new(Some("catalog"), "Record");
    let shared = |namespace, table, attribute| {
        EntityDeclaration::new(EntityIdentity::new(Some(namespace), "SharedVariant"))
            .table(Some(table))
            .attributes([AttributeDeclaration::new(
                attribute,
                NeutralType::String,
                Some(Cow::Borrowed("parallax_attr_0")),
            )
            .max_length(Some(64))])
            .inheritance(Some(Inheritance::ConcreteSubtype {
                parent: EntityReference::Exact(RECORD),
                tag_value: None,
            }))
    };
    let model = form_model(vec![
        EntityDeclaration::new(RECORD)
            .attributes([
                AttributeDeclaration::new("id", NeutralType::Int64, None)
                    .primary_key(Some(PrimaryKeyGeneration::ApplicationAssigned)),
                AttributeDeclaration::new(
                    "variantMarker",
                    NeutralType::String,
                    Some(Cow::Borrowed("family_variant")),
                )
                .max_length(Some(64)),
            ])
            .inheritance(Some(Inheritance::Root(
                InheritanceStrategy::TablePerConcreteSubtype,
            ))),
        shared("archive", "archive_shared", "archiveLabel"),
        shared("catalog", "catalog_shared", "catalogLabel"),
    ])
    .unwrap();
    let plan = ReadPlan::new(
        model.entity(&RECORD).unwrap(),
        ObjectQuery::filtered(Predicate::Constant(true)),
    )
    .unwrap();
    assert_eq!(
        sql(&model, &plan),
        "select t0.id, t0.family_variant parallax_attr_1, t0.parallax_attr_0 parallax_attr_2, \
         cast(null as varchar(64)) parallax_attr_3, 'archive.SharedVariant' family_variant \
         from px.archive_shared t0 union all select t0.id, t0.family_variant parallax_attr_1, \
         cast(null as varchar(64)) parallax_attr_2, t0.parallax_attr_0 parallax_attr_3, \
         'catalog.SharedVariant' family_variant from px.catalog_shared t0",
        "concretes sharing a local name are spelled by their canonical names"
    );
}

#[test]
fn a_branch_pads_each_cell_its_table_stores_no_column_for_with_a_null_of_the_column_s_type() {
    const SAMPLE: EntityIdentity = EntityIdentity::new(None, "Sample");
    let typed = [
        ("flag", NeutralType::Boolean, None),
        ("small", NeutralType::Int32, None),
        ("large", NeutralType::Int64, None),
        ("single", NeutralType::Float32, None),
        ("double", NeutralType::Float64, None),
        ("bounded", NeutralType::String, Some(8)),
        ("unbounded", NeutralType::String, None),
        ("blob", NeutralType::Bytes, None),
        ("day", NeutralType::Date, None),
        ("clock", NeutralType::Time, None),
        ("instant", NeutralType::Timestamp, None),
        ("token", NeutralType::Uuid, None),
    ];
    let concrete = |name, table, attributes: Vec<AttributeDeclaration>| {
        EntityDeclaration::new(EntityIdentity::new(None, name))
            .table(Some(table))
            .attributes(attributes)
            .inheritance(Some(Inheritance::ConcreteSubtype {
                parent: EntityReference::Exact(SAMPLE),
                tag_value: None,
            }))
    };
    let model = form_model(vec![
        EntityDeclaration::new(SAMPLE)
            .attributes([AttributeDeclaration::new("id", NeutralType::Int64, None)
                .primary_key(Some(PrimaryKeyGeneration::ApplicationAssigned))])
            .inheritance(Some(Inheritance::Root(
                InheritanceStrategy::TablePerConcreteSubtype,
            ))),
        concrete(
            "Full",
            "full",
            typed
                .iter()
                .map(|&(name, neutral_type, length)| {
                    AttributeDeclaration::new(name, neutral_type, None).max_length(length)
                })
                .collect(),
        ),
        concrete("Bare", "bare", Vec::new()),
    ])
    .unwrap();
    let plan = ReadPlan::new(
        model.entity(&SAMPLE).unwrap(),
        ObjectQuery::filtered(Predicate::Constant(true)),
    )
    .unwrap();
    let text = sql(&model, &plan);
    let bare = &text[..text.find(" union all ").unwrap()];
    assert_eq!(
        bare,
        "select t0.id, cast(null as boolean) flag, cast(null as int) small, \
         cast(null as bigint) large, cast(null as real) single, \
         cast(null as double precision) double, cast(null as varchar(8)) bounded, \
         cast(null as text) unbounded, cast(null as bytea) blob, cast(null as date) day, \
         cast(null as time) clock, cast(null as timestamptz) instant, \
         cast(null as uuid) token, 'Bare' family_variant from px.bare t0"
    );
}
