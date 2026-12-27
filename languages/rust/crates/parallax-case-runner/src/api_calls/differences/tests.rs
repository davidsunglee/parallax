use std::path::Path;

use super::RecordedDifference::{
    self, CallsAreCheckedByTheCompiler, FieldsHoldNativeValues, QueriesNarrowByNamingTheSubtype,
    SortKeysStateTheirDirection, StructsAlwaysHoldTheirKey, StructsHoldTheirDeclaredMembers,
    TokensNameTheirEntity,
};
use crate::case::Case;

type Met = Result<Vec<RecordedDifference>, String>;

/// What a case of `shape` meets that states `when` of the corpus model `model`,
/// and is refused by `rule`.
fn met(shape: &str, model: &str, when: &str, rule: &str) -> Met {
    let text = format!(
        "{{shape: {shape}, model: models/{model}.yaml, when: {when}, \
         then: {{rejectedRule: {rule}}}}}"
    );
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../..")
        .canonicalize()
        .unwrap();
    let case = Case::decode(&root, "case.yaml".to_owned(), &text).unwrap();
    case.met_in_typed().map(|met| met.into_iter().collect())
}

fn read(query: &str) -> Met {
    met(
        "read",
        "animal",
        &format!("{{objectQuery: {query}}}"),
        "none",
    )
}

/// What a query of the animals `predicate` selects meets.
fn filtered(predicate: &str) -> Met {
    read(&format!("{{target: Animal, predicate: {predicate}}}"))
}

const EQ: &str = "{eq: {path: Animal.name, value: Rex}}";

#[test]
fn a_predicate_a_chain_of_typed_calls_builds_meets_nothing() {
    let either = format!("{{or: {{operands: [{EQ}, {EQ}]}}}}");
    for predicate in [
        "{'true': {}}".to_owned(),
        format!("{{and: {{operands: [{{group: {{operand: {either}}}}}, {EQ}]}}}}"),
        format!("{{or: {{operands: [{{and: {{operands: [{EQ}, {EQ}]}}}}, {EQ}]}}}}"),
        format!("{{not: {{operand: {either}}}}}"),
        format!("{{narrow: {{to: [Dog], operand: {either}}}}}"),
        "{like: {path: Animal.name, value: b, caseInsensitive: true}}".to_owned(),
    ] {
        assert_eq!(filtered(&predicate), Ok(vec![]), "{predicate}");
    }
    let named = "{eq: {path: name, value: Rex}}";
    for predicate in [
        "{none: {path: Person.pets}}".to_owned(),
        format!("{{any: {{path: Person.pets, where: {{or: {{operands: [{named}, {named}]}}}}}}}}"),
    ] {
        let owners = format!("{{target: Person, predicate: {predicate}}}");
        assert_eq!(read(&owners), Ok(vec![]), "{predicate}");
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
            "a junction joins at least two",
        ),
        (
            "{like: {path: Animal.name, value: b, caseInsensitive: false}}".to_owned(),
            "state a match stated to regard case",
        ),
        (
            "{novel: {path: Animal.name}}".to_owned(),
            "`novel` is no predicate node",
        ),
        ("{not: {}}".to_owned(), "missing field `operand`"),
        ("{}".to_owned(), "a predicate node names no kind"),
        ("[]".to_owned(), "expected a predicate node"),
    ] {
        let refusal = filtered(&predicate).unwrap_err();
        assert!(refusal.contains(reason), "{predicate}: {refusal}");
    }
}

#[test]
fn a_query_meets_a_difference_in_the_clause_that_states_it_at_any_depth() {
    let all = |target: &str, clauses: &str| {
        format!("{{target: {target}, predicate: {{'true': {{}}}}, {clauses}}}")
    };
    let narrow = Ok(vec![QueriesNarrowByNamingTheSubtype]);
    let direction = Ok(vec![SortKeysStateTheirDirection]);
    for (target, clauses, expected) in [
        (
            "Animal",
            "orderBy: [{attr: Animal.name, direction: asc}], limit: 1",
            Ok(vec![]),
        ),
        (
            "Animal",
            "orderBy: [{attr: Animal.name, direction: asc}, {attr: Animal.id}]",
            direction.clone(),
        ),
        ("Animal", "narrowTo: [Dog]", narrow.clone()),
        (
            "Animal",
            "includes: [{appliesTo: [Dog], segments: [{rel: Animal.owner}, \
             {rel: Person.pets, narrowTo: [Cat]}]}]",
            Ok(vec![]),
        ),
        (
            "Animal",
            "includes: [{appliesTo: [Dog, Cat], segments: [{rel: Animal.owner}]}]",
            narrow.clone(),
        ),
        (
            "Person",
            "includes: [{segments: [{rel: Person.pets}]}, \
             {segments: [{rel: Person.pets, narrowTo: [Dog, Cat]}]}]",
            narrow.clone(),
        ),
    ] {
        assert_eq!(read(&all(target, clauses)), expected, "{clauses}");
    }
    let nested = "{target: Person, predicate: {any: {path: Person.animals, where: {not: \
                  {operand: {narrow: {to: [Dog, Cat], operand: {'true': {}}}}}}}}}";
    assert_eq!(read(nested), narrow);
    let seven = ["{attr: Animal.name, direction: asc}"; 7].join(", ");
    for (clauses, reason) in [
        (format!("orderBy: [{seven}]"), "state 7 Sort Keys"),
        ("novel: 1".to_owned(), "unknown field `novel`"),
    ] {
        let refusal = read(&all("Animal", &clauses)).unwrap_err();
        assert!(refusal.contains(reason), "{refusal}");
    }
}

/// Each place a case states a query at, and the encodings beside one.
#[test]
fn every_query_a_case_states_is_read() {
    let query = |clause: &str| format!("{{target: Animal, predicate: {{'true': {{}}}}{clause}}}");
    let bare = query("");
    let unstated = query(", orderBy: [{attr: Animal.name}]");
    // An encoding that differs from its query is no valid case, and shows which of the two was read.
    for (shape, when) in [
        ("read", format!("{{objectQuery: {unstated}}}")),
        (
            "read",
            format!("{{objectQuery: {bare}, equivalentEncodings: [{bare}, {unstated}]}}"),
        ),
        (
            "scenario",
            format!("{{scenario: [{{objectQuery: {bare}}}, {{objectQuery: {unstated}}}]}}"),
        ),
        (
            "scenario",
            format!("{{scenario: [{{objectQuery: {bare}, equivalentEncodings: [{unstated}]}}]}}"),
        ),
        (
            "edit",
            format!("{{edit: {{source: {{origin: read, objectQuery: {unstated}}}}}}}"),
        ),
    ] {
        let met = met(shape, "animal", &when, "none");
        assert_eq!(met, Ok(vec![SortKeysStateTheirDirection]), "{when}");
    }
    let unlisted = format!("{{objectQuery: {bare}, equivalentEncodings: {bare}}}");
    let refusal = met("read", "animal", &unlisted, "none").unwrap_err();
    assert_eq!(refusal, "equivalentEncodings is not a list");
}

#[test]
fn a_write_meets_what_its_entity_and_its_key_leave_no_call_for() {
    let written = |write: &str| {
        let when = format!("{{writeSequence: [{write}]}}");
        met("writeSequence", "read-only-inheritance", &when, "none")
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
    let refusal = met("scenario", "account", selected, "none").unwrap_err();
    assert_eq!(refusal, "Rust has no write selected by a predicate");
}

fn amended(row: &str) -> String {
    format!("{{write: {{mutation: amend, entity: Account, row: {row}, ifVersion: 1}}}}")
}

#[test]
fn a_refused_input_meets_the_difference_its_rule_names() {
    let selecting = |target: &str, predicate: &str| {
        format!("{{objectQuery: {{target: {target}, predicate: {predicate}}}}}")
    };
    for (model, when, rule, expected) in [
        (
            "animal",
            selecting("Animal", "{between: {path: Animal.id, lower: 9, upper: 1}}"),
            "between-bounds-inverted",
            vec![],
        ),
        (
            "animal",
            selecting("Person", "{eq: {path: Person.pets.name, value: Rex}}"),
            "path-crosses-many",
            vec![CallsAreCheckedByTheCompiler],
        ),
        (
            "shared-local-name",
            selecting(
                "archive.SharedVariant",
                "{eq: {path: SharedVariant.archiveLabel, value: A-1}}",
            ),
            "reference-ambiguous-entity-name",
            vec![TokensNameTheirEntity],
        ),
        (
            "account",
            amended("{id: a}"),
            "neutral-literal-type-mismatch",
            vec![FieldsHoldNativeValues],
        ),
        (
            "account",
            amended("{id: 1, version: 2}"),
            "framework-owned-member-assigned",
            vec![StructsHoldTheirDeclaredMembers],
        ),
        (
            "account",
            amended("{id: null, owner: Ada}"),
            "write-required-attribute-missing",
            vec![StructsAlwaysHoldTheirKey],
        ),
    ] {
        assert_eq!(
            met("rejected", model, &when, rule),
            Ok(expected),
            "{when}: {rule}"
        );
    }
}

/// A row holds data alone, whatever its members are named.
#[test]
fn a_refused_value_is_read_as_no_instruction_of_the_case() {
    for value in [
        "{objectQuery: 5}",
        "{equivalentEncodings: 5}",
        "{expectError: 5}",
    ] {
        let when = amended(&format!("{{id: 1, balance: {value}}}"));
        let met = met(
            "rejected",
            "account",
            &when,
            "neutral-literal-type-mismatch",
        );
        assert_eq!(met, Ok(vec![FieldsHoldNativeValues]), "{value}");
    }
}

#[test]
fn a_refusal_nothing_places_is_an_error() {
    let query = format!("{{objectQuery: {{target: Animal, predicate: {EQ}}}}}");
    let submission = "{scenario: [{write: [{mutation: amend, entity: Account, row: {id: 1}, \
                      ifVersion: 1, expectError: novel}]}]}";
    let step = "{scenario: [{objectQuery: {target: Account, predicate: {'true': {}}}}, \
                {action: mutate, 'on': 0, expectError: novel}]}";
    for refusal in [
        met("rejected", "animal", &query, "novel"),
        met("rejected", "account", &amended("{id: 1}"), "novel"),
        met("scenario", "account", submission, "none"),
        met("scenario", "account", step, "none"),
    ] {
        let unplaced = "nothing says whether a Typed call states what \"novel\" refuses";
        assert_eq!(refusal, Err(unplaced.to_owned()));
    }
}
