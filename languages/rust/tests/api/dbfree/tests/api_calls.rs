//! What a table of API calls performs, and what it is refused: a run that
//! skipped a step, or made it in the other form, would be graded as this one.

#[path = "../../cases/models/orders.rs"]
mod orders;

use std::path::Path;

use orders::{Order, OrderFields};
use parallax::TypedQuery;
use parallax::prelude::*;
use parallax_case_runner::api_calls::ApiCalls;
use parallax_case_runner::case::Case;

fn case(id: &str) -> Case {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../../..")
        .canonicalize()
        .unwrap();
    Case::identified(&root, id).unwrap()
}

/// `m-snapshot-read-011`, a read of order 1 with its items and the order each
/// returns to.
fn mirrored() -> Case {
    let case = case("m-snapshot-read-011");
    case.mirrored_by(orders::model().unwrap()).unwrap()
}

fn stated() -> TypedQuery<Order> {
    Order::filter(|o| o.id.eq(1)).include(|o| o.items().order())
}

/// How many statements `calls` present for `case` to a port that executes none,
/// or why they are refused.
async fn presented(case: &Case, calls: &ApiCalls) -> Result<usize, String> {
    let set_up = case.set_up_offline().await.unwrap();
    let performed = set_up.perform(calls).await;
    performed
        .map(|observed| observed.emissions.len())
        .map_err(|failure| failure.to_string())
}

#[tokio::test]
async fn a_read_whose_call_is_missing_or_repeated_is_refused() {
    let case = mirrored();
    let read = || ApiCalls::typed().read(stated);
    assert_eq!(presented(&case, &read()).await, Ok(1));
    for (calls, held) in [
        (ApiCalls::typed(), "the typed calls hold 0 reads"),
        (read().read(stated), "the typed calls hold 2 reads"),
        (ApiCalls::wire().read(stated), "the wire calls hold 2 reads"),
    ] {
        let unperformed = presented(&case, &calls).await.unwrap_err();
        let unchecked = case.check_query(&calls).unwrap_err().to_string();
        for refusal in [unperformed, unchecked] {
            assert!(refusal.starts_with(held), "{refusal}");
        }
    }
}

#[test]
fn a_query_that_reads_the_same_graph_is_still_not_the_one_stated() {
    let case = mirrored();
    let checked = |query: fn() -> TypedQuery<Order>| {
        let calls = ApiCalls::typed().read(query);
        case.check_query(&calls).map_err(|drift| drift.to_string())
    };
    assert_eq!(checked(stated), Ok(()));
    assert_eq!(checked(|| stated().include(OrderFields::items)), Ok(()));
    let equivalents: [fn() -> TypedQuery<Order>; 2] = [
        || Order::filter(|o| o.id.is_in([1_i64])).include(|o| o.items().order()),
        || stated().order_by(|o| o.id.asc()),
    ];
    for equivalent in equivalents {
        let drift = checked(equivalent).unwrap_err();
        assert!(drift.starts_with("the typed query is"), "{drift}");
    }
}

#[tokio::test]
async fn typed_calls_reach_only_a_case_that_serves_their_structs() {
    let refusal = presented(
        &case("m-snapshot-read-011"),
        &ApiCalls::typed().read(stated),
    )
    .await;
    let refusal = refusal.unwrap_err();
    assert!(refusal.contains("entity-type-not-in-model"), "{refusal}");
}

#[tokio::test]
async fn a_shape_with_no_typed_walker_is_refused_typed_calls() {
    for id in [
        "m-unit-work-029",
        "m-pk-gen-026",
        "m-db-error-001",
        "m-auto-retry-017",
        "m-concurrency-034",
    ] {
        let case = case(id);
        let refusal = presented(&case, &ApiCalls::typed().read(stated)).await;
        assert_eq!(
            refusal,
            Err(format!(
                "Rust performs no {} case through Typed calls",
                case.shape
            )),
            "{id}"
        );
    }
}

#[tokio::test]
async fn an_encoding_of_a_query_is_read_only_through_wire_calls() {
    let encoded = || case("m-predicate-024");
    let typed = ApiCalls::typed()
        .read(|| Order::filter(|o| (o.qty.ge(25).or(o.qty.le(5))).and(o.active.eq(true))));
    let mirrored = encoded().mirrored_by(orders::model().unwrap()).unwrap();
    assert_eq!(
        presented(&mirrored, &typed).await,
        Err("a Typed read has no other encoding of its query".to_owned())
    );
    assert_eq!(presented(&encoded(), &ApiCalls::wire()).await, Ok(1));
}
