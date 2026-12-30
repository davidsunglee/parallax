//! A rejected case performed: its query or write refused by the public call an
//! application makes of it, ahead of any statement. No call takes an inline
//! model or a binding document as a case spells it, so [`refuse`] alone
//! answers one, by its diagnosis.

use std::cell::Cell;

use parallax::{BindingRefusal, DomainModel, ErrorKind, TransactionError, Value};
use parallax_core::{
    Assignments, AuthoredPayload, DatabaseBinding, ModelElement, ModelIssue, ModelIssues,
    StatedKey, WriteIntent, judge_keyed,
};
use parallax_descriptor::__private::{Undiagnosed, diagnose};
use parallax_yaml_json::JsonValue;

use crate::api_calls::ApiCalls;
use crate::case::Case;
use crate::case_schema::names_an_issue;
use crate::corpus::{self, Unassembled, Unread};
use crate::json::{member, object, string};
use crate::observations::Observations;
use crate::perform::read::{Delivery, Reader};
use crate::perform::write_sequence::{Mutation, Write, resolving_reads, submit_each, units};
use crate::perform::{Failure, drive};
use crate::set_up::{SetUpCase, Store};

/// What refuses an input, under the key a case states it by.
type Refusal = (&'static str, JsonValue);

/// How presenting an input ended in an error.
enum Ended {
    /// The call that takes the input refused it.
    Refused(parallax::Error),
    /// What the call runs on failed, or the case cannot be presented.
    Failed(Failure),
}

impl Ended {
    /// The end `failure` makes of the call that takes the input: a refusal only
    /// where the call cannot succeed as written.
    fn by_the_call(failure: Failure) -> Self {
        match failure {
            Failure::Parallax(error) if error.kind() == ErrorKind::Usage => Self::Refused(error),
            failure => Self::Failed(failure),
        }
    }
}

impl<F: Into<Failure>> From<F> for Ended {
    fn from(failure: F) -> Self {
        Self::Failed(failure.into())
    }
}

impl TransactionError for Ended {
    fn parallax_error(&self) -> Option<&parallax::Error> {
        match self {
            Self::Refused(error) => Some(error),
            Self::Failed(failure) => failure.parallax_error(),
        }
    }
}

/// The refusal of the one input the rejected `case` presents, reaching no
/// database: a query's or a write's by its Wire call over a port that fails
/// every statement, and a model's or a binding's by its diagnosis.
///
/// # Errors
///
/// Nothing refuses the input, it presents a statement first, or it cannot be
/// read.
///
/// # Panics
///
/// Within an asynchronous execution context, since it blocks on a runtime of
/// its own.
pub fn refuse(case: &Case) -> Result<Observations, Failure> {
    let refusal = match case.rejected_input() {
        Some(("model", model)) => diagnosed(model, |model| placement(case, &model))?,
        Some(("binding", documents)) => {
            let document = member(documents, "postgres")
                .ok_or_else(|| "the rejected binding names no postgres document".to_owned())?;
            rule(binding(document, case.model()?)?)
        }
        _ => {
            return drive(async {
                let set_up = case.set_up_refusing().await?;
                set_up.perform(&ApiCalls::wire()).await
            });
        }
    };
    Ok(Observations::refused(refusal))
}

pub(crate) async fn run(set_up: &SetUpCase<'_>, calls: &ApiCalls) -> Result<Observations, Failure> {
    let arranging = Cell::new(0);
    let (input, answered) = match set_up.case.rejected_input() {
        Some(("objectQuery", stated)) => ("query", query(set_up, calls, stated).await),
        Some(("write", _)) => ("write", write(set_up, calls, &arranging).await),
        Some((input, _)) => {
            return Err(Failure::Case(format!(
                "no API call takes the {input} a rejected case states"
            )));
        }
        None => {
            return Err(Failure::Case(
                "the rejected case presents no single input".to_owned(),
            ));
        }
    };
    let presented = set_up.ledger.mark() - arranging.get();
    match (answered, presented) {
        (Err(Ended::Refused(refusal)), 0) => Ok(Observations::refused(rule(refusal.code()))),
        (Err(Ended::Refused(refusal)), _) => Err(Failure::Case(format!(
            "the {input} presented {presented} statement(s) before {} refused it",
            refusal.code()
        ))),
        (Err(Ended::Failed(failure @ Failure::Parallax(_))), _) => Err(Failure::Case(format!(
            "no rule refused the {input}, which presented {presented} statement(s): {failure}"
        ))),
        (Err(Ended::Failed(failure)), _) => Err(failure),
        (Ok(()), _) => Err(Failure::Case(format!(
            "the {input} was admitted and presented {presented} statement(s)"
        ))),
    }
}

async fn query(set_up: &SetUpCase<'_>, calls: &ApiCalls, stated: &JsonValue) -> Result<(), Ended> {
    for call in calls.reads([0])?.values() {
        let reader = Reader::Scope(&set_up.scoped);
        call.deliver(stated, reader, Delivery::Whole, calls.writers())
            .await
            .map_err(Ended::by_the_call)?;
    }
    Ok(())
}

/// Submits the case's write, counting the statements that read the object it
/// writes against into `arranging`. A port that fails every statement reads no
/// object, so a write owing one is judged against the model alone there.
async fn write(
    set_up: &SetUpCase<'_>,
    calls: &ApiCalls,
    arranging: &Cell<usize>,
) -> Result<(), Ended> {
    calls.reads([])?;
    let writes = units(set_up.case)?.remove(&0).unwrap_or_default();
    if matches!(set_up.store, Store::Refusing) && writes.iter().any(Write::owes_a_read) {
        return writes
            .iter()
            .try_for_each(|write| write.judged(set_up))
            .map_err(Ended::by_the_call);
    }
    set_up
        .scoped
        .transact(async |tx| {
            let before = set_up.ledger.mark();
            let mut evidence = resolving_reads(set_up, (tx, calls.writers()), 0, &writes)
                .await
                .map_err(|failure| {
                    Failure::Case(format!(
                        "the object the write addresses cannot be read: {failure}"
                    ))
                })?;
            arranging.set(arranging.get() + set_up.ledger.mark() - before);
            submit_each(tx, 0, &writes, &mut evidence, &mut |_, _| ())
                .await
                .map_err(Ended::by_the_call)
        })
        .await
}

impl Write {
    /// Judges this keyed write of an existing object against the model
    /// alone, as preparation judges it before admitting a read of it.
    fn judged(&self, set_up: &SetUpCase<'_>) -> Result<(), Failure> {
        let entity = set_up.entity(&self.entity)?;
        let key = StatedKey::Wire(self.key_value().cloned().unwrap_or(Value::Null));
        let payload = AuthoredPayload::Wire(self.assigned().inputs()?);
        let intent = match self.mutation {
            Mutation::Amend => {
                WriteIntent::Amend(Box::new(move |entity| Assignments::judged(entity, payload)))
            }
            Mutation::Replace => WriteIntent::Replace(Box::new(move |_| Ok(payload))),
            Mutation::Delete => WriteIntent::Delete,
            Mutation::Terminate => WriteIntent::Terminate,
            Mutation::Insert => {
                return Err(Failure::Case(
                    "an insertion writes no existing object".to_owned(),
                ));
            }
        };
        judge_keyed(entity, key, intent)?;
        Ok(())
    }
}

fn rule(code: &str) -> Refusal {
    ("rejectedRule", string(code))
}

/// What a rejected case presenting the inline descriptor `model` observes: the
/// one rule or every issue refusing it.
///
/// # Errors
///
/// Formation accepts the model, ingestion fails outside the admitted shapes,
/// or an issue has no representation in the case format.
pub fn rejected_model(model: &JsonValue) -> Result<Observations, Unassembled> {
    diagnosed(model, |model| Err(unrefused(&Undiagnosed::Accepted(model))))
        .map(Observations::refused)
}

/// The refusal of the inline descriptor `model`, and `accepted`'s answer for the
/// model formation accepts it as.
fn diagnosed(
    model: &JsonValue,
    accepted: impl FnOnce(DomainModel) -> Result<Refusal, Unassembled>,
) -> Result<Refusal, Unassembled> {
    match diagnose(model) {
        Ok(issue) => Ok(rule(issue.code())),
        Err(Undiagnosed::Several(issues)) => several(&issues),
        Err(Undiagnosed::Accepted(model)) => accepted(model),
        Err(reason) => Err(unrefused(&reason)),
    }
}

fn unrefused(reason: &dyn std::fmt::Display) -> Unassembled {
    format!("no rule refuses the model: {reason}")
}

/// The refusal met by placing `model`, the one `case` presents, with the case's
/// binding.
fn placement(case: &Case, model: &DomainModel) -> Result<Refusal, Unassembled> {
    binding(case.placed_by()?.as_ref(), model)
        .map(rule)
        .map_err(|reason| unrefused(&reason))
}

/// The code of the one issue that reading the binding `document`, or resolving
/// it against `model`, reports.
fn binding(document: &JsonValue, model: &DomainModel) -> Result<&'static str, Unassembled> {
    let resolved = corpus::binding(document).and_then(|binding| {
        parallax_core::resolve(&DatabaseBinding::from(binding), model).map_err(Unread::Refused)
    });
    match resolved {
        Ok(_) => Err("the binding places the whole model".to_owned()),
        Err(Unread::Unreadable(reason)) => Err(reason),
        Err(Unread::Refused(refusal)) => sole(&refusal),
    }
}

fn sole(refusal: &BindingRefusal) -> Result<&'static str, Unassembled> {
    match refusal.issues() {
        [issue] => Ok(issue.code()),
        issues => Err(format!(
            "the binding is refused with {} issues",
            issues.len()
        )),
    }
}

fn several(issues: &ModelIssues) -> Result<Refusal, Unassembled> {
    let records = issues.iter().map(record).collect::<Result<_, _>>()?;
    Ok(("rejectedIssues", JsonValue::Sequence(records)))
}

/// `issue` as a case states one.
fn record(issue: &ModelIssue) -> Result<JsonValue, Unassembled> {
    if !names_an_issue(issue.code())? {
        return Err(format!(
            "unsupported formation issue code: {}",
            issue.code()
        ));
    }
    let related = issue
        .related()
        .iter()
        .map(element)
        .collect::<Result<_, _>>()?;
    Ok(object([
        ("code", string(issue.code())),
        ("location", element(issue.element())?),
        ("related", JsonValue::Sequence(related)),
    ]))
}

fn element(element: &ModelElement) -> Result<JsonValue, Unassembled> {
    let kind = match element {
        ModelElement::Entity(_) => "entity",
        ModelElement::Attribute(..) => "attribute",
        ModelElement::Relationship(..) => "relationship",
        _ => return Err(format!("unsupported formation issue element: {element}")),
    };
    Ok(object([(kind, string(element.to_string()))]))
}

#[cfg(test)]
mod tests;
