//! An edit case: one object read, edited once in memory, and the value the edit
//! derives read as its struct or row and as its Wire value.

use parallax_yaml_json::JsonValue;

use super::read::{Delivery, Reader, tree};
use super::scenario::assigned;
use super::{Failure, concrete_in, queried};
use crate::api_calls::ApiCalls;
use crate::api_calls::objects::Object;
use crate::case::Case;
use crate::corpus::Unassembled;
use crate::json::{count, member, text};
use crate::observations::{Emission, Observations};
use crate::set_up::SetUpCase;

/// What the case states of its one edit.
fn stated(case: &Case) -> Result<&JsonValue, Unassembled> {
    let edit = case.when().get("edit");
    edit.ok_or_else(|| "the case authors no edit".to_owned())
}

/// The Object Query of the read whose object `case` edits. A constructed value
/// and a value object are plain values, which no call edits.
pub(super) fn source(case: &Case) -> Result<&JsonValue, Unassembled> {
    let source = member(stated(case)?, "source");
    let of = |name| source.and_then(|source| member(source, name));
    match (text(of("origin")), of("path"), of("objectQuery")) {
        ("read", None, Some(query)) => Ok(query),
        _ => Err("no API call edits a constructed value or a value object".to_owned()),
    }
}

pub(crate) async fn run(set_up: &SetUpCase<'_>, calls: &ApiCalls) -> Result<Observations, Failure> {
    let query = source(set_up.case)?;
    let assigned = assigned(stated(set_up.case)?)?;
    let call = calls
        .reads([0])?
        .remove(&0)
        .ok_or_else(|| "the edit has no read".to_owned())?;
    let reader = Reader::Scope(&set_up.scoped);
    let read = call
        .deliver(query, reader, Delivery::Whole, calls.writers())
        .await?
        .answered()?;
    let [object] = &read[..] else {
        let read = read.len();
        return Err(Failure::Case(format!(
            "an edit is of {read} objects, not one"
        )));
    };
    let entity = concrete_in(set_up.entity(queried(query)?)?, object.as_ref())?;
    let state = |object: &dyn Object| -> Result<_, Unassembled> {
        Ok((object.members(entity)?, tree(&object.to_wire())?))
    };

    let before = state(object.as_ref())?;
    let edited = object.edit(&assigned)?;
    let members = edited.members(entity)?;
    let wire = tree(&edited.to_wire()?)?;
    let distinct = edited.row()? != object.row();
    let source = edited.source();
    let unchanged = source.row() == object.row() && state(source.as_ref())? == before;

    let presented = set_up.ledger.since(0);
    let emissions = presented
        .iter()
        .map(|call| Emission::of("/edit/source/objectQuery", call));
    Ok(Observations::new(
        emissions.collect(),
        [
            ("result.members", members),
            ("result.wire", wire),
            ("result.distinct", JsonValue::Bool(distinct)),
            ("source.unchanged", JsonValue::Bool(unchanged)),
            ("databaseCalls", count(presented.len())),
        ],
    ))
}
