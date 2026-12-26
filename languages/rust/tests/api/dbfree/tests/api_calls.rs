//! What a table of API calls performs, and what it is refused: a run that
//! skipped a step, or made it in the other form, would be graded as this one.

#[path = "../../cases/models/account.rs"]
mod account;
#[path = "../../cases/models/balance.rs"]
mod balance;
#[path = "../../cases/models/instrument.rs"]
mod instrument;
#[path = "../../cases/models/note.rs"]
mod note;
#[path = "../../cases/models/orders.rs"]
mod orders;
#[path = "../../cases/models/position.rs"]
mod position;
#[path = "../../cases/models/scalar_collections.rs"]
mod scalar_collections;
#[path = "../../cases/models/scalars.rs"]
mod scalars;

use std::path::Path;

use account::Account;
use balance::Balance;
use instrument::Bond;
use note::Note;
use orders::{Order, OrderFields};
use parallax::prelude::*;
use parallax::{AsOf, Latest, Numeric, Timestamp, TypedQuery, ValidTimeUnselected};
use parallax_case_runner::api_calls::{ApiCalls, EntityCalls, Row, TypedCalls};
use parallax_case_runner::case::Case;
use position::Position;
use scalar_collections::CollectionTwinItem;
use scalars::ScalarThing;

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
    assert_eq!(presented(&case, &read().into()).await, Ok(1));
    for (calls, held) in [
        (ApiCalls::typed(), "the typed calls hold 0 reads"),
        (read().read(stated), "the typed calls hold 2 reads"),
    ] {
        let calls = calls.into();
        let unperformed = presented(&case, &calls).await.unwrap_err();
        let unchecked = case.check_calls(&calls).unwrap_err().to_string();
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
        case.check_calls(&calls.into())
            .map_err(|drift| drift.to_string())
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
        &ApiCalls::typed().read(stated).into(),
    )
    .await;
    let refusal = refusal.unwrap_err();
    assert!(refusal.contains("entity-type-not-in-model"), "{refusal}");
}

#[tokio::test]
async fn a_shape_with_no_typed_walker_is_refused_typed_calls() {
    for id in ["m-db-error-001", "m-auto-retry-017", "m-concurrency-034"] {
        let case = case(id);
        let refusal = presented(&case, &ApiCalls::typed().read(stated).into()).await;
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
async fn an_inline_model_or_a_binding_is_an_input_no_call_takes() {
    for (id, input) in [
        ("m-relationship-017", "model"),
        ("m-database-binding-002", "binding"),
    ] {
        let case = case(id);
        for calls in [ApiCalls::wire(), ApiCalls::typed().into()] {
            assert_eq!(
                presented(&case, &calls).await,
                Err(format!(
                    "no API call takes the {input} a rejected case states"
                )),
                "{id}"
            );
        }
    }
}

/// `m-edit-005` edits a note a read answers.
#[test]
fn an_edit_reads_the_object_its_case_does() {
    let edited = case("m-edit-005");
    edited.check_calls(&ApiCalls::wire()).unwrap();
    let edited = edited.mirrored_by(note::model().unwrap()).unwrap();
    let checked = |query: fn() -> TypedQuery<Note>| {
        let checked = edited.check_calls(&ApiCalls::typed().read(query).into());
        checked.map_err(|refusal| refusal.to_string())
    };
    assert_eq!(checked(|| Note::filter(|n| n.id.eq(1))), Ok(()));
    let refusal = checked(|| Note::filter(|n| n.id.is_in([1_i64]))).unwrap_err();
    assert!(refusal.starts_with("the typed query is"), "{refusal}");
}

#[tokio::test]
async fn an_edit_of_a_constructed_value_or_a_value_object_is_one_no_call_makes() {
    for id in [
        "m-edit-001",
        "m-edit-002",
        "m-edit-003",
        "m-edit-004",
        "m-edit-007",
        "m-edit-008",
        "m-edit-012",
    ] {
        let edited = case(id);
        let typed = ApiCalls::typed().read(|| Note::filter(|n| n.id.eq(1)));
        for calls in [ApiCalls::wire(), typed.into()] {
            let refused = "no API call edits a constructed value or a value object";
            let unperformed = presented(&edited, &calls).await;
            assert_eq!(unperformed, Err(refused.to_owned()), "{id}");
            let unchecked = edited.check_calls(&calls).unwrap_err().to_string();
            assert_eq!(unchecked, refused, "{id}");
        }
    }
}

#[tokio::test]
async fn a_query_with_another_encoding_is_refused_typed_calls() {
    let encoded = case("m-predicate-024");
    let typed = ApiCalls::typed()
        .read(|| Order::filter(|o| (o.qty.ge(25).or(o.qty.le(5))).and(o.active.eq(true))));
    let mirrored = encoded.mirrored_by(orders::model().unwrap()).unwrap();
    assert_eq!(
        presented(&mirrored, &typed.into()).await,
        Err("a Typed read has no other encoding of its query".to_owned())
    );
}

/// The writes of a balance, stating the value `read` answers for the one a step
/// states.
fn balances(read: fn(Numeric) -> Numeric) -> EntityCalls<Balance> {
    EntityCalls::new(
        |ids| Balance::filter(|b| b.id.is_in(ids)),
        move |row| {
            Ok(Balance {
                id: row.get("id")?,
                acct_num: row.get("acctNum")?,
                value: read(row.get("value")?),
            })
        },
        |_, _| Ok(()),
    )
}

#[tokio::test]
async fn an_insertion_states_what_its_step_does_through_the_one_table_of_its_entity() {
    let inserted = case("m-temporal-write-001")
        .mirrored_by(balance::model().unwrap())
        .unwrap();
    let stated = || ApiCalls::typed().objects(balances(|value| value));
    assert_eq!(presented(&inserted, &stated().into()).await, Ok(1));
    let writers = "the typed calls state parallax.compatibility.Balance";
    for (calls, refused) in [
        (
            ApiCalls::typed().objects(balances(|_| "7.00".parse().unwrap())),
            "the typed calls state value of parallax.compatibility.Balance as".to_owned(),
        ),
        (ApiCalls::typed(), format!("{writers} 0 times")),
        (
            stated().objects(balances(|value| value)),
            format!("{writers} 2 times"),
        ),
        (
            stated().read(|| Balance::filter(|b| b.id.eq(1))),
            "the typed calls hold a read no step makes".to_owned(),
        ),
    ] {
        let refusal = presented(&inserted, &calls.into()).await.unwrap_err();
        assert!(refusal.starts_with(&refused), "{refusal}");
    }
}

/// `m-storage-layout-037` inserts an item stating some of its lists.
#[tokio::test]
async fn an_inserted_list_is_held_element_by_element_and_in_order() {
    type Reads = fn(&Row) -> Result<Vec<String>, String>;
    let inserted = case("m-storage-layout-037")
        .mirrored_by(scalar_collections::model().unwrap())
        .unwrap();
    let presented = async |tags: Reads| {
        let items = EntityCalls::new(
            |ids| CollectionTwinItem::filter(|c| c.id.is_in(ids)),
            move |row| {
                Ok(CollectionTwinItem {
                    id: row.get("id")?,
                    flags: row.get("flags")?,
                    smalls: Vec::new(),
                    counts: Vec::new(),
                    ratios: Vec::new(),
                    scores: Vec::new(),
                    amounts: row.get("amounts")?,
                    tags: tags(row)?,
                    blobs: Vec::new(),
                    days: Vec::new(),
                    clocks: Vec::new(),
                    instants: Vec::new(),
                    tokens: Vec::new(),
                    detail: None,
                    parts: Vec::new(),
                })
            },
            |_, _| Ok(()),
        );
        let calls = ApiCalls::typed().objects(items).into();
        presented(&inserted, &calls).await.unwrap_err()
    };
    let held = |member: &str| {
        format!("the typed calls state {member} of parallax.compatibility.CollectionTwinItem as")
    };
    let stated = presented(|row| row.get("tags")).await;
    assert!(stated.starts_with(&held("detail")), "{stated}");
    let others: [Reads; 3] = [
        |row| {
            let tags: Vec<String> = row.get("tags")?;
            Ok(tags.into_iter().rev().collect())
        },
        |row| {
            let tags: Vec<String> = row.get("tags")?;
            Ok(tags.into_iter().skip(1).collect())
        },
        |_| Ok(Vec::new()),
    ];
    for other in others {
        let refusal = presented(other).await;
        assert!(refusal.starts_with(&held("tags")), "{refusal}");
    }
}

/// How a table makes an edit of a step's values.
type Assign<T> = fn(&mut <T as Entity>::Draft, &Row) -> Result<(), String>;

/// `m-concurrency-002` amends the balance of an account.
#[tokio::test]
async fn a_source_backed_write_changes_no_value_its_step_leaves_out() {
    let amended = case("m-concurrency-002")
        .mirrored_by(account::model().unwrap())
        .unwrap();
    let assigning = |assign: Assign<Account>| {
        ApiCalls::typed().objects(EntityCalls::new(
            |ids| Account::filter(|a| a.id.is_in(ids)),
            |_| Err("no step inserts an account".to_owned()),
            assign,
        ))
    };
    let stated = assigning(|draft, row| row.assign("balance", &mut draft.balance));
    assert_eq!(presented(&amended, &stated.into()).await, Ok(1));
    let besides = assigning(|draft, row| {
        draft.owner.set("Grace".to_owned());
        row.assign("balance", &mut draft.balance)
    });
    let refusal = presented(&amended, &besides.into()).await.unwrap_err();
    assert!(
        refusal.starts_with("the typed calls edit owner of parallax.compatibility.Account from"),
        "{refusal}"
    );
}

/// The objects of an order whose edits are what `assign` makes of a step's
/// values, which follow no relationship.
fn orders(assign: Assign<Order>) -> EntityCalls<Order> {
    EntityCalls::new(
        |ids| Order::filter(|o| o.id.is_in(ids)),
        |_| Err("no step inserts an order".to_owned()),
        assign,
    )
}

fn named(draft: &mut <Order as Entity>::Draft, row: &Row) -> Result<(), String> {
    row.assign("name", &mut draft.name)
}

/// The calls of a read of order 1 whose edits are what `assign` makes of a
/// step's values.
fn first_order(assign: Assign<Order>) -> TypedCalls {
    ApiCalls::typed()
        .read(|| Order::filter(|o| o.id.eq(1)))
        .objects(orders(assign))
}

#[tokio::test]
async fn an_edit_assigns_what_its_step_does_and_an_access_follows_the_path_its_step_names() {
    let mirrored = |id| case(id).mirrored_by(orders::model().unwrap()).unwrap();
    let edited = mirrored("m-snapshot-read-010");
    assert_eq!(presented(&edited, &first_order(named).into()).await, Ok(2));
    let unwritten = ApiCalls::typed().read(|| Order::filter(|o| o.id.eq(1)));
    for (case, calls, refused) in [
        (
            edited,
            first_order(|_, _| Ok(())),
            "the typed calls state name of parallax.compatibility.Order as",
        ),
        (
            mirrored("m-snapshot-read-015"),
            first_order(|draft, row| {
                draft.sku.set(None);
                named(draft, row)
            }),
            "the typed calls edit sku of parallax.compatibility.Order from",
        ),
        (
            mirrored("m-snapshot-read-010"),
            unwritten,
            "the typed calls state api_calls::orders::Order 0 times",
        ),
        (
            mirrored("m-snapshot-read-010"),
            first_order(named).objects(orders(named)),
            "the typed calls state api_calls::orders::Order 2 times",
        ),
        (
            mirrored("m-snapshot-read-009"),
            first_order(named).objects(orders(named)),
            "the typed calls state api_calls::orders::Order 2 times",
        ),
        (
            mirrored("m-snapshot-read-009"),
            first_order(named),
            "the typed calls follow parallax.compatibility.Order.statuses nowhere",
        ),
    ] {
        let refusal = presented(&case, &calls.into()).await.unwrap_err();
        assert!(refusal.starts_with(refused), "{refusal}");
    }
}

/// `m-temporal-write-032` amends a position read as February knew it.
#[tokio::test]
async fn a_refusal_a_step_states_is_the_one_its_amendment_meets() {
    let refused = case("m-temporal-write-032")
        .mirrored_by(position::model().unwrap())
        .unwrap();
    let assigning = |assign: Assign<Position>| {
        let positions = EntityCalls::new(
            |ids| Position::filter(|p| p.id.is_in(ids)),
            |_| Err("no step inserts a position".to_owned()),
            assign,
        );
        let february: Timestamp = "2024-02-01T00:00:00Z".parse().unwrap();
        let known = move || {
            let first = Position::filter(|p| p.id.eq(1));
            first.valid_time(Latest).tx_time(AsOf(february))
        };
        ApiCalls::typed().read(known).objects(positions)
    };
    let stated = assigning(|draft, row| row.assign("value", &mut draft.value));
    assert_eq!(presented(&refused, &stated.into()).await, Ok(1));
    let underived = assigning(|draft, _| {
        draft.value.set("0.001".parse::<Numeric>().unwrap());
        Ok(())
    });
    let besides = assigning(|draft, row| {
        draft.acct_num.set("B".to_owned());
        row.assign("value", &mut draft.value)
    });
    for (calls, refused_by) in [
        (underived, "(field-value-unstorable)"),
        (
            besides,
            "the typed calls edit acctNum of parallax.compatibility.Position from",
        ),
    ] {
        let refusal = presented(&refused, &calls.into()).await.unwrap_err();
        assert!(refusal.contains(refused_by), "{refusal}");
    }
}

#[test]
fn a_step_makes_its_own_read_before_the_one_naming_no_step() {
    let twice = case("m-snapshot-read-010")
        .mirrored_by(orders::model().unwrap())
        .unwrap();
    let first = || Order::filter(|o| o.id.eq(1));
    let checked = |calls: TypedCalls| {
        let checked = twice.check_calls(&calls.into());
        checked.map_err(|refusal| refusal.to_string())
    };
    let reads = || ApiCalls::typed().read(first);
    assert_eq!(checked(reads()), Ok(()));
    assert_eq!(checked(reads().read_step(2, first)), Ok(()));
    let other = || Order::filter(|o| o.id.eq(2));
    for (calls, refused) in [
        (reads().read_step(2, other), "the typed query is"),
        (
            ApiCalls::typed().read_step(0, first),
            "the typed calls hold 0 reads",
        ),
        (
            reads().read_step(1, first),
            "the typed calls hold a read no step makes",
        ),
    ] {
        let refusal = checked(calls).unwrap_err();
        assert!(refusal.starts_with(refused), "{refusal}");
    }
}

#[test]
fn a_write_reads_the_rows_its_step_addresses() {
    let amended = case("m-temporal-write-002")
        .mirrored_by(balance::model().unwrap())
        .unwrap();
    let checked = |calls: TypedCalls| {
        let checked = amended.check_calls(&calls.into());
        checked.map_err(|refusal| refusal.to_string())
    };
    assert_eq!(
        checked(ApiCalls::typed().objects(balances(|value| value))),
        Ok(())
    );
    let every = EntityCalls::new(
        |_| Balance::all(),
        |_| Err("the check inserts nothing".to_owned()),
        |_, _| Ok(()),
    );
    let refusal = checked(ApiCalls::typed().objects(every)).unwrap_err();
    assert!(refusal.starts_with("the typed query is"), "{refusal}");
}

/// `m-inheritance-094` ends a bond, whose key its root declares.
#[test]
fn a_write_of_a_subtype_reads_its_rows_by_the_key_its_family_declares() {
    let ended = case("m-inheritance-094")
        .mirrored_by(instrument::model().unwrap())
        .unwrap();
    let checked = |keyed: fn(Vec<i64>) -> TypedQuery<Bond, ValidTimeUnselected>| {
        let bonds = EntityCalls::new(
            keyed,
            |_| Err("the check inserts nothing".to_owned()),
            |_, _| Ok(()),
        );
        let checked = ended.check_calls(&ApiCalls::typed().objects(bonds).into());
        checked.map_err(|refusal| refusal.to_string())
    };
    assert_eq!(checked(|ids| Bond::filter(|b| b.id.is_in(ids))), Ok(()));
    let refusal = checked(|_| Bond::all()).unwrap_err();
    assert!(refusal.starts_with("the typed query is"), "{refusal}");
}

/// `m-unit-work-067` amends the scalar row 1, and is refused.
#[test]
fn a_rejected_write_is_held_to_the_row_it_addresses() {
    let amended = case("m-unit-work-067")
        .mirrored_by(scalars::model().unwrap())
        .unwrap();
    let checked = |keyed: fn(Vec<i64>) -> TypedQuery<ScalarThing>| {
        let calls = ApiCalls::typed().objects(EntityCalls::new(
            keyed,
            |_| Err("the check inserts nothing".to_owned()),
            |_, _| Ok(()),
        ));
        let checked = amended.check_calls(&calls.into());
        checked.map_err(|refusal| refusal.to_string())
    };
    assert_eq!(
        checked(|ids| ScalarThing::filter(|s| s.id.is_in(ids))),
        Ok(())
    );
    let refusal = checked(|_| ScalarThing::all()).unwrap_err();
    assert!(refusal.starts_with("the typed query is"), "{refusal}");
}

/// `m-predicate-039` ranges a price from a lower bound above its upper one, and
/// `m-read-planning-032` includes past the order an item returns to.
#[test]
fn a_rejected_query_is_held_to_the_one_its_case_states() {
    fn priced(lower: &str, upper: &str) -> TypedQuery<Order> {
        let [lower, upper] = [lower, upper].map(|amount| amount.parse::<Numeric>().unwrap());
        Order::filter(|o| o.price.between(lower, upper))
    }
    type Author = fn() -> TypedQuery<Order>;
    let cases: [(&str, Author, &[Author]); 2] = [
        (
            "m-predicate-039",
            || priced("50.75", "20.00"),
            &[
                || priced("50.75", "20.01"),
                || priced("9.00", "1.00"),
                || Order::filter(|o| o.qty.between(9, 1)),
            ],
        ),
        (
            "m-read-planning-032",
            || Order::all().include(|o| o.items().order().items()),
            &[
                || Order::all().include(|o| o.items().order().statuses()),
                || Order::filter(|o| o.id.eq(1)).include(|o| o.items().order().items()),
            ],
        ),
    ];
    for (id, stated, others) in cases {
        let rejected = case(id).mirrored_by(orders::model().unwrap()).unwrap();
        let checked = |query: Author| {
            let checked = rejected.check_calls(&ApiCalls::typed().read(query).into());
            checked.map_err(|refusal| refusal.to_string())
        };
        assert_eq!(checked(stated), Ok(()), "{id}");
        for other in others {
            let refusal = checked(*other).unwrap_err();
            assert!(refusal.starts_with("the typed query is"), "{id}: {refusal}");
        }
    }
}

/// `m-unit-work-066` inserts a scalar row into an entity that accepts none, so
/// no call answers the object the insertion builds.
#[test]
fn a_rejected_insertion_is_held_to_the_row_its_case_states() {
    type Amiss = fn(&mut ScalarThing);
    let inserted = case("m-unit-work-066")
        .mirrored_by(scalars::model().unwrap())
        .unwrap();
    let checked = |amiss: Amiss| {
        let calls = ApiCalls::typed().objects(EntityCalls::new(
            |ids| ScalarThing::filter(|s| s.id.is_in(ids)),
            move |row| {
                let mut built = ScalarThing {
                    id: row.get("id")?,
                    f32: row.get("f32")?,
                    f64: row.get("f64")?,
                    payload: vec![1, 2, 3, 4],
                    local_time: row.get("localTime")?,
                    external_id: row.get("externalId")?,
                };
                amiss(&mut built);
                Ok(built)
            },
            |_, _| Ok(()),
        ));
        let checked = inserted.check_calls(&calls.into());
        checked.map_err(|refusal| refusal.to_string())
    };
    assert_eq!(checked(|_| ()), Ok(()));
    let mistakes: [(&str, Amiss); 6] = [
        ("id", |built| built.id = 3),
        ("f32", |built| built.f32 = 1.25),
        ("f32", |built| built.f32 = f32::INFINITY),
        ("f64", |built| built.f64 = f64::NAN),
        ("payload", |built| built.payload = vec![1, 2, 3]),
        ("localTime", |built| {
            built.local_time = "12:34:57".parse().unwrap();
        }),
    ];
    for (member, amiss) in mistakes {
        let refusal = checked(amiss).unwrap_err();
        let stated =
            format!("the typed calls state {member} of parallax.compatibility.ScalarThing");
        assert!(refusal.starts_with(&stated), "{refusal}");
    }
}
