use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use parallax_yaml_json::{JsonValue, to_json};

use super::payload;
use crate::case::Case;
use crate::lanes::{self, Failure, Ran, drive};

fn compact(value: &JsonValue) -> String {
    to_json(value).unwrap().split_whitespace().collect()
}

/// What a `transition` carrying `fields` projects to, as JSON.
fn projected(transition: &str, fields: &[(&'static str, &str)]) -> Result<String, String> {
    let fields: BTreeMap<_, _> = fields
        .iter()
        .map(|(name, text)| (*name, (*text).to_owned()))
        .collect();
    payload(transition, &fields).map(|payload| compact(&lanes::object(payload)))
}

#[test]
fn a_failure_names_its_cause_and_only_a_code_core_authors() {
    let raised = |code: &'static str| [("type", "T"), ("message", "m"), ("code", code)];
    let attempt = [("phase", "body"), ("retryEligible", "false")];
    for (transition, own, code, expected) in [
        (
            "readFinished",
            vec![("outcome", "failed")],
            "write-evidence-unavailable",
            r#"{"code":"write-evidence-unavailable","outcome":"failed","attribution":"direct"}"#,
        ),
        (
            "readFinished",
            vec![("outcome", "failed"), ("causeActivityId", "3")],
            "optimistic-lock-conflict",
            r#"{"cause":3,"outcome":"failed","attribution":"caused"}"#,
        ),
        (
            "transactionAttemptFinished",
            [
                &attempt[..],
                &[
                    ("outcome", "rollbackFailed"),
                    ("rollbackCode", "binding-only"),
                ],
            ]
            .concat(),
            "write-precondition-failed",
            r#"{"code":"write-precondition-failed","outcome":"rollbackFailed","phase":"body","retryEligible":false,"attribution":"direct"}"#,
        ),
    ] {
        let fields = [&own[..], &raised(code)].concat();
        assert_eq!(projected(transition, &fields).as_deref(), Ok(expected));
    }
}

#[test]
fn a_failed_call_states_a_category_and_no_attribution() {
    let failure = [("type", "T"), ("message", "m"), ("nativeCode", "40P01")];
    let failed = |more: &[(&'static str, &str)]| {
        projected("databaseCallFinished", &[&failure[..], more].concat())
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
    let released = |cleanup| projected("releaseFinished", &[("cleanup", cleanup)]);
    assert_eq!(
        released("returned").as_deref(),
        Ok(r#"{"cleanup":"returned"}"#)
    );
    assert_eq!(
        released("invalidated inspect/suspect dispose/close-failed").as_deref(),
        Ok(concat!(
            r#"{"cleanup":"invalidated","issues":[{"phase":"inspect","code":"suspect"},"#,
            r#"{"phase":"dispose","code":"close-failed"}]}"#
        ))
    );
    assert!(released("invalidated suspect").is_err());
}

#[test]
fn a_failed_acquisition_states_its_reason_route_and_cleanup() {
    let failed = projected(
        "acquisitionFinished",
        &[
            ("outcome", "failed"),
            ("type", "T"),
            ("message", "m"),
            ("code", "binding-only"),
            ("durationNs", "7"),
            ("reason", "preparation-failed"),
            ("route", "writer"),
            ("fallback", "unavailable"),
            ("cleanup", "invalidated inspect/suspect"),
        ],
    );
    assert_eq!(
        failed.as_deref(),
        Ok(concat!(
            r#"{"cleanup":"invalidated","issues":[{"phase":"inspect","code":"suspect"}],"#,
            r#""fallback":"unavailable","outcome":"failed","reason":"preparation-failed","#,
            r#""route":"writer","attribution":"direct"}"#
        ))
    );
}

#[test]
fn a_field_no_oracle_states_is_refused() {
    let refused = projected("readFinished", &[("outcome", "completed"), ("novel", "1")]);
    assert!(refused.unwrap_err().contains("novel"));
    assert!(projected("transactionInvocationStarted", &[("maxRetries", "1")]).is_err());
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
