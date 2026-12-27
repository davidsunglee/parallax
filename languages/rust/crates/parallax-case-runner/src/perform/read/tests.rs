use std::path::Path;

use parallax_yaml_json::{JsonValue, parse_json};

use super::{Delivery, MilestonePin, comparable, distinct, milestone_graphs};
use crate::api_calls::ApiCalls;
use crate::case::{CORPUS, Case};
use crate::json::{count, object};
use crate::observations::Emission;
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
fn reading_another_encoding_is_no_part_of_the_lifecycle_observed() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../..")
        .canonicalize()
        .unwrap();
    let path = root
        .join(CORPUS)
        .join("m-execution-lifecycle-001-standalone-read.yaml");
    let text = std::fs::read_to_string(path).unwrap();
    let again = "when:
  equivalentEncodings:
    - target: parallax.compatibility.Account
      predicate: {eq: {path: parallax.compatibility.Account.id, value: 3}}
";
    let encoded = text.replacen("when:\n", again, 1);
    let [stated, encoded] = [text, encoded].map(|text| {
        let case = Case::decode(&root, "case.yaml".to_owned(), &text).unwrap();
        drive(async {
            let set_up = case.set_up_offline().await?;
            set_up.walk(&ApiCalls::wire()).await
        })
        .unwrap()
    });
    assert!(stated.observed().get("executionLifecycle").is_some());
    assert_eq!(encoded.observed(), stated.observed());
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
    assert_eq!(window("3.0", "0.0"), Ok((3, 0)));
    assert!(window("3.5", "0").is_err());
    assert!(window(&beyond, "0").is_err());
    assert!(window("3", "-1").is_err());
}

#[test]
fn a_streams_page_size_is_the_whole_number_it_states() {
    let size = |size: &str| {
        super::batch_size(&parse_json(&format!(r#"{{"batchSize": {size}}}"#)).unwrap())
    };
    assert_eq!(size("2"), Ok(2));
    assert_eq!(size("2.0"), Ok(2));
    for no_count in ["2.5", "-1", "\"2\"", "null"] {
        assert!(size(no_count).is_err(), "{no_count}");
    }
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

#[test]
fn an_issue_met_twice_is_reported_once_and_beside_that_of_another_object() {
    let issue = |id: usize| {
        let key = object([("id", count(id))]);
        let member = Some("Order.sku".to_owned());
        (
            "stored-data-attribute-null",
            member,
            "Order".to_owned(),
            Some(key),
        )
    };
    assert_eq!(
        distinct(vec![issue(1), issue(2), issue(1)]),
        [issue(1), issue(2)]
    );
}

#[test]
fn a_child_statement_alone_gathers_its_keys_in_no_order() {
    let after_a_root = |sql: &str, keys: [usize; 2]| {
        let emission = |sql: &str, binds| Emission {
            pointer: String::new(),
            purpose: None,
            sql: sql.to_owned(),
            binds,
            call: None,
        };
        let keys = JsonValue::Sequence(keys.map(count).to_vec());
        [
            emission("select id from root", Vec::new()),
            emission(sql, vec![keys]),
        ]
    };
    for (sql, agrees) in [
        ("select id from child where parent = any(?)", true),
        ("select id from root where id = any(?) limit ?", false),
    ] {
        let (one, other) = (after_a_root(sql, [1, 2]), after_a_root(sql, [2, 1]));
        assert_eq!(comparable(&one) == comparable(&other), agrees, "{sql}");
    }
}
