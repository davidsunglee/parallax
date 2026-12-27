use std::fs;
use std::path::{Path, PathBuf};

use parallax_yaml_json::{JsonValue, parse_yaml};

use super::statements::stated;
use crate::api_calls::Form;
use crate::case::{CORPUS, Case};
use crate::json::{count, member, object, sequence, string};
use crate::observations::{Emission, Observations, Witnessed};

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../..")
        .canonicalize()
        .unwrap()
}

/// The text of the corpus case whose file name starts with `prefix`.
fn authored(prefix: &str) -> String {
    let path = fs::read_dir(root().join(CORPUS))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .find(|path| {
            let name = path.file_name().unwrap().to_string_lossy();
            name.starts_with(prefix)
        })
        .unwrap();
    fs::read_to_string(path).unwrap()
}

/// `text` with its one `stated` replaced by `changed`.
fn once(text: &str, stated: &str, changed: &str) -> String {
    assert_eq!(text.matches(stated).count(), 1, "{stated} in {text}");
    text.replacen(stated, changed, 1)
}

/// The case `text` spells, holding the model its oracle compares by.
fn case(text: &str) -> Case {
    let case = Case::decode(&root(), "case.yaml".to_owned(), text).unwrap();
    case.resolve_oracle().unwrap();
    case
}

/// One emission of each statement `case` states, under SQL text it does not
/// state.
fn emissions(case: &Case) -> Vec<Emission> {
    stated(case)
        .unwrap()
        .into_iter()
        .map(|(authored, _)| Emission {
            pointer: "/statement".to_owned(),
            purpose: None,
            sql: "ungraded".to_owned(),
            binds: authored.binds,
            call: None,
        })
        .collect()
}

/// The observations `spelled` as a YAML mapping, beside every statement `case`
/// states.
fn observing(case: &Case, spelled: &str) -> Observations {
    let JsonValue::Mapping(observed) = parse_yaml(spelled).unwrap() else {
        panic!("{spelled} is no mapping");
    };
    observed.iter().fold(
        Observations::new(emissions(case), []),
        |observations, (name, value)| observations.with(name, value.clone()),
    )
}

/// A run of `case` that observed the oracles its `then` states at `keys`.
fn meeting(case: &Case, keys: &[&'static str]) -> Observations {
    let stated = |key: &&'static str| (*key, case.then().get(key).unwrap().clone());
    Observations::new(emissions(case), keys.iter().map(stated))
}

/// What grading `case` finds, nothing where it agrees.
fn found(case: &Case, observations: &Observations) -> Vec<String> {
    match case.grade(observations) {
        Ok(()) => Vec::new(),
        Err(found) => found.iter().map(str::to_owned).collect(),
    }
}

/// Asserts grading finds one disagreement, on `key`.
fn differs_on(key: &str, case: &Case, observations: &Observations) {
    let found = found(case, observations);
    let [only] = &found[..] else {
        panic!("{key}: {found:?}");
    };
    assert!(only.starts_with(key), "{key}: {only}");
}

#[test]
fn a_rectangle_split_disagrees_with_a_golden_whose_end_or_history_differs() {
    let text = authored("m-temporal-write-017-");
    let split = case(&text);
    let observed = meeting(&split, &["tableState", "databaseCalls"]);
    assert_eq!(found(&split, &observed), Vec::<String>::new());
    for (stated, changed, key) in [
        (
            "          - [infinity, infinity, infinity]",
            "          - [infinity, infinity, \"2025-01-01T00:00:00.000000Z\"]",
            "binds",
        ),
        (
            "          out_z: \"2024-02-15T00:00:00.000000Z\"",
            "          out_z: infinity",
            "tableState",
        ),
        (
            "          thru_z: \"2024-03-01T00:00:00.000000Z\"\n          in_z: \"2024-02-15T00:00:00.000000Z\"",
            "          thru_z: infinity\n          in_z: \"2024-02-15T00:00:00.000000Z\"",
            "tableState",
        ),
    ] {
        differs_on(key, &case(&once(&text, stated, changed)), &observed);
    }
}

#[test]
fn a_statement_missing_or_presented_besides_disagrees() {
    let split = case(&authored("m-temporal-write-017-"));
    let run = || meeting(&split, &["tableState", "databaseCalls"]);
    let mut missing = run();
    missing.emissions.pop();
    differs_on("statements", &split, &missing);
    let mut extra = run();
    extra.emissions.push(extra.emissions[0].clone());
    differs_on("statements", &split, &extra);
}

/// A write stating two rows in one table.
const WRITE: &str = "shape: writeSequence
then:
  databaseCalls: 1
  tableState: {px: {account: [{id: 1, owner: Ada}, {id: 2, owner: Linus}]}}";

#[test]
fn a_table_state_agrees_only_with_the_same_tables_and_rows() {
    let write = case(WRITE);
    let state = |state: &str| {
        observing(
            &write,
            &format!("{{databaseCalls: 1, tableState: {state}}}"),
        )
    };
    let rows = "{id: 2, owner: Linus}, {id: 1, owner: Ada}";
    let reordered = state(&format!("{{px: {{account: [{rows}]}}}}"));
    assert_eq!(found(&write, &reordered), Vec::<String>::new());
    for changed in [
        "{px: {account: [{id: 2, owner: Linus}]}}".to_owned(),
        format!("{{px: {{account: [{rows}, {{id: 1, owner: Ada}}]}}}}"),
        "{px: {account: [{id: 2, owner: Linus}, {id: 1, owner: Grace}]}}".to_owned(),
        format!("{{px: {{account: [{rows}], audit: []}}}}"),
        format!("{{px: {{account: [{rows}]}}, py: {{}}}}"),
        format!("{{px: {{accounts: [{rows}]}}}}"),
        "{}".to_owned(),
    ] {
        differs_on("tableState", &write, &state(&changed));
    }
}

#[test]
fn an_observation_missing_or_unstated_disagrees() {
    let write = case(WRITE);
    let tables = "tableState: {px: {account: [{id: 1, owner: Ada}, {id: 2, owner: Linus}]}}";
    let observed = |rest: &str| observing(&write, &format!("{{{tables}, {rest}}}"));
    assert_eq!(
        found(&write, &observed("databaseCalls: 1")),
        Vec::<String>::new()
    );
    differs_on("databaseCalls", &write, &observed("databaseCalls: 2"));
    differs_on("databaseCalls", &write, &observed("databaseCalls: 1.0"));
    differs_on(
        "databaseCalls",
        &write,
        &observing(&write, &format!("{{{tables}}}")),
    );
    differs_on(
        "tableState",
        &write,
        &observing(&write, "{databaseCalls: 1}"),
    );
    for unstated in ["rows: []", "errorClass: deadlock", "reads: 3"] {
        differs_on(
            unstated.split(':').next().unwrap(),
            &write,
            &observed(&format!("databaseCalls: 1, {unstated}")),
        );
    }
}

#[test]
fn a_shape_rust_does_not_perform_never_agrees() {
    let nothing = Observations::new(Vec::new(), []);
    for shape in ["concurrencySuccess", "novel"] {
        differs_on("shape", &case(&format!("shape: {shape}")), &nothing);
    }
}

#[test]
fn an_oracle_comparing_by_a_model_the_case_does_not_hold_disagrees() {
    let text = "model: models/orders.yaml
shape: read
when: {objectQuery: {target: parallax.compatibility.Order}}
then: {graph: {Order: []}}";
    let unresolved = Case::decode(&root(), "case.yaml".to_owned(), text).unwrap();
    let observed = observing(&unresolved, "{databaseCalls: 1, graph: {Order: []}}");
    differs_on("model", &unresolved, &observed);
    assert_eq!(found(&case(text), &observed), Vec::<String>::new());
}

#[test]
fn rows_agree_in_any_order_and_only_as_often_as_stated() {
    let read = case("shape: read\nthen: {rows: [{id: 1}, {id: 2}, {id: 2}]}");
    let rows = |rows: &str| observing(&read, &format!("{{databaseCalls: 1, rows: [{rows}]}}"));
    let reordered = rows("{id: 2}, {id: 1}, {id: 2}");
    assert_eq!(found(&read, &reordered), Vec::<String>::new());
    for changed in [
        "{id: 1}, {id: 2}",
        "{id: 1}, {id: 1}, {id: 2}",
        "{id: 1}, {id: 2}, {id: 3}",
        "{id: 1}, {id: 2}, {id: 2, name: x}",
    ] {
        differs_on("rows", &read, &rows(changed));
    }
}

#[test]
fn a_case_stating_a_tolerance_is_refused_whatever_its_shape_and_run() {
    let states = |prefix: &str| {
        let text = authored(prefix);
        let tolerant = once(&text, "\nthen:\n", "\nthen:\n  tolerance: 0.000001\n");
        [text, tolerant].map(|text| case(&text))
    };
    let refused = ["tolerance: Rust grades no case by one"];

    let [exact, tolerant] = states("m-core-001-");
    let calls = Observations::new(emissions(&exact), []).with("databaseCalls", count(1));
    let observed = calls.with("rows", exact.then().get("rows").unwrap().clone());
    assert_eq!(found(&exact, &observed), Vec::<String>::new());
    assert_eq!(found(&tolerant, &observed), refused);

    for prefix in [
        "m-temporal-write-017-",
        "m-unit-work-004-",
        "m-db-error-004-",
    ] {
        let [_, tolerant] = states(prefix);
        let nothing = Observations::new(Vec::new(), []);
        assert_eq!(found(&tolerant, &nothing), refused, "{prefix}");
    }
}

#[test]
fn a_page_and_its_stored_data_issues_agree_only_as_stated() {
    let read = case(
        "model: models/orders.yaml
shape: read
when:
  objectQuery: {target: parallax.compatibility.Order}
  page: {size: 2, offset: 0}
then:
  graph: {Order: [{id: 1}, null]}
  page: {hasNext: true}
  storedDataIssues: [{ordinal: 1, issues: [{code: stored-data-family-tag-unknown}]}]",
    );
    let observed = |next: bool, issues: &str| {
        observing(
            &read,
            &format!(
                "{{databaseCalls: 1, graph: {{Order: [{{id: 1}}, null]}}, \
                 page: {{hasNext: {next}}}, storedDataIssues: [{issues}]}}"
            ),
        )
    };
    let issue = "{ordinal: 1, issues: [{code: stored-data-family-tag-unknown}]}";
    assert_eq!(found(&read, &observed(true, issue)), Vec::<String>::new());
    differs_on("page", &read, &observed(false, issue));
    for changed in [
        "",
        "{ordinal: 2, issues: [{code: stored-data-family-tag-unknown}]}",
        "{ordinal: 1, issues: [{code: stored-data-null}]}",
    ] {
        differs_on("storedDataIssues", &read, &observed(true, changed));
    }
}

/// A run of `case` that observed the oracles its `then` states at `keys`, but
/// `value` at `key`.
fn meeting_but(case: &Case, keys: &[&'static str], key: &str, value: JsonValue) -> Observations {
    let met = meeting(case, keys);
    let kept = met.observed().iter().filter(|(name, _)| *name != key);
    let kept = kept.map(|(name, value)| (name.to_owned(), value.clone()));
    let run = Observations::new(met.emissions.clone(), []);
    kept.chain([(key.to_owned(), value)])
        .fold(run, |run, (name, value)| run.with(&name, value))
}

/// The list `value` with the items at `left` and `right` exchanged.
fn exchanged(value: &JsonValue, left: usize, right: usize) -> JsonValue {
    let mut items = sequence(Some(value)).to_vec();
    items.swap(left, right);
    JsonValue::Sequence(items)
}

#[test]
fn a_classified_row_agrees_only_at_its_ordinal_and_the_others_in_any_order() {
    let read = case(&authored("m-predicate-099-"));
    let keys = ["rows", "storedDataIssues", "databaseCalls"];
    let rows = read.then().get("rows").unwrap();
    let exchanging = |left, right| meeting_but(&read, &keys, "rows", exchanged(rows, left, right));
    assert_eq!(found(&read, &meeting(&read, &keys)), Vec::<String>::new());
    assert_eq!(found(&read, &exchanging(0, 2)), Vec::<String>::new());
    differs_on("rows", &read, &exchanging(3, 4));
    differs_on("rows", &read, &exchanging(2, 3));
}

#[test]
fn a_classified_root_is_null_only_in_its_own_place_in_a_graph() {
    let read = case(&authored("m-inheritance-147-"));
    let keys = ["graph", "storedDataIssues", "databaseCalls"];
    let roots = member(read.then().get("graph").unwrap(), "Beast").unwrap();
    let exchanging = |left, right| {
        let graph = object([("Beast", exchanged(roots, left, right))]);
        meeting_but(&read, &keys, "graph", graph)
    };
    assert_eq!(found(&read, &exchanging(0, 2)), Vec::<String>::new());
    differs_on("graph", &read, &exchanging(0, 1));
    differs_on("graph", &read, &exchanging(1, 2));

    let logbook = "{id: 2, title: Voyage, entry: {note: moored}, \
                   txStart: '2024-02-01T00:00:00.000000Z', txEnd: infinity}";
    let read = once(
        &authored("m-read-delivery-024-"),
        "Logbook: [null]",
        &format!("Logbook: [null, {logbook}]"),
    );
    let read = case(&read);
    let keys = ["graphs", "storedDataIssues", "databaseCalls"];
    let graphs = read.then().get("graphs").unwrap();
    let mut milestones = sequence(Some(graphs)).to_vec();
    let roots = member(member(&milestones[1], "graph").unwrap(), "Logbook").unwrap();
    milestones[1] = object([
        ("pin", member(&milestones[1], "pin").unwrap().clone()),
        ("graph", object([("Logbook", exchanged(roots, 0, 1))])),
    ]);
    let moved = JsonValue::Sequence(milestones);
    assert_eq!(found(&read, &meeting(&read, &keys)), Vec::<String>::new());
    differs_on("graphs", &read, &meeting_but(&read, &keys, "graphs", moved));
}

#[test]
fn the_issues_of_a_position_agree_in_any_order_and_the_positions_only_in_theirs() {
    let keys = ["graph", "storedDataIssues", "databaseCalls"];
    for prefix in ["m-storage-layout-027-", "m-storage-layout-028-"] {
        let read = case(&authored(prefix));
        let positions = read.then().get("storedDataIssues").unwrap();
        let reporting = |positions| meeting_but(&read, &keys, "storedDataIssues", positions);
        let third = &sequence(Some(positions))[2];
        let issues = member(third, "issues").unwrap();
        assert_eq!(sequence(Some(issues)).len(), 2, "{prefix}");
        let with = |issues: JsonValue| {
            let mut positions = sequence(Some(positions)).to_vec();
            positions[2] = object([("ordinal", count(2)), ("issues", issues)]);
            JsonValue::Sequence(positions)
        };

        let reversed = with(exchanged(issues, 0, 1));
        assert_eq!(
            found(&read, &reporting(reversed)),
            Vec::<String>::new(),
            "{prefix}"
        );
        let one = &sequence(Some(issues))[0];
        for other in [
            vec![one.clone()],
            vec![one.clone(), one.clone()],
            [sequence(Some(issues)), std::slice::from_ref(one)].concat(),
        ] {
            let other = with(JsonValue::Sequence(other));
            differs_on("storedDataIssues", &read, &reporting(other));
        }
        let moved = exchanged(positions, 1, 2);
        differs_on("storedDataIssues", &read, &reporting(moved));
    }
}

/// `text` with the integer its one `stated` ends in written as a float.
fn floated(text: &str, stated: &str) -> String {
    once(text, stated, &format!("{stated}.0"))
}

#[test]
fn a_count_a_case_states_as_a_float_is_the_integer_it_is() {
    let read = floated(&authored("m-predicate-001-"), "\n  databaseCalls: 1");
    let read = case(&read);
    let rows = read.then().get("rows").unwrap().clone();
    let observing_calls = |calls: &str| {
        observing(&read, &format!("{{databaseCalls: {calls}}}")).with("rows", rows.clone())
    };
    assert_eq!(found(&read, &observing_calls("1")), Vec::<String>::new());
    for calls in ["2", "1.0", "1.5", "'1'"] {
        differs_on("databaseCalls", &read, &observing_calls(calls));
    }

    let classified = floated(&authored("m-predicate-099-"), "ordinal: 3");
    let classified = case(&classified);
    let observed = case(&authored("m-predicate-099-"));
    let observed = meeting(&observed, &["rows", "storedDataIssues", "databaseCalls"]);
    assert_eq!(found(&classified, &observed), Vec::<String>::new());

    let scenario = floated(SCENARIO, "databaseCalls: 2");
    let scenario = floated(&floated(&scenario, "'on': 1"), "sameObjectAs: 0");
    let scenario = case(&scenario);
    assert_eq!(
        found(&scenario, &observing(&scenario, OBSERVED)),
        Vec::<String>::new()
    );

    let chained = "model: models/orders.yaml
shape: scenario
when:
  scenario:
    - {objectQuery: {target: OrderItem}, databaseCalls: 1}
    - {action: access, 'on': 0, path: order, databaseCalls: 0}
    - {action: access, 'on': 1, path: items, databaseCalls: 0, expectGraph: {OrderItem: [{id: 11}]}}
then: {databaseCalls: 1}";
    let chained = case(&floated(chained, "'on': 1"));
    let calls = [(0, 1), (1, 0), (2, 0)]
        .map(|(step, calls)| format!("{{at: /scenario/{step}, databaseCalls: {calls}}}"))
        .join(", ");
    let graphs = "[{at: /scenario/2, graph: {OrderItem: [{id: 11}]}}]";
    let rows = "[{at: /scenario/0, rows: [{id: 11}]}]";
    let observed = format!(
        "{{databaseCalls: 1, stepDatabaseCalls: [{calls}], stepRows: {rows}, stepGraphs: {graphs}}}"
    );
    assert_eq!(
        found(&chained, &observing(&chained, &observed)),
        Vec::<String>::new()
    );

    let replayed = case(&once(WAITING, "affectedRows: [1]", "affectedRows: [1.0]"));
    let observed = case(WAITING);
    let observed = replay(&observed, self::replayed(&observed, None));
    assert_eq!(found(&replayed, &observed), Vec::<String>::new());
}

#[test]
fn a_count_that_is_no_whole_number_is_none_a_run_meets() {
    let read = case(&once(
        &authored("m-predicate-001-"),
        "\n  databaseCalls: 1",
        "\n  databaseCalls: 1.5",
    ));
    let rows = read.then().get("rows").unwrap().clone();
    for calls in ["1", "2", "1.5"] {
        let run = observing(&read, &format!("{{databaseCalls: {calls}}}"));
        differs_on("databaseCalls", &read, &run.with("rows", rows.clone()));
    }
}

#[test]
fn a_child_statement_gathers_its_keys_in_any_order_and_a_page_does_not() {
    let read = case(
        "shape: read
then:
  rows: []
  databaseCalls: 3
  statements:
    - {sql: {postgres: select id from root limit ?}, binds: [2]}
    - {sql: {postgres: 'select id from child where parent = any(?)'}, binds: [[1, 2]]}
    - {sql: {postgres: 'select id from root where id = any(?) limit ? for share of t0'}, binds: [[1, 2], 2]}",
    );
    let binding = |statement: usize, binds: &str| {
        let mut run = observing(&read, "{databaseCalls: 3, rows: []}");
        run.emissions[statement].binds = sequence(Some(&parse_yaml(binds).unwrap())).to_vec();
        run
    };
    assert_eq!(found(&read, &binding(1, "[[2, 1]]")), Vec::<String>::new());
    differs_on("binds", &read, &binding(1, "[[1]]"));
    differs_on("binds", &read, &binding(2, "[[2, 1], 2]"));
}

#[test]
fn a_typed_insertion_binds_each_stated_value_to_its_column_and_null_alone_to_another() {
    let write = case(
        "shape: writeSequence
then:
  databaseCalls: 1
  statements:
    - sql: {postgres: 'insert into px.item(id, sku, quantity) values (?, ?, ?)'}
      binds: [31, C-300, 7]",
    );
    let inserting = |columns: &str, binds: &str| {
        let mut run = observing(&write, "{databaseCalls: 1}").through(Form::Typed);
        run.emissions[0].sql = format!("insert into px.item({columns}) values (?, ?, ?, ?)");
        run.emissions[0].binds = sequence(Some(&parse_yaml(binds).unwrap())).to_vec();
        run
    };
    let columns = "id, sku, quantity, shipped_on";
    let besides = inserting(columns, "[31, C-300, 7, null]");
    assert_eq!(found(&write, &besides), Vec::<String>::new());
    for (columns, binds) in [
        ("quantity, sku, id, shipped_on", "[31, C-300, 7, null]"),
        (columns, "[31, C-300, null, 7]"),
        (columns, "[31, C-300, 7, '2024-01-01']"),
    ] {
        differs_on("binds", &write, &inserting(columns, binds));
    }
}

#[test]
fn a_conflict_agrees_only_with_its_last_attempts_count() {
    let conflict = case(
        "shape: conflict
when: {attempts: [{affectedRows: 0}, {affectedRows: 1}]}
then: {databaseCalls: 4, tableState: {}}",
    );
    let affecting = |affected: &str| {
        observing(
            &conflict,
            &format!("{{databaseCalls: 4, tableState: {{}}{affected}}}"),
        )
    };
    let floated = case(
        "shape: conflict
when: {attempts: [{affectedRows: 0}, {affectedRows: 1.0}]}
then: {databaseCalls: 4, tableState: {}}",
    );
    for conflict in [&conflict, &floated] {
        assert_eq!(
            found(conflict, &affecting(", affectedRows: 1")),
            Vec::<String>::new()
        );
    }
    for changed in [", affectedRows: 0", ", affectedRows: 2", ""] {
        differs_on("affectedRows", &conflict, &affecting(changed));
    }
}

#[test]
fn a_database_error_agrees_only_with_its_category_and_postgres_code() {
    let error = case(&authored("m-db-error-001-"));
    let raising = |observed: &str| observing(&error, &format!("{{databaseCalls: 2{observed}}}"));
    let raised = ", errorClass: uniqueViolation, nativeCode: '23505'";
    assert_eq!(found(&error, &raising(raised)), Vec::<String>::new());
    for (changed, key) in [
        (", errorClass: deadlock, nativeCode: '23505'", "errorClass"),
        (
            ", errorClass: uniqueViolation, nativeCode: 1062",
            "nativeCode",
        ),
        (", errorClass: uniqueViolation", "nativeCode"),
        (", nativeCode: '23505'", "errorClass"),
    ] {
        differs_on(key, &error, &raising(changed));
    }
    for error in miscounted(&authored("m-db-error-001-"), 2) {
        differs_on("databaseCalls", &error, &raising(raised));
    }
}

#[test]
fn a_refusal_agrees_only_with_its_rule_before_any_statement() {
    let refused = case("shape: rejected\nthen: {rejectedRule: framework-owned-member-assigned}");
    let by = |rule: &str| Observations::refused(("rejectedRule", string(rule)));
    let rule = "framework-owned-member-assigned";
    assert_eq!(found(&refused, &by(rule)), Vec::<String>::new());
    differs_on("rejectedRule", &refused, &by("unknown-entity"));

    for calls in ["1", "0.0"] {
        let called = parse_yaml(calls).unwrap();
        let called = [("rejectedRule", string(rule)), ("databaseCalls", called)];
        let called = Observations::new(Vec::new(), called);
        differs_on("databaseCalls", &refused, &called);
    }
    let mut presented = by(rule);
    presented.emissions = emissions(&case(&authored("m-db-error-001-")));
    differs_on("statements", &refused, &presented);
    let besides = by(rule).with("rejectedIssues", JsonValue::Sequence(Vec::new()));
    differs_on("rejectedIssues", &refused, &besides);
}

#[test]
fn a_refusal_agrees_only_with_every_issue_in_order() {
    let refused = case(
        "shape: rejected
then: {rejectedIssues: [{code: first, location: {entity: A}}, {code: second, location: {entity: B}}]}",
    );
    let with = |issues: &str| {
        let issues = parse_yaml(&format!("[{issues}]")).unwrap();
        Observations::refused(("rejectedIssues", issues))
    };
    let (first, second) = (
        "{code: first, location: {entity: A}}",
        "{code: second, location: {entity: B}}",
    );
    assert_eq!(
        found(&refused, &with(&format!("{first}, {second}"))),
        Vec::<String>::new()
    );
    for changed in [
        first.to_owned(),
        format!("{second}, {first}"),
        format!("{first}, {second}, {second}"),
        format!("{first}, {{code: second, location: {{entity: A}}}}"),
    ] {
        differs_on("rejectedIssues", &refused, &with(&changed));
    }
}

#[test]
fn a_rejection_stating_no_one_refusal_never_agrees() {
    let rule = Observations::refused(("rejectedRule", string("rule")));
    for then in [
        "{}",
        "{rejectedIssues: [{code: only}]}",
        "{rejectedRule: rule, rejectedIssues: [{code: a}, {code: b}]}",
    ] {
        let found = found(&case(&format!("shape: rejected\nthen: {then}")), &rule);
        assert!(found[0].starts_with("rejection"), "{then}: {found:?}");
    }
}

#[test]
fn a_run_agrees_only_with_the_lifecycle_it_observed_and_must_report_one_stated() {
    let text = authored("m-execution-lifecycle-001-");
    let read = case(&text);
    let reported = meeting(&read, &["rows", "databaseCalls", "executionLifecycle"]);
    let unreported = meeting(&read, &["rows", "databaseCalls"]);
    let unstated = case(&once(&text, "executionLifecycle:", "unstated:"));
    assert_eq!(found(&read, &reported), Vec::<String>::new());
    assert_eq!(found(&unstated, &unreported), Vec::<String>::new());
    differs_on("executionLifecycle", &read, &unreported);
    differs_on("executionLifecycle", &unstated, &reported);
    for (stated, changed) in [
        ("returnedRows: 1", "returnedRows: 2"),
        (
            "activity: 3\n            parent: 1\n            databaseCallStarted",
            "activity: 3\n            parent: 2\n            databaseCallStarted",
        ),
        ("statement: 0", "kindred: 0"),
        ("edition: account", "edition: static-1"),
        ("policy: writer-only", "policy: reader-only"),
    ] {
        let changed = case(&once(&text, stated, changed));
        differs_on("executionLifecycle", &changed, &reported);
    }
}

/// The rounds of `case` where every step observed what it states, but the one
/// at `round` and `node` raised `error`.
fn replayed(case: &Case, raised: Option<(usize, &str, &str)>) -> JsonValue {
    let concurrency = case.when().get("concurrency").unwrap();
    let stated = sequence(member(concurrency, "rounds"));
    let length = raised.map_or(0, |(round, ..)| round + 1).max(stated.len());
    let rounds = (0..length).map(|index| {
        object(["A", "B"].into_iter().filter_map(|node| {
            if let Some((round, raiser, error)) = raised
                && (round, raiser) == (index, node)
            {
                return Some((node, object([("error", parse_yaml(error).unwrap())])));
            }
            let step = stated.get(index).and_then(|round| member(round, node))?;
            let outcome = [
                ("blocks", "waited"),
                ("expectRows", "rows"),
                ("affectedRows", "affectedRows"),
            ]
            .into_iter()
            .filter_map(|(states, observes)| Some((observes, member(step, states)?.clone())));
            Some((node, object(outcome)))
        }))
    });
    JsonValue::Sequence(rounds.collect())
}

/// A replay of `case` that ended in `rounds`, meeting every other oracle.
fn replay(case: &Case, rounds: JsonValue) -> Observations {
    let emissions = emissions(case);
    let calls = ("databaseCalls", count(emissions.len()));
    let replay = Observations::new(emissions, [calls, ("rounds", rounds)]);
    match case.then().get("tableState") {
        Some(state) => replay.with("tableState", state.clone()),
        None => replay,
    }
}

/// What grading finds of a replay of `case` raising `error` under `round` and
/// `node`, every other step answering cleanly.
fn raising(case: &Case, round: usize, node: &str, error: &str) -> Vec<String> {
    let rounds = replayed(case, Some((round, node, error)));
    found(case, &replay(case, rounds))
}

fn unmarked(found: &[String]) -> bool {
    found
        .iter()
        .any(|found| found.contains("does not mark `raises`"))
}

#[test]
fn a_replay_must_raise_its_error_on_a_step_the_case_marks() {
    let error = case(&authored("m-db-error-006-"));
    let lock_wait = "{errorClass: lockWaitTimeout, nativeCode: 55P03}";
    let raising = |round, node| raising(&error, round, node, lock_wait);
    assert_eq!(
        raising(1, "B"),
        Vec::<String>::new(),
        "the contending update raises"
    );
    assert!(
        unmarked(&raising(0, "A")),
        "the uncontended update cannot raise"
    );
    assert!(
        unmarked(&raising(2, "B")),
        "an error filed after its step is no step's"
    );
}

#[test]
fn a_replay_must_raise_its_error_on_a_step_marked_for_postgres() {
    let error = case(&authored("m-db-error-009-"));
    let serialization = "{errorClass: deadlock, nativeCode: '40001'}";
    let raising = |round, node| raising(&error, round, node, serialization);
    assert!(
        !unmarked(&raising(2, "A")),
        "Postgres refuses the cycle at commit"
    );
    assert!(
        unmarked(&raising(1, "A")),
        "a crossed write is marked for MariaDB alone"
    );
}

#[test]
fn a_replay_raises_exactly_the_error_its_case_states() {
    let error = case(&authored("m-db-error-006-"));
    let timeout = "{errorClass: lockWaitTimeout, nativeCode: 55P03}";
    assert_eq!(raising(&error, 1, "B", timeout), Vec::<String>::new());
    for changed in [
        "{errorClass: deadlock, nativeCode: 55P03}",
        "{errorClass: lockWaitTimeout, nativeCode: 1205}",
        "{errorClass: lockWaitTimeout}",
        "{errorClass: lockWaitTimeout, nativeCode: 55P03, message: canceled}",
    ] {
        let found = raising(&error, 1, "B", changed);
        assert!(found[0].starts_with("error"), "{changed}: {found:?}");
    }
    differs_on("raised", &error, &replay(&error, replayed(&error, None)));

    let success = case(&authored("m-concurrency-034-"));
    let clean = replay(&success, replayed(&success, None));
    assert_eq!(found(&success, &clean), Vec::<String>::new());
    let found = raising(&success, 3, "B", timeout);
    assert!(
        found.iter().any(|found| found.starts_with("raised")),
        "{found:?}"
    );
}

fn miscounted(text: &str, calls: usize) -> impl Iterator<Item = Case> {
    let stated = format!("\n  databaseCalls: {calls}\n");
    let others = [calls - 1, calls + 1].map(|other| format!("\n  databaseCalls: {other}\n"));
    let malformed = ["{mariadb: 1}", "null", "'4'", "4.5"]
        .map(|malformed| format!("\n  databaseCalls: {malformed}\n"));
    others
        .into_iter()
        .chain(["\n".to_owned()])
        .chain(malformed)
        .map(move |other| case(&once(text, &stated, &other)))
}

#[test]
fn a_replay_agrees_only_with_the_count_its_case_states() {
    let text = authored("m-db-error-004-");
    let deadlock = "{errorClass: deadlock, nativeCode: 40P01}";
    for calls in ["4", "4.0"] {
        let stated = format!("\n  databaseCalls: {calls}\n");
        let error = case(&once(&text, "\n  databaseCalls: 4\n", &stated));
        let found = raising(&error, 1, "B", deadlock);
        assert_eq!(found, Vec::<String>::new(), "{calls}");
    }
    for error in miscounted(&text, 4) {
        let found = raising(&error, 1, "B", deadlock);
        let [only] = &found[..] else {
            panic!("{:?}: {found:?}", error.then());
        };
        assert!(only.starts_with("databaseCalls"), "{only}");
    }

    let text = authored("m-concurrency-034-");
    for success in miscounted(&text, 4) {
        let clean = replay(&success, replayed(&success, None));
        differs_on("databaseCalls", &success, &clean);
    }
}

/// A choreography whose second session waits for the first.
const WAITING: &str = "shape: concurrencySuccess
when:
  concurrency:
    rounds:
      - A: {kind: read, statements: [{sql: {postgres: select 1}}], expectRows: [{id: 1}, {id: 2}]}
      - B: {kind: write, blocks: true, statements: [{sql: {postgres: select 2}}], affectedRows: [1]}
      - A: {kind: commit}
then: {databaseCalls: 2, tableState: {px: {account: []}}}";

#[test]
fn each_replayed_step_agrees_only_with_what_it_states() {
    let waiting = case(WAITING);
    let ended = |rounds: &str| {
        let rounds = parse_yaml(&format!("[{rounds}]")).unwrap();
        replay(&waiting, rounds)
    };
    let read = "{A: {rows: [{id: 2}, {id: 1}]}}";
    let write = "{B: {waited: true, affectedRows: [1]}}";
    let clean = ended(&format!("{read}, {write}, {{A: {{}}}}"));
    assert_eq!(found(&waiting, &clean), Vec::<String>::new());
    for (rounds, key) in [
        (
            format!("{{A: {{rows: [{{id: 1}}]}}}}, {write}, {{A: {{}}}}"),
            "round 0 node A: rows",
        ),
        (
            format!("{read}, {{B: {{affectedRows: [1]}}}}, {{A: {{}}}}"),
            "round 1 node B: waited",
        ),
        (
            format!("{read}, {{B: {{waited: true, affectedRows: [0]}}}}, {{A: {{}}}}"),
            "round 1 node B: affectedRows",
        ),
        (
            format!("{read}, {write}, {{}}"),
            "round 2 node A: no outcome",
        ),
        (format!("{read}, {write}"), "rounds"),
        (
            format!("{read}, {write}, {{A: {{}}, B: {{}}}}"),
            "round 2 node B: an outcome",
        ),
        (format!("{read}, {write}, {{A: {{}}}}, {{}}"), "rounds"),
        (
            format!("{read}, {write}, {{A: {{}}, C: {{}}}}"),
            "round 2 node C: an outcome",
        ),
        (
            format!("{read}, {write}, {{A: null}}"),
            "round 2 node A: observed",
        ),
        (
            format!("{read}, {write}, {{A: {{rows: [{{id: 99}}]}}}}"),
            "round 2 node A: rows",
        ),
        (
            format!("{read}, {write}, {{A: {{waited: true}}}}"),
            "round 2 node A: waited",
        ),
        (
            format!("{read}, {write}, {{A: {{affectedRows: [1]}}}}"),
            "round 2 node A: affectedRows",
        ),
        (
            format!("{read}, {write}, {{A: {{novel: 1}}}}"),
            "round 2 node A: novel",
        ),
    ] {
        differs_on(key, &waiting, &ended(&rounds));
    }

    let mut short = clean.clone();
    short.emissions.pop();
    differs_on("statements", &waiting, &short);
    let mut misbound = clean.clone();
    misbound.emissions[0].binds.push(count(1));
    differs_on("binds", &waiting, &misbound);
    let calls = parse_yaml("2.0").unwrap();
    let recounted = Observations::new(clean.emissions.clone(), [("databaseCalls", calls)]);
    let recounted = ["rounds", "tableState"]
        .into_iter()
        .fold(recounted, |run, key| {
            run.with(key, clean.observed().get(key).unwrap().clone())
        });
    differs_on("databaseCalls", &waiting, &recounted);
}

#[test]
fn a_replayed_write_stating_no_counts_may_report_one_for_each_statement() {
    let counting = case(&once(WAITING, ", affectedRows: [1]", ""));
    let counted = |counts: &str| {
        let write = format!("{{B: {{waited: true{counts}}}}}");
        let rounds = format!("[{{A: {{rows: [{{id: 1}}, {{id: 2}}]}}}}, {write}, {{A: {{}}}}]");
        replay(&counting, parse_yaml(&rounds).unwrap())
    };
    for admitted in ["", ", affectedRows: [0]", ", affectedRows: [7]"] {
        assert_eq!(found(&counting, &counted(admitted)), Vec::<String>::new());
    }
    for counts in ["[]", "[1, 1]", "[-1]", "[1.0]", "1"] {
        let counted = counted(&format!(", affectedRows: {counts}"));
        differs_on("round 1 node B: affectedRows", &counting, &counted);
    }
}

/// A scenario over orders of one read, another whose items an access observes,
/// and a write its group abandons.
const SCENARIO: &str = "model: models/orders.yaml
shape: scenario
when:
  scenario:
    - uow: first
      databaseCalls: 2
      objectQuery: {target: parallax.compatibility.Order}
      expectRows: [{id: 1}, {id: 2}]
    - objectQuery: {target: parallax.compatibility.Order}
    - action: access
      'on': 1
      databaseCalls: 0
      path: items
      sameObjectAs: 0
      expectGraph: {OrderItem: [{id: 12}, {id: 11}]}
    - uow: second
      databaseCalls: 0
      write: [{mutation: amend}, {mutation: amend}]
then: {databaseCalls: 3, units: {second: {outcome: rolledBack}}}";

/// What a run of [`SCENARIO`] observes, one entry to a line.
const OBSERVED: &str = "databaseCalls: 3
stepDatabaseCalls:
  - {at: /scenario/0, databaseCalls: 2}
  - {at: /scenario/1, databaseCalls: 1}
  - {at: /scenario/2, databaseCalls: 0}
  - {at: /scenario/3, databaseCalls: 0}
stepRows:
  - {at: /scenario/0, rows: [{id: 2}, {id: 1}]}
  - {at: /scenario/1, rows: [{id: 1}, {id: 2}]}
stepGraphs:
  - {at: /scenario/2, graph: {OrderItem: [{id: 11}, {id: 12}]}}
units: {first: {outcome: committed}, second: {outcome: rolledBack}}";

#[test]
fn each_scenario_step_agrees_only_with_what_it_states() {
    let scenario = case(SCENARIO);
    let observing = |observed: &str| observing(&scenario, observed);
    assert_eq!(found(&scenario, &observing(OBSERVED)), Vec::<String>::new());
    let access = "  - {at: /scenario/2, graph: {OrderItem: [{id: 11}, {id: 12}]}}";
    for (stated, changed, key) in [
        (
            "0, databaseCalls: 2",
            "0, databaseCalls: 1",
            "stepDatabaseCalls",
        ),
        (
            "0, databaseCalls: 2",
            "0, databaseCalls: 2.0",
            "stepDatabaseCalls",
        ),
        (
            "\n  - {at: /scenario/3, databaseCalls: 0}",
            "",
            "stepDatabaseCalls",
        ),
        (
            "graph: {OrderItem: [{id: 11}",
            "graph: {OrderItem: [{id: 10}",
            "stepGraphs",
        ),
        ("/scenario/2, graph", "/scenario/1, graph", "stepGraphs"),
        ("{id: 12}]}}", "{id: 12}]}, novel: 1}", "stepGraphs"),
        (access, "  []", "stepGraphs"),
        (
            "rows: [{id: 2}, {id: 1}]}",
            "rows: [{id: 2}, {id: 1}], novel: 1}",
            "stepRows",
        ),
        (
            "rows: [{id: 1}, {id: 2}]",
            "rows: [{id: 1}, {id: 3}]",
            "sameObjectAs",
        ),
        ("outcome: rolledBack", "outcome: committed", "units"),
        ("{first: {outcome: committed}, ", "{", "units"),
    ] {
        differs_on(key, &scenario, &observing(&once(OBSERVED, stated, changed)));
    }
}

#[test]
fn a_run_must_witness_each_access_reaching_the_rows_it_did_before() {
    let retained = case(&authored("m-snapshot-read-017-"));
    let item = "{id: 11, order_id: 1, sku: A-100, quantity: 2, shipped_on: null}";
    let order = "{id: 1, name: Ada, sku: A-100, qty: 5, price: '10.50', active: true, \
                 orderedOn: 2024-01-05}";
    let calls = [2, 2, 0].into_iter().enumerate();
    let calls: Vec<_> = calls
        .map(|(at, calls)| format!("{{at: /scenario/{at}, databaseCalls: {calls}}}"))
        .collect();
    let observed = format!(
        "{{databaseCalls: 4, stepDatabaseCalls: [{}], \
         stepRows: [{{at: /scenario/0, rows: [{item}]}}], \
         stepGraphs: [{{at: /scenario/2, graph: {{Order: [{order}]}}}}]}}",
        calls.join(", ")
    );
    let witnessing = |kept: Vec<(usize, bool)>, loaded: Vec<(usize, bool)>| {
        observing(&retained, &observed).witnessing(Witnessed {
            kept,
            loaded,
            unchanged: Vec::new(),
        })
    };
    let same = || vec![(2, true)];
    assert_eq!(
        found(&retained, &witnessing(same(), same())),
        Vec::<String>::new()
    );
    for lost in [vec![], vec![(2, false)], vec![(1, true)]] {
        differs_on("sameObjectAs", &retained, &witnessing(lost.clone(), same()));
        differs_on("path", &retained, &witnessing(same(), lost));
    }
}

#[test]
fn a_run_must_witness_a_store_each_write_action_left_unchanged() {
    let accepted = case(&authored("m-unit-work-020-"));
    let witnessing = |unchanged: Vec<(usize, bool)>| {
        let calls = "stepDatabaseCalls: [{at: /scenario/0, databaseCalls: 0}]";
        let observed = observing(&accepted, &format!("{{databaseCalls: 0, {calls}}}"));
        observed.witnessing(Witnessed {
            unchanged,
            ..Witnessed::default()
        })
    };
    let untouched = witnessing(vec![(0, true)]);
    assert_eq!(found(&accepted, &untouched), Vec::<String>::new());
    for unchanged in [vec![], vec![(0, false)]] {
        differs_on("storage", &accepted, &witnessing(unchanged));
    }
}

#[test]
fn a_refused_action_agrees_only_with_the_error_its_step_states() {
    let refused = case(&authored("m-unit-work-017-"));
    let raising = |errors: &str| {
        let calls = "stepDatabaseCalls: [{at: /scenario/0, databaseCalls: 0}]";
        observing(&refused, &format!("{{databaseCalls: 0, {calls}{errors}}}"))
    };
    for native in ["", ", native: {message: refused}"] {
        let errors =
            format!(", errors: [{{at: /scenario/0, errorClass: write-value-not-stored{native}}}]");
        assert_eq!(found(&refused, &raising(&errors)), Vec::<String>::new());
    }
    for errors in [
        "",
        ", errors: []",
        ", errors: [{at: /scenario/0, errorClass: write-value-already-stored}]",
        ", errors: [{at: /scenario/1, errorClass: write-value-not-stored}]",
        ", errors: [{at: /scenario/0, errorClass: write-value-not-stored, novel: 1}]",
    ] {
        differs_on("errors", &refused, &raising(errors));
    }
}

#[test]
fn each_refused_submission_agrees_only_with_the_error_it_states() {
    let refused = case(&authored("m-concurrency-071-"));
    let raising = |errors: &str| {
        let units = "units: {refused: {outcome: rolledBack}, continued: {outcome: committed}}";
        observing(&refused, &format!("{{databaseCalls: 9, {units}{errors}}}")).with(
            "tableState",
            refused.then().get("tableState").unwrap().clone(),
        )
    };
    let first = "{at: /scenario/0/write/1, errorClass: write-precondition-failed}";
    let second = "{at: /scenario/1/write/1, errorClass: write-precondition-failed}";
    let both = format!(", errors: [{first}, {second}]");
    assert_eq!(found(&refused, &raising(&both)), Vec::<String>::new());
    for errors in [
        String::new(),
        format!(", errors: [{first}]"),
        format!(", errors: [{second}, {first}]"),
        once(&both, "/scenario/0/write/1", "/scenario/0/write/0"),
        once(&both, "/scenario/0/write/1", "/scenario/0"),
    ] {
        differs_on("errors", &refused, &raising(&errors));
    }
}

#[test]
fn a_read_reports_its_rows_where_its_step_states_none() {
    let scenario = case(
        "model: models/orders.yaml
shape: scenario
when: {scenario: [{objectQuery: {target: parallax.compatibility.Order}}]}",
    );
    let reporting = |rows: &str| {
        let calls = "stepDatabaseCalls: [{at: /scenario/0, databaseCalls: 1}]";
        observing(&scenario, &format!("{{databaseCalls: 1, {calls}{rows}}}"))
    };
    for rows in ["[]", "[{id: 1}]"] {
        let reported = reporting(&format!(", stepRows: [{{at: /scenario/0, rows: {rows}}}]"));
        assert_eq!(found(&scenario, &reported), Vec::<String>::new());
    }
    for unread in [
        "",
        ", stepRows: []",
        ", stepRows: [{at: /scenario/0}]",
        ", stepRows: [{at: /scenario/0, rows: false}]",
        ", stepRows: [{at: /scenario/0, rows: [1]}]",
    ] {
        differs_on("stepRows", &scenario, &reporting(unread));
    }
}

#[test]
fn a_predicate_write_agrees_only_with_the_count_its_step_states() {
    let stated = "model: models/orders.yaml
shape: scenario
when: {scenario: [{write: {mutation: delete}, expectAffectedRows: 2}]}";
    let scenario = case(stated);
    let counting = |counts: &str| {
        let calls = "stepDatabaseCalls: [{at: /scenario/0, databaseCalls: 1}]";
        observing(&scenario, &format!("{{databaseCalls: 1, {calls}{counts}}}"))
    };
    let counted = ", stepAffectedRows: [{at: /scenario/0, affectedRows: 2}]";
    assert_eq!(found(&scenario, &counting(counted)), Vec::<String>::new());
    let floated = case(&floated(stated, "expectAffectedRows: 2"));
    assert_eq!(found(&floated, &counting(counted)), Vec::<String>::new());
    for changed in [
        "",
        ", stepAffectedRows: []",
        ", stepAffectedRows: [{at: /scenario/0, affectedRows: 1}]",
        ", stepAffectedRows: [{at: /scenario/0, affectedRows: 2.0}]",
        ", stepAffectedRows: [{at: /scenario/1, affectedRows: 2}]",
    ] {
        differs_on("stepAffectedRows", &scenario, &counting(changed));
    }
}

#[test]
fn a_scenario_omits_each_array_no_step_owns_an_entry_of() {
    let write = case(
        "model: models/orders.yaml
shape: scenario
grading: state
when: {scenario: [{uow: only, write: [{mutation: amend}]}]}",
    );
    let observed = |array: &str| {
        let units = "units: {only: {outcome: committed}}";
        observing(&write, &format!("{{databaseCalls: 1, {units}{array}}}"))
    };
    assert_eq!(found(&write, &observed("")), Vec::<String>::new());
    for key in ["stepRows", "stepGraphs", "stepAffectedRows", "errors"] {
        for empty in ["[]", "null", "false", "{}"] {
            differs_on(key, &write, &observed(&format!(", {key}: {empty}")));
        }
    }
}

#[test]
fn only_a_state_graded_scenario_leaves_its_number_of_calls_ungraded() {
    let grading = |grading: &str| {
        case(&format!(
            "model: models/orders.yaml
shape: scenario
{grading}
when:
  scenario:
    - uow: only
      objectQuery: {{target: parallax.compatibility.Order}}
      expectRows: [{{id: 1}}]
    - {{uow: only, write: [{{mutation: amend}}]}}
then: {{databaseCalls: 2}}"
        ))
    };
    let (golden, state) = (grading(""), grading("grading: state"));
    let steps = "stepDatabaseCalls: [{at: /scenario/0, databaseCalls: 1}, \
                 {at: /scenario/1, databaseCalls: 1}], ";
    let observed = |case: &Case, observed: &str| {
        let rows = "stepRows: [{at: /scenario/0, rows: [{id: 1}]}]";
        let units = "units: {only: {outcome: committed}}";
        observing(case, &format!("{{{observed}{rows}, {units}}}"))
    };
    let miscounted = format!("databaseCalls: 9, {steps}");
    differs_on("databaseCalls", &golden, &observed(&golden, &miscounted));
    differs_on("stepDatabaseCalls", &state, &observed(&state, &miscounted));
    let mut unlisted = observed(&state, "databaseCalls: 9, ");
    assert_eq!(found(&state, &unlisted), Vec::<String>::new());
    for uncounted in [
        "",
        "databaseCalls: '9', ",
        "databaseCalls: -1, ",
        "databaseCalls: 9.0, ",
    ] {
        differs_on("databaseCalls", &state, &observed(&state, uncounted));
    }

    unlisted.emissions = emissions(&case(&authored("m-db-error-001-")));
    differs_on("statements", &state, &unlisted);
}

#[test]
fn a_target_agrees_by_its_bare_name_as_by_its_canonical_one() {
    let text = "model: models/orders.yaml
shape: scenario
when:
  scenario:
    - objectQuery: {target: Order}
      expectGraph: {Order: [{id: 1}]}
    - {action: access, 'on': 0, path: items, sameObjectAs: 0, databaseCalls: 0}
then: {}";
    let scenario = case(text);
    let observed = observing(
        &scenario,
        "databaseCalls: 1
stepDatabaseCalls: [{at: /scenario/0, databaseCalls: 1}, {at: /scenario/1, databaseCalls: 0}]
stepRows: [{at: /scenario/0, rows: [{id: 1}]}]
stepGraphs: [{at: /scenario/0, graph: {Order: [{id: 1}]}}]",
    );
    assert_eq!(found(&scenario, &observed), Vec::<String>::new());

    let read = case(
        "model: models/orders.yaml
shape: read
when: {objectQuery: {target: Order}}
then: {graph: {Order: [{id: 1}]}}",
    );
    let observed = observing(&read, "{databaseCalls: 1, graph: {Order: [{id: 1}]}}");
    assert_eq!(found(&read, &observed), Vec::<String>::new());
}

/// A read graded with only the root list changed in its observations.
fn agrees_on_graph(delivery: &str, stated: &str, observed: &str) -> bool {
    let read = case(&format!(
        "model: models/orders.yaml
shape: read
when:
  objectQuery: {{target: parallax.compatibility.Order}}
  {delivery}
then:
  graph: {{Order: {stated}}}"
    ));
    let observed = format!("{{databaseCalls: 1, graph: {{Order: {observed}}}}}");
    found(&read, &observing(&read, &observed)).is_empty()
}

#[test]
fn only_pages_and_streams_require_delivery_order_for_roots_and_step_rows() {
    let roots = "[{id: 1}, {id: 2}]";
    let reversed = "[{id: 2}, {id: 1}]";
    for delivery in ["", "page: {size: 2, offset: 0}", "stream: {batchSize: 1}"] {
        let eager = delivery.is_empty();
        let step = case(&format!(
            "model: models/orders.yaml
shape: scenario
when:
  scenario:
    - uow: only
      objectQuery: {{target: parallax.compatibility.Order}}
      {delivery}
      expectRows: {roots}"
        ));
        for (observed, agrees) in [(roots, true), (reversed, eager)] {
            let rows = format!(
                "{{databaseCalls: 1, stepDatabaseCalls: [{{at: /scenario/0, databaseCalls: 1}}], \
                 stepRows: [{{at: /scenario/0, rows: {observed}}}], \
                 units: {{only: {{outcome: committed}}}}}}"
            );
            assert_eq!(
                agrees_on_graph(delivery, roots, observed),
                agrees,
                "{delivery}"
            );
            assert_eq!(
                found(&step, &observing(&step, &rows)).is_empty(),
                agrees,
                "{delivery}"
            );
        }
    }
}

#[test]
fn a_graph_agrees_only_with_the_same_nodes() {
    let stated = "[{id: 1, items: [{id: 2}]}, null]";
    assert!(agrees_on_graph("", stated, stated));
    for changed in [
        "[{id: 1, items: [{id: 2}]}]",
        "[{id: 1, items: [{id: 2}]}, null, null]",
        "[{id: 1, items: []}, null]",
        "[{id: 1, items: [{id: 3}]}, null]",
        "[{id: 1}, null]",
        "[{id: 1, items: [{id: 2}], tags: []}, null]",
    ] {
        assert!(!agrees_on_graph("", stated, changed), "{changed}");
    }
}

#[test]
fn child_order_follows_the_relationship_even_when_the_golden_is_unordered() {
    let unordered = "[{items: [{id: 1}, {id: 2}], statuses: [{id: 3}, {id: 4}]}]";
    let ordered = "[{items: [{id: 2}, {id: 1}], statuses: [{id: 4}, {id: 3}]}]";
    assert!(agrees_on_graph("", unordered, ordered));
    assert!(!agrees_on_graph("", unordered, unordered));

    let tied = "[{itemsByShipDate: [{id: 1, shippedOn: null}, {id: 2, shippedOn: null}]}]";
    let swapped = "[{itemsByShipDate: [{id: 2, shippedOn: null}, {id: 1, shippedOn: null}]}]";
    assert!(agrees_on_graph("", tied, swapped));
    let last = "[{notesDescNullsFirst: [{resolvedOn: 2024-02-02}, {resolvedOn: null}]}]";
    let first = "[{notesDescNullsFirst: [{resolvedOn: null}, {resolvedOn: 2024-02-02}]}]";
    assert!(agrees_on_graph("", last, first));
    assert!(!agrees_on_graph("", last, last));
}

/// A history read of invoice line 1000 stating `stated`, graded with only its
/// observed milestone graphs changed.
fn agrees_on_graphs(delivery: &str, stated: &str, observed: &str) -> bool {
    let read = case(&format!(
        "model: models/invoice.yaml
shape: read
when:
  objectQuery:
    target: parallax.compatibility.InvoiceLine
    temporal: {{transaction-time: {{history: {{}}}}}}
  {delivery}
then:
  graphs: {stated}"
    ));
    let observed = format!("{{databaseCalls: 1, graphs: {observed}}}");
    found(&read, &observing(&read, &observed)).is_empty()
}

const STATED_MILESTONES: &str = "[
    {pin: {transaction-time: '2024-01-01T00:00:00.000000Z'},
     graph: {InvoiceLine: [{id: 1000, invoiceId: 100, amount: '50.00',
       txStart: '2024-01-01T00:00:00.000000Z', txEnd: '2024-04-01T00:00:00.000000Z'}]}},
    {pin: {transaction-time: '2024-04-01T00:00:00.000000Z'},
     graph: {InvoiceLine: [{id: 1000, invoiceId: 100, amount: '75.00',
       txStart: '2024-04-01T00:00:00.000000Z', txEnd: infinity}]}}]";

#[test]
fn milestone_graphs_agree_only_with_their_pins_contents_and_order() {
    let early = |amount: &str| {
        format!(
            "{{pin: {{transaction-time: '2024-01-01T00:00:00.000000Z'}}, \
             graph: {{InvoiceLine: [{{id: 1000, invoiceId: 100, amount: '{amount}', \
             txStart: '2024-01-01T00:00:00.000000Z', txEnd: '2024-04-01T00:00:00.000000Z'}}]}}}}"
        )
    };
    let late = |pin: &str, start: &str| {
        format!(
            "{{pin: {{transaction-time: '{pin}'}}, \
             graph: {{InvoiceLine: [{{id: 1000, invoiceId: 100, amount: '75.00', \
             txStart: '{start}', txEnd: infinity}}]}}}}"
        )
    };
    let april = "2024-04-01T00:00:00.000000Z";
    let may = "2024-05-01T00:00:00.000000Z";
    for delivery in ["", "page: {size: 2, offset: 0}", "stream: {batchSize: 1}"] {
        let observed = |entries: &[String]| format!("[{}]", entries.join(", "));
        assert!(
            agrees_on_graphs(delivery, STATED_MILESTONES, STATED_MILESTONES),
            "{delivery}"
        );
        for (changed, what) in [
            (observed(&[early("50.00"), late(april, april)]), "agrees"),
            (
                observed(&[early("51.00"), late(april, april)]),
                "changed contents",
            ),
            (observed(&[early("50.00"), late(may, april)]), "changed pin"),
            (
                observed(&[early("50.00"), late(may, may)]),
                "changed pin and start",
            ),
            (observed(&[early("50.00")]), "missing pin"),
            (
                observed(&[late(april, april), early("50.00")]),
                "reordered pins",
            ),
            (observed(&[]), "no pins"),
            (
                observed(&[
                    early("50.00").replacen('{', "{novel: 1, ", 1),
                    late(april, april),
                ]),
                "an entry holding more",
            ),
        ] {
            assert_eq!(
                agrees_on_graphs(delivery, STATED_MILESTONES, &changed),
                what == "agrees",
                "{what} {delivery}"
            );
        }
    }
    let unpinned = "[{pin: {transaction-time: '2024-04-01T00:00:00.000000Z'}, \
        graph: {InvoiceLine: [{id: 1000, invoiceId: 100, amount: '50.00', \
        txStart: '2024-01-01T00:00:00.000000Z', txEnd: '2024-04-01T00:00:00.000000Z'}]}}]";
    assert!(
        !agrees_on_graphs("", unpinned, unpinned),
        "a root whose start is not its entry's pin disagrees even with a golden stating it"
    );
}

#[test]
fn a_classified_milestone_agrees_only_as_null_at_its_own_pin() {
    let entry = |pin: &str, root: &str| {
        format!("{{pin: {{transaction-time: '{pin}'}}, graph: {{InvoiceLine: [{root}]}}}}")
    };
    let january = "2024-01-01T00:00:00.000000Z";
    let april = "2024-04-01T00:00:00.000000Z";
    let valid = |start: &str, end: &str| {
        format!("{{id: 1000, invoiceId: 100, amount: '75.00', txStart: '{start}', txEnd: {end}}}")
    };
    let graphs = |entries: &[String]| format!("[{}]", entries.join(", "));
    let stated = graphs(&[
        entry(january, "null"),
        entry(april, &valid(april, "infinity")),
    ]);
    let agrees = |observed: &str| agrees_on_graphs("", &stated, observed);
    assert!(agrees(&stated));
    for (observed, what) in [
        (
            graphs(&[
                entry(january, &valid(january, &format!("'{april}'"))),
                entry(april, &valid(april, "infinity")),
            ]),
            "a valid root in the null's place",
        ),
        (
            graphs(&[
                entry(april, "null"),
                entry(january, &valid(april, "infinity")),
            ]),
            "the null under another pin",
        ),
        (
            graphs(&[entry(april, &valid(april, "infinity"))]),
            "no entry for the null",
        ),
    ] {
        assert!(!agrees(&observed), "{what}");
    }
}

/// What a run of `m-edit-006`, an edit assigning nothing, observes: the weight
/// one mark lacks is null in the value's own members and left out of its Wire
/// value.
const EDITED: &str = "
result.members: {id: 1, title: alpha, body: first, tag: {label: a, weight: 3}, marks: [{kind: pin, weight: 2}, {kind: flag, weight: null}]}
result.wire: {id: 1, title: alpha, body: first, tag: {label: a, weight: 3}, marks: [{kind: pin, weight: 2}, {kind: flag}]}
result.distinct: true
source.unchanged: true
databaseCalls: 1";

#[test]
fn an_edit_is_held_to_both_forms_of_its_value_and_to_its_source() {
    const OWN: &str = "[{kind: pin, weight: 2}, {kind: flag, weight: null}]";
    const WIRE: &str = "[{kind: pin, weight: 2}, {kind: flag}]";
    let edit = case(&authored("m-edit-006-"));
    assert_eq!(
        found(&edit, &observing(&edit, EDITED)),
        Vec::<String>::new()
    );
    for (key, stated, changed) in [
        ("result.members", OWN, WIRE),
        (
            "result.members",
            OWN,
            "[{kind: flag, weight: null}, {kind: pin, weight: 2}]",
        ),
        ("result.members", OWN, "[{kind: pin, weight: 2}]"),
        ("result.wire", WIRE, OWN),
        (
            "result.wire",
            WIRE,
            "[{kind: flag}, {kind: pin, weight: 2}]",
        ),
        ("result.distinct", "distinct: true", "distinct: false"),
        ("source.unchanged", "unchanged: true", "unchanged: false"),
        ("databaseCalls", "databaseCalls: 1", "databaseCalls: 2"),
    ] {
        differs_on(
            key,
            &edit,
            &observing(&edit, &once(EDITED, stated, changed)),
        );
    }
}

#[test]
fn an_edit_of_a_constructed_source_agrees_only_with_a_run_that_made_no_call() {
    let constructed = case(&authored("m-edit-002-"));
    let run = once(
        EDITED,
        "marks: [{kind: pin, weight: 2}, {kind: flag, weight: null}]",
        "marks: []",
    );
    let run = once(
        &run,
        "marks: [{kind: pin, weight: 2}, {kind: flag}]",
        "marks: []",
    );
    differs_on(
        "databaseCalls",
        &constructed,
        &observing(&constructed, &run),
    );
    let run = once(&run, "databaseCalls: 1", "databaseCalls: 0");
    assert_eq!(
        found(&constructed, &observing(&constructed, &run)),
        Vec::<String>::new()
    );
}

#[test]
fn a_carried_role_not_recorded_as_inapplicable_is_owed() {
    let text = authored("m-edit-006-");
    let owing = once(
        &text,
        "    derivedCache:",
        "    provenance: kept\n    derivedCache:",
    );
    let owing = case(&owing);
    differs_on("carry.provenance", &owing, &observing(&owing, EDITED));
}
