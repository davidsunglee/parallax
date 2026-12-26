use std::fs;
use std::path::Path;

use parallax_case_runner::case::Case;
use parallax_case_runner::observations::Observations;
use parallax_yaml_json::{JsonValue, parse_json, parse_yaml, to_json};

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

#[test]
fn a_run_that_delivers_its_events_in_another_order_disagrees() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../../..")
        .canonicalize()
        .unwrap();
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
