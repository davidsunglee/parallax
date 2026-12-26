use std::fs;
use std::path::{Path, PathBuf};

use parallax_case_runner::case::Case;
use parallax_case_runner::observations::Observations;
use parallax_case_runner::perform;
use parallax_yaml_json::{JsonValue, Mapping, parse_json, parse_yaml, to_json};

#[test]
fn an_emission_holding_more_than_an_envelope_admits_is_unread() {
    let envelope = |besides: &str| {
        parse_yaml(&format!(
            "{{emissions: [{{casePointer: /objectQuery, sql: select 1, binds: []{besides}}}], \
             observations: {{databaseCalls: 1}}}}"
        ))
        .unwrap()
    };
    assert!(Observations::read(&envelope(", purpose: reservation")).is_ok());
    let unread = Observations::read(&envelope(", novel: 1")).unwrap_err();
    assert!(unread.contains("novel"), "{unread}");
}

fn member<'v>(value: &'v JsonValue, key: &str) -> &'v JsonValue {
    match value {
        JsonValue::Mapping(members) => members.get(key).unwrap(),
        _ => panic!("{key} is a member of no mapping"),
    }
}

fn sequence(value: &JsonValue) -> &[JsonValue] {
    match value {
        JsonValue::Sequence(items) => items,
        _ => panic!("{value:?} is no list"),
    }
}

fn mapping<const N: usize>(members: [(&str, JsonValue); N]) -> JsonValue {
    let members = members.map(|(key, value)| (key.to_owned(), value));
    JsonValue::Mapping(Mapping::from_entries(members).unwrap())
}

/// The canonical root of the checkout.
fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../../..")
        .canonicalize()
        .unwrap()
}

/// `m-snapshot-read-019` reads order 3 and inserts an item of it whose golden
/// leaves the nullable `shipped_on` out.
#[test]
fn an_insertion_binds_the_stated_columns_and_no_other() {
    let case = Case::identified(&root(), "m-snapshot-read-019").unwrap();
    case.resolve_oracle().unwrap();
    let inserting = |columns: &str, binds: &str| {
        let values = vec!["?"; columns.split(", ").count()].join(", ");
        let envelope = format!(
            "emissions:
  - {{casePointer: /scenario/0/objectQuery, sql: ungraded, binds: [3]}}
  - casePointer: /scenario/1/write
    sql: insert into px.order_item({columns}) values ({values})
    binds: {binds}
observations:
  databaseCalls: 2
  stepDatabaseCalls:
    - {{at: /scenario/0, databaseCalls: 1}}
    - {{at: /scenario/1, databaseCalls: 1}}
    - {{at: /scenario/2, databaseCalls: 0}}
  stepRows:
    - at: /scenario/0
      rows:
        - {{id: 3, name: ada, sku: A-300, qty: 15, price: '30.25', active: false, ordered_on: 2024-03-15}}"
        );
        let observed = Observations::read(&parse_yaml(&envelope).unwrap()).unwrap();
        case.grade(&observed).map_err(|found| {
            let found: Vec<_> = found.iter().map(str::to_owned).collect();
            found.join("; ")
        })
    };
    let stated = "id, order_id, sku, quantity";
    assert_eq!(inserting(stated, "[31, 3, C-300, 7]"), Ok(()));
    let columns = "id, order_id, sku, quantity, shipped_on";
    for (columns, binds) in [
        ("order_id, id, sku, quantity", "[31, 3, C-300, 7]"),
        (columns, "[31, 3, C-300, 7, null]"),
        (columns, "[31, 3, C-300, 7, '2024-01-01']"),
    ] {
        let found = inserting(columns, binds).unwrap_err();
        assert!(
            found.starts_with("binds: /scenario/1/write bound") && !found.contains("; "),
            "{columns}: {found}"
        );
    }
}

#[test]
fn a_run_that_delivers_its_events_in_another_order_disagrees() {
    let root = root();
    let path = root.join("core/compatibility/cases/m-execution-lifecycle-001-standalone-read.yaml");
    let authored = parse_yaml(&fs::read_to_string(&path).unwrap()).unwrap();
    let case = Case::read(&root, &path).unwrap();
    let then = member(&authored, "then");
    let [stated] = sequence(member(member(then, "executionLifecycle"), "roots")) else {
        panic!("a standalone read is one root");
    };
    let json = |value: &JsonValue| to_json(value).unwrap();
    let graded = |events: &[JsonValue]| {
        let envelope = format!(
            r#"{{"emissions": [{{"casePointer": "/objectQuery", "sql": "ungraded", "binds": [3]}}],
                "observations": {{"rows": {}, "databaseCalls": 1, "executionLifecycle":
                    {{"roots": [{{"execution": 1, "kind": "read", "events": {}}}]}}}}}}"#,
            json(member(then, "rows")),
            json(&JsonValue::Sequence(events.to_vec())),
        );
        case.grade(&Observations::read(&parse_json(&envelope).unwrap()).unwrap())
    };
    let events = sequence(member(stated, "events"));
    assert_eq!(graded(events), Ok(()));
    for at in 1..events.len() {
        let mut reordered = events.to_vec();
        reordered.swap(at - 1, at);
        let found = graded(&reordered).unwrap_err();
        let found: Vec<_> = found.iter().collect();
        let [only] = found[..] else {
            panic!("{at}: {found:?}");
        };
        assert!(only.starts_with("executionLifecycle"), "{at}: {only}");
    }
}

/// `m-relationship-017` states an issue of each of two relationships.
#[test]
fn a_refusal_missing_any_issue_its_case_states_disagrees() {
    let case = Case::identified(&root(), "m-relationship-017").unwrap();
    let refused = perform::refuse(&case).unwrap();
    assert_eq!(case.grade(&refused), Ok(()));
    let issues = sequence(refused.observed().get("rejectedIssues").unwrap());
    assert_eq!(issues.len(), 2);
    for held in issues {
        let observed = [
            ("rejectedIssues", JsonValue::Sequence(vec![held.clone()])),
            ("databaseCalls", JsonValue::Integer(0.into())),
        ];
        let envelope = mapping([
            ("emissions", JsonValue::Sequence(Vec::new())),
            ("observations", mapping(observed)),
        ]);
        let observed = Observations::read(&envelope).unwrap();
        let found = case.grade(&observed).unwrap_err();
        let found: Vec<_> = found.iter().collect();
        let [only] = found[..] else {
            panic!("{found:?}");
        };
        assert!(only.starts_with("rejectedIssues"), "{only}");
    }
}
