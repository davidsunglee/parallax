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
};
use parallax::prelude::*;
use parallax::{AsOf, Latest, Node, Timestamp};
use parallax_case_runner::api_calls::{ApiCalls, EntityCalls, TypedCalls};
use parallax_case_runner::case::Case;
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
    let observations = perform::run(case, &calls.into(), &provisioner()).unwrap();
    match case.grade(&observations) {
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
