use crate::form_model;
use crate::model::{
    AttributeDeclaration, Cardinality, DomainModel, EntityDeclaration, EntityIdentity,
    EntityReference, IndexDeclaration, PrimaryKeyGeneration, RelationshipDeclaration,
};
use crate::object_query::ObjectQuery;
use crate::port::Bind;
use crate::predicate::{Comparison, Predicate, Quantifier};
use crate::read_planning::ReadPlan;
use crate::sql::tests::{binds, path, presence, quantified, sql, text};
use crate::value::{NeutralType, Value};
use crate::wire::ScalarInput;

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

fn text_is(subject: &str, value: &str) -> Predicate {
    Predicate::Compare {
        operator: Comparison::Eq,
        subject: path(subject),
        operand: ScalarInput::Value(Value::String(value.to_owned())),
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
        "a unique index of the correlated field alone proves one candidate"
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
        "past the shared navigations, the subquery repeats the terms of the join it starts from"
    );
    assert_eq!(
        navigated(&ORDER, text_is("Order.region.manager.name", "Ada")).0,
        "px.orders t0 where (select (select t1.name from px.customer t1 \
         where t1.id = t2.manager_id) from px.region t2 where t2.order_id = t0.id) = ?",
        "a proven navigation past an unproven one shares nothing, and aliases follow the sources"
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
        "a quantifier's scope shares the navigations its own condition reads"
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
        "inside a scalar subquery nothing is shared, and a missing navigation leaves no element"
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
        operand: ScalarInput::Value(value),
    }
}

#[test]
fn every_operation_reads_its_field_through_the_hops_its_path_names() {
    let between = |subject: &str| Predicate::Between {
        subject: path(subject),
        lower: ScalarInput::Value(Value::Int64(1)),
        upper: ScalarInput::Value(Value::Int64(9)),
    };
    let named = |subject: &str| Predicate::Membership {
        subject: path(subject),
        operands: vec![ScalarInput::Value(Value::String("Ada".to_owned()))],
        negated: false,
    };
    let like = |subject: &str| Predicate::Match {
        operator: crate::predicate::StringMatch::StartsWith,
        subject: path(subject),
        pattern: "A".to_owned(),
        case_insensitive: Some(true),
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
        (text_is("customer.name", "Ada"), "a further navigation"),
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
        "a presence past a shared navigation reads the join of its target from that navigation's join"
    );
}
