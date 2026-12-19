//! Temporal Selections as a caller of `parallax_core` states them directly,
//! which the `parallax` API's selection methods never spell: a scan, and a
//! managed instant that is no Timestamp.

use parallax_core::{
    AttributeDeclaration, EntityDeclaration, EntityIdentity, NeutralType, ObjectQuery, Predicate,
    PrimaryKeyGeneration, ReadPlan, ScalarInput, TemporalSelection, TemporalSelections,
    Temporality, Value, form_model,
};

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
fn a_managed_instant_that_is_no_timestamp_is_refused() {
    const BALANCE: EntityIdentity = EntityIdentity::new(None, "Balance");
    let model = form_model(vec![
        EntityDeclaration::new(BALANCE)
            .temporality(Some(Temporality::TransactionTime))
            .attributes([AttributeDeclaration::new("id", NeutralType::Int64, None)
                .primary_key(Some(PrimaryKeyGeneration::ApplicationAssigned))]),
    ])
    .unwrap();
    let query = ObjectQuery {
        temporal: TemporalSelections {
            valid: None,
            tx: Some(TemporalSelection::AsOf(ScalarInput::Value(Value::Int64(1)))),
        },
        ..ObjectQuery::filtered(Predicate::Constant(true))
    };
    let refused = ReadPlan::new(model.entity(&BALANCE).unwrap(), query).unwrap_err();
    assert_eq!(refused.code(), "operand-invalid");
}
