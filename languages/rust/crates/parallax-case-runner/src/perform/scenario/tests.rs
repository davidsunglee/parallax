//! Scenarios core admits and the corpus does not hold, run on the stand-in,
//! which a test hands the rows of a read with an Include Path.

use std::path::Path;

use parallax::Value;
use parallax_core::TemporalBound;
use parallax_yaml_json::{JsonValue, parse_yaml};

use crate::api_calls::ApiCalls;
use crate::case::Case;
use crate::observations::Observations;
use crate::wire::Cell;

/// `steps` over the model at `model`.
fn case(model: &str, steps: &str) -> Case {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../..")
        .canonicalize()
        .unwrap();
    let text = format!("model: models/{model}.yaml\nshape: scenario\nwhen:\n  scenario:{steps}");
    Case::decode(&root, "case.yaml".to_owned(), &text).unwrap()
}

/// What running `case` observes, whose reads are answered with `answers` in
/// turn.
async fn observed(case: &Case, answers: Vec<Vec<Cell>>) -> Observations {
    let set_up = case.set_up_offline().await.unwrap();
    for row in answers {
        set_up.answer(vec![row]);
    }
    set_up.perform(&ApiCalls::wire()).await.unwrap()
}

fn values(values: impl IntoIterator<Item = Value>) -> Vec<Cell> {
    values.into_iter().map(Cell::Value).collect()
}

fn text(text: &str) -> Value {
    Value::String(text.to_owned())
}

/// Item 11, then the order it belongs to.
fn item_and_order() -> Vec<Vec<Cell>> {
    vec![
        values([
            Value::Int64(11),
            Value::Int64(1),
            text("A-100"),
            Value::Int32(2),
            Value::Null,
        ]),
        values([
            Value::Int64(1),
            text("Ada"),
            text("A-100"),
            Value::Int32(5),
            Value::Numeric("10.50".parse().unwrap()),
            Value::Boolean(true),
            Value::Date("2024-01-05".parse().unwrap()),
        ]),
    ]
}

/// The read of item 11 with its order, and an access of the order.
const ORDER_OF_AN_ITEM: &str = "
    - objectQuery:
        target: parallax.compatibility.OrderItem
        predicate: {eq: {path: parallax.compatibility.OrderItem.id, value: 11}}
        includes: [{segments: [{rel: parallax.compatibility.OrderItem.order}]}]
    - {action: access, 'on': 0, path: order, sameObjectAs: 0}";

fn stated(spelled: &str) -> JsonValue {
    parse_yaml(spelled).unwrap()
}

#[tokio::test]
async fn an_access_reports_a_graph_only_where_its_step_states_one() {
    let unstated = observed(&case("orders", ORDER_OF_AN_ITEM), item_and_order()).await;
    assert_eq!(unstated.observed().get("stepGraphs"), None);
    let witnessed = unstated.witnessed().unwrap();
    assert_eq!(witnessed.loaded, [(1, true)]);
    assert_eq!(witnessed.kept, [(1, true)]);

    let stating = format!(
        "{}, expectGraph: {{}}}}",
        ORDER_OF_AN_ITEM.trim_end_matches('}')
    );
    let graph = observed(&case("orders", &stating), item_and_order()).await;
    assert_eq!(
        graph.observed().get("stepGraphs"),
        Some(&stated(
            "[{at: /scenario/1, graph: {Order: [{id: 1, name: Ada, sku: A-100, qty: 5, \
             price: '10.50', active: true, orderedOn: '2024-01-05'}]}}]"
        ))
    );
}

#[tokio::test]
async fn a_step_naming_an_access_takes_up_the_object_its_path_ends_at() {
    let steps = format!(
        "{ORDER_OF_AN_ITEM}
    - {{action: mutate, 'on': 1, set: {{name: Grace}}, expectRows: []}}
    - {{action: access, 'on': 2, path: items}}
    - {{action: access, 'on': 0, path: order, sameObjectAs: 1}}"
    );
    let run = observed(&case("orders", &steps), item_and_order()).await;
    let rows = run.observed().get("stepRows").unwrap();
    let JsonValue::Sequence(rows) = rows else {
        panic!("{rows:?} is no list");
    };
    assert_eq!(
        rows[1],
        stated(
            "{at: /scenario/2, rows: [{id: 1, name: Grace, sku: A-100, qty: 5, \
             price: '10.50', active: true, ordered_on: '2024-01-05'}]}"
        )
    );
    let witnessed = run.witnessed().unwrap();
    assert_eq!(witnessed.loaded, [(1, true), (3, false), (4, true)]);
    assert_eq!(witnessed.kept, [(1, true), (4, true)]);
}

#[tokio::test]
async fn an_amendment_of_an_object_an_access_reached_meets_its_reads_pin() {
    let january: TemporalBound = TemporalBound::At("2024-01-01T00:00:00Z".parse().unwrap());
    let april: TemporalBound = TemporalBound::At("2024-04-01T00:00:00Z".parse().unwrap());
    let known = |values: Vec<Cell>, end| {
        let ends = [Cell::End(january), Cell::End(end)];
        values.into_iter().chain(ends).collect::<Vec<_>>()
    };
    let invoice = known(
        values([Value::Int64(100), text("INV-100")]),
        TemporalBound::Infinity,
    );
    let line = known(
        values([
            Value::Int64(1000),
            Value::Int64(100),
            Value::Numeric("50.00".parse().unwrap()),
        ]),
        april,
    );
    let steps = "
    - objectQuery:
        target: parallax.compatibility.Invoice
        predicate: {eq: {path: parallax.compatibility.Invoice.id, value: 100}}
        temporal: {transaction-time: {asOf: '2024-02-01T00:00:00.000000Z'}}
        includes: [{segments: [{rel: parallax.compatibility.Invoice.lines}]}]
    - {action: access, 'on': 0, path: lines}
    - action: mutate
      'on': 1
      set: {amount: '75.00'}
      expectError: transaction-time-pin-read-only";
    let run = observed(&case("invoice", steps), vec![invoice, line]).await;
    assert_eq!(
        run.observed().get("errors"),
        Some(&stated(
            "[{at: /scenario/2, errorClass: transaction-time-pin-read-only}]"
        ))
    );
}
