use std::path::Path;

use parallax_yaml_json::{JsonValue, parse_json};

use super::{Delivery, MilestonePin, milestone_graphs};
use crate::api_calls::ApiCalls;
use crate::case::Case;
use crate::perform::drive;

#[test]
fn each_encoding_of_a_query_is_read_and_the_stated_querys_read_alone_is_reported() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../..")
        .canonicalize()
        .unwrap();
    let case = Case::identified(&root, "m-predicate-024").unwrap();
    let (reported, made) = drive(async {
        let set_up = case.set_up_offline().await?;
        let observed = set_up.walk(&ApiCalls::wire()).await?;
        Ok((observed.emissions.len(), set_up.ledger.mark()))
    })
    .unwrap();
    assert_eq!((reported, made), (1, 3));
}

#[test]
fn a_page_window_reads_any_count_the_page_api_accepts() {
    let window = |size: &str, offset: &str| {
        super::window(&parse_json(&format!(r#"{{"size": {size}, "offset": {offset}}}"#)).unwrap())
    };
    let most = usize::MAX.to_string();
    let beyond = (u128::from(u64::MAX) + 1).to_string();

    assert_eq!(window(&most, &most), Ok((usize::MAX, usize::MAX)));
    assert_eq!(window("3", "0"), Ok((3, 0)));
    assert!(window(&beyond, "0").is_err());
    assert!(window("3", "-1").is_err());
}

#[test]
fn a_whole_read_partitions_milestones_at_each_change_of_pin_and_a_window_groups_them_by_rank() {
    let instant = |spelled: &str| spelled.parse::<parallax::Timestamp>().unwrap();
    let pin = |valid: Option<&str>, tx: &str| MilestonePin {
        valid: valid.map(instant),
        tx: instant(tx),
    };
    let (early, late) = (
        pin(None, "2024-01-01T00:00:00Z"),
        pin(None, "2024-06-01T00:00:00Z"),
    );
    let root = |id: i64| JsonValue::Integer(id.into());
    let delivered = || {
        vec![
            (early, root(1)),
            (late, root(1)),
            (early, root(2)),
            (late, root(2)),
        ]
    };
    assert_eq!(
        milestone_graphs(Delivery::Whole, delivered()),
        [
            (early, vec![root(1)]),
            (late, vec![root(1)]),
            (early, vec![root(2)]),
            (late, vec![root(2)]),
        ]
    );
    for windowed in [Delivery::Page { size: 1, offset: 0 }, Delivery::Stream(1)] {
        assert_eq!(
            milestone_graphs(windowed, delivered()),
            [
                (early, vec![root(1), root(2)]),
                (late, vec![root(1), root(2)]),
            ]
        );
    }
    let (valid_first, tx_first) = (
        pin(Some("2023-01-01T00:00:00Z"), "2025-01-01T00:00:00Z"),
        pin(Some("2023-06-01T00:00:00Z"), "2024-01-01T00:00:00Z"),
    );
    assert_eq!(
        milestone_graphs(
            Delivery::Stream(1),
            vec![(tx_first, root(1)), (valid_first, root(2))]
        ),
        [(valid_first, vec![root(2)]), (tx_first, vec![root(1)])],
        "Valid Time ranks a milestone before Transaction Time"
    );
}
