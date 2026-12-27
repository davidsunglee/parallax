//! Scenarios core admits and the corpus does not hold, run on the stand-in,
//! which a test hands the fixture rows of a read with an Include Path.

use std::path::Path;

use parallax::Value;
use parallax_yaml_json::JsonValue;

use crate::api_calls::ApiCalls;
use crate::case::Case;
use crate::json::{member, sequence, text};
use crate::observations::Observations;
use crate::perform::Failure;
use crate::set_up::SetUpCase;
use crate::wire::Cell;

/// What the scenario `spelled` observes, which it grades as the case states, on
/// a stand-in handed the answers to its reads by `answer`.
async fn graded(spelled: &str, answer: impl FnOnce(&SetUpCase<'_>)) -> Observations {
    let (observed, found) = performed(spelled, answer).await.unwrap();
    assert_eq!(found, Vec::<String>::new());
    observed
}

/// What the scenario `spelled` observes on such a stand-in, and what grading it
/// finds, or the failure that ends the run.
async fn performed(
    spelled: &str,
    answer: impl FnOnce(&SetUpCase<'_>),
) -> Result<(Observations, Vec<String>), Failure> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../..")
        .canonicalize()
        .unwrap();
    let case = Case::decode(&root, "case.yaml".to_owned(), spelled).unwrap();
    case.resolve_oracle().unwrap();
    let set_up = case.set_up_offline().await.unwrap();
    answer(&set_up);
    let observed = set_up.perform(&ApiCalls::wire()).await?;
    let found = match case.grade(&observed) {
        Ok(()) => Vec::new(),
        Err(found) => found.iter().map(str::to_owned).collect(),
    };
    Ok((observed, found))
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
      expectRows:
        - {id: 21, cart_id: 2, sku: Y-21, in_z: "2024-01-01T00:00:00.000000Z", out_z: infinity}
then:
  databaseCalls: 3
"#;

/// The pin of the read is judged at no step naming the access, so a refusal
/// stated there is raised by nothing.
#[tokio::test]
async fn an_edit_of_the_one_object_an_access_reached_from_any_root_stays_in_memory() {
    let answer = |set_up: &SetUpCase<'_>| {
        stored(set_up, "Cart", "id", &[1, 2]);
        stored(set_up, "CartLine", "id", &[21]);
    };
    graded(THE_ONE_LINE_OF_TWO_CARTS, answer).await;

    let edit = "      set: {sku: Y-21}\n";
    let refused = format!("{edit}      expectError: transaction-time-pin-read-only\n");
    let stated = THE_ONE_LINE_OF_TWO_CARTS.replace(edit, &refused);
    let (observed, found) = performed(&stated, answer).await.unwrap();
    assert_eq!(refusals(&observed), []);
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(found[0].starts_with("errors: observed"), "{found:?}");
}

/// Position 1 read under the pin that [`position_pinned_at`] fills in, then
/// edited, and the edit edited again.
const A_PINNED_POSITION: &str = r#"
model: models/position.yaml
tags: [m-temporal-write, m-edit, m-temporal-read, m-case-format, scenario]
lane: api-conformance
shape: scenario
when:
  scenario:
    - objectQuery:
        target: parallax.compatibility.Position
        predicate: {eq: {path: parallax.compatibility.Position.id, value: 1}}
        temporal: {valid-time: {asOf: "VALID"}, transaction-time: {asOf: "KNOWN"}}
      databaseCalls: 1
      statements:
        - sql:
            postgres: select t0.pos_id, t0.acct_num, t0.val, t0.from_z, t0.thru_z, t0.in_z, t0.out_z from px.position t0 where t0.pos_id = ? and VALID_TERM and KNOWN_TERM
          binds: [1, VALID_BINDS, KNOWN_BINDS]
      expectRows:
        - {pos_id: 1, acct_num: A, val: "100.00", from_z: "2024-01-01T00:00:00.000000Z", thru_z: infinity, in_z: "2024-01-01T00:00:00.000000Z", out_z: infinity}
    - action: mutate
      "on": 0
      set: {value: "250.00"}
      databaseCalls: 0
      expectRows:
        - {pos_id: 1, acct_num: A, val: "250.00", from_z: "2024-01-01T00:00:00.000000Z", thru_z: infinity, in_z: "2024-01-01T00:00:00.000000Z", out_z: infinity}
    - {action: mutate, "on": 1, set: {acctNum: B}, databaseCalls: 0}
then:
  databaseCalls: 1
"#;

fn position_pinned_at(valid: &str, known: &str) -> String {
    let axis = |case: String, name: &str, at: &str, [start, end]: [&str; 2]| {
        let (term, binds) = match at {
            "latest" => (format!("{end} = ?"), "infinity".to_owned()),
            _ => (
                format!("{start} <= ? and {end} > ?"),
                format!("\"{at}\", \"{at}\""),
            ),
        };
        case.replace(&format!("{name}_TERM"), &term)
            .replace(&format!("{name}_BINDS"), &binds)
            .replace(name, at)
    };
    let valid = axis(
        A_PINNED_POSITION.to_owned(),
        "VALID",
        valid,
        ["t0.from_z", "t0.thru_z"],
    );
    axis(valid, "KNOWN", known, ["t0.in_z", "t0.out_z"])
}

/// The refusals `observed` reports, each by its step's pointer.
fn refusals(observed: &Observations) -> Vec<(String, String)> {
    let errors = sequence(observed.observed().get("errors"));
    let name = |error, name| text(member(error, name)).to_owned();
    let errors = errors.iter();
    errors
        .map(|error| (name(error, "at"), name(error, "errorClass")))
        .collect()
}

const MARCH: &str = "2024-03-01T00:00:00.000000Z";

#[tokio::test]
async fn an_accepted_edit_of_a_pinned_view_answers_its_copy_and_writes_nothing() {
    graded(&position_pinned_at(MARCH, "latest"), |_| {}).await;
}

#[tokio::test]
async fn a_pin_is_judged_where_a_step_names_its_view_whatever_the_step_states() {
    for (valid, known, code) in [
        ("latest", MARCH, "transaction-time-pin-read-only"),
        ("latest", "latest", "write-instruction-invalid"),
    ] {
        let performed = performed(&position_pinned_at(valid, known), |_| {}).await;
        let (observed, found) = performed.unwrap();
        let judged = ("/scenario/1".to_owned(), code.to_owned());
        assert_eq!(refusals(&observed), [judged]);
        assert_eq!(found.len(), 1, "{found:?}");
        assert!(found[0].starts_with("errors: observed"), "{found:?}");
    }
}

#[tokio::test]
async fn a_labelled_read_of_a_pinned_view_a_step_edits_is_refused() {
    let labelled = position_pinned_at(MARCH, "latest")
        .replace("    - objectQuery:", "    - uow: a\n      objectQuery:");
    let abandoned = format!("{labelled}  units: {{a: {{outcome: rolledBack}}}}\n");
    for spelled in [labelled, abandoned] {
        let ended = performed(&spelled, |_| {}).await.err().unwrap();
        assert_eq!(
            ended.to_string(),
            "step 1 edits the pinned view of step 0, which the group a reads"
        );
    }
}

/// The second read flushes the edit of the first, which closes a row no instant
/// of the attempt can follow, so the retry policy replays both.
#[tokio::test]
async fn a_replay_of_a_judged_edit_ends_the_run() {
    let once = position_pinned_at(MARCH, "latest").replace(
        "in_z: \"2024-01-01T00:00:00.000000Z\"",
        "in_z: \"2999-01-01T00:00:00.000000Z\"",
    );
    let (before, steps) = once.split_once("    - objectQuery:").unwrap();
    let (read, _) = steps.split_once("    - action:").unwrap();
    let read_and_edited = |at: usize| {
        format!(
            "    - objectQuery:{read}    \
             - {{action: mutate, \"on\": {at}, set: {{value: \"250.00\"}}, databaseCalls: 0}}\n"
        )
    };
    let twice = [0, 2].map(read_and_edited).concat();
    let spelled = format!("{before}{twice}then:\n  databaseCalls: 2\n");
    let ended = performed(&spelled, |_| {}).await.err().unwrap().to_string();
    assert!(
        ended.ends_with("a replay of its steps: step 1 amends what an earlier attempt read"),
        "{ended}"
    );
}

/// An edit handed to its write verb would be pending when order 1 is read again,
/// and that read would flush it.
#[tokio::test]
async fn an_edit_of_an_unpinned_view_reaches_no_write_verb() {
    let read_and_edited = |read: usize| {
        format!(
            r#"
    - objectQuery:
        target: parallax.compatibility.Order
        predicate: {{eq: {{path: parallax.compatibility.Order.id, value: 1}}}}
      databaseCalls: 1
      statements:
        - sql:
            postgres: select t0.id, t0.name, t0.sku, t0.qty, t0.price, t0.active, t0.ordered_on from px.orders t0 where t0.id = ?
          binds: [1]
      expectRows:
        - {{id: 1, name: Ada, sku: A-100, qty: 5, price: "10.50", active: true, ordered_on: 2024-01-05}}
    - {{action: mutate, "on": {read}, set: {{name: Grace}}, databaseCalls: 0}}"#
        )
    };
    let twice = [0, 2].map(read_and_edited).concat();
    let spelled = format!(
        r"
model: models/orders.yaml
tags: [m-snapshot-read, m-case-format, m-edit, scenario]
shape: scenario
when:
  scenario:{twice}
then:
  databaseCalls: 2
"
    );
    graded(&spelled, |_| {}).await;
}
