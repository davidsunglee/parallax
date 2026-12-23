use std::sync::Arc;

use super::{CUT, LIMIT, QueryText};

fn joined(statements: &[&str]) -> String {
    let statements: Vec<Arc<str>> = statements.iter().map(|sql| Arc::from(*sql)).collect();
    let mut text = QueryText::of(&statements[0]);
    statements[1..].iter().for_each(|sql| text.add(sql));
    text.as_str().to_owned()
}

#[test]
fn a_statement_every_call_shares_is_told_once_and_whole() {
    let long = "x".repeat(LIMIT + 1);
    assert_eq!(joined(&["a"]), "a");
    assert_eq!(joined(&["a", "a", "a"]), "a");
    assert_eq!(joined(&[&long, &long]), long);
}

#[test]
fn each_run_of_identical_statements_is_told_once() {
    assert_eq!(joined(&["a", "a", "b", "b", "a"]), "a; b; a");
}

#[test]
fn statements_that_differ_are_cut_off_at_the_limit() {
    let half = LIMIT / 2;
    let [first, second] = ["x".repeat(half), "y".repeat(half - 2)];
    let whole = format!("{first}; {second}");
    assert_eq!(whole.len(), LIMIT);
    assert_eq!(joined(&[&first, &second]), whole);
    assert_eq!(
        joined(&[&first, &second, "z", "w"]),
        format!("{whole}{CUT}")
    );
    let long = "x".repeat(LIMIT + 1);
    assert_eq!(joined(&[&long, "z"]), format!("{}{CUT}", &long[1..]));
}

#[test]
fn a_character_the_limit_falls_in_is_left_out() {
    let first = "x".repeat(LIMIT - 3);
    assert_eq!(joined(&[&first, "\u{e9}t"]), format!("{first}; {CUT}"));
}
