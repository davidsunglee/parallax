use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use parallax_core::{CleanupCode, ReleaseDisposition};
use parallax_lifecycle_recorder::FieldValue;
use parallax_yaml_json::{JsonValue, to_json};

use super::payload;
use crate::case::Case;
use crate::lanes::{self, Failure, Ran, drive};

fn compact(value: &JsonValue) -> String {
    to_json(value).unwrap().split_whitespace().collect()
}

type Fields = BTreeMap<&'static str, FieldValue>;

fn texts(texts: &[(&'static str, &str)]) -> Fields {
    let text = |text: &str| FieldValue::Text(text.to_owned());
    texts.iter().map(|(name, own)| (*name, text(own))).collect()
}

/// What a `transition` carrying `fields` projects to, as JSON.
fn projected(
    transition: &str,
    fields: impl IntoIterator<Item = (&'static str, FieldValue)>,
) -> Result<String, String> {
    let fields = fields.into_iter().collect();
    payload(transition, &fields).map(|payload| compact(&lanes::object(payload)))
}

#[test]
fn a_failure_names_its_cause_and_only_a_code_core_authors() {
    for (transition, own, more, expected) in [
        (
            "readFinished",
            texts(&[
                ("outcome", "failed"),
                ("code", "write-evidence-unavailable"),
            ]),
            None,
            r#"{"code":"write-evidence-unavailable","outcome":"failed","attribution":"direct"}"#,
        ),
        (
            "readFinished",
            texts(&[("outcome", "failed"), ("code", "optimistic-lock-conflict")]),
            Some(("causeActivityId", FieldValue::Count(3))),
            r#"{"cause":3,"outcome":"failed","attribution":"caused"}"#,
        ),
        (
            "transactionAttemptFinished",
            texts(&[
                ("phase", "body"),
                ("outcome", "rollbackFailed"),
                ("rollbackCode", "binding-only"),
                ("code", "write-precondition-failed"),
            ]),
            Some(("retryEligible", FieldValue::Flag(false))),
            r#"{"code":"write-precondition-failed","outcome":"rollbackFailed","phase":"body","retryEligible":false,"attribution":"direct"}"#,
        ),
    ] {
        let raised = texts(&[("type", "T"), ("message", "m")]);
        let fields = own.into_iter().chain(raised).chain(more);
        assert_eq!(projected(transition, fields).as_deref(), Ok(expected));
    }
}

#[test]
fn a_failed_call_states_a_category_and_no_attribution() {
    let failed = |more: &[(&'static str, &str)]| {
        let failure = texts(&[("type", "T"), ("message", "m"), ("nativeCode", "40P01")]);
        projected(
            "databaseCallFinished",
            failure.into_iter().chain(texts(more)),
        )
    };
    assert_eq!(
        failed(&[("outcome", "unconfirmed"), ("category", "deadlock")]).as_deref(),
        Ok(r#"{"category":"deadlock","outcome":"unconfirmed"}"#)
    );
    assert_eq!(
        failed(&[("outcome", "failed")]).as_deref(),
        Ok(r#"{"outcome":"failed","category":null}"#)
    );
}

#[test]
fn a_cleanup_states_each_issue_it_met() {
    let released = |disposition, issues| {
        let cleanup = FieldValue::Cleanup(disposition, issues);
        projected("releaseFinished", [("cleanup", cleanup)])
    };
    assert_eq!(
        released(ReleaseDisposition::Returned, vec![]).as_deref(),
        Ok(r#"{"cleanup":"returned"}"#)
    );
    assert_eq!(
        released(
            ReleaseDisposition::Invalidated,
            vec![CleanupCode::Suspect, CleanupCode::CloseFailed]
        )
        .as_deref(),
        Ok(concat!(
            r#"{"cleanup":"invalidated","issues":[{"phase":"inspect","code":"suspect"},"#,
            r#"{"phase":"dispose","code":"close-failed"}]}"#
        ))
    );
}

#[test]
fn a_failed_acquisition_states_its_reason_route_and_cleanup() {
    let failed = texts(&[
        ("outcome", "failed"),
        ("type", "T"),
        ("message", "m"),
        ("code", "binding-only"),
        ("reason", "preparation-failed"),
        ("route", "writer"),
        ("fallback", "unavailable"),
    ]);
    let measured = [
        ("duration", FieldValue::Duration(Duration::from_nanos(7))),
        (
            "cleanup",
            FieldValue::Cleanup(ReleaseDisposition::Invalidated, vec![CleanupCode::Suspect]),
        ),
    ];
    assert_eq!(
        projected("acquisitionFinished", failed.into_iter().chain(measured)).as_deref(),
        Ok(concat!(
            r#"{"cleanup":"invalidated","issues":[{"phase":"inspect","code":"suspect"}],"#,
            r#""fallback":"unavailable","outcome":"failed","reason":"preparation-failed","#,
            r#""route":"writer","attribution":"direct"}"#
        ))
    );
}

#[test]
fn a_field_no_oracle_states_is_refused() {
    let refused = projected("readFinished", texts(&[("novel", "1")]));
    assert!(refused.unwrap_err().contains("novel"));
    let mistyped = projected("databaseCallFinished", texts(&[("affectedRows", "1")]));
    assert!(mistyped.unwrap_err().contains("affectedRows"));
}

fn case(name: &str) -> (PathBuf, Case) {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../..")
        .canonicalize()
        .unwrap();
    let path = root.join(format!("core/compatibility/cases/{name}.yaml"));
    let case = Case::read(&root, &path).unwrap_or_else(|error| panic!("{name}: {error}"));
    (root, case)
}

#[test]
fn emissions_must_be_the_runs_calls_in_the_order_it_made_them() {
    let (root, case) = case("m-execution-lifecycle-003-read-dependency");
    let agrees = drive(async {
        let context = lanes::offline(&root, &case).await?;
        let Ran { emissions, .. } = lanes::lane(&context).await?;
        assert!(emissions.len() > 1);
        let observes = |emissions: &[_]| context.ledger.observation(emissions).is_ok();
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
fn a_call_the_envelope_does_not_emit_names_no_statement() {
    let (root, case) = case("m-execution-lifecycle-001-standalone-read");
    let events = drive(async {
        let context = lanes::refusing(&root, &case).await?;
        let failed = lanes::lane(&context).await;
        assert!(matches!(failed, Err(Failure::Parallax(_))));
        Ok(context.ledger.observation(&[])?)
    });
    let observed = compact(&events.unwrap());
    for stated in [
        r#""databaseCallStarted":{"kind":"read","target":"parallax.compatibility.Account"}"#,
        r#""databaseCallFinished":{"outcome":"failed","category":null}"#,
        r#""readFinished":{"cause":3,"outcome":"failed","attribution":"caused"}"#,
    ] {
        assert!(observed.contains(stated), "{stated} in {observed}");
    }
}
