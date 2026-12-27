//! What a compatibility case states and an envelope reports, read the same
//! way by every sweep over the corpus: the case files, their goldens under
//! the pointer of the step that authors them, and the emissions an envelope
//! carries.

use std::path::{Path, PathBuf};

use parallax_case_runner::grade::canonical;
use parallax_yaml_json::JsonValue;

pub fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../../..")
        .canonicalize()
        .unwrap()
}

pub fn get<'v>(value: &'v JsonValue, key: &str) -> Option<&'v JsonValue> {
    match value {
        JsonValue::Mapping(mapping) => mapping.get(key),
        _ => None,
    }
}

pub fn text(value: Option<&JsonValue>) -> &str {
    match value {
        Some(JsonValue::String(text)) => text,
        _ => "",
    }
}

pub fn sequence(value: Option<&JsonValue>) -> &[JsonValue] {
    match value {
        Some(JsonValue::Sequence(items)) => items,
        _ => &[],
    }
}

/// Dispatch has no dedicated error code. Its diagnostic must name the lane.
pub fn dispatched(envelope: &JsonValue, command: &str, lane: &str) -> bool {
    let [diagnostic] = sequence(get(envelope, "diagnostics")) else {
        return false;
    };
    text(get(envelope, "command")) == command
        && text(get(diagnostic, "code")) == format!("{command}-failed")
        && text(get(diagnostic, "message"))
            .split_whitespace()
            .any(|word| word == lane)
}

/// A statement as a comparison reads it: the pointer of the step it belongs
/// to, the purpose it names, its normalized Postgres text and its Postgres
/// binds.
pub type Read = (String, Option<JsonValue>, String, JsonValue);

/// The statements a case states, each under the pointer of the step its
/// golden is authored at; a choreography's, round by round and node by node;
/// a conflict's, attempt by attempt. A state-graded scenario states none.
pub fn stated(case: &JsonValue, then: &JsonValue) -> Vec<Read> {
    let under = |pointer: String, entries: &[JsonValue]| {
        entries
            .iter()
            .map(|entry| read(pointer.clone(), entry))
            .collect::<Vec<_>>()
    };
    let when = get(case, "when");
    if let Some(concurrency) = when.and_then(|when| get(when, "concurrency")) {
        return sequence(get(concurrency, "rounds"))
            .iter()
            .enumerate()
            .flat_map(|(index, round)| {
                ["A", "B"].into_iter().flat_map(move |node| {
                    sequence(get(round, node).and_then(|step| get(step, "statements")))
                        .iter()
                        .enumerate()
                        .flat_map(move |(at, entry)| {
                            under(
                                format!("/when/concurrency/rounds/{index}/{node}/statements/{at}"),
                                std::slice::from_ref(entry),
                            )
                        })
                })
            })
            .collect();
    }
    match text(get(case, "shape")) {
        "read" => under("/objectQuery".to_owned(), sequence(get(then, "statements"))),
        "error" => sequence(get(then, "statements"))
            .iter()
            .enumerate()
            .flat_map(|(index, entry)| {
                under(
                    format!("/then/statements/{index}"),
                    std::slice::from_ref(entry),
                )
            })
            .collect(),
        "writeSequence" => {
            let counts: Vec<usize> = sequence(when.and_then(|when| get(when, "writeSequence")))
                .iter()
                .map(|entry| match get(entry, "statements").map(canonical) {
                    None => 1,
                    Some(JsonValue::Integer(count)) => {
                        usize::try_from(count.as_i64().unwrap()).unwrap()
                    }
                    Some(count) => panic!("a statement count is a whole number, not {count:?}"),
                })
                .collect();
            // A reservation belongs to the step whose statements follow it
            // and counts toward none of them.
            let (mut step, mut taken) = (0, 0);
            sequence(get(then, "statements"))
                .iter()
                .map(|entry| {
                    while counts.get(step).is_some_and(|count| taken == *count) {
                        (step, taken) = (step + 1, 0);
                    }
                    if get(entry, "purpose").is_none() {
                        taken += 1;
                    }
                    read(format!("/writeSequence/{step}"), entry)
                })
                .collect()
        }
        "conflict" => sequence(when.and_then(|when| get(when, "attempts")))
            .iter()
            .enumerate()
            .flat_map(|(index, attempt)| {
                under(
                    format!("/when/attempts/{index}/write"),
                    sequence(get(attempt, "statements")),
                )
            })
            .collect(),
        "scenario" if text(get(case, "grading")) == "state" => Vec::new(),
        "scenario" => sequence(when.and_then(|when| get(when, "scenario")))
            .iter()
            .enumerate()
            .flat_map(|(index, step)| {
                let own = if get(step, "objectQuery").is_some() {
                    "objectQuery"
                } else {
                    "write"
                };
                under(
                    format!("/scenario/{index}/flush"),
                    sequence(get(step, "flush")),
                )
                .into_iter()
                .chain(under(
                    format!("/scenario/{index}/{own}"),
                    sequence(get(step, "statements")),
                ))
            })
            .collect(),
        _ => Vec::new(),
    }
}

/// SQL as the comparison reads it: whitespace runs collapsed.
pub fn normalized(sql: &str) -> String {
    sql.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// A statement as the comparison reads it: its normalized Postgres text and
/// its Postgres binds, each written once for every dialect or keyed by
/// dialect.
pub fn statement(entry: &JsonValue) -> (String, JsonValue) {
    let sql = match get(entry, "sql") {
        Some(JsonValue::String(sql)) => sql.as_str(),
        dialects => text(dialects.and_then(|dialects| get(dialects, "postgres"))),
    };
    let binds = match get(entry, "binds") {
        Some(JsonValue::Mapping(dialects)) => dialects.get("postgres"),
        binds => binds,
    };
    (
        normalized(sql),
        JsonValue::Sequence(sequence(binds).to_vec()),
    )
}

/// `entry`, a golden or an emission, read under `pointer`.
fn read(pointer: String, entry: &JsonValue) -> Read {
    let (sql, binds) = statement(entry);
    (pointer, get(entry, "purpose").cloned(), sql, binds)
}

/// The statements an envelope emitted, each under its case pointer, read as
/// a golden is.
pub fn emitted(envelope: &JsonValue) -> Vec<Read> {
    sequence(get(envelope, "emissions"))
        .iter()
        .map(|emission| read(text(get(emission, "casePointer")).to_owned(), emission))
        .collect()
}
