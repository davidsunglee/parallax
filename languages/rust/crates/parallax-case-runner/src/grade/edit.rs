//! What an edit derived, held to the members its case states in the two forms a
//! binding reads them in: the value's own, where a member with no value is null,
//! and its Wire value, whose value objects omit one.

use parallax_yaml_json::JsonValue;

use super::Grading;
use super::values::present;
use crate::case::Case;
use crate::json::{count, member, object};

/// The roles of `then.carry` that `spec/rust.md` records as inapplicable. What a
/// case states of assignment hooks is part of `auxiliary`.
const INAPPLICABLE: [&str; 2] = ["auxiliary", "derivedCache"];

pub(super) fn grade(case: &Case, grading: &mut Grading<'_>) {
    let then = case.then();
    let oracle = |section, name| then.get(section).and_then(|section| member(section, name));
    let members = oracle("result", "members");
    grading.equal("result.members", members);
    grading.equal("result.wire", members.map(projected).as_ref());
    grading.equal("result.distinct", Some(&JsonValue::Bool(true)));
    grading.equal("source.unchanged", oracle("source", "unchanged"));
    grading.counts("databaseCalls", &count(1));
    if let Some(JsonValue::Mapping(carry)) = then.get("carry") {
        let owed = carry
            .iter()
            .filter(|(role, _)| !INAPPLICABLE.contains(role));
        let owed = owed.map(|(role, _)| format!("carry.{role}: nothing witnesses the role"));
        grading.found.extend(owed);
    }
}

/// The Wire value of an object holding `members`.
fn projected(members: &JsonValue) -> JsonValue {
    match members {
        JsonValue::Mapping(members) => {
            object(members.iter().map(|(name, member)| (name, present(member))))
        }
        other => other.clone(),
    }
}
