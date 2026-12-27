//! Scenarios core admits and the corpus does not hold, run on the stand-in,
//! which a test hands the fixture rows of a read with an Include Path.

use std::path::Path;

use parallax::Value;
use parallax_yaml_json::JsonValue;

use crate::api_calls::ApiCalls;
use crate::case::Case;
use crate::observations::Observations;
use crate::set_up::SetUpCase;
use crate::wire::Cell;

/// What the scenario `spelled` observes, which it grades as the case states, on
/// a stand-in handed the answers to its reads by `answer`.
async fn graded(spelled: &str, answer: impl FnOnce(&SetUpCase<'_>)) -> Observations {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../..")
        .canonicalize()
        .unwrap();
    let case = Case::decode(&root, "case.yaml".to_owned(), spelled).unwrap();
    case.resolve_oracle().unwrap();
    let set_up = case.set_up_offline().await.unwrap();
    answer(&set_up);
    let observed = set_up.perform(&ApiCalls::wire()).await.unwrap();
    assert_eq!(case.grade(&observed), Ok(()));
    observed
}

/// Answers the next read with the fixture rows of `entity` whose `key` is one
/// of `keys`.
fn stored(set_up: &SetUpCase<'_>, entity: &str, key: &str, keys: &[i64]) {
    let entity = format!("parallax.compatibility.{entity}");
    let keys: Vec<_> = keys.iter().copied().map(Value::Int64).collect();
    set_up.expect_read(set_up.entity(&entity).unwrap(), key, &keys);
}

const AN_ITEM_AND_ITS_ORDER: &str = r#"
model: models/orders.yaml
tags: [m-snapshot-read, m-case-format, m-edit, scenario]
lane: api-conformance
shape: scenario
when:
  scenario:
    - objectQuery:
        target: parallax.compatibility.OrderItem
        predicate: {eq: {path: parallax.compatibility.OrderItem.id, value: 11}}
        includes: [{segments: [{rel: parallax.compatibility.OrderItem.order}]}]
      databaseCalls: 2
      statements:
        - sql:
            postgres: select t0.id, t0.order_id, t0.sku, t0.quantity, t0.shipped_on from px.order_item t0 where t0.id = ?
          binds: [11]
        - sql:
            postgres: select t0.id, t0.name, t0.sku, t0.qty, t0.price, t0.active, t0.ordered_on from px.orders t0 where t0.id = any(cast(? as bigint[]))
          binds: [[1]]
      expectRows:
        - {id: 11, order_id: 1, sku: A-100, quantity: 2, shipped_on: null}
    - {action: access, "on": 0, path: order, databaseCalls: 0}
    - action: mutate
      "on": 1
      set: {name: Grace}
      databaseCalls: 0
      expectRows:
        - {id: 1, name: Grace, sku: A-100, qty: 5, price: "10.50", active: true, ordered_on: 2024-01-05}
    - {action: access, "on": 2, path: items, databaseCalls: 0}
    - action: access
      "on": 0
      path: order
      databaseCalls: 0
      sameObjectAs: 1
      expectGraph:
        Order:
          - {id: 1, name: Ada, sku: A-100, qty: 5, price: "10.50", active: true, orderedOn: 2024-01-05}
then:
  databaseCalls: 2
"#;

#[tokio::test]
async fn a_step_naming_an_access_takes_up_the_object_its_path_ends_at() {
    let floated = AN_ITEM_AND_ITS_ORDER
        .replace("\"on\": 0", "\"on\": 0.0")
        .replace("\"on\": 1", "\"on\": 1.0")
        .replace("\"on\": 2", "\"on\": 2.0")
        .replace("sameObjectAs: 1", "sameObjectAs: 1.0");
    for spelled in [AN_ITEM_AND_ITS_ORDER, &floated] {
        let observed = graded(spelled, |set_up| {
            stored(set_up, "OrderItem", "id", &[11]);
            stored(set_up, "Order", "id", &[1]);
        })
        .await;
        let Some(JsonValue::Sequence(graphs)) = observed.observed().get("stepGraphs") else {
            panic!("the last access states a graph");
        };
        assert_eq!(graphs.len(), 1, "no other access states one");
    }
}

/// Order 3 has no items, so an access past them follows no `statuses`, which the
/// read left out.
const AN_ORDER_WITH_NO_ITEMS: &str = r#"
model: models/orders.yaml
tags: [m-snapshot-read, m-case-format, scenario]
shape: scenario
when:
  scenario:
    - objectQuery:
        target: parallax.compatibility.Order
        predicate: {eq: {path: parallax.compatibility.Order.id, value: 3}}
        includes: [{segments: [{rel: parallax.compatibility.Order.items}]}]
      databaseCalls: 2
      statements:
        - sql:
            postgres: select t0.id, t0.name, t0.sku, t0.qty, t0.price, t0.active, t0.ordered_on from px.orders t0 where t0.id = ?
          binds: [3]
        - sql:
            postgres: select t0.id, t0.order_id, t0.sku, t0.quantity, t0.shipped_on from px.order_item t0 where t0.order_id = any(cast(? as bigint[])) order by t0.id desc
          binds: [[3]]
      expectRows:
        - {id: 3, name: ada, sku: A-300, qty: 15, price: "30.25", active: false, ordered_on: 2024-03-15}
    - {action: access, "on": 0, path: items.statuses, databaseCalls: 0}
then:
  databaseCalls: 2
"#;

#[tokio::test]
async fn an_access_past_an_empty_relationship_follows_nothing_its_read_left_out() {
    graded(AN_ORDER_WITH_NO_ITEMS, |set_up| {
        stored(set_up, "Order", "id", &[3]);
        stored(set_up, "OrderItem", "orderId", &[3]);
    })
    .await;
}

const PETS_WITH_THE_OWNERS_OF_CATS: &str = r#"
model: models/animal.yaml
tags: [m-snapshot-read, m-case-format, m-inheritance, scenario]
shape: scenario
when:
  scenario:
    - objectQuery:
        target: parallax.compatibility.Animal
        predicate: {"true": {}}
        narrowTo: [parallax.compatibility.Pet]
        includes:
          - appliesTo: [parallax.compatibility.Cat]
            segments: [{rel: parallax.compatibility.Animal.owner}]
      databaseCalls: 2
      statements:
        - sql:
            postgres: select t0.id, t0.kind, t0.name, t0.owner_id, t0.license_id, t0.indoor, t0.bark_volume from px.animal t0 where t0.kind in (?, ?)
          binds: [cat, dog]
        - sql:
            postgres: select t0.id, t0.name from px.person t0 where t0.id = any(cast(? as bigint[]))
          binds: [[10]]
      expectGraph:
        Animal:
          - {id: 1, name: Rex, ownerId: 10, licenseId: L-100, barkVolume: 7, _type: parallax.compatibility.Dog}
          - {id: 2, name: Fido, ownerId: 11, licenseId: L-101, barkVolume: 3, _type: parallax.compatibility.Dog}
          - {id: 3, name: Whiskers, ownerId: 10, licenseId: L-200, indoor: true, _type: parallax.compatibility.Cat, owner: {id: 10, name: Alice}}
    - {action: access, "on": 0, path: owner, databaseCalls: 0, sameObjectAs: 0}
then:
  databaseCalls: 2
"#;

#[tokio::test]
async fn an_access_finds_a_guarded_relationship_loaded_on_the_roots_its_guard_admits() {
    let text = |text: &str| Cell::Value(Value::String(text.to_owned()));
    let pet = |id, kind, name, owner, license, indoor, bark| {
        vec![
            Cell::Value(Value::Int64(id)),
            text(kind),
            text(name),
            Cell::Value(Value::Int64(owner)),
            text(license),
            Cell::Value(indoor),
            Cell::Value(bark),
        ]
    };
    graded(PETS_WITH_THE_OWNERS_OF_CATS, |set_up| {
        let (indoor, none) = (Value::Boolean(true), Value::Null);
        let bark = Value::Int32;
        set_up.answer(vec![
            pet(1, "dog", "Rex", 10, "L-100", none.clone(), bark(7)),
            pet(2, "dog", "Fido", 11, "L-101", none.clone(), bark(3)),
            pet(3, "cat", "Whiskers", 10, "L-200", indoor, none),
        ]);
        stored(set_up, "Person", "id", &[10]);
    })
    .await;
}

/// One status of order 1 belongs to no item.
const THE_ITEMS_OF_AN_ORDERS_STATUSES: &str = r#"
model: models/orders.yaml
tags: [m-snapshot-read, m-case-format, scenario]
shape: scenario
when:
  scenario:
    - objectQuery:
        target: parallax.compatibility.Order
        predicate: {eq: {path: parallax.compatibility.Order.id, value: 1}}
        includes:
          - segments:
              - {rel: parallax.compatibility.Order.statuses}
              - {rel: parallax.compatibility.OrderStatus.orderItem}
      databaseCalls: 3
      statements:
        - sql:
            postgres: select t0.id, t0.name, t0.sku, t0.qty, t0.price, t0.active, t0.ordered_on from px.orders t0 where t0.id = ?
          binds: [1]
        - sql:
            postgres: select t0.id, t0.order_id, t0.order_item_id, t0.code from px.order_status t0 where t0.order_id = any(cast(? as bigint[]))
          binds: [[1]]
        - sql:
            postgres: select t0.id, t0.order_id, t0.sku, t0.quantity, t0.shipped_on from px.order_item t0 where t0.id = any(cast(? as bigint[]))
          binds: [[11, 12]]
      expectRows:
        - {id: 1, name: Ada, sku: A-100, qty: 5, price: "10.50", active: true, ordered_on: 2024-01-05}
    - {action: access, "on": 0, path: statuses, databaseCalls: 0}
    - {action: access, "on": 1, path: orderItem, databaseCalls: 0, sameObjectAs: 0}
then:
  databaseCalls: 3
"#;

#[tokio::test]
async fn a_path_followed_in_two_accesses_keeps_what_it_reaches_in_one() {
    graded(THE_ITEMS_OF_AN_ORDERS_STATUSES, |set_up| {
        stored(set_up, "Order", "id", &[1]);
        stored(set_up, "OrderStatus", "orderId", &[1]);
        stored(set_up, "OrderItem", "id", &[11, 12]);
    })
    .await;
}

/// Line 11 ends in November, so in December the first cart holds none and the
/// second holds the only line.
const THE_ONE_LINE_OF_TWO_CARTS: &str = r#"
model: models/write-order.yaml
tags: [m-temporal-write, m-edit, m-snapshot-read, m-case-format, scenario]
lane: api-conformance
shape: scenario
when:
  scenario:
    - write:
        - mutation: terminate
          entity: parallax.compatibility.CartLine
          row: {id: 11}
          ifTxStart: "2024-01-01T00:00:00.000000Z"
          at: "2024-11-01T00:00:00.000000Z"
      databaseCalls: 1
      statements:
        - sql:
            postgres: update px.cart_line set out_z = ? where id = ? and out_z = ? and in_z = ?
          binds: ["2024-11-01T00:00:00.000000Z", 11, infinity, "2024-01-01T00:00:00.000000Z"]
    - objectQuery:
        target: parallax.compatibility.Cart
        predicate: {"true": {}}
        orderBy: [{attr: parallax.compatibility.Cart.id}]
        temporal: {transaction-time: {asOf: "2024-12-01T00:00:00.000000Z"}}
        includes: [{segments: [{rel: parallax.compatibility.Cart.lines}]}]
      databaseCalls: 2
      statements:
        - sql:
            postgres: select t0.id, t0.label, t0.current_line_id, t0.in_z, t0.out_z from px.cart t0 where t0.in_z <= ? and t0.out_z > ? order by t0.id
          binds: ["2024-12-01T00:00:00.000000Z", "2024-12-01T00:00:00.000000Z"]
        - sql:
            postgres: select t0.id, t0.cart_id, t0.sku, t0.in_z, t0.out_z from px.cart_line t0 where t0.cart_id = any(cast(? as bigint[])) and t0.in_z <= ? and t0.out_z > ?
          binds: [[1, 2], "2024-12-01T00:00:00.000000Z", "2024-12-01T00:00:00.000000Z"]
      expectRows:
        - {id: 1, label: first, current_line_id: null, in_z: "2024-01-01T00:00:00.000000Z", out_z: infinity}
        - {id: 2, label: second, current_line_id: null, in_z: "2024-01-01T00:00:00.000000Z", out_z: infinity}
    - {action: access, "on": 1, path: lines, databaseCalls: 0}
    - action: mutate
      "on": 2
      set: {sku: Y-21}
      databaseCalls: 0
      expectError: transaction-time-pin-read-only
then:
  databaseCalls: 3
"#;

#[tokio::test]
async fn an_amendment_reaches_the_one_object_of_an_access_from_any_root() {
    graded(THE_ONE_LINE_OF_TWO_CARTS, |set_up| {
        stored(set_up, "Cart", "id", &[1, 2]);
        stored(set_up, "CartLine", "id", &[21]);
    })
    .await;
}
