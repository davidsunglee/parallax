//! What fails a scenario run on a database although every value it published
//! is the one its case states.

#[path = "../../cases/models/orders.rs"]
mod orders;
#[path = "../../cases/models/position.rs"]
mod position;

use std::cell::Cell;
use std::path::Path;
use std::rc::Rc;

use orders::{
    Order, OrderFields, OrderItem, OrderItemFields, OrderItemRelationships, OrderRelationships,
    OrderStatus, OrderStatusRelationships,
};
use parallax::prelude::*;
use parallax::{AsOf, Latest, Node, NodeList, Timestamp, Unloaded};
use parallax_case_runner::api_calls::{ApiCalls, EntityCalls, TypedCalls};
use parallax_case_runner::case::Case;
use parallax_case_runner::observations::Observations;
use parallax_case_runner::perform;
use parallax_fixture_db::provisioner;
use position::Position;

fn mirrored(id: &str, mirror: TypedModel) -> Case {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../../..")
        .canonicalize()
        .unwrap();
    Case::identified(&root, id)
        .unwrap()
        .mirrored_by(mirror)
        .unwrap()
}

/// What grading a run of `case` through `calls` finds.
fn found(case: &Case, calls: TypedCalls) -> Vec<String> {
    disagreements(
        case,
        &perform::run(case, &calls.into(), &provisioner()).unwrap(),
    )
}

fn disagreements(case: &Case, observations: &Observations) -> Vec<String> {
    match case.grade(observations) {
        Ok(()) => Vec::new(),
        Err(found) => found.iter().map(str::to_owned).collect(),
    }
}

/// `m-snapshot-read-017`'s calls, whose table follows an item to its order by
/// `order`.
fn item_with_its_order(
    order: impl Fn(&Node<OrderItem>) -> Option<Node<Order>> + 'static,
) -> TypedCalls {
    let items = EntityCalls::new(
        |ids| OrderItem::filter(|i| i.id.is_in(ids)),
        |_| Err("no step inserts an item".to_owned()),
        |_, _| Ok(()),
    );
    let orders = EntityCalls::new(
        |ids| Order::filter(|o| o.id.is_in(ids)),
        |_| Err("no step inserts an order".to_owned()),
        |draft, row| row.assign("name", &mut draft.name),
    );
    ApiCalls::typed()
        .read(|| OrderItem::filter(|i| i.id.eq(11)).include(OrderItemFields::order))
        .objects(items.follow("order", move |item| Ok(order(item))))
        .objects(orders)
}

#[test]
fn a_relationship_answering_an_equal_object_in_place_of_the_one_read_is_found() {
    let case = mirrored("m-snapshot-read-017", orders::model().unwrap());
    let read = Rc::new(Cell::new(None));
    let kept = Rc::clone(&read);
    let own = item_with_its_order(move |item| {
        let order = item.order().unwrap();
        kept.set(order.clone());
        order
    });
    assert_eq!(found(&case, own), Vec::<String>::new());

    let equal = read.take().unwrap();
    let followed = Cell::new(false);
    let rebuilt = item_with_its_order(move |item| {
        if followed.replace(true) {
            Some(equal.clone())
        } else {
            item.order().unwrap()
        }
    });
    assert_eq!(
        found(&case, rebuilt),
        ["sameObjectAs: the run witnessed [(2, false)]"]
    );
}

/// The calls on order 1 and its statuses, which follow an order to its statuses
/// by `statuses` and a status to its item by `item`.
fn order_and_its_statuses(
    statuses: impl Fn(&Node<Order>) -> Result<NodeList<OrderStatus>, Unloaded> + 'static,
    item: impl Fn(&Node<OrderStatus>) -> Result<Option<Node<OrderItem>>, Unloaded> + 'static,
) -> TypedCalls {
    let orders = EntityCalls::new(
        |ids| Order::filter(|o| o.id.is_in(ids)),
        |_| Err("no step inserts an order".to_owned()),
        |_, _| Ok(()),
    );
    let held = EntityCalls::new(
        |ids| OrderStatus::filter(|s| s.id.is_in(ids)),
        |_| Err("no step inserts a status".to_owned()),
        |_, _| Ok(()),
    );
    ApiCalls::typed()
        .objects(orders.follow("statuses", statuses))
        .objects(held.follow("orderItem", item))
}

/// `m-snapshot-read-026` reads order 1 with its statuses and their items, and
/// `m-snapshot-read-009` reads it alone.
#[test]
fn a_relationship_answering_other_than_its_read_loaded_it_is_found() {
    let first = || Order::filter(|o| o.id.eq(1));
    let including = move || first().include(|o| o.statuses().order_item());
    let included = mirrored("m-snapshot-read-026", orders::model().unwrap());
    let read = Rc::new(Cell::new(None));
    let kept = Rc::clone(&read);
    let statuses = move |order: &Node<Order>| {
        let statuses = order.statuses()?;
        kept.set(Some(statuses.clone()));
        Ok(statuses)
    };
    let own = order_and_its_statuses(statuses, OrderStatusRelationships::order_item);
    assert_eq!(found(&included, own.read(including)), Vec::<String>::new());

    let left_out = |status: &Node<OrderStatus>| {
        status.order()?;
        status.order_item()
    };
    let lost = order_and_its_statuses(OrderRelationships::statuses, left_out);
    let lost = found(&included, lost.read(including));
    let witnessed = "path: the run witnessed [(1, false)]".to_owned();
    assert!(lost.contains(&witnessed), "{lost:?}");

    let alone = mirrored("m-snapshot-read-009", orders::model().unwrap());
    let statuses = read.take().unwrap();
    let loaded = order_and_its_statuses(
        move |_| Ok(statuses.clone()),
        OrderStatusRelationships::order_item,
    );
    assert_eq!(found(&alone, loaded.read(first)), [witnessed]);
}

/// `m-snapshot-read-022` renames an order and then edits the renamed value,
/// assigning nothing.
#[test]
fn a_further_edit_that_loses_what_the_first_assigned_ends_the_run() {
    let case = mirrored("m-snapshot-read-022", orders::model().unwrap());
    let orders = EntityCalls::new(
        |ids| Order::filter(|o| o.id.is_in(ids)),
        |_| Err("no step inserts an order".to_owned()),
        |draft, row| {
            if !row.states("name") {
                draft.name.set("Ada".to_owned());
            }
            row.assign("name", &mut draft.name)
        },
    );
    let calls = ApiCalls::typed()
        .read(|| Order::filter(|o| o.id.eq(1)).include(OrderFields::items))
        .objects(orders.follow("items", OrderRelationships::items));
    let ended = perform::run(&case, &calls.into(), &provisioner()).unwrap_err();
    let ended = ended.to_string();
    assert!(
        ended.starts_with("the typed calls edit name of parallax.compatibility.Order from"),
        "{ended}"
    );
}

#[test]
fn an_edit_of_a_writable_view_raises_no_refusal_its_step_states() {
    let case = mirrored("m-temporal-write-032", position::model().unwrap());
    let positions = || {
        EntityCalls::new(
            |ids| Position::filter(|p| p.id.is_in(ids)),
            |_| Err("no step inserts a position".to_owned()),
            |draft, row| row.assign("value", &mut draft.value),
        )
    };
    let first = || Position::filter(|p| p.id.eq(1));
    let february: Timestamp = "2024-02-01T00:00:00Z".parse().unwrap();
    let past = ApiCalls::typed()
        .read(move || first().valid_time(Latest).tx_time(AsOf(february)))
        .objects(positions());
    assert_eq!(found(&case, past), Vec::<String>::new());
    let march: Timestamp = "2024-03-01T00:00:00Z".parse().unwrap();
    let latest = ApiCalls::typed()
        .read(move || first().valid_time(AsOf(march)).tx_time(Latest))
        .objects(positions());
    let found = found(&case, latest);
    for observation in ["errors: ", "databaseCalls: ", "stepDatabaseCalls: "] {
        let named = found.iter().any(|found| found.starts_with(observation));
        assert!(named, "{observation}{found:?}");
    }
}

/// `m-snapshot-read-019` inserts an item and states no `shipped_on`, which the
/// struct of an item states as none.
#[test]
fn only_a_typed_insertion_may_bind_null_to_a_column_its_case_leaves_out() {
    let case = mirrored("m-snapshot-read-019", orders::model().unwrap());
    let items = EntityCalls::new(
        |ids| OrderItem::filter(|i| i.id.is_in(ids)),
        |row| {
            Ok(OrderItem {
                id: row.get("id")?,
                order_id: row.get("orderId")?,
                sku: row.get("sku")?,
                quantity: row.get("quantity")?,
                shipped_on: row.get("shippedOn")?,
            })
        },
        |_, _| Ok(()),
    );
    let orders = EntityCalls::new(
        |ids| Order::filter(|o| o.id.is_in(ids)),
        |_| Err("no step inserts an order".to_owned()),
        |_, _| Ok(()),
    );
    let calls = ApiCalls::typed()
        .read(|| Order::filter(|o| o.id.eq(3)))
        .objects(orders.follow("items", OrderRelationships::items))
        .objects(items);
    let typed = perform::run(&case, &calls.into(), &provisioner()).unwrap();
    assert_eq!(disagreements(&case, &typed), Vec::<String>::new());
    let inserting = |observations: &Observations| {
        let mut emissions = observations.emissions.iter();
        emissions.position(|emission| emission.sql.starts_with("insert into "))
    };
    let at = inserting(&typed).unwrap();
    let insertion = &typed.emissions[at];
    let columns = "(id, order_id, sku, quantity, shipped_on)";
    assert!(insertion.sql.contains(columns), "{}", insertion.sql);

    let misbound = |found: Vec<String>| {
        assert_eq!(found.len(), 1, "{found:?}");
        assert!(
            found[0].starts_with("binds: /scenario/1/write bound"),
            "{found:?}"
        );
    };
    let mut exchanged = typed.clone();
    exchanged.emissions[at].sql = insertion
        .sql
        .replace(columns, "(quantity, order_id, sku, id, shipped_on)");
    misbound(disagreements(&case, &exchanged));
    let mut displaced = typed.clone();
    displaced.emissions[at].binds.swap(3, 4);
    misbound(disagreements(&case, &displaced));

    let mut wire = perform::run(&case, &ApiCalls::wire(), &provisioner()).unwrap();
    assert_eq!(disagreements(&case, &wire), Vec::<String>::new());
    let at = inserting(&wire).unwrap();
    wire.emissions[at] = insertion.clone();
    misbound(disagreements(&case, &wire));
}
