//! The binds a run presented, compared statement by statement with those its
//! case states.

use parallax_yaml_json::JsonValue;

use super::Grading;
use super::values::canonical;
use crate::api_calls::Form;
use crate::case::{Authored, Case};
use crate::corpus::Unassembled;
use crate::json::{member, sequence};

/// Whether `sql`, a statement of a read after its first, fetches a child
/// level. Otherwise it starts another page of a stream's roots, which its page
/// bound tells.
#[must_use]
pub fn fetches_children(sql: &str) -> bool {
    let words: Vec<&str> = sql.split_whitespace().collect();
    let bounded = words
        .strip_suffix(&["for", "share", "of", "t0"])
        .unwrap_or(&words);
    !bounded.ends_with(&["limit", "?"])
}

/// `binds` as a comparison reads them: a document by its members and a float by
/// its number, and where the statement fetches `children`, each list of keys
/// it gathers in no order.
#[must_use]
pub fn comparable_binds(binds: &[JsonValue], children: bool) -> Vec<JsonValue> {
    binds
        .iter()
        .map(|bind| match canonical(bind) {
            JsonValue::Sequence(mut keys) if children => {
                keys.sort_by_cached_key(|key| format!("{key:?}"));
                JsonValue::Sequence(keys)
            }
            bind => bind,
        })
        .collect()
}

/// Holds each statement presented to the binds of the one stated in its place,
/// and answers how many the case states, where they can be read.
pub(super) fn grade(case: &Case, grading: &mut Grading<'_>) -> Option<usize> {
    let stated = match stated(case) {
        Ok(stated) => stated,
        Err(message) => {
            grading.found.push(format!("statements: {message}"));
            return None;
        }
    };
    let presented = &grading.observations.emissions;
    let typed = grading.observations.form() == Form::Typed;
    let mut found = Vec::new();
    if presented.len() != stated.len() {
        found.push(format!(
            "statements: presented {}, stated {}",
            presented.len(),
            stated.len()
        ));
    }
    for (emission, (authored, children)) in presented.iter().zip(&stated) {
        let binds = comparable_binds(&emission.binds, *children);
        let expected = comparable_binds(&authored.binds, *children);
        let pointer = &emission.pointer;
        match inserted(&authored.sql, &expected).zip(inserted(&emission.sql, &binds)) {
            Some((stated, written)) => {
                let agrees = written
                    .clone()
                    .filter(|(column, bind)| {
                        !typed
                            || **bind != JsonValue::Null
                            || stated.clone().any(|(stated, _)| stated == *column)
                    })
                    .eq(stated.clone());
                if !agrees {
                    let (written, stated): (Vec<_>, Vec<_>) = (written.collect(), stated.collect());
                    found.push(format!(
                        "binds: {pointer} bound {written:?}, stated {stated:?}"
                    ));
                }
            }
            None if binds != expected => {
                found.push(format!(
                    "binds: {pointer} bound {binds:?}, stated {expected:?}"
                ));
            }
            None => {}
        }
    }
    grading.found.extend(found);
    Some(stated.len())
}

/// Each column `sql`, an insertion of one row, writes with the one of `binds`
/// it binds there, since the binds alone do not tell two columns apart. A
/// struct states every member it has, so a Typed insertion may bind null to a
/// column its case leaves out, which stores the same row. A Wire insertion can
/// leave the column out too, so it may not.
fn inserted<'s>(
    sql: &'s str,
    binds: &'s [JsonValue],
) -> Option<impl Iterator<Item = (&'s str, &'s JsonValue)> + Clone> {
    let (_, columns) = sql.strip_prefix("insert into ")?.split_once('(')?;
    let (columns, _) = columns.split_once(") values ")?;
    let columns = columns.split(", ");
    (columns.clone().count() == binds.len()).then(|| columns.zip(binds))
}

/// Each statement the case states, in the order a run presents them, and
/// whether it fetches a child level. A state-graded scenario states none.
pub(super) fn stated(case: &Case) -> Result<Vec<(Authored, bool)>, Unassembled> {
    let when = |key| sequence(case.when().get(key));
    let listed =
        |holder: &JsonValue, key: &str, reads: bool| authored(sequence(member(holder, key)), reads);
    let groups: Vec<Vec<(Authored, bool)>> = if case.choreographed() {
        super::replay::steps(case)
            .map(|(_, _, step)| listed(step, "statements", false))
            .collect::<Result<_, _>>()?
    } else {
        match case.shape.as_str() {
            "scenario" if case.state_graded() => Vec::new(),
            "scenario" => when("scenario")
                .iter()
                .map(|step| {
                    let reads = member(step, "objectQuery").is_some();
                    let flushed = listed(step, "flush", false)?;
                    Ok([flushed, listed(step, "statements", reads)?].concat())
                })
                .collect::<Result<_, Unassembled>>()?,
            "conflict" => when("attempts")
                .iter()
                .map(|attempt| listed(attempt, "statements", false))
                .collect::<Result<_, _>>()?,
            shape => vec![authored(
                sequence(case.then().get("statements")),
                shape == "read",
            )?],
        }
    };
    Ok(groups.into_iter().flatten().collect())
}

/// The statements `entries` spell, which one read presents where `reads`.
fn authored(entries: &[JsonValue], reads: bool) -> Result<Vec<(Authored, bool)>, Unassembled> {
    entries
        .iter()
        .enumerate()
        .map(|(index, entry)| {
            let authored = Authored::read(entry)?;
            let children = reads && index > 0 && fetches_children(&authored.sql);
            Ok((authored, children))
        })
        .collect()
}
