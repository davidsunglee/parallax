//! Rejected cases performed on a database: what earns a public call its case's
//! refusal, and what does not.

#[path = "../../cases/models/orders.rs"]
mod orders;
#[path = "../../cases/models/scalars.rs"]
mod scalars;

use std::path::Path;

use orders::Order;
use parallax::prelude::*;
use parallax::{Numeric, TypedQuery};
use parallax_case_runner::api_calls::{ApiCalls, EntityCalls, TypedCalls};
use parallax_case_runner::case::Case;
use parallax_case_runner::perform;
use parallax_fixture_db::provisioner;
use scalars::ScalarThing;

fn case(id: &str) -> Case {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../../..")
        .canonicalize()
        .unwrap();
    Case::identified(&root, id).unwrap()
}

/// What grading a run of `case` through `calls` finds, or why the run ended
/// with nothing to grade.
fn found(case: &Case, calls: &ApiCalls) -> Result<Vec<String>, String> {
    let observed =
        perform::run(case, calls, &provisioner()).map_err(|failure| failure.to_string())?;
    Ok(match case.grade(&observed) {
        Ok(()) => Vec::new(),
        Err(found) => found.iter().map(str::to_owned).collect(),
    })
}

fn price(amount: &str) -> Numeric {
    amount.parse().unwrap()
}

/// `m-predicate-039` ranges a price from a lower bound above its upper one.
#[test]
fn a_query_meets_its_refusal_only_where_that_rule_refuses_it_before_any_statement() {
    let ranged = case("m-predicate-039");
    assert_eq!(found(&ranged, &ApiCalls::wire()), Ok(Vec::new()));
    let ranged = ranged.mirrored_by(orders::model().unwrap()).unwrap();
    let asking =
        |query: fn() -> TypedQuery<Order>| found(&ranged, &ApiCalls::typed().read(query).into());
    let inverted = || Order::filter(|o| o.price.between(price("50.75"), price("20.00")));
    assert_eq!(asking(inverted), Ok(Vec::new()));

    let otherwise = asking(|| Order::all().limit(0)).unwrap();
    let [only] = &otherwise[..] else {
        panic!("{otherwise:?}");
    };
    assert!(only.starts_with("rejectedRule"), "{only}");
    let ascending = || Order::filter(|o| o.price.between(price("20.00"), price("50.75")));
    assert_eq!(
        asking(ascending),
        Err("the query was admitted and presented 1 statement(s)".to_owned())
    );
}

/// The writes of a scalar row, which address the rows `keyed` answers for the
/// keys a step states.
fn writes(keyed: fn(Vec<i64>) -> TypedQuery<ScalarThing>) -> TypedCalls {
    ApiCalls::typed().objects(EntityCalls::new(
        keyed,
        |_| Err("the case inserts nothing".to_owned()),
        |_, _| Ok(()),
    ))
}

/// `m-unit-work-067` amends the scalar row 1, which the write reads first.
#[test]
fn a_write_of_an_existing_object_meets_its_refusal_only_after_reading_the_object() {
    let amended = case("m-unit-work-067");
    assert_eq!(found(&amended, &ApiCalls::wire()), Ok(Vec::new()));
    let amended = amended.mirrored_by(scalars::model().unwrap()).unwrap();
    let addressing = |keyed| found(&amended, &writes(keyed).into());
    assert_eq!(
        addressing(|ids| ScalarThing::filter(|s| s.id.is_in(ids))),
        Ok(Vec::new())
    );

    let unread = addressing(|_| ScalarThing::filter(|s| s.id.eq(2)));
    let unread = unread.unwrap_err();
    assert!(unread.starts_with("no evidence holds"), "{unread}");
    let refused = addressing(|_| ScalarThing::all().limit(0)).unwrap_err();
    assert!(
        refused.starts_with("the object the write addresses cannot be read"),
        "{refused}"
    );
}
