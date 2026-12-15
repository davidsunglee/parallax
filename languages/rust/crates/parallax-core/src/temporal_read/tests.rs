use super::{
    TemporalBound, TemporalCoordinate, TemporalInterval, TemporalIntervals, TemporalPin, complete,
};
use crate::form_model;
use crate::model::{
    AttributeDeclaration, DomainModel, EntityDeclaration, EntityIdentity, EntityMetadata,
    PrimaryKeyGeneration, Temporality,
};
use crate::neutral_type::NeutralType;
use crate::object_query::{TemporalSelection, TemporalSelections};
use crate::predicate::Operand;
use crate::value::Value;
use crate::value_types::Timestamp;
use crate::wire::Literal;

const WALLET: EntityIdentity = EntityIdentity::new(None, "Wallet");
const BALANCE: EntityIdentity = EntityIdentity::new(None, "Balance");
const PRICE: EntityIdentity = EntityIdentity::new(None, "Price");

fn model() -> DomainModel {
    let entity = |identity, temporality| {
        EntityDeclaration::new(identity)
            .temporality(temporality)
            .attributes([AttributeDeclaration::new("id", NeutralType::Int64, None)
                .primary_key(Some(PrimaryKeyGeneration::ApplicationAssigned))])
    };
    form_model(vec![
        entity(WALLET, None),
        entity(BALANCE, Some(Temporality::TransactionTime)),
        entity(PRICE, Some(Temporality::Bitemporal)),
    ])
    .unwrap()
}

fn instant(spelled: &str) -> Timestamp {
    spelled.parse().unwrap()
}

fn spelled(text: &str) -> TemporalSelection<Operand> {
    TemporalSelection::AsOf(Operand::Serialized(Literal::String(text.to_owned())))
}

fn selections(
    valid: Option<TemporalSelection<Operand>>,
    tx: Option<TemporalSelection<Operand>>,
) -> TemporalSelections<Operand> {
    TemporalSelections { valid, tx }
}

fn entity<'m>(model: &'m DomainModel, identity: &EntityIdentity) -> EntityMetadata<'m> {
    model.entity(identity).unwrap()
}

#[test]
fn a_read_names_one_selection_for_each_dimension_its_entity_declares_and_no_other() {
    let model = model();
    let latest = || Some(TemporalSelection::Latest);
    for (identity, authored) in [
        (&WALLET, selections(None, latest())),
        (&BALANCE, selections(None, None)),
        (&BALANCE, selections(latest(), latest())),
        (&PRICE, selections(None, latest())),
        (&PRICE, selections(latest(), None)),
    ] {
        let refused = complete(entity(&model, identity), authored.clone()).unwrap_err();
        assert_eq!(
            refused.code(),
            "temporal-read-dimension-selection-cardinality",
            "{identity} {authored:?}"
        );
    }
    assert_eq!(
        complete(entity(&model, &WALLET), selections(None, None)).unwrap(),
        TemporalSelections::default()
    );
    assert_eq!(
        complete(entity(&model, &PRICE), selections(latest(), latest())).unwrap(),
        TemporalSelections {
            valid: Some(TemporalSelection::Latest),
            tx: Some(TemporalSelection::Latest),
        }
    );
}

#[test]
fn an_instant_decodes_once_as_a_timestamp_and_a_refusal_names_what_was_wrong() {
    let model = model();
    let balance = entity(&model, &BALANCE);
    assert_eq!(
        complete(
            balance,
            selections(None, Some(spelled("2024-06-01T00:00:00.000001Z")))
        )
        .unwrap()
        .tx,
        Some(TemporalSelection::AsOf(instant(
            "2024-06-01T00:00:00.000001Z"
        )))
    );
    for (text, code) in [
        ("June", "neutral-literal-type-mismatch"),
        (
            "2024-06-01T00:00:00.0000001Z",
            "neutral-literal-type-mismatch",
        ),
        ("2024-02-30T00:00:00Z", "neutral-literal-out-of-space"),
    ] {
        let refused = complete(balance, selections(None, Some(spelled(text)))).unwrap_err();
        assert_eq!(refused.code(), code, "{text}");
    }
    let managed = TemporalSelection::AsOf(Operand::Managed(Value::Int64(1)));
    assert_eq!(
        complete(balance, selections(None, Some(managed)))
            .unwrap_err()
            .code(),
        "operand-invalid"
    );
}

#[test]
fn a_scan_decodes_each_instant_it_holds_and_completes_as_authored() {
    let model = model();
    let balance = entity(&model, &BALANCE);
    let literal = |text: &str| Operand::Serialized(Literal::String(text.to_owned()));
    let range = |start, end| TemporalSelection::Range(literal(start), literal(end));
    assert_eq!(
        complete(
            balance,
            selections(
                None,
                Some(range("2024-01-01T00:00:00Z", "2024-06-01T00:00:00Z"))
            )
        )
        .unwrap()
        .tx,
        Some(TemporalSelection::Range(
            instant("2024-01-01T00:00:00Z"),
            instant("2024-06-01T00:00:00Z")
        ))
    );
    assert_eq!(
        complete(
            balance,
            selections(None, Some(range("2024-01-01T00:00:00Z", "June")))
        )
        .unwrap_err()
        .code(),
        "neutral-literal-type-mismatch"
    );
    assert_eq!(
        complete(balance, selections(None, Some(TemporalSelection::History)))
            .unwrap()
            .tx,
        Some(TemporalSelection::History)
    );
}

#[test]
fn a_selection_maps_each_instant_it_holds() {
    let doubled = |selection: TemporalSelection<i64>| selection.map(|at| at * 2);
    assert_eq!(
        [
            TemporalSelection::Latest,
            TemporalSelection::AsOf(1),
            TemporalSelection::Range(1, 2),
            TemporalSelection::History,
        ]
        .map(doubled),
        [
            TemporalSelection::Latest,
            TemporalSelection::AsOf(2),
            TemporalSelection::Range(2, 4),
            TemporalSelection::History,
        ]
    );
}

#[test]
fn cardinality_is_judged_before_any_instant_is_decoded() {
    let model = model();
    let refused = complete(
        entity(&model, &WALLET),
        selections(None, Some(spelled("June"))),
    )
    .unwrap_err();
    assert_eq!(
        refused.code(),
        "temporal-read-dimension-selection-cardinality"
    );
}

#[test]
fn a_point_read_is_pinned_and_a_scan_is_not() {
    let june = instant("2024-06-01T00:00:00Z");
    let pinned = TemporalPin::pinned(&TemporalSelections {
        valid: Some(TemporalSelection::AsOf(june)),
        tx: Some(TemporalSelection::Latest),
    })
    .unwrap();
    assert_eq!(pinned.valid_time(), Some(TemporalCoordinate::At(june)));
    assert_eq!(pinned.tx_time(), TemporalCoordinate::Latest);
    let audit = TemporalPin::pinned(&TemporalSelections {
        valid: None,
        tx: Some(TemporalSelection::AsOf(june)),
    })
    .unwrap();
    assert_eq!(audit.valid_time(), None);
    for scan in [
        TemporalSelections {
            valid: Some(TemporalSelection::History),
            tx: Some(TemporalSelection::Latest),
        },
        TemporalSelections {
            valid: None,
            tx: Some(TemporalSelection::Range(june, june)),
        },
        TemporalSelections::default(),
    ] {
        assert_eq!(TemporalPin::pinned(&scan), None, "{scan:?}");
    }
}

#[test]
fn a_pin_selects_by_dimension_and_reads_the_latest_where_it_holds_none() {
    let model = model();
    let june = instant("2024-06-01T00:00:00Z");
    let audit = TemporalPin::pinned(&TemporalSelections {
        valid: None,
        tx: Some(TemporalSelection::AsOf(june)),
    })
    .unwrap();
    assert_eq!(
        audit.selections(entity(&model, &PRICE)),
        TemporalSelections {
            valid: Some(TemporalSelection::Latest),
            tx: Some(TemporalSelection::AsOf(june)),
        }
    );
    let bitemporal = TemporalPin::pinned(&TemporalSelections {
        valid: Some(TemporalSelection::AsOf(june)),
        tx: Some(TemporalSelection::Latest),
    })
    .unwrap();
    assert_eq!(
        bitemporal.selections(entity(&model, &BALANCE)),
        TemporalSelections {
            valid: None,
            tx: Some(TemporalSelection::Latest),
        }
    );
}

#[test]
fn a_fluent_read_reads_the_latest_in_transaction_time_where_it_names_none() {
    let model = model();
    let june = TemporalSelection::AsOf(instant("2024-06-01T00:00:00Z"));
    let valid = TemporalSelections {
        valid: Some(june),
        tx: None,
    };
    assert_eq!(
        valid.fluent(entity(&model, &PRICE), None),
        TemporalSelections {
            valid: Some(june),
            tx: Some(TemporalSelection::Latest),
        }
    );
    assert_eq!(
        TemporalSelections::<Timestamp>::default().fluent(entity(&model, &WALLET), None),
        TemporalSelections::default()
    );
    let pinned = TemporalSelections {
        valid: Some(TemporalSelection::Latest),
        tx: Some(june),
    };
    assert_eq!(
        valid.fluent(entity(&model, &PRICE), Some(pinned)),
        TemporalSelections {
            valid: Some(june),
            tx: Some(june),
        },
        "an authored selection stands over the pin's"
    );
}

#[test]
fn an_open_end_follows_every_instant_and_names_none() {
    let june = instant("2024-06-01T00:00:00Z");
    assert!(TemporalBound::At(Timestamp::MAX) < TemporalBound::Infinity);
    assert_eq!(TemporalBound::At(june).instant(), Some(june));
    assert_eq!(TemporalBound::Infinity.instant(), None);
    assert!(TemporalBound::Infinity.is_infinity());
    assert!(!TemporalBound::At(june).is_infinity());
    assert_eq!(TemporalBound::Infinity.to_string(), "infinity");
    assert_eq!(TemporalBound::At(june).to_string(), june.to_string());
}

#[test]
fn a_milestone_s_edge_is_its_start_on_every_dimension() {
    let (march, june) = (
        instant("2024-03-01T00:00:00Z"),
        instant("2024-06-01T00:00:00Z"),
    );
    let intervals = TemporalIntervals::new(
        TemporalInterval::new(june, TemporalBound::Infinity),
        Some(TemporalInterval::new(march, TemporalBound::At(june))),
    );
    let edge = intervals.edge();
    assert_eq!((edge.tx, edge.valid), (june, Some(march)));
    assert_eq!(intervals.tx_interval().end(), TemporalBound::Infinity);
    assert_eq!(
        intervals.valid_interval().map(|valid| valid.end()),
        Some(TemporalBound::At(june))
    );
}
