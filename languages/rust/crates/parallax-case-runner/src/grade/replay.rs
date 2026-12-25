//! What a choreography's two sessions observed, step by step.

use parallax_yaml_json::{JsonValue, Mapping};

use super::values::{same_rows, same_table_state};
use super::{Grading, native_code, statements};
use crate::case::Case;
use crate::json::{count, index, member, record, sequence, text};

const NODES: [&str; 2] = ["A", "B"];

/// Each step of `rounds` with its round and node, in that order.
fn by_node(rounds: &[JsonValue]) -> impl Iterator<Item = (usize, &'static str, &JsonValue)> {
    rounds.iter().enumerate().flat_map(|(index, round)| {
        NODES
            .into_iter()
            .filter_map(move |node| member(round, node).map(|step| (index, node, step)))
    })
}

fn rounds(case: &Case) -> &[JsonValue] {
    let concurrency = case.when().get("concurrency");
    sequence(concurrency.and_then(|concurrency| member(concurrency, "rounds")))
}

/// Each step the choreography of `case` authors, with its round and node.
pub(super) fn steps(case: &Case) -> impl Iterator<Item = (usize, &'static str, &JsonValue)> {
    by_node(rounds(case))
}

/// Whether `step` is marked `raises` for Postgres.
fn marked_to_raise(step: &JsonValue) -> bool {
    let marked = match member(step, "raises") {
        Some(marks @ JsonValue::Mapping(_)) => member(marks, "postgres"),
        marked => marked,
    };
    marked == Some(&JsonValue::Bool(true))
}

/// Grades a replay: every stated statement presented, every blocking step seen
/// waiting, one outcome for each step the case authors, holding what the step
/// states and nothing else, and the tables it states. An error case raised
/// exactly one error, on a step it marks `raises` for Postgres, of the
/// category and native code it states; a success case raised none, each read
/// step observed the rows it states and each write step the counts it states.
pub(super) fn grade(case: &Case, grading: &mut Grading<'_>) {
    if let Some(stated) = statements::grade(case, grading) {
        grading.counts("databaseCalls", &count(stated));
    }
    let reported = sequence(grading.observed("rounds"));
    let raised: Vec<(usize, &str, &JsonValue)> = by_node(reported)
        .filter_map(|(index, node, outcome)| {
            member(outcome, "error").map(|error| (index, node, error))
        })
        .collect();
    let mut found = outcomes(case, reported, &raised);
    found.extend(errors(case, &raised));
    grading.found.extend(found);
    if let Some(state) = case.then().get("tableState") {
        grading.compare("tableState", |observed| same_table_state(observed, state));
    }
}

/// How the outcomes `reported`, among which `raised` are errors, differ from
/// what the steps of `case` state.
fn outcomes(
    case: &Case,
    reported: &[JsonValue],
    raised: &[(usize, &str, &JsonValue)],
) -> Vec<String> {
    let authored = rounds(case);
    if reported.len() != authored.len() {
        return vec![format!(
            "rounds: observed {}, the case authors {}",
            reported.len(),
            authored.len()
        )];
    }
    let stated = steps(case).flat_map(|(index, node, step)| {
        let committed_after_raising = text(member(step, "kind")) == "commit"
            && raised
                .iter()
                .any(|(at, raiser, _)| *raiser == node && *at < index);
        let found = match member(&reported[index], node) {
            None if committed_after_raising => Vec::new(),
            None => vec!["no outcome".to_owned()],
            Some(JsonValue::Mapping(outcome)) => step_disagreements(step, outcome),
            Some(other) => vec![format!("observed {other:?}")],
        };
        found
            .into_iter()
            .map(move |found| format!("round {index} node {node}: {found}"))
    });
    let unauthored = reported.iter().zip(authored).enumerate();
    let unauthored = unauthored.flat_map(|(index, (reported, authored))| {
        let JsonValue::Mapping(nodes) = reported else {
            return vec![format!("round {index}: observed {reported:?}")];
        };
        nodes
            .iter()
            .filter(|(node, _)| member(authored, node).is_none())
            .map(|(node, _)| {
                format!("round {index} node {node}: an outcome of a step the case does not author")
            })
            .collect()
    });
    stated.chain(unauthored).collect()
}

/// How `outcome`, what the step `step` observed, differs from what it states.
/// Its error is [`errors`]'s to compare, and a write stating no counts may
/// report one for each of its statements.
fn step_disagreements(step: &JsonValue, outcome: &Mapping) -> Vec<String> {
    let missing = [
        ("waited", "blocks"),
        ("rows", "expectRows"),
        ("affectedRows", "affectedRows"),
    ]
    .into_iter()
    .filter(|(key, states)| outcome.get(key).is_none() && member(step, states).is_some())
    .map(|(key, _)| format!("{key} not observed"));
    let differing = outcome.iter().filter_map(|(key, observed)| {
        let agrees = match key {
            "error" => true,
            "waited" => member(step, "blocks") == Some(observed),
            "rows" => {
                member(step, "expectRows").is_some_and(|rows| same_rows(Some(observed), rows))
            }
            "affectedRows" => member(step, "affectedRows").map_or_else(
                || text(member(step, "kind")) == "write" && counts_each(step, observed),
                |counts| observed == counts,
            ),
            _ => false,
        };
        (!agrees).then(|| format!("{key} {observed:?}"))
    });
    missing.chain(differing).collect()
}

/// Whether `observed` is one count for each statement of `step`.
fn counts_each(step: &JsonValue, observed: &JsonValue) -> bool {
    let counts = sequence(Some(observed));
    counts.len() == sequence(member(step, "statements")).len()
        && counts.iter().all(|count| index(Some(count)).is_some())
}

/// How the errors `raised` differ from the one an error case states, or from
/// none.
fn errors(case: &Case, raised: &[(usize, &str, &JsonValue)]) -> Vec<String> {
    let (index, node, error) = match (case.shape.as_str(), raised) {
        ("error", [only]) => *only,
        ("concurrencySuccess", []) => return Vec::new(),
        (_, raised) => return vec![format!("raised {raised:?}")],
    };
    let marked = rounds(case)
        .get(index)
        .and_then(|round| member(round, node))
        .is_some_and(marked_to_raise);
    let unmarked = (!marked).then(|| {
        format!(
            "round {index} node {node}: raised on a step the case does not mark `raises` for \
             postgres"
        )
    });
    let same = record(error, ["errorClass", "nativeCode"]).is_some_and(|[class, code]| {
        Some(class) == case.then().get("errorClass") && Some(code) == native_code(case)
    });
    let other = (!same).then(|| format!("error: raised {error:?}"));
    unmarked.into_iter().chain(other).collect()
}
