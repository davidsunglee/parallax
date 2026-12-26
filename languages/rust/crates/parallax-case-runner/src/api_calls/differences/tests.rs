use std::path::Path;

use super::RecordedDifference::{
    self, CallsAreCheckedByTheCompiler, FieldsHoldNativeValues, QueriesNarrowByNamingTheSubtype,
    SortKeysStateTheirDirection, StructsAlwaysHoldTheirKey, StructsHoldTheirDeclaredMembers,
    TokensNameTheirEntity,
};
use crate::case::Case;

/// What a case of `shape` meets that states `when` in the family whose `Magazine`
/// is concrete and whose `Publication` is not, and is refused by `rule`.
fn met(shape: &str, when: &str, rule: &str) -> Result<Vec<RecordedDifference>, String> {
    let text = format!(
        "{{shape: {shape}, model: models/read-only-inheritance.yaml, \
         when: {when}, then: {{rejectedRule: {rule}}}}}"
    );
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../..")
        .canonicalize()
        .unwrap();
    let case = Case::decode(&root, "case.yaml".to_owned(), &text).unwrap();
    case.met_in_typed().map(|met| met.into_iter().collect())
}

fn read(query: &str) -> Result<Vec<RecordedDifference>, String> {
    met("read", &format!("{{objectQuery: {query}}}"), "none")
}

fn filtered(predicate: &str) -> Result<Vec<RecordedDifference>, String> {
    read(&format!("{{target: Magazine, predicate: {predicate}}}"))
}

const EQ: &str = "{eq: {path: a, value: 1}}";

#[test]
fn a_predicate_a_chain_of_typed_calls_builds_meets_nothing() {
    let either = format!("{{or: {{operands: [{EQ}, {EQ}]}}}}");
    for predicate in [
        "{'true': {}}".to_owned(),
        format!("{{and: {{operands: [{{group: {{operand: {either}}}}}, {EQ}]}}}}"),
        format!("{{or: {{operands: [{{and: {{operands: [{EQ}, {EQ}]}}}}, {EQ}]}}}}"),
        format!("{{not: {{operand: {either}}}}}"),
        format!("{{any: {{path: a, where: {either}}}}}"),
        "{none: {path: a}}".to_owned(),
        format!("{{narrow: {{to: [Magazine], operand: {either}}}}}"),
        "{like: {path: a, value: b, caseInsensitive: true}}".to_owned(),
    ] {
        assert_eq!(filtered(&predicate), Ok(vec![]), "{predicate}");
    }
}

#[test]
fn a_predicate_no_chain_of_typed_calls_builds_is_an_error() {
    let joined = |by: &str, operand: &str| format!("{{{by}: {{operands: [{operand}, {EQ}]}}}}");
    let grouped = |operand: &str| format!("{{group: {{operand: {operand}}}}}");
    let either = joined("or", EQ);
    let both = joined("and", EQ);
    for (predicate, reason) in [
        (joined("and", &both), "state and within and"),
        (joined("and", &either), "state or within and"),
        (joined("or", &either), "state or within or"),
        (joined("or", &grouped(&either)), "state group within or"),
        (grouped(&either), "state group alone"),
        (
            joined("and", &grouped(&both)),
            "state a group of anything but an or",
        ),
        (
            format!("{{and: {{operands: [{EQ}]}}}}"),
            "state and of fewer than two operands",
        ),
        (
            "{like: {path: a, value: b, caseInsensitive: false}}".to_owned(),
            "state a match stated to regard case",
        ),
        ("{novel: {path: a}}".to_owned(), "state novel alone"),
        ("{not: {}}".to_owned(), "not states no operand"),
        ("{}".to_owned(), "other than one operation"),
        ("[]".to_owned(), "where it owes an object"),
    ] {
        let refusal = filtered(&predicate).unwrap_err();
        assert!(refusal.ends_with(reason), "{predicate}: {refusal}");
    }
}

#[test]
fn a_query_meets_a_difference_in_the_clause_that_states_it_at_any_depth() {
    let all =
        |clauses: &str| format!("{{target: Magazine, predicate: {{'true': {{}}}}, {clauses}}}");
    let narrow = Ok(vec![QueriesNarrowByNamingTheSubtype]);
    let direction = Ok(vec![SortKeysStateTheirDirection]);
    for (clauses, expected) in [
        ("orderBy: [{attr: a, direction: asc}], limit: 1", Ok(vec![])),
        (
            "orderBy: [{attr: a, direction: asc}, {attr: b}]",
            direction.clone(),
        ),
        ("narrowTo: [Magazine]", narrow.clone()),
        (
            "includes: [{appliesTo: [A], segments: [{rel: r, narrowTo: [A]}]}]",
            Ok(vec![]),
        ),
        (
            "includes: [{appliesTo: [A, B], segments: [{rel: r}]}]",
            narrow.clone(),
        ),
        (
            "includes: [{segments: [{rel: r}, {rel: s, narrowTo: [A, B]}]}]",
            narrow.clone(),
        ),
    ] {
        assert_eq!(read(&all(clauses)), expected, "{clauses}");
    }
    let nested = "{any: {path: a, where: {not: {operand: {narrow: {to: [A, B], operand: \
                  {'true': {}}}}}}}}";
    assert_eq!(filtered(nested), narrow);
    let unstated = all("orderBy: [{attr: a}]");
    let bare = all("limit: 1");
    for (shape, when) in [
        (
            "read",
            format!("{{objectQuery: {bare}, equivalentEncodings: [{bare}, {unstated}]}}"),
        ),
        (
            "scenario",
            format!("{{scenario: [{{objectQuery: {bare}}}, {{objectQuery: {unstated}}}]}}"),
        ),
    ] {
        assert_eq!(met(shape, &when, "none"), direction, "{when}");
    }
    let seven = ["{attr: a, direction: asc}"; 7].join(", ");
    for (clauses, reason) in [
        (format!("orderBy: [{seven}]"), "state 7 Sort Keys"),
        ("novel: 1".to_owned(), "state the clause novel"),
    ] {
        let refusal = read(&all(&clauses)).unwrap_err();
        assert!(refusal.ends_with(reason), "{refusal}");
    }
}

#[test]
fn a_write_meets_what_its_entity_and_its_key_leave_no_call_for() {
    let written = |write: &str| {
        met(
            "writeSequence",
            &format!("{{writeSequence: [{write}]}}"),
            "none",
        )
    };
    for (write, expected) in [
        ("mutation: insert, entity: Magazine, row: {id: 1}", vec![]),
        (
            "mutation: insert, entity: Magazine, rows: [{id: 1}, {title: a}]",
            vec![StructsAlwaysHoldTheirKey],
        ),
        (
            "mutation: insert, entity: Periodical, row: {id: 1}",
            vec![CallsAreCheckedByTheCompiler],
        ),
        ("mutation: amend, entity: Publication, row: {id: 1}", vec![]),
        (
            "mutation: amend, entity: Publication, row: {id: 1}, ifVersion: 1",
            vec![CallsAreCheckedByTheCompiler],
        ),
        (
            "mutation: delete, entity: Magazine, row: {id: null}, ifVersion: 1",
            vec![StructsAlwaysHoldTheirKey],
        ),
    ] {
        assert_eq!(written(&format!("{{{write}}}")), Ok(expected), "{write}");
    }
    let selected = "{scenario: [{write: {mutation: amend, target: {}}}]}";
    let refusal = met("scenario", selected, "none").unwrap_err();
    assert_eq!(refusal, "Rust has no write selected by a predicate");
}

#[test]
fn a_refused_input_meets_the_difference_its_rule_names() {
    let query = format!("{{objectQuery: {{target: Magazine, predicate: {EQ}}}}}");
    let amended = |row: &str| {
        format!("{{write: {{mutation: amend, entity: Magazine, row: {row}, ifVersion: 1}}}}")
    };
    let missing = "write-required-attribute-missing";
    for (when, rule, expected) in [
        (&query, "between-bounds-inverted", vec![]),
        (
            &query,
            "path-crosses-many",
            vec![CallsAreCheckedByTheCompiler],
        ),
        (
            &query,
            "reference-ambiguous-entity-name",
            vec![TokensNameTheirEntity],
        ),
        (
            &amended("{id: a}"),
            "neutral-literal-type-mismatch",
            vec![FieldsHoldNativeValues],
        ),
        (
            &amended("{id: 1, title: null}"),
            missing,
            vec![StructsHoldTheirDeclaredMembers],
        ),
        (
            &amended("{id: null, title: a}"),
            missing,
            vec![StructsAlwaysHoldTheirKey],
        ),
    ] {
        assert_eq!(met("rejected", when, rule), Ok(expected), "{when}: {rule}");
    }
    let caught = "{scenario: [{write: [{mutation: amend, entity: Magazine, row: {id: 1}, \
                  expectError: novel}]}]}";
    for refusal in [
        met("rejected", &query, "novel"),
        met("rejected", &amended("{id: 1}"), "novel"),
        met("scenario", caught, "none"),
    ] {
        let unplaced = "nothing says whether a Typed call states what \"novel\" refuses";
        assert_eq!(refusal, Err(unplaced.to_owned()));
    }
}
