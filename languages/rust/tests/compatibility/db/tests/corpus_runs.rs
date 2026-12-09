//! The claimed corpus run against the pinned server through the in-process
//! adapter: every claimed case's run envelope agrees with what the case
//! states. A case on the `api-conformance` lane is answered `error`, since
//! the API suite grades it.

#[path = "../../goldens.rs"]
mod goldens;

use std::fs;

use goldens::{cases, emitted, get, root, sequence, stated, text};
use parallax_conformance::Adapter;
use parallax_fixture_db::provisioner;
use parallax_yaml_json::{Integer, JsonValue, Mapping, parse_json, parse_yaml};

/// What a scenario states of each step: its Database Calls and, for a read,
/// the rows it publishes.
fn stated_steps(case: &JsonValue) -> (Vec<JsonValue>, Vec<JsonValue>) {
    let steps = sequence(get(case, "when").and_then(|when| get(when, "scenario")));
    let at = |index: usize| JsonValue::String(format!("/scenario/{index}"));
    let entry = |entries: Vec<(&str, JsonValue)>| {
        JsonValue::Mapping(
            Mapping::from_entries(
                entries
                    .into_iter()
                    .map(|(key, value)| (key.to_owned(), value)),
            )
            .unwrap(),
        )
    };
    (
        steps
            .iter()
            .enumerate()
            .map(|(index, step)| {
                let calls = get(step, "databaseCalls")
                    .cloned()
                    .unwrap_or(JsonValue::Integer(Integer::from(1)));
                entry(vec![("at", at(index)), ("databaseCalls", calls)])
            })
            .collect(),
        steps
            .iter()
            .enumerate()
            .filter_map(|(index, step)| {
                get(step, "expectRows")
                    .map(|rows| entry(vec![("at", at(index)), ("rows", rows.clone())]))
            })
            .collect(),
    )
}

/// The rows of a table as an order-free comparison reads them.
fn sorted(rows: &[JsonValue]) -> Vec<String> {
    let mut rows: Vec<String> = rows.iter().map(|row| format!("{row:?}")).collect();
    rows.sort();
    rows
}

fn same_table_state(observed: Option<&JsonValue>, stated: &JsonValue) -> bool {
    let (Some(JsonValue::Mapping(observed)), JsonValue::Mapping(stated)) = (observed, stated)
    else {
        return false;
    };
    stated.iter().all(|(schema, tables)| {
        let JsonValue::Mapping(tables) = tables else {
            return false;
        };
        tables.iter().all(|(table, rows)| {
            observed
                .get(schema)
                .and_then(|observed| get(observed, table))
                .is_some_and(|observed| {
                    sorted(sequence(Some(observed))) == sorted(sequence(Some(rows)))
                })
        })
    })
}

/// Every disagreement between a claimed case and its run envelope.
fn disagreements(case: &JsonValue, envelope: &JsonValue) -> Vec<String> {
    let then = get(case, "then")
        .cloned()
        .unwrap_or(JsonValue::Mapping(Mapping::default()));
    let observations = get(envelope, "observations");
    let observed = |key| observations.and_then(|observations| get(observations, key));
    let mut found = Vec::new();
    let mut check = |agrees: bool, what: &str| {
        if !agrees {
            found.push(what.to_owned());
        }
    };
    let shape = text(get(case, "shape"));
    if shape == "rejected" {
        check(
            observed("rejectedRule") == get(&then, "rejectedRule"),
            "rejectedRule",
        );
        return found;
    }
    let emitted = emitted(envelope);
    let stated = stated(case, &then);
    check(
        emitted == stated,
        &format!("statements: emitted {emitted:?}, stated {stated:?}"),
    );
    let calls = match (shape, get(&then, "databaseCalls")) {
        (_, Some(calls)) => calls.clone(),
        ("error", None) => JsonValue::Integer(Integer::from(
            i64::try_from(sequence(get(&then, "statements")).len()).unwrap(),
        )),
        _ => JsonValue::Integer(Integer::from(1)),
    };
    check(
        observed("databaseCalls") == Some(&calls),
        &format!(
            "databaseCalls: observed {:?}, stated {calls:?}",
            observed("databaseCalls")
        ),
    );
    if let Some(rows) = get(&then, "rows") {
        check(
            observed("rows") == Some(rows),
            &format!("rows: observed {:?}", observed("rows")),
        );
    }
    if let Some(state) = get(&then, "tableState") {
        check(
            same_table_state(observed("tableState"), state),
            &format!("tableState: observed {:?}", observed("tableState")),
        );
    }
    if shape == "scenario" {
        let (calls, rows) = stated_steps(case);
        check(
            observed("stepDatabaseCalls") == Some(&JsonValue::Sequence(calls)),
            &format!(
                "stepDatabaseCalls: observed {:?}",
                observed("stepDatabaseCalls")
            ),
        );
        check(
            observed("stepRows") == Some(&JsonValue::Sequence(rows)),
            &format!("stepRows: observed {:?}", observed("stepRows")),
        );
        if let Some(units) = get(&then, "units") {
            check(
                observed("units") == Some(units),
                &format!("units: observed {:?}", observed("units")),
            );
        }
    }
    if let Some(class) = get(&then, "errorClass") {
        check(observed("errorClass") == Some(class), "errorClass");
        let native = get(&then, "nativeCode").and_then(|codes| get(codes, "postgres"));
        check(observed("nativeCode") == native, "nativeCode");
    }
    found
}

#[test]
fn every_claimed_case_runs_as_it_states() {
    let root = root();
    let adapter = Adapter::load(&root)
        .unwrap()
        .with_provisioner(provisioner());
    let failures: Vec<String> = cases(&root)
        .iter()
        .filter_map(|path| {
            let envelope = parse_json(&adapter.run(path, "pg-full").unwrap().to_json()).unwrap();
            let name = path.file_stem().unwrap().to_string_lossy().into_owned();
            let case = parse_yaml(&fs::read_to_string(path).unwrap()).unwrap();
            let on_api_lane = text(get(&case, "lane")) == "api-conformance";
            match text(get(&envelope, "status")) {
                "unsupported" => None,
                "error" if on_api_lane => None,
                "ok" if !on_api_lane => {
                    let found = disagreements(&case, &envelope);
                    (!found.is_empty()).then(|| format!("{name}: {}", found.join("; ")))
                }
                status => Some(format!(
                    "{name}: {status} {:?}",
                    sequence(get(&envelope, "diagnostics"))
                        .first()
                        .and_then(|diagnostic| get(diagnostic, "message"))
                )),
            }
        })
        .collect();
    assert!(
        failures.is_empty(),
        "{} cases disagree:\n{}",
        failures.len(),
        failures.join("\n")
    );
}
