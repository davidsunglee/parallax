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
use crate::value_types::Timestamp;
use crate::wire::Literal;

const BALANCE: EntityIdentity = EntityIdentity::new(None, "Balance");

fn model() -> DomainModel {
    form_model(vec![
        EntityDeclaration::new(BALANCE)
            .temporality(Some(Temporality::TransactionTime))
            .attributes([AttributeDeclaration::new("id", NeutralType::Int64, None)
                .primary_key(Some(PrimaryKeyGeneration::ApplicationAssigned))]),
    ])
    .unwrap()
}

fn instant(spelled: &str) -> Timestamp {
    spelled.parse().unwrap()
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
