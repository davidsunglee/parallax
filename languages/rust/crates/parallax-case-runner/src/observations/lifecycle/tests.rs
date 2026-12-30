use std::path::Path;
use std::time::Duration;

use parallax_core::{CleanupCode, ConnectionReleaseDisposition};
use parallax_lifecycle_recorder::{EventField, FieldValue, RecordedEvent};
use parallax_yaml_json::{JsonValue, parse_yaml, to_json};

use super::{payload, portable};
use crate::api_calls::ApiCalls;
use crate::case::Case;
use crate::grade::canonical;
use crate::json::{count, index, member, object, sequence};
use crate::perform::{Failure, drive};

fn case(name: &str) -> Case {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../..")
        .canonicalize()
        .unwrap();
    let path = root.join(format!("core/compatibility/cases/{name}.yaml"));
    Case::read(&root, &path).unwrap_or_else(|error| panic!("{name}: {error}"))
}

/// The event `case` states of its one root at `position`.
fn stated(case: &Case, position: usize) -> &JsonValue {
    let lifecycle = case.then().get("executionLifecycle").unwrap();
    let [root] = sequence(member(lifecycle, "roots")) else {
        panic!("{} states one root", case.reference);
    };
    &sequence(member(root, "events"))[position - 1]
}

type Field = (EventField, FieldValue);

fn text(field: EventField, text: &str) -> Field {
    (field, FieldValue::Text(text.to_owned()))
}

fn took(field: EventField) -> Field {
    (field, FieldValue::Duration(Duration::from_millis(7)))
}

fn released<const N: usize>(
    disposition: ConnectionReleaseDisposition,
    issues: [CleanupCode; N],
) -> Field {
    let cleanup = FieldValue::Cleanup(disposition, issues.to_vec());
    (EventField::Cleanup, cleanup)
}

/// The fields of a failure that ended an activity as `outcome`: a diagnostic
/// no case states, under a code this binding authors, beside `more`.
fn failed(outcome: &str, more: impl IntoIterator<Item = Field>) -> Vec<Field> {
    failed_as("database-statement-failed", outcome, more)
}

/// [`failed`], under the code `code`.
fn failed_as(code: &str, outcome: &str, more: impl IntoIterator<Item = Field>) -> Vec<Field> {
    [
        text(EventField::Outcome, outcome),
        text(EventField::Type, "parallax::Error"),
        text(EventField::Message, "scripted"),
        text(EventField::CauseChain, "scripted: refused"),
        text(EventField::Code, code),
    ]
    .into_iter()
    .chain(more)
    .collect()
}

/// A recorded event of `transition` that carries `fields`.
fn recorded(transition: &'static str, fields: Vec<Field>) -> RecordedEvent {
    let case = case("m-execution-lifecycle-001-standalone-read");
    let events = drive(async {
        let set_up = case.set_up_offline().await?;
        set_up.walk(&ApiCalls::wire()).await?;
        Ok(set_up.ledger.0.events())
    });
    RecordedEvent {
        transition,
        statement: None,
        fields: fields.into_iter().collect(),
        ..events.unwrap().swap_remove(0)
    }
}

#[test]
fn a_failure_projects_to_the_event_its_case_states() {
    let caused = |id| (EventField::CauseActivityId, FieldValue::Count(id));
    let acquisition = "m-execution-lifecycle-009-acquisition-failure-fails-the-attempt";
    let cleanup = "m-execution-lifecycle-010-cleanup-after-commit-preserves-the-outcome";
    let exhaustion = "m-execution-lifecycle-005-retry-exhaustion";
    for (name, position, transition, fields) in [
        (
            acquisition,
            4,
            "acquisitionFinished",
            failed(
                "failed",
                [
                    text(EventField::Reason, "preparation-failed"),
                    text(EventField::Route, "writer"),
                    released(
                        ConnectionReleaseDisposition::Invalidated,
                        [CleanupCode::NotIdle],
                    ),
                    took(EventField::Duration),
                ],
            ),
        ),
        (
            acquisition,
            5,
            "transactionAttemptFinished",
            failed("beginFailed", [caused(3)]),
        ),
        (
            cleanup,
            14,
            "releaseFinished",
            vec![
                released(
                    ConnectionReleaseDisposition::Unconfirmed,
                    [CleanupCode::HandoffFailed],
                ),
                took(EventField::Duration),
                took(EventField::HoldDuration),
            ],
        ),
        (
            exhaustion,
            11,
            "databaseCallFinished",
            failed(
                "failed",
                [
                    text(EventField::Category, "deadlock"),
                    text(EventField::NativeCode, "40P01"),
                    took(EventField::Duration),
                ],
            ),
        ),
        (
            exhaustion,
            12,
            "flushFinished",
            failed("failed", [caused(7)]),
        ),
        (
            exhaustion,
            15,
            "transactionAttemptFinished",
            failed(
                "rolledBack",
                [
                    text(EventField::Phase, "pre-commit"),
                    (EventField::RetryEligible, FieldValue::Flag(true)),
                    caused(6),
                ],
            ),
        ),
    ] {
        let case = case(name);
        let stated = stated(&case, position);
        let id = |key| index(member(stated, key)).map(|id| u64::try_from(id).unwrap());
        let event = RecordedEvent {
            sequence: id("sequence").unwrap(),
            activity_id: id("activity").unwrap(),
            parent_activity_id: id("parent"),
            ..recorded(transition, fields)
        };
        let projected = portable(&event, None).unwrap();
        let at = format!("{name} at {position}");
        assert_eq!(canonical(&projected), canonical(stated), "{at}");
    }
}

/// Asserts an event of `transition` carrying `fields` projects to the members
/// `expected` spells.
fn projects(transition: &'static str, fields: Vec<Field>, expected: &str) {
    let projected = object(payload(&recorded(transition, fields)).unwrap());
    let expected = parse_yaml(expected).unwrap();
    assert_eq!(canonical(&projected), canonical(&expected));
}

#[test]
fn an_acquisition_that_fell_back_states_why() {
    projects(
        "acquisitionFinished",
        vec![
            text(EventField::Outcome, "acquired"),
            text(EventField::Route, "writer"),
            text(EventField::Fallback, "unavailable"),
            took(EventField::Duration),
        ],
        "{outcome: acquired, route: writer, fallback: unavailable}",
    );
}

#[test]
fn a_cleanup_states_each_issue_in_the_order_it_met_them() {
    let issues = [CleanupCode::Suspect, CleanupCode::CloseFailed];
    projects(
        "releaseFinished",
        vec![
            released(ConnectionReleaseDisposition::Unconfirmed, issues),
            took(EventField::Duration),
            took(EventField::HoldDuration),
        ],
        "{cleanup: release-unconfirmed, issues: [{phase: inspect, code: suspect}, \
         {phase: dispose, code: close-failed}]}",
    );
}

#[test]
fn only_a_code_core_authors_is_portable() {
    let (core, binding) = ("write-evidence-unavailable", "database-statement-failed");
    for (code, rollback, stated) in [(core, binding, "code"), (binding, core, "rollbackCode")] {
        let fields = failed_as(
            code,
            "rollbackFailed",
            [
                text(EventField::Phase, "callback"),
                (EventField::RetryEligible, FieldValue::Flag(false)),
                text(EventField::RollbackCode, rollback),
            ],
        );
        projects(
            "transactionAttemptFinished",
            fields,
            &format!(
                "{{outcome: rollbackFailed, phase: callback, retryEligible: false, \
                 attribution: direct, {stated}: {core}}}"
            ),
        );
    }
}

#[test]
fn an_interrupted_call_states_its_missing_category_and_no_attribution() {
    projects(
        "databaseCallFinished",
        failed(
            "unconfirmed",
            [
                text(EventField::NativeCode, "08006"),
                (EventField::SharedTimingId, FieldValue::Count(9)),
            ],
        ),
        "{outcome: unconfirmed, category: null}",
    );
}

/// The statement each Database Call of `lifecycle` names, in delivery order.
fn named(lifecycle: &JsonValue) -> Vec<Option<JsonValue>> {
    sequence(member(lifecycle, "roots"))
        .iter()
        .flat_map(|root| sequence(member(root, "events")))
        .filter_map(|event| member(event, "databaseCallStarted"))
        .map(|call| member(call, "statement").cloned())
        .collect()
}

#[test]
fn emissions_must_be_the_runs_calls_in_the_order_it_made_them() {
    let case = case("m-execution-lifecycle-003-read-dependency");
    let agrees = drive(async {
        let set_up = case.set_up_offline().await?;
        let emissions = set_up.walk(&ApiCalls::wire()).await?.emissions;
        assert!(emissions.len() > 1);
        let observes = |emissions: &[_]| set_up.ledger.observation(&case, emissions).is_ok();
        let reversed: Vec<_> = emissions.iter().rev().cloned().collect();
        let mut unmade = emissions.clone();
        unmade[0].call = None;
        Ok([
            observes(&emissions),
            observes(&emissions[..1]),
            observes(&reversed),
            observes(&unmade),
        ])
    });
    assert_eq!(agrees.unwrap(), [true, true, false, false]);
}

#[test]
fn a_call_names_its_statement_except_on_the_api_lane() {
    let harness = case("m-execution-lifecycle-002-pre-commit-batch");
    let api = case("m-execution-lifecycle-010-cleanup-after-commit-preserves-the-outcome");
    let lifecycles = drive(async {
        let set_up = harness.set_up_offline().await?;
        let emissions = set_up.walk(&ApiCalls::wire()).await?.emissions;
        let observed = |case| set_up.ledger.observation(case, &emissions);
        Ok([observed(&harness)?, observed(&api)?])
    });
    let [indexed, unindexed] = lifecycles.unwrap().map(|lifecycle| named(&lifecycle));
    assert_eq!(indexed, [Some(count(0)), Some(count(1))]);
    assert_eq!(unindexed, [None, None]);
}

#[test]
fn a_call_the_envelope_does_not_emit_names_no_statement() {
    let case = case("m-execution-lifecycle-001-standalone-read");
    let events = drive(async {
        let set_up = case.set_up_refusing().await?;
        let failed = set_up.walk(&ApiCalls::wire()).await;
        assert!(matches!(failed, Err(Failure::Parallax(_))));
        Ok(set_up.ledger.observation(&case, &[])?)
    });
    let observed: String = to_json(&events.unwrap())
        .unwrap()
        .split_whitespace()
        .collect();
    for stated in [
        r#""databaseCallStarted":{"kind":"read","target":"parallax.compatibility.Account"}"#,
        r#""databaseCallFinished":{"outcome":"failed","category":null}"#,
        r#""readFinished":{"cause":3,"outcome":"failed","attribution":"caused"}"#,
    ] {
        assert!(observed.contains(stated), "{stated} in {observed}");
    }
}
